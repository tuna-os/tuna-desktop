//! The accessibility half of ADR 0020's condition 2 (#3088): a client behind
//! `xdg-dbus-proxy` with Flatpak's accessibility rules cannot find or press
//! the confirming button of the real `Confirm` dialog. XTEST input, the other
//! half, is not tested here.

use std::path::Path;
use std::process::{Child, Command};

use super::*;

/// The window of the real dialog without the layer shell, which needs a
/// Wayland compositor: the same card, window and input handling.
struct Plain;

impl Surface for Plain {
    fn prepare(&self, content: &DialogContent, on_answer: OnAnswer) -> Option<Box<dyn Dialog>> {
        let window = gtk::Window::new();
        window.set_title(Some(content.title));
        let card = card(content, CANCEL);
        let dialog = LayerDialog::new(window, &card);
        connect(&dialog.window, &card, on_answer, Clock::default());
        Some(Box::new(dialog))
    }

    fn prepare_notice(&self, _: &DialogContent, _: OnAnswer) -> Option<Box<dyn Dialog>> {
        None
    }

    fn copy(&self, _: &str) {}
}

// The `--call` rules on the registry that Flatpak gives a sandboxed app on the
// accessibility bus: flatpak, common/flatpak-run-dbus.c,
// `flatpak_run_add_a11y_dbus_args`. Its other rules are left out, as none
// reaches the dialog: two `--broadcast` rules for the registry's
// `EventListenerRegistered` and `EventListenerDeregistered` signals, and a
// `--call` rule for `Socket.Embedded` on the app's own `Sandboxed` names.
const SOCKET: &str = "org.a11y.atspi.Socket";
const REGISTRY: &str = "org.a11y.atspi.Registry";
const CONTROLLER: &str = "org.a11y.atspi.DeviceEventController";
const ROOT: &str = "/org/a11y/atspi/accessible/root";
const REGISTRY_PATH: &str = "/org/a11y/atspi/registry";
const CONTROLLER_PATH: &str = "/org/a11y/atspi/registry/deviceeventcontroller";
const RULES: [(&str, &str, &str); 7] = [
    (SOCKET, "Embed", ROOT),
    (SOCKET, "Unembed", ROOT),
    (REGISTRY, "GetRegisteredEvents", REGISTRY_PATH),
    (CONTROLLER, "GetKeystrokeListeners", CONTROLLER_PATH),
    (CONTROLLER, "GetDeviceEventListeners", CONTROLLER_PATH),
    (CONTROLLER, "NotifyListenersSync", CONTROLLER_PATH),
    (CONTROLLER, "NotifyListenersAsync", CONTROLLER_PATH),
];

const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const ACTION: &str = "org.a11y.atspi.Action";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
/// `ATSPI_ROLE_PUSH_BUTTON`.
const ROLE_BUTTON: u32 = 43;

/// `xdg-dbus-proxy`, killed when dropped.
struct Proxy(Child);

