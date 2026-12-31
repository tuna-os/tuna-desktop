//! When GNOME Shell's welcome dialog ("Welcome to <OS>") is due, and the
//! system it names:
//! gnome-shell `js/ui/welcomeDialog.js`, opened at startup by
//! `main.js` `_handleShowWelcomeScreen` (#1196).
//!
//! The session shows it once: when `org.gnome.shell
//! welcome-dialog-last-shown-version` predates `40.beta`, the key is set to
//! the shell's version and the dialog opens, if it has something to offer:
//! the key is written either way, so installing an offer later does not
//! bring the dialog back. A live medium is left alone: the installer is
//! what belongs on screen there. So is a session that is not a person's
//! own, and the dialog waits for GNOME Initial Setup (#3585) or Tuna Setup
//! (#3983) to exit.

use std::cmp::Ordering;

use gio::prelude::*;

use crate::i18n::tr;

/// `org.gnome.shell`'s key for the last version the dialog was shown for.
pub const KEY: &str = "welcome-dialog-last-shown-version";
/// `WELCOME_DIALOG_LAST_TOUR_CHANGE`: shown again for any version of the
/// tour older than this.
pub const LAST_TOUR_CHANGE: &str = "40.beta";
/// The dialog's image is 300 px square (`.welcome-dialog-image`).
pub const IMAGE_SIZE: i32 = 300;

/// `_GNOMEversionToNumber`: numbers as `Number()` reads them, the
/// pre-release words ordered before every release, anything else NaN.
fn version_number(part: &str) -> Option<f64> {
    let part = if part.is_empty() { "0" } else { part };
    match part {
        "alpha" => return Some(-3.0),
        "beta" => return Some(-2.0),
        "rc" => return Some(-1.0),
        _ => {}
    }
    let part = part.trim();
    if part.is_empty() {
        return Some(0.0);
    }
    // `Number()` takes decimal and exponent forms, not Rust's `inf`/`nan`.
    if !part
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E'))
    {
        return None;
    }
    part.parse().ok()
}

/// `Util.GNOMEversionCompare`: older, equal or newer, element by element
/// on dotted parts; a missing part reads 0 and an unreadable one (NaN)
/// compares equal to everything.
pub fn version_compare(version1: &str, version2: &str) -> Ordering {
    let (v1, v2): (Vec<&str>, Vec<&str>) =
        (version1.split('.').collect(), version2.split('.').collect());
    for i in 0..v1.len().max(v2.len()) {
        let a = version_number(v1.get(i).copied().unwrap_or("0"));
        let b = version_number(v2.get(i).copied().unwrap_or("0"));
        if let (Some(a), Some(b)) = (a, b) {
            if a < b {
                return Ordering::Less;
            }
            if a > b {
                return Ordering::Greater;
            }
        }
    }
    Ordering::Equal
}

/// `_handleShowWelcomeScreen`'s test: the dialog is due when the last
/// version it was shown for predates [`LAST_TOUR_CHANGE`].
pub fn due(last_shown: &str) -> bool {
    version_compare(LAST_TOUR_CHANGE, last_shown) == Ordering::Greater
}

/// One `KEY=value` of an os-release file, unquoted as the spec's shell
/// syntax allows.
fn os_release_value(contents: &str, key: &str) -> Option<String> {
    contents.lines().find_map(|line| {
        let value = line.trim().strip_prefix(key)?.strip_prefix('=')?;
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
            .unwrap_or(value);
        Some(value.replace("\\\"", "\"").replace("\\\\", "\\"))
    })
}

/// `_getOSName`: `PRETTY_NAME`, else `NAME` and `VERSION`, else GNOME
/// plus the major version.
pub fn os_name(os_release: &str, shell_version: &str) -> String {
    if let Some(pretty) = os_release_value(os_release, "PRETTY_NAME").filter(|v| !v.is_empty()) {
        return pretty;
    }
    if let Some(name) = os_release_value(os_release, "NAME").filter(|v| !v.is_empty()) {
        return match os_release_value(os_release, "VERSION").filter(|v| !v.is_empty()) {
            Some(version) => format!("{name} {version}"),
            None => name,
        };
    }
    let major = shell_version.split('.').next().unwrap_or(shell_version);
    format!("GNOME {major}")
}

