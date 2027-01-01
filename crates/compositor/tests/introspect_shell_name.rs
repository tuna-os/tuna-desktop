//! `/org/gnome/Shell/Introspect` under `org.gnome.Shell` (#410).
//!
//! xdg-desktop-portal-gnome 51's Background portal reads the running apps
//! through `org.gnome.Shell` and listens for RunningApplicationsChanged
//! there; GNOME Shell serves the object under both of its names. These tests
//! run the GTK shell's actual relay (compiled from its source: it needs only
//! gio) against the compositor's actual Introspect service and capture
//! `Authority` on a private dbus-daemon.
//!
//! The admitted callers are the supervised shell's own connections: the
//! fixture declares their unique names as the shell's, as the shell does
//! over its pidfd-pinned control session. The installed-portal identity
//! needs a root-owned `/usr/libexec/xdg-desktop-portal-gnome` and is
//! qualified in the VM. The impostor is a separate process that owns the
//! portal's bus name without being the installed binary; another
//! connection of this very process (the shell's PID) is not the shell
//! either.

#[path = "../../shell-common/src/introspect_forward.rs"]
mod introspect_forward;

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use gio::glib;
use gio::prelude::*;
use tuna_compositor::capture_security::Authority;
use tuna_compositor::introspect;
use tuna_compositor::mutter::WindowSnapshot;
use tuna_shell_control::introspect::{
    CALLER_APP_ID_FOR, FORWARDED_INTERFACE, GET_RUNNING_APPLICATIONS_FOR, GET_WINDOWS_FOR,
    INTERFACE, PATH,
};
use zbus::OwnedVariant;

const SHELL: &str = "org.gnome.Shell";
const ACCESS_DENIED: &str = "org.freedesktop.DBus.Error.AccessDenied";
const IMPOSTOR_ADDRESS: &str = "TUNA_INTROSPECT_TEST_IMPOSTOR_ADDRESS";
const IMPOSTOR_VICTIM: &str = "TUNA_INTROSPECT_TEST_IMPOSTOR_VICTIM";

type Apps = HashMap<String, HashMap<String, OwnedVariant>>;
type WindowList = HashMap<u64, HashMap<String, OwnedVariant>>;

fn window(id: u64, app: &str, sandboxed: Option<&str>, focused: bool) -> WindowSnapshot {
    WindowSnapshot {
        id,
        title: format!("window {id}"),
        app_id: Some(app.into()),
        application_id: None,
        sandboxed_app_id: sandboxed.map(str::to_owned),
        width: 640,
        height: 480,
        focused,
        hidden: false,
        x11: false,
        standalone: true,
        introspect_eligible: true,
    }
}