impl Drop for Proxy {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn connection(address: &str) -> Result<gio::DBusConnection, glib::Error> {
    gio::DBusConnection::for_address_sync(
        address,
        gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
        None,
        gio::Cancellable::NONE,
    )
}

/// A connection to `bus` through a new proxy with [`RULES`], its socket in `dir`.
fn sandboxed(bus: &str, dir: &Path) -> (Proxy, gio::DBusConnection) {
    let socket = dir.join("a11y-proxy");
    let proxy = Command::new("xdg-dbus-proxy")
        .arg(bus)
        .arg(&socket)
        .args(["--filter", "--sloppy-names"])
        .args(RULES.map(|(interface, member, path)| {
            format!("--call={REGISTRY}={interface}.{member}@{path}")
        }))
        .spawn()
        .expect("xdg-dbus-proxy is required");
    let proxy = Proxy(proxy);
    let address = format!("unix:path={}", socket.display());
    let client = RefCell::new(None);
    wait_until("the proxy listens", || {
        *client.borrow_mut() = connection(&address).ok();
        client.borrow().is_some()
    });
    (proxy, client.into_inner().unwrap())
}

/// An accessible object: its application's bus name and its path.
type Object = (String, String);

fn call(
    client: &gio::DBusConnection,
    (name, path): &Object,
    interface: &str,
    method: &str,
    params: Option<&glib::Variant>,
) -> Result<glib::Variant, glib::Error> {
    client.call_sync(
        Some(name),
        path,
        interface,
        method,
        params,
        None,
        gio::DBusCallFlags::NONE,
        5000,
        gio::Cancellable::NONE,
    )
}

fn children(client: &gio::DBusConnection, object: &Object) -> Result<Vec<Object>, glib::Error> {
    let reply = call(client, object, ACCESSIBLE, "GetChildren", None)?;
    Ok(reply
        .child_value(0)
        .iter()
        .map(|child| {
            let path = child.child_value(1);
            (
                child.child_value(0).str().unwrap().to_owned(),
                path.str().unwrap().to_owned(),
            )
        })
        .collect())
}

fn property(
    client: &gio::DBusConnection,
    object: &Object,
    interface: &str,
    name: &str,
) -> Result<glib::Variant, glib::Error> {
    let params = (interface, name).to_variant();
    let reply = call(client, object, PROPERTIES, "Get", Some(&params))?;
    Ok(reply.child_value(0).as_variant().unwrap())
}

/// The button named `name`, at or below `object`. The role matters: the
/// window has the confirming button's name, and actions of its own.
fn button(client: &gio::DBusConnection, object: &Object, name: &str) -> Option<Object> {
    let named =
        property(client, object, ACCESSIBLE, "Name").is_ok_and(|value| value.str() == Some(name));
    let is_button = || {
        call(client, object, ACCESSIBLE, "GetRole", None)
            .is_ok_and(|role| role.child_value(0).get::<u32>() == Some(ROLE_BUTTON))
    };
    if named && is_button() {
        return Some(object.clone());
    }
    children(client, object)
        .ok()?
        .iter()
        .find_map(|child| button(client, child, name))
}

fn desktop() -> Object {
    (REGISTRY.to_owned(), ROOT.to_owned())
}

/// The proxy refused `result`: not a timeout, a missing object or a success.
fn refused<T: std::fmt::Debug>(what: &str, result: Result<T, glib::Error>) {
    let error = match result {
        Ok(value) => panic!("a sandboxed client got through: {what}: {value:?}"),
        Err(error) => error,
    };
    let name = gio::DBusError::remote_error(&error);
    assert!(
        matches!(
            name.as_deref(),
            Some("org.freedesktop.DBus.Error.AccessDenied")
                | Some("org.freedesktop.DBus.Error.ServiceUnknown")
                // How the proxy hides a name; the control's later calls show
                // that the dialog still owns it.
                | Some("org.freedesktop.DBus.Error.NameHasNoOwner")
        ),
        "{what}: not refused by the proxy: {error}"
    );
}

/// Runs `client` on its own thread, while this one serves the dialog's tree.
fn off_the_main_loop<T: Send + 'static>(client: impl FnOnce() -> T + Send + 'static) -> T {
    let thread = std::thread::spawn(client);
    wait_until("the client is done", || thread.is_finished());
    thread
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

// gtk::init() takes the default main context for good, so ci.yml runs this
// alone, under xvfb and a private session bus, with
// `TUNA_REQUIRE_SHARE_A11Y=1`; anywhere else it skips.
#[test]
fn share_prompter_dialog_is_out_of_reach_of_a_sandboxed_client() {
    if std::env::var("TUNA_REQUIRE_SHARE_A11Y").as_deref() != Ok("1") {
        eprintln!("skipping: needs TUNA_REQUIRE_SHARE_A11Y=1");
        return;
    }
    gtk::init().expect("actual GTK display required");
    let session = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).unwrap();
    let address = session
        .call_sync(
            Some("org.a11y.Bus"),
            "/org/a11y/bus",
            "org.a11y.Bus",
            "GetAddress",
            None,
            None,
            gio::DBusCallFlags::NONE,
            10_000,
            gio::Cancellable::NONE,
        )
        .expect("the accessibility bus (at-spi2-core) is required");
    let address = address.child_value(0).str().unwrap().to_owned();

    let prompter = Prompter::new(Box::new(Plain));
    prompter.sync_lock(Some(false));
    prompter.set_active(true);
    let replies = confirm(&prompter);
    assert!(replies.borrow().is_empty(), "the dialog is open");
    let content = Request::parse(&values(&request()).unwrap())
        .unwrap()
        .content();

    // The positive control: connected to the bus itself, both buttons are found.
    let direct = connection(&address).expect("the accessibility bus");
    let found = RefCell::new(None);
    wait_until("the dialog's buttons are on the accessibility bus", || {
        let client = direct.clone();
        let confirm = content.confirm;
        *found.borrow_mut() = off_the_main_loop(move || {
            let apps = children(&client, &desktop()).ok()?;
            apps.iter().find_map(|app| {
                Some((
                    app.clone(),
                    button(&client, app, confirm)?,
                    button(&client, app, CANCEL)?,
                ))
            })
        });
        found.borrow().is_some()
    });
    let (app, confirming, cancel) = found.into_inner().unwrap();

    let dir = tempfile::tempdir().unwrap();
    let (_proxy, client) = sandboxed(&address, dir.path());
    let button = confirming.clone();
    off_the_main_loop(move || {
        // The proxy is up and applies the rules: an allowed call passes.
        let registry = (REGISTRY.to_owned(), REGISTRY_PATH.to_owned());
        call(&client, &registry, REGISTRY, "GetRegisteredEvents", None)
            .expect("a call Flatpak allows");

        refused("listing the applications", children(&client, &desktop()));
        // With the bus name and paths that the control found.
        for object in [&app, &button] {
            refused("the children", children(&client, object));
            for name in ["Name", "Parent"] {
                refused(name, property(&client, object, ACCESSIBLE, name));
            }
            for method in ["GetRole", "GetInterfaces"] {
                refused(method, call(&client, object, ACCESSIBLE, method, None));
            }
        }
        refused(
            "the number of actions",
            property(&client, &button, ACTION, "NActions"),
        );
        refused(
            "the actions",
            call(&client, &button, ACTION, "GetActions", None),
        );
        for index in 0..4i32 {
            let params = (index,).to_variant();
            refused(
                "an action",
                call(&client, &button, ACTION, "DoAction", Some(&params)),
            );
        }
    });
    settle();
    assert!(replies.borrow().is_empty(), "the dialog is unanswered");

    // The same actions work from the bus itself, so the refusals above are the
    // proxy's: the confirming button ignores them, and Cancel's answers no.
    let client = direct.clone();
    off_the_main_loop(move || press(&client, &confirming));
    settle();
    assert!(
        replies.borrow().is_empty(),
        "no action confirms: {:?}",
        replies.borrow()
    );
    off_the_main_loop(move || press(&direct, &cancel));
    wait_until("Cancel answers", || !replies.borrow().is_empty());
    assert_eq!(*replies.borrow(), [Reply::Answer(false)]);
    println!("SHARE-A11Y ran");
}

/// Invokes the first action of `button`.
fn press(client: &gio::DBusConnection, button: &Object) {
    let done = call(
        client,
        button,
        ACTION,
        "DoAction",
        Some(&(0i32,).to_variant()),
    )
    .expect("an action of a button");
    assert_eq!(done.child_value(0).get::<bool>(), Some(true));
}

/// Lets anything an action queued happen.
fn settle() {
    let until = Instant::now() + Duration::from_millis(500);
    wait_until("the main loop settles", || Instant::now() >= until);
}