/// Whether the kernel command line says this is a live medium.
pub fn live_medium(cmdline: &str) -> bool {
    cmdline.split_whitespace().any(|arg| {
        let (key, value) = arg.split_once('=').unwrap_or((arg, ""));
        // tunaOS's media, and dracut's live boot.
        matches!(key, "tunaos.live" | "rd.live.image")
            || (key == "root" && value.starts_with("live:"))
    })
}

/// The dialog's title.
pub fn title(os_name: &str) -> String {
    tr("Welcome to %s").replacen("%s", os_name, 1)
}

/// The system's os-release file.
pub fn os_release() -> String {
    ["/etc/os-release", "/usr/lib/os-release"]
        .iter()
        .find_map(|path| std::fs::read_to_string(path).ok())
        .unwrap_or_default()
}

/// The icon `os-release` names as the OS logo.
pub fn logo(os_release: &str) -> Option<String> {
    os_release_value(os_release, "LOGO").filter(|logo| !logo.is_empty())
}

/// Whether the environment is a person's own session: not the display
/// manager's account-creating one (`USER`), its `initial-setup` mode, or a
/// session class other than a user's (`XDG_SESSION_CLASS`, unset means one).
fn user_session(user: Option<&str>, class: Option<&str>, mode: Option<&str>) -> bool {
    user != Some("gnome-initial-setup")
        && mode != Some("initial-setup")
        && class.is_none_or(|class| class.starts_with("user"))
}

/// GNOME Initial Setup's application id: its bus name while its window is up.
const SETUP_NAME: &str = "org.gnome.InitialSetup";
/// Tuna Setup's Wayland app id. It takes no bus name, so its window is all
/// there is to see (#3983).
const SETUP_APP_ID: &str = "org.tunaos.Setup";
/// The unit a first login runs a setup assistant from, before it shows itself.
const SETUP_UNIT: &str = "gnome-initial-setup-first-login.service";

/// Whether systemd still has Initial Setup to run or is running it: a job is
/// queued for the unit, or it is up.
fn setup_unit_pending(active_state: &str, job: u32) -> bool {
    job != 0 || matches!(active_state, "activating" | "active" | "deactivating")
}

async fn call(
    bus: &gio::DBusConnection,
    name: &str,
    path: &str,
    interface: &str,
    method: &str,
    args: glib::Variant,
) -> Option<glib::Variant> {
    bus.call_future(
        Some(name),
        path,
        interface,
        method,
        Some(&args),
        None,
        gio::DBusCallFlags::NO_AUTO_START,
        5000,
    )
    .await
    .ok()
}

/// Whether one of the windows with these app ids is Tuna Setup's.
pub fn setup_window<'a>(app_ids: impl IntoIterator<Item = Option<&'a str>>) -> bool {
    app_ids.into_iter().any(|id| id == Some(SETUP_APP_ID))
}

/// Where setup is: `window` is [`setup_window`] of the compositor's windows.
/// No answer means it is done.
async fn initial_setup(bus: &gio::DBusConnection, window: bool) -> Setup {
    if window {
        return Setup::OnScreen;
    }
    let owned = call(
        bus,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameHasOwner",
        (SETUP_NAME,).to_variant(),
    )
    .await;
    if owned.and_then(|reply| reply.child_value(0).get::<bool>()) == Some(true) {
        return Setup::OnScreen;
    }
    let systemd = "org.freedesktop.systemd1";
    let Some(unit) = call(
        bus,
        systemd,
        "/org/freedesktop/systemd1",
        "org.freedesktop.systemd1.Manager",
        "LoadUnit",
        (SETUP_UNIT,).to_variant(),
    )
    .await
    .and_then(|reply| reply.child_value(0).str().map(str::to_owned)) else {
        return Setup::Done;
    };
    let Some(properties) = call(
        bus,
        systemd,
        &unit,
        "org.freedesktop.DBus.Properties",
        "GetAll",
        ("org.freedesktop.systemd1.Unit",).to_variant(),
    )
    .await
    else {
        return Setup::Done;
    };
    if setup_reply_pending(&properties) {
        Setup::Pending
    } else {
        Setup::Done
    }
}