/// The shell's side: its own thread and main context, a connection that
/// owns `org.gnome.Shell` with the relay registered, as `shell_dbus.rs`
/// sets it up.
struct Shell {
    main_loop: glib::MainLoop,
    /// The relay connection's unique name.
    name: String,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Shell {
    fn start(address: &str) -> Self {
        let address = address.to_owned();
        let (ready, started) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            let context = glib::MainContext::new();
            context
                .with_thread_default(|| {
                    let connection = gio::DBusConnection::for_address_sync(
                        &address,
                        gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
                        None,
                        gio::Cancellable::NONE,
                    )
                    .expect("shell connects");
                    let relay = introspect_forward::register(&connection).expect("relay registers");
                    let reply = connection
                        .call_sync(
                            Some("org.freedesktop.DBus"),
                            "/org/freedesktop/DBus",
                            "org.freedesktop.DBus",
                            "RequestName",
                            Some(&(SHELL, 4u32).to_variant()),
                            Some(glib::VariantTy::new("(u)").unwrap()),
                            gio::DBusCallFlags::NONE,
                            5000,
                            gio::Cancellable::NONE,
                        )
                        .expect("shell requests its name");
                    assert_eq!(reply.get::<(u32,)>(), Some((1,)), "primary owner");
                    let main_loop = glib::MainLoop::new(Some(&context), false);
                    let name = connection.unique_name().expect("unique name").to_string();
                    ready.send((main_loop.clone(), name)).unwrap();
                    main_loop.run();
                    drop(relay);
                })
                .unwrap();
        });
        let (main_loop, name) = started
            .recv_timeout(Duration::from_secs(10))
            .expect("shell owns org.gnome.Shell");
        Self {
            main_loop,
            name,
            thread: Some(thread),
        }
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        self.main_loop.quit();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A private bus with the compositor's service and the shell's relay.
struct Session {
    daemon: Child,
    address: String,
    handle: introspect::Handle,
    authority: Authority,
    /// The unique names declared as the shell's.
    shell_names: [String; 2],
    shell: Option<Shell>,
    client: zbus::Connection,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shell.take();
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

fn connect(address: &str) -> zbus::Connection {
    zbus::block_on(
        zbus::connection::Builder::address(address)
            .method_timeout(Duration::from_secs(5))
            .build(),
    )
    .unwrap()
}

fn session(windows: Vec<WindowSnapshot>) -> Session {
    let mut daemon = Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--print-address=1"])
        .stdout(Stdio::piped())
        .spawn()
        .expect("private test bus starts");
    let mut address = String::new();
    BufReader::new(daemon.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    let address = address.trim().to_owned();
    let authority = Authority::default();
    let handle = introspect::Handle::default();
    handle.publish(windows);
    let builder = zbus::connection::Builder::address(address.as_str());
    assert!(introspect::serve(builder, &handle, authority.clone()).unwrap());
    let shell = Shell::start(&address);
    let client = connect(&address);
    let shell_names = [
        shell.name.clone(),
        client.unique_name().unwrap().to_string(),
    ];
    authority.publish(false, shell_names.iter().map(String::as_str));
    Session {
        daemon,
        address,
        handle,
        authority,
        shell_names,
        shell: Some(shell),
        client,
    }
}

fn call_shell(client: &zbus::Connection, method: &str) -> zbus::Result<zbus::Message> {
    zbus::block_on(client.call_method(Some(SHELL), PATH, Some(INTERFACE), method, &()))
}

fn error_name(result: zbus::Result<zbus::Message>) -> String {
    use zbus::DBusError as _;
    match result {
        Ok(_) => "answered".into(),
        Err(zbus::Error::MethodError(name, _, _)) => name.to_string(),
        Err(zbus::Error::FDO(e)) => e.name().to_string(),
        Err(other) => format!("{other}"),
    }
}

#[test]
fn an_admitted_caller_reads_sandboxed_apps_and_windows_through_org_gnome_shell() {
    let session = session(vec![
        window(
            1,
            "org.gnome.TextEditor",
            Some("org.gnome.TextEditor"),
            true,
        ),
        window(2, "org.example.Native", None, false),
    ]);
    let apps: Apps = call_shell(&session.client, "GetRunningApplications")
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    assert_eq!(apps.len(), 2, "{apps:?}");
    let editor = &apps["org.gnome.TextEditor.desktop"];
    assert_eq!(
        String::try_from(editor["sandboxed-app-id"].clone()).unwrap(),
        "org.gnome.TextEditor"
    );
    assert_eq!(
        Vec::<String>::try_from(editor["active-on-seats"].clone()).unwrap(),
        vec!["seat0"]
    );
    assert!(!apps["org.example.Native.desktop"].contains_key("sandboxed-app-id"));

    let windows: WindowList = call_shell(&session.client, "GetWindows")
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    assert_eq!(windows.len(), 2);
    assert_eq!(
        String::try_from(windows[&1]["sandboxed-app-id"].clone()).unwrap(),
        "org.gnome.TextEditor"
    );

    // The portal's GDBus proxy loads the properties with GetAll.
    let properties = zbus::block_on(
        zbus::fdo::PropertiesProxy::builder(&session.client)
            .destination(SHELL)
            .path(PATH)
            .build(),
    )
    .unwrap();
    let interface = zbus::names::InterfaceName::try_from(INTERFACE).unwrap();
    let all = zbus::block_on(properties.get_all(interface.clone())).unwrap();
    assert_eq!(u32::try_from(all["version"].clone()).unwrap(), 3);
    assert!(bool::try_from(all["AnimationsEnabled"].clone()).unwrap());
    assert!(all.contains_key("ScreenSize"));
    let version = zbus::block_on(properties.get(interface, "version")).unwrap();
    assert_eq!(u32::try_from(version).unwrap(), 3);
}

#[test]
fn transient_only_apps_are_not_running_but_their_dialogs_stay_selectable_through_org_gnome_shell() {
    // A file picker whose only windows are transient (a provider for another
    // client's dialog) is not a running app; a dialog focused for a
    // standalone app is attributed to that app; both stay in GetWindows.
    let editor = window(
        1,
        "org.gnome.TextEditor",
        Some("org.gnome.TextEditor"),
        false,
    );
    let mut dialog = window(2, "org.gnome.TextEditor", None, true);
    dialog.standalone = false;
    let mut picker = window(3, "org.gnome.Nautilus", None, false);
    picker.standalone = false;
    let session = session(vec![editor, dialog, picker]);

    let apps: Apps = call_shell(&session.client, "GetRunningApplications")
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    assert_eq!(apps.len(), 1, "{apps:?}");
    assert!(!apps.contains_key("org.gnome.Nautilus.desktop"));
    assert_eq!(
        Vec::<String>::try_from(apps["org.gnome.TextEditor.desktop"]["active-on-seats"].clone())
            .unwrap(),
        vec!["seat0"],
        "the focused dialog activates its standalone app"
    );

    let windows: WindowList = call_shell(&session.client, "GetWindows")
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    let mut ids: Vec<u64> = windows.keys().copied().collect();
    ids.sort_unstable();
    assert_eq!(ids, [1, 2, 3], "transient windows remain selectable");
}

#[test]
fn an_unadmitted_caller_is_denied_through_org_gnome_shell() {
    if let Ok(address) = std::env::var(IMPOSTOR_ADDRESS) {
        return impostor(&address, &std::env::var(IMPOSTOR_VICTIM).unwrap());
    }
    let session = session(vec![window(
        1,
        "org.gnome.TextEditor",
        Some("org.gnome.TextEditor"),
        true,
    )]);
    // The admitted connection's name, which the impostor tries to borrow.
    let victim = session.client.unique_name().unwrap().to_string();
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "an_unadmitted_caller_is_denied_through_org_gnome_shell",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(IMPOSTOR_ADDRESS, &session.address)
        .env(IMPOSTOR_VICTIM, &victim)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stdout}");
    // libtest may print its own "test … " prefix on the first line.
    let answers: Vec<&str> = stdout
        .lines()
        .filter_map(|line| line.split_once("impostor: ").map(|(_, answer)| answer))
        .collect();
    assert_eq!(
        answers,
        [
            format!("GetRunningApplications {ACCESS_DENIED}"),
            format!("GetWindows {ACCESS_DENIED}"),
            format!("{GET_RUNNING_APPLICATIONS_FOR} {ACCESS_DENIED}"),
            format!("{GET_WINDOWS_FOR} {ACCESS_DENIED}"),
        ],
        "{stdout}"
    );
    // The admitted caller still reads the list afterwards.
    assert!(call_shell(&session.client, "GetRunningApplications").is_ok());
}

/// A separate process that owns the portal backend's bus name but is not
/// the installed binary: it asks through `org.gnome.Shell`, then calls the
/// forwarded interface directly naming the admitted caller.
fn impostor(address: &str, victim: &str) {
    let conn = connect(address);
    zbus::block_on(conn.request_name("org.freedesktop.impl.portal.desktop.gnome")).unwrap();
    for method in ["GetRunningApplications", "GetWindows"] {
        let answer = error_name(call_shell(&conn, method));
        println!("impostor: {method} {answer}");
    }
    for method in [GET_RUNNING_APPLICATIONS_FOR, GET_WINDOWS_FOR] {
        let answer = error_name(zbus::block_on(conn.call_method(
            Some(tuna_shell_control::introspect::NAME),
            PATH,
            Some(FORWARDED_INTERFACE),
            method,
            &(victim,),
        )));
        println!("impostor: {method} {answer}");
    }
}

#[test]
fn a_locked_session_denies_the_list_through_org_gnome_shell() {
    let session = session(vec![window(
        1,
        "org.gnome.TextEditor",
        Some("org.gnome.TextEditor"),
        true,
    )]);
    session
        .authority
        .publish(true, session.shell_names.iter().map(String::as_str));
    for method in ["GetRunningApplications", "GetWindows"] {
        assert_eq!(
            error_name(call_shell(&session.client, method)),
            ACCESS_DENIED,
            "{method}"
        );
    }
    session
        .authority
        .publish(false, session.shell_names.iter().map(String::as_str));
    assert!(call_shell(&session.client, "GetRunningApplications").is_ok());
}

/// PID reuse, as the bus sees it: another connection with the very PID the
/// shell runs as (this process) but a unique name the shell never declared
/// is no shell, through the relay or directly. Before the shell was
/// recognised by name, a PID match admitted it.
#[test]
fn a_caller_with_the_shell_pid_but_an_undeclared_name_is_denied() {
    let session = session(vec![window(
        1,
        "org.gnome.TextEditor",
        Some("org.gnome.TextEditor"),
        true,
    )]);
    let same_pid = connect(&session.address);
    for method in ["GetRunningApplications", "GetWindows"] {
        assert_eq!(
            error_name(call_shell(&same_pid, method)),
            ACCESS_DENIED,
            "relayed {method}"
        );
        assert_eq!(
            error_name(zbus::block_on(same_pid.call_method(
                Some(tuna_shell_control::introspect::NAME),
                PATH,
                Some(INTERFACE),
                method,
                &(),
            ))),
            ACCESS_DENIED,
            "direct {method}"
        );
    }
    // The declared names are still the shell.
    assert!(call_shell(&session.client, "GetRunningApplications").is_ok());
}

#[test]
fn compositor_change_signals_reach_subscribers_on_org_gnome_shell() {
    let session = session(vec![window(1, "org.gnome.TextEditor", None, true)]);
    let owner = zbus::block_on(async {
        zbus::fdo::DBusProxy::new(&session.client)
            .await?
            .get_name_owner(SHELL.try_into().unwrap())
            .await
    })
    .unwrap();
    // The portal's proxy matches on the org.gnome.Shell owner.
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(owner.as_str())
        .path(PATH)
        .interface(INTERFACE)
        .build()
        .unwrap();
    let mut signals = zbus::block_on(zbus::MessageStream::for_match_rule(
        rule,
        &session.client,
        std::num::NonZeroUsize::new(16),
    ))
    .unwrap();
    let (seen, received) = mpsc::channel();
    std::thread::spawn(move || {
        use futures_lite::StreamExt as _;
        zbus::block_on(async move {
            while let Some(message) = signals.next().await {
                let Ok(message) = message else { continue };
                let member = message.header().member().map(|m| m.to_string());
                let sender = message.header().sender().map(|s| s.to_string());
                if seen.send((member, sender)).is_err() {
                    break;
                }
            }
        })
    });
    session.handle.publish(vec![
        window(1, "org.gnome.TextEditor", None, true),
        window(
            2,
            "org.gnome.Calculator",
            Some("org.gnome.Calculator"),
            false,
        ),
    ]);
    let mut members = Vec::new();
    while members.len() < 2 {
        let (member, sender) = received
            .recv_timeout(Duration::from_secs(5))
            .unwrap_or_else(|_| panic!("relayed signals, got {members:?}"));
        assert_eq!(sender.as_deref(), Some(owner.as_str()));
        members.extend(member);
    }
    members.sort();
    assert_eq!(members, ["RunningApplicationsChanged", "WindowsChanged"]);
}

/// #1687: the caller identity behind Compass's window contract. Only the
/// supervised shell may ask who a caller is, and never while locked.
#[test]
fn only_the_shell_asks_a_callers_app_id_and_never_while_locked() {
    let session = session(Vec::new());
    let other = connect(&session.address);
    let ask = |asker: &zbus::Connection| {
        zbus::block_on(asker.call_method(
            Some(tuna_shell_control::introspect::NAME),
            PATH,
            Some(FORWARDED_INTERFACE),
            CALLER_APP_ID_FOR,
            &(other.unique_name().unwrap().as_str(),),
        ))
    };
    // A declared shell name gets an answer: this test process has no
    // Flatpak metadata, and an app scope only when run from one.
    let id: String = ask(&session.client).unwrap().body().deserialize().unwrap();
    assert!(!id.contains('/'), "{id}");
    assert_eq!(error_name(ask(&other)), ACCESS_DENIED, "not the shell");
    session
        .authority
        .publish(true, session.shell_names.iter().map(String::as_str));
    assert_eq!(error_name(ask(&session.client)), ACCESS_DENIED, "locked");
}