/// [`setup_unit_pending`] of the unit's `GetAll` reply, `(a{sv})`.
fn setup_reply_pending(reply: &glib::Variant) -> bool {
    let properties = glib::VariantDict::new(Some(&reply.child_value(0)));
    let state = properties.lookup::<String>("ActiveState").ok().flatten();
    // `Job` is `(uo)`: id 0 when none is queued.
    let job = properties
        .lookup_value("Job", None)
        .and_then(|job| job.child_value(0).get::<u32>());
    setup_unit_pending(state.as_deref().unwrap_or(""), job.unwrap_or(0))
}

/// What the setup assistants have left to do.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Setup {
    Done,
    /// Its unit is queued or running with nothing to see yet: systemd may yet
    /// skip it, or it may exit with no window.
    Pending,
    /// GNOME Initial Setup owns its bus name, or Tuna Setup has a window.
    OnScreen,
}

/// One look at `setup`: whether the welcome still waits. `close_overview` is
/// only for a setup that is on screen, until it says it could act.
fn hold_for(setup: Setup, closed: &mut bool, close_overview: &mut impl FnMut() -> bool) -> bool {
    if setup == Setup::OnScreen && !*closed {
        *closed = close_overview();
    }
    setup != Setup::Done
}

/// Returns once neither setup assistant has anything left to show, so the
/// welcome never covers one. Once one is on screen, `close_overview` is called until it
/// says it could act, so that setup is not a thumbnail in the startup overview.
/// `setup_window` is [`setup_window`] of the windows there are now.
pub async fn after_initial_setup(
    mut setup_window: impl FnMut() -> bool,
    mut close_overview: impl FnMut() -> bool,
) {
    let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await else {
        return;
    };
    let mut closed = false;
    while hold_for(
        initial_setup(&bus, setup_window()).await,
        &mut closed,
        &mut close_overview,
    ) {
        glib::timeout_future(std::time::Duration::from_millis(500)).await;
    }
}

/// Whether this session may show the dialog at all.
pub fn allowed(settings: &gio::Settings) -> bool {
    let var = |name| std::env::var(name).ok();
    // GNOME shows a privileged-user warning instead of the welcome.
    rustix::process::geteuid().as_raw() != 0
        && user_session(
            var("USER").as_deref(),
            var("XDG_SESSION_CLASS").as_deref(),
            var("GNOME_SHELL_SESSION_MODE").as_deref(),
        )
        // Nothing over the installer, and nothing recorded for the medium's user.
        && !std::fs::read_to_string("/proc/cmdline").is_ok_and(|cmdline| live_medium(&cmdline))
        && settings
            .settings_schema()
            .is_some_and(|schema| schema.has_key(KEY))
}

/// Whether this session has to show the dialog.
pub fn wanted(settings: &gio::Settings) -> bool {
    allowed(settings) && due(settings.string(KEY).as_str())
}

/// Records that the dialog was shown, which GNOME does whether or not it
/// could open.
pub fn shown(settings: &gio::Settings, shell_version: &str) {
    if let Err(error) = settings.set_string(KEY, shell_version) {
        eprintln!("tuna-shell: {KEY} not saved: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_like_gnome_shell() {
        // Util.GNOMEversionCompare: pre-release words sort before releases.
        assert_eq!(version_compare("40.beta", "40.0"), Ordering::Less);
        assert_eq!(version_compare("40.beta", "40.beta"), Ordering::Equal);
        assert_eq!(version_compare("40.rc", "40.beta"), Ordering::Greater);
        assert_eq!(version_compare("40.alpha", "40.beta"), Ordering::Less);
        assert_eq!(version_compare("51.1", "51"), Ordering::Greater);
        assert_eq!(version_compare("51.0", "51"), Ordering::Equal);
        assert_eq!(version_compare("9", "40"), Ordering::Less);
        // The empty string is the oldest possible version.
        assert_eq!(version_compare("40.beta", ""), Ordering::Greater);
        // NaN parts never order.
        assert_eq!(version_compare("40.beta", "40.x"), Ordering::Equal);
    }

    #[test]
    fn dialog_is_due_until_the_shell_has_shown_it() {
        // The key's schema default (oldest version) and GNOME 3 era values.
        assert!(due(""));
        assert!(due("3.38"));
        assert!(due("39.0"));
        // Written after showing: the shell's version, never due again.
        assert!(!due("51.0"));
        assert!(!due("40.beta"));
        assert!(!due("40.0"));
        // "A huge number disables the dialog" (the key's description).
        assert!(!due("99999"));
    }

    #[test]
    fn welcome_stays_off_a_live_medium() {
        assert!(live_medium("BOOT_IMAGE=/vmlinuz quiet tunaos.live\n"));
        assert!(live_medium("tunaos.live=1 quiet"));
        assert!(live_medium("root=live:CDLABEL=Tuna rd.live.image quiet"));
        assert!(live_medium("root=live:CDLABEL=Tuna"));
        assert!(!live_medium("root=UUID=abc ro quiet tunaos.liveness"));
        assert!(!live_medium(""));
    }

    #[test]
    fn only_a_users_own_session_is_welcomed() {
        assert!(user_session(Some("james"), Some("user"), None));
        assert!(user_session(Some("james"), None, None));
        assert!(user_session(None, Some("user-early"), Some("user")));
        // GDM's account-creating session, however it classes it.
        assert!(!user_session(
            Some("gnome-initial-setup"),
            Some("user"),
            None
        ));
        assert!(!user_session(Some("gdm"), Some("greeter"), None));
        assert!(!user_session(
            Some("james"),
            Some("user"),
            Some("initial-setup")
        ));
    }

    #[test]
    fn a_queued_or_running_first_login_setup_is_pending() {
        // Queued behind gnome-session.target: the job exists, nothing runs.
        assert!(setup_unit_pending("inactive", 42));
        // Type=oneshot: activating for as long as its window is up.
        assert!(setup_unit_pending("activating", 42));
        assert!(setup_unit_pending("active", 0));
        assert!(setup_unit_pending("deactivating", 0));
        // Done, skipped by its conditions, failed or not installed.
        assert!(!setup_unit_pending("inactive", 0));
        assert!(!setup_unit_pending("failed", 0));
    }

    #[test]
    fn only_setup_on_screen_closes_the_overview() {
        let mut asked = 0;
        let mut closed = false;
        // The first try can't act yet, as before the shell has a snapshot.
        let mut close = || {
            asked += 1;
            asked > 1
        };
        // Queued or activating, with no bus name: wait, and leave it open.
        assert!(hold_for(Setup::Pending, &mut closed, &mut close));
        assert!(!closed);
        assert!(hold_for(Setup::OnScreen, &mut closed, &mut close));
        assert!(!closed);
        assert!(hold_for(Setup::OnScreen, &mut closed, &mut close));
        assert!(closed);
        // Closed once: an overview the user opens again is left alone.
        assert!(hold_for(Setup::OnScreen, &mut closed, &mut close));
        assert!(!hold_for(Setup::Done, &mut closed, &mut close));
        assert_eq!(asked, 2);
    }

    #[test]
    fn systemds_reply_says_whether_setup_is_pending() {
        let reply = |state: &str, job: u32| {
            let unit = glib::variant::ObjectPath::try_from("/").unwrap();
            let properties = glib::VariantDict::new(None);
            properties.insert_value("ActiveState", &state.to_variant());
            properties.insert_value("Job", &(job, unit).to_variant());
            glib::Variant::tuple_from_iter([properties.end()])
        };
        assert!(setup_reply_pending(&reply("inactive", 7)));
        assert!(setup_reply_pending(&reply("activating", 0)));
        assert!(!setup_reply_pending(&reply("inactive", 0)));
    }

    /// [`initial_setup`]'s answer on a bus where only `owner` has an owner and
    /// the setup unit is in `unit_state`. The bus is the far end of a socket.
    fn setup_seen(owner: &'static str, unit_state: &'static str, window: bool) -> Setup {
        const BUS: &str = "<node>\
            <interface name='org.freedesktop.DBus'>\
            <method name='NameHasOwner'><arg type='s' direction='in'/>\
            <arg type='b' direction='out'/></method></interface>\
            <interface name='org.freedesktop.systemd1.Manager'>\
            <method name='LoadUnit'><arg type='s' direction='in'/>\
            <arg type='o' direction='out'/></method></interface>\
            <interface name='org.freedesktop.systemd1.Unit'>\
            <property name='ActiveState' type='s' access='read'/>\
            </interface></node>";
        const UNIT: &str = "/org/freedesktop/systemd1/unit/setup";
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                context.block_on(async {
                    let stream = |socket: std::os::unix::net::UnixStream| {
                        gio::Socket::from_fd(socket.into())
                            .unwrap()
                            .connection_factory_create_connection()
                    };
                    let (near, far) = std::os::unix::net::UnixStream::pair().unwrap();
                    let guid = gio::dbus_generate_guid();
                    // Each end waits for the other to authenticate.
                    let server = glib::spawn_future_local(gio::DBusConnection::new_future(
                        &stream(far),
                        Some(&guid),
                        gio::DBusConnectionFlags::AUTHENTICATION_SERVER,
                        None,
                    ));
                    let client = gio::DBusConnection::new_future(
                        &stream(near),
                        None,
                        gio::DBusConnectionFlags::AUTHENTICATION_CLIENT,
                        None,
                    )
                    .await;
                    let server = server.await.unwrap().unwrap();
                    let node = gio::DBusNodeInfo::for_xml(BUS).unwrap();
                    let interface = |name| node.lookup_interface(name).unwrap();
                    server
                        .register_object(
                            "/org/freedesktop/DBus",
                            &interface("org.freedesktop.DBus"),
                        )
                        .method_call(move |_, _, _, _, _, args, invocation| {
                            let asked = args.child_value(0);
                            let owned = asked.str() == Some(owner);
                            invocation.return_value(Some(&(owned,).to_variant()));
                        })
                        .build()
                        .unwrap();
                    server
                        .register_object(
                            "/org/freedesktop/systemd1",
                            &interface("org.freedesktop.systemd1.Manager"),
                        )
                        .method_call(|_, _, _, _, _, _, invocation| {
                            let unit = glib::variant::ObjectPath::try_from(UNIT).unwrap();
                            invocation.return_value(Some(&(unit,).to_variant()));
                        })
                        .build()
                        .unwrap();
                    server
                        .register_object(UNIT, &interface("org.freedesktop.systemd1.Unit"))
                        .property(move |_, _, _, _, _| unit_state.to_variant())
                        .build()
                        .unwrap();
                    initial_setup(&client.unwrap(), window).await
                })
            })
            .unwrap()
    }

    #[test]
    fn initial_setup_is_on_screen_while_it_owns_its_name() {
        let name = "org.gnome.InitialSetup";
        assert_eq!(setup_seen(name, "active", false), Setup::OnScreen);
        assert_eq!(setup_seen("", "inactive", false), Setup::Done);
    }

    #[test]
    fn tuna_setup_is_on_screen_while_it_has_a_window() {
        // It owns no name: the unit it runs from only says to wait.
        assert_eq!(setup_seen("", "active", false), Setup::Pending);
        assert_eq!(setup_seen("", "active", true), Setup::OnScreen);
        assert_eq!(setup_seen("", "inactive", true), Setup::OnScreen);
        let mut asked = 0;
        let mut close = || {
            asked += 1;
            true
        };
        let mut closed = false;
        assert!(hold_for(
            setup_seen("", "active", true),
            &mut closed,
            &mut close
        ));
        assert_eq!(asked, 1);
    }

    #[test]
    fn only_tuna_setups_window_is_a_setup_window() {
        assert!(setup_window([None, Some("org.tunaos.Setup")]));
        assert!(!setup_window([None, Some("org.tunaos.Agents")]));
        assert!(!setup_window([]));
    }

    #[test]
    fn os_name_follows_os_info() {
        let pretty = "NAME=\"Tuna\"\nVERSION=\"1\"\nPRETTY_NAME=\"Tuna OS Marlin\"\n";
        assert_eq!(os_name(pretty, "51.0"), "Tuna OS Marlin");
        assert_eq!(
            os_name("NAME=Fedora\nVERSION=\"43 (Workstation)\"\n", "51.0"),
            "Fedora 43 (Workstation)"
        );
        assert_eq!(os_name("NAME='Arch Linux'\n", "51.0"), "Arch Linux");
        assert_eq!(os_name("", "51.1"), "GNOME 51");
        assert_eq!(title("Tuna OS Marlin"), "Welcome to Tuna OS Marlin");
        assert_eq!(logo("LOGO=tuna-logo\n").as_deref(), Some("tuna-logo"));
        assert_eq!(logo("LOGO=\"\"\n"), None);
    }
}
