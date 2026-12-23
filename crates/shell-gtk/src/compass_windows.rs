//! Compass's window contract, `org.tunaos.compass.Shell.Windows` version 4,
//! at `/org/tunaos/compass/Shell/Windows` on `org.gnome.Shell` (#1687,
//! `docs/design/compass-integration.md`, slice T2).
//!
//! Compass's GNOME helper extension serves this contract inside GNOME Shell
//! (`compass@tunaos.org/extension.js`); Tuna's shell owns `org.gnome.Shell`,
//! so it serves the same object, and Compass needs no Tuna backend.
//!
//! Gating, for every method (the `Version` property is public, as Compass
//! probes it to decide whether to call at all):
//!
//! - nothing while locked;
//! - the caller's application id comes from the compositor
//!   (`org.tuna.Introspect.CallerAppIdFor`, Flatpak metadata or systemd
//!   `app-*.scope` behind a pidfd, the clipboard API's caller identity,
//!   #1651), never from anything the caller says;
//! - the id must hold the `list-windows` grant: listed in
//!   `org.tuna.shell.launcher list-windows-allowed-clients`. One in
//!   `list-windows-denied-clients` is refused without asking; any other id
//!   is refused and the user is asked once (Allow or Deny, saved to those
//!   keys), the same as `read-clipboard-history`.
//!
//! The window list is the shell's own mirror of the compositor's, the one
//! the dock and Alt+Tab draw from. `ActivateWindow` takes the dock's path
//! (the compositor-minted activation token), `ActivateWorkspace` the
//! workspace keys', and `CloseWindow` the dock's Quit, which sends
//! `xdg_toplevel.close`. The optional `pid`, `fullscreen` and geometry keys
//! are left out: titles, app ids, workspaces and focus are enough to switch.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;

use tuna_shell_control::introspect::{CALLER_APP_ID_FOR, FORWARDED_INTERFACE};

pub const PATH: &str = "/org/tunaos/compass/Shell/Windows";
pub const INTERFACE: &str = "org.tunaos.compass.Shell.Windows";
/// The contract version served: Compass's `CONTRACT_VERSION`.
pub const VERSION: u32 = 4;
/// The GSettings schema holding the grant.
pub const SCHEMA: &str = "org.tuna.shell.launcher";
pub const ALLOWED_KEY: &str = "list-windows-allowed-clients";
pub const DENIED_KEY: &str = "list-windows-denied-clients";

const ACCESS_DENIED: &str = "org.freedesktop.DBus.Error.AccessDenied";

/// The interface, as Compass's `compass-shell/dbus` XML declares it (the
/// wire-shape test compares the two).
const XML: &str = r#"<node>
  <interface name="org.tunaos.compass.Shell.Windows">
    <property name="Version" type="u" access="read"/>
    <method name="ListWindows">
      <arg type="aa{sv}" name="windows" direction="out"/>
    </method>
    <method name="ActivateWindow">
      <arg type="u" name="id" direction="in"/>
    </method>
    <method name="CloseWindow">
      <arg type="u" name="id" direction="in"/>
    </method>
    <signal name="WindowsChanged"/>
    <method name="ListWorkspaces">
      <arg type="aa{sv}" name="workspaces" direction="out"/>
    </method>
    <method name="ActivateWorkspace">
      <arg type="i" name="index" direction="in"/>
    </method>
  </interface>
</node>"#;

/// One window as the contract lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    pub id: u32,
    pub title: String,
    pub app_id: String,
    pub focused: bool,
    /// Index into the workspace list; `None` for a window on all of them.
    pub workspace: Option<usize>,
}

/// One workspace, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    pub name: Option<String>,
    pub active: bool,
}

/// What the relay acts on: the shell's control session and settings.
pub trait Backend {
    /// Locked, or no compositor session: refuse everything.
    fn locked(&self) -> bool;
    /// Windows, most recently used first, and the workspaces in order.
    fn snapshot(&self) -> (Vec<Window>, Vec<Workspace>);
    fn activate_window(&self, id: u32);
    fn close_window(&self, id: u32);
    fn activate_workspace(&self, index: usize);
    /// `(allowed, denied)` app ids of the `list-windows` grant.
    fn grants(&self) -> (Vec<String>, Vec<String>);
    /// Ask the user whether `app_id` may list windows.
    fn ask(&self, app_id: &str);
    /// Take an open prompt down unanswered (the session locked).
    fn dismiss_prompt(&self);
}

/// The `list-windows` decision for a verified app id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grant {
    Allowed,
    Denied,
    /// Not decided yet: refuse this call and ask.
    Ask,
}

/// Decide `app_id`'s grant. An unidentified caller (empty id) is denied and
/// never asked about: there is nothing to save a verdict for. An id in both
/// lists is allowed, as `ClipboardGrants::set_clients` resolves it.
pub fn decide(app_id: &str, allowed: &[String], denied: &[String]) -> Grant {
    if app_id.is_empty() {
        Grant::Denied
    } else if allowed.iter().any(|id| id == app_id) {
        Grant::Allowed
    } else if denied.iter().any(|id| id == app_id) {
        Grant::Denied
    } else {
        Grant::Ask
    }
}

/// Record a verdict for `app_id` in the two lists, without duplicates
/// (the clipboard prompt's `update_client_lists`).
pub fn update_client_lists(
    allowed: &[String],
    denied: &[String],
    app_id: &str,
    allow: bool,
) -> (Vec<String>, Vec<String>) {
    let keep = |list: &[String]| -> Vec<String> {
        list.iter().filter(|id| *id != app_id).cloned().collect()
    };
    let (mut allowed, mut denied) = (keep(allowed), keep(denied));
    if allow {
        allowed.push(app_id.to_owned());
    } else {
        denied.push(app_id.to_owned());
    }
    (allowed, denied)
}

/// The shell model's view as the contract's lists. Windows come most
/// recently used first (Mutter's tab list order), then any the history has
/// not seen; ids that do not fit the contract's `u` are left out. A
/// workspace's index is its position among the model's sorted ids, the one
/// the workspace keys use. `setting` (GNOME's `workspace-names`) names a
/// workspace the compositor sent no name for.
pub fn from_model(
    model: &tuna_shell_host::model::ShellModel,
    names: &[tuna_shell_control::WorkspaceInfo],
    setting: &[String],
) -> (Vec<Window>, Vec<Workspace>) {
    let ids = model.workspaces();
    let entries = model.windows();
    let mut order: Vec<&tuna_shell_host::model::WindowEntry> = model
        .mru_order()
        .iter()
        .filter_map(|id| entries.iter().find(|w| w.id == *id))
        .collect();
    for entry in entries {
        if !order.iter().any(|w| w.id == entry.id) {
            order.push(entry);
        }
    }
    let windows = order
        .into_iter()
        .filter_map(|w| {
            Some(Window {
                id: u32::try_from(w.id).ok()?,
                title: w.title.clone(),
                app_id: w.app_id.clone().unwrap_or_default(),
                focused: w.active,
                workspace: (!w.on_all_workspaces)
                    .then(|| ids.iter().position(|id| *id == w.workspace))
                    .flatten(),
            })
        })
        .collect();
    let workspaces = ids
        .iter()
        .enumerate()
        .map(|(position, id)| Workspace {
            name: names
                .iter()
                .find(|info| info.id == u64::from(*id))
                .and_then(|info| info.name.clone())
                .filter(|name| !name.is_empty())
                .or_else(|| crate::workspace_names::name_at(setting, position).map(str::to_owned)),
            active: *id == model.active_workspace(),
        })
        .collect();
    (windows, workspaces)
}

fn dict(entries: Vec<(&str, glib::Variant)>) -> glib::Variant {
    let dict = glib::VariantDict::new(None);
    for (key, value) in entries {
        dict.insert_value(key, &value);
    }
    dict.end()
}

/// `ListWindows`'s `aa{sv}`.
pub fn windows_variant(windows: &[Window]) -> glib::Variant {
    let entries = windows.iter().map(|w| {
        let workspace = w
            .workspace
            .and_then(|index| i32::try_from(index).ok())
            .unwrap_or(-1);
        dict(vec![
            ("id", w.id.to_variant()),
            ("title", w.title.to_variant()),
            ("wm_class", w.app_id.to_variant()),
            ("focused", w.focused.to_variant()),
            ("workspace", workspace.to_variant()),
        ])
    });
    glib::Variant::array_from_iter_with_type(glib::VariantTy::VARDICT, entries)
}

/// `ListWorkspaces`'s `aa{sv}`.
pub fn workspaces_variant(workspaces: &[Workspace]) -> glib::Variant {
    let entries = workspaces.iter().enumerate().map(|(index, w)| {
        let index = i32::try_from(index).unwrap_or(i32::MAX);
        dict(vec![
            ("index", index.to_variant()),
            ("name", w.name.clone().unwrap_or_default().to_variant()),
            ("active", w.active.to_variant()),
        ])
    });
    glib::Variant::array_from_iter_with_type(glib::VariantTy::VARDICT, entries)
}

/// A granted call, run on the shell's main loop.
enum Call {
    ListWindows,
    ActivateWindow(u32),
    CloseWindow(u32),
    ListWorkspaces,
    ActivateWorkspace(i32),
}

impl Call {
    fn parse(method: &str, params: &glib::Variant) -> Option<Self> {
        Some(match method {
            "ListWindows" => Self::ListWindows,
            "ListWorkspaces" => Self::ListWorkspaces,
            "ActivateWindow" => Self::ActivateWindow(params.get::<(u32,)>()?.0),
            "CloseWindow" => Self::CloseWindow(params.get::<(u32,)>()?.0),
            "ActivateWorkspace" => Self::ActivateWorkspace(params.get::<(i32,)>()?.0),
            _ => return None,
        })
    }

    /// Run the call; its reply body.
    fn run(self, backend: &dyn Backend) -> Option<glib::Variant> {
        match self {
            Self::ListWindows => Some(glib::Variant::tuple_from_iter([windows_variant(
                &backend.snapshot().0,
            )])),
            Self::ListWorkspaces => Some(glib::Variant::tuple_from_iter([workspaces_variant(
                &backend.snapshot().1,
            )])),
            Self::ActivateWindow(id) => {
                backend.activate_window(id);
                None
            }
            Self::CloseWindow(id) => {
                backend.close_window(id);
                None
            }
            // An index with no workspace does nothing (the contract).
            Self::ActivateWorkspace(index) => {
                if let Ok(index) = usize::try_from(index) {
                    if index < backend.snapshot().1.len() {
                        backend.activate_workspace(index);
                    }
                }
                None
            }
        }
    }
}

/// The registered object; dropping it unregisters it.
pub struct Relay {
    connection: gio::DBusConnection,
    registration: Option<gio::RegistrationId>,
    /// The last lists `WindowsChanged` announced.
    last: RefCell<Option<(Vec<Window>, Vec<Workspace>)>>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        if let Some(id) = self.registration.take() {
            let _ = self.connection.unregister_object(id);
        }
    }
}

impl Relay {
    /// Emit `WindowsChanged` when the lists differ from the last ones
    /// announced. Called once per batch of compositor updates, which
    /// coalesces bursts; nothing is announced while locked, and the lock
    /// takes an open prompt down.
    pub fn sync(&self, backend: &dyn Backend) {
        if backend.locked() {
            backend.dismiss_prompt();
            return;
        }
        let now = backend.snapshot();
        if self.last.borrow().as_ref() == Some(&now) {
            return;
        }
        let first = self.last.borrow().is_none();
        *self.last.borrow_mut() = Some(now);
        if !first {
            let _ = self
                .connection
                .emit_signal(None, PATH, INTERFACE, "WindowsChanged", None);
        }
    }
}

/// Export the contract on `connection`, the one owning `org.gnome.Shell`.
pub fn register(
    connection: &gio::DBusConnection,
    backend: Rc<dyn Backend>,
) -> Result<Relay, glib::Error> {
    let node = gio::DBusNodeInfo::for_xml(XML)?;
    let info = node
        .lookup_interface(INTERFACE)
        .expect("the XML names the windows interface");
    let registration = connection
        .register_object(PATH, &info)
        .method_call(
            move |connection, sender, _, _, method, params, invocation| {
                let Some(call) = Call::parse(method, &params) else {
                    invocation.return_dbus_error("org.freedesktop.DBus.Error.InvalidArgs", method);
                    return;
                };
                let Some(sender) = sender.map(str::to_owned) else {
                    invocation.return_dbus_error(ACCESS_DENIED, "no sender");
                    return;
                };
                authorize(&connection, &sender, backend.clone(), call, invocation);
            },
        )
        .property(|_, _, _, _, property| match property {
            "Version" => VERSION.to_variant(),
            _ => ().to_variant(),
        })
        .build()?;
    Ok(Relay {
        connection: connection.clone(),
        registration: Some(registration),
        last: RefCell::new(None),
    })
}

/// Identify `sender` through the compositor, check its grant, then run
/// `call` (or refuse it, asking the user about an undecided app).
fn authorize(
    connection: &gio::DBusConnection,
    sender: &str,
    backend: Rc<dyn Backend>,
    call: Call,
    invocation: gio::DBusMethodInvocation,
) {
    if backend.locked() {
        invocation.return_dbus_error(ACCESS_DENIED, "session locked");
        return;
    }
    connection.call(
        Some(tuna_shell_control::introspect::NAME),
        tuna_shell_control::introspect::PATH,
        FORWARDED_INTERFACE,
        CALLER_APP_ID_FOR,
        Some(&(sender,).to_variant()),
        glib::VariantTy::new("(s)").ok(),
        gio::DBusCallFlags::NO_AUTO_START,
        2000,
        gio::Cancellable::NONE,
        move |reply| {
            let app_id = reply
                .ok()
                .and_then(|reply| reply.get::<(String,)>())
                .map(|(id,)| id)
                .unwrap_or_default();
            // The lock may have come down while the compositor answered.
            if backend.locked() {
                invocation.return_dbus_error(ACCESS_DENIED, "session locked");
                return;
            }
            let (allowed, denied) = backend.grants();
            match decide(&app_id, &allowed, &denied) {
                Grant::Allowed => {
                    invocation.return_value(call.run(backend.as_ref()).as_ref());
                }
                Grant::Denied => {
                    invocation.return_dbus_error(ACCESS_DENIED, "list-windows grant required");
                }
                Grant::Ask => {
                    backend.ask(&app_id);
                    invocation.return_dbus_error(ACCESS_DENIED, "list-windows grant required");
                }
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// Compass's checked-in contract (compass-shell/dbus), copied verbatim.
    const COMPASS_XML: &str =
        include_str!("../tests/fixtures/org.tunaos.compass.Shell.Windows.xml");

    /// The interface block of an object's introspection, as GDBus
    /// generates it from the registered interface info (one canonical form).
    fn introspected(h: &Harness, path: &str) -> String {
        let reply = h
            .call_at(
                path,
                "org.freedesktop.DBus.Introspectable",
                "Introspect",
                None,
            )
            .unwrap();
        let xml = reply.child_value(0).get::<String>().unwrap();
        let start = xml
            .find(&format!("<interface name=\"{INTERFACE}\">"))
            .expect("the interface is exported");
        let end = start + xml[start..].find("</interface>").unwrap();
        xml[start..end].to_owned()
    }

    /// The contract served is Compass's checked-in one: GDBus introspects
    /// our object and one registered from Compass's XML identically.
    #[test]
    fn wire_shape_matches_compasss_contract() {
        let Some(h) = harness() else {
            eprintln!("skipped: no dbus-daemon");
            return;
        };
        let node = gio::DBusNodeInfo::for_xml(COMPASS_XML).unwrap();
        let fixture = {
            let _guard = h.context.acquire().unwrap();
            h.context
                .with_thread_default(|| {
                    h._relay
                        .connection
                        .register_object("/fixture", &node.lookup_interface(INTERFACE).unwrap())
                        .method_call(|_, _, _, _, _, _, _| {})
                        .build()
                        .unwrap()
                })
                .unwrap()
        };
        let ours = introspected(&h, PATH);
        assert_eq!(ours, introspected(&h, "/fixture"));
        for member in [
            "ListWindows",
            "ActivateWindow",
            "CloseWindow",
            "WindowsChanged",
            "ListWorkspaces",
            "ActivateWorkspace",
            "Version",
        ] {
            assert!(ours.contains(&format!("name=\"{member}\"")), "{member}");
        }
        assert!(COMPASS_XML.contains(&format!("Object path     : {PATH}")));
        assert!(COMPASS_XML.contains(&format!("    {VERSION} - ListWorkspaces()")));
        let _ = h._relay.connection.unregister_object(fixture);
    }

    fn window(id: u32, workspace: Option<usize>) -> Window {
        Window {
            id,
            title: format!("w{id}"),
            app_id: "org.gnome.TextEditor".into(),
            focused: id == 1,
            workspace,
        }
    }

    #[test]
    fn entries_carry_the_required_keys_and_no_geometry() {
        let list = windows_variant(&[window(1, Some(0)), window(2, None)]);
        assert_eq!(list.type_().as_str(), "aa{sv}");
        let first = glib::VariantDict::new(Some(&list.child_value(0)));
        assert_eq!(first.lookup::<u32>("id").unwrap(), Some(1));
        assert_eq!(first.lookup::<String>("title").unwrap().unwrap(), "w1");
        assert_eq!(
            first.lookup::<String>("wm_class").unwrap().unwrap(),
            "org.gnome.TextEditor"
        );
        assert_eq!(first.lookup::<bool>("focused").unwrap(), Some(true));
        assert_eq!(first.lookup::<i32>("workspace").unwrap(), Some(0));
        for key in ["x", "y", "width", "height", "fullscreen", "pid"] {
            assert!(!first.contains(key), "{key} is left out");
        }
        let sticky = glib::VariantDict::new(Some(&list.child_value(1)));
        assert_eq!(sticky.lookup::<i32>("workspace").unwrap(), Some(-1));

        let spaces = workspaces_variant(&[
            Workspace {
                name: None,
                active: false,
            },
            Workspace {
                name: Some("Mail".into()),
                active: true,
            },
        ]);
        assert_eq!(spaces.type_().as_str(), "aa{sv}");
        let second = glib::VariantDict::new(Some(&spaces.child_value(1)));
        assert_eq!(second.lookup::<i32>("index").unwrap(), Some(1));
        assert_eq!(second.lookup::<String>("name").unwrap().unwrap(), "Mail");
        assert_eq!(second.lookup::<bool>("active").unwrap(), Some(true));
    }

    #[test]
    fn model_lists_most_recent_first_with_workspace_indices() {
        use tuna_shell_host::model::{ShellModel, WindowEntry};
        let mut model = ShellModel::new();
        model.apply_window_list(
            vec![
                WindowEntry::new(1, "a", false).with_workspace(10),
                WindowEntry::new(2, "b", false)
                    .with_workspace(20)
                    .with_app_id(Some("org.example.B".into())),
                WindowEntry::new(3, "c", false).with_all_workspaces(true),
                WindowEntry::new(u64::from(u32::MAX) + 1, "too big", false),
            ],
            vec![20, 10],
        );
        model.select_window(1);
        model.select_window(2);
        model.set_active_workspace(20);
        let names = [tuna_shell_control::WorkspaceInfo {
            id: 20,
            name: Some("Two".into()),
            active: true,
        }];
        let (windows, workspaces) = from_model(&model, &names, &[]);
        let ids: Vec<u32> = windows.iter().map(|w| w.id).collect();
        assert_eq!(&ids[..2], &[2, 1], "most recently used first");
        assert!(ids.contains(&3));
        assert_eq!(windows.len(), 3, "ids beyond u32 are left out");
        let by_id = |id| windows.iter().find(|w| w.id == id).unwrap();
        assert!(by_id(2).focused);
        assert_eq!(by_id(2).app_id, "org.example.B");
        assert_eq!(by_id(1).workspace, Some(0));
        assert_eq!(by_id(2).workspace, Some(1));
        assert_eq!(by_id(3).workspace, None);
        assert_eq!(
            workspaces,
            [
                Workspace {
                    name: None,
                    active: false
                },
                Workspace {
                    name: Some("Two".into()),
                    active: true
                },
            ]
        );
    }

    #[test]
    fn workspace_names_setting_fills_in_for_the_compositor() {
        let mut model = tuna_shell_host::model::ShellModel::new();
        model.apply_window_list(Vec::new(), vec![0, 1, 2, 3]);
        let info = |id, name: Option<&str>| tuna_shell_control::WorkspaceInfo {
            id,
            name: name.map(str::to_owned),
            active: id == 0,
        };
        let sent = [
            info(0, None),
            info(1, Some("Sent")),
            info(2, Some("")),
            info(3, None),
        ];
        let setting = ["One", "Two", "Three", " "].map(str::to_owned);
        let names = |setting: &[String]| -> Vec<Option<String>> {
            let (_, workspaces) = from_model(&model, &sent, setting);
            workspaces.into_iter().map(|w| w.name).collect()
        };
        let some = |name: &str| Some(name.to_owned());
        assert_eq!(
            names(&setting),
            [some("One"), some("Sent"), some("Three"), None]
        );
        assert_eq!(
            names(&setting[..1]),
            [some("One"), some("Sent"), None, None]
        );
    }

    #[test]
    fn grant_comes_only_from_the_allowed_list() {
        let ids = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let allowed = ids(&["org.tunaos.compass"]);
        let denied = ids(&["org.example.Spy"]);
        assert_eq!(
            decide("org.tunaos.compass", &allowed, &denied),
            Grant::Allowed
        );
        assert_eq!(decide("org.example.Spy", &allowed, &denied), Grant::Denied);
        assert_eq!(decide("org.example.New", &allowed, &denied), Grant::Ask);
        assert_eq!(decide("org.tunaos.compass", &[], &[]), Grant::Ask);
        // Unidentified callers are refused, never asked about.
        assert_eq!(decide("", &allowed, &denied), Grant::Denied);
        let (a, d) = update_client_lists(&allowed, &denied, "org.example.Spy", true);
        assert_eq!(decide("org.example.Spy", &a, &d), Grant::Allowed);
        assert_eq!(d, Vec::<String>::new());
        let (a, d) = update_client_lists(&a, &d, "org.tunaos.compass", false);
        assert_eq!(decide("org.tunaos.compass", &a, &d), Grant::Denied);
        assert_eq!(a, ["org.example.Spy"]);
    }

    /// A backend that records what reached it.
    #[derive(Default)]
    struct Fake {
        locked: Cell<bool>,
        allowed: RefCell<Vec<String>>,
        denied: RefCell<Vec<String>>,
        asked: RefCell<Vec<String>>,
        acted: RefCell<Vec<String>>,
    }

    impl Backend for Fake {
        fn locked(&self) -> bool {
            self.locked.get()
        }
        fn snapshot(&self) -> (Vec<Window>, Vec<Workspace>) {
            (
                vec![window(1, Some(0))],
                vec![Workspace {
                    name: None,
                    active: true,
                }],
            )
        }
        fn activate_window(&self, id: u32) {
            self.acted.borrow_mut().push(format!("activate {id}"));
        }
        fn close_window(&self, id: u32) {
            self.acted.borrow_mut().push(format!("close {id}"));
        }
        fn activate_workspace(&self, index: usize) {
            self.acted.borrow_mut().push(format!("workspace {index}"));
        }
        fn grants(&self) -> (Vec<String>, Vec<String>) {
            (self.allowed.borrow().clone(), self.denied.borrow().clone())
        }
        fn ask(&self, app_id: &str) {
            self.asked.borrow_mut().push(app_id.to_owned());
        }
        fn dismiss_prompt(&self) {}
    }

    /// A private bus with a stand-in compositor that names every caller
    /// `org.tunaos.compass`, and the relay on the shell's connection.
    struct Harness {
        _daemon: std::process::Child,
        context: glib::MainContext,
        client: gio::DBusConnection,
        backend: Rc<Fake>,
        _relay: Relay,
        _compositor: gio::DBusConnection,
        _identity: gio::RegistrationId,
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            let _ = self._daemon.kill();
        }
    }

    fn connect(address: &str) -> gio::DBusConnection {
        gio::DBusConnection::for_address_sync(
            address,
            gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
            None,
            gio::Cancellable::NONE,
        )
        .unwrap()
    }

    fn harness() -> Option<Harness> {
        use std::io::BufRead;
        let mut daemon = std::process::Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .ok()?;
        let mut address = String::new();
        std::io::BufReader::new(daemon.stdout.take()?)
            .read_line(&mut address)
            .ok()?;
        let address = address.trim().to_owned();
        let context = glib::MainContext::new();
        let _guard = context.acquire().unwrap();
        context
            .with_thread_default(|| {
                let compositor = connect(&address);
                let node = gio::DBusNodeInfo::for_xml(
                    r#"<node><interface name="org.tuna.Introspect">
                    <method name="CallerAppIdFor"><arg type="s" direction="in"/>
                    <arg type="s" direction="out"/></method></interface></node>"#,
                )
                .unwrap();
                let identity = compositor
                    .register_object(
                        tuna_shell_control::introspect::PATH,
                        &node.lookup_interface(FORWARDED_INTERFACE).unwrap(),
                    )
                    .method_call(|_, _, _, _, _, _, invocation| {
                        invocation.return_value(Some(&("org.tunaos.compass",).to_variant()));
                    })
                    .build()
                    .unwrap();
                let owned: Rc<Cell<bool>> = Rc::default();
                let done = owned.clone();
                compositor.call(
                    Some("org.freedesktop.DBus"),
                    "/org/freedesktop/DBus",
                    "org.freedesktop.DBus",
                    "RequestName",
                    Some(&(tuna_shell_control::introspect::NAME, 4u32).to_variant()),
                    None,
                    gio::DBusCallFlags::NONE,
                    -1,
                    gio::Cancellable::NONE,
                    move |_| done.set(true),
                );
                while !owned.get() {
                    glib::MainContext::ref_thread_default().iteration(true);
                }
                let shell = connect(&address);
                let backend = Rc::new(Fake::default());
                let relay = register(&shell, backend.clone()).unwrap();
                Some(Harness {
                    _daemon: daemon,
                    context: context.clone(),
                    client: connect(&address),
                    backend,
                    _relay: relay,
                    _compositor: compositor,
                    _identity: identity,
                })
            })
            .ok()
            .flatten()
    }

    impl Harness {
        fn call(
            &self,
            method: &str,
            args: Option<glib::Variant>,
        ) -> Result<glib::Variant, glib::Error> {
            self.call_on(INTERFACE, method, args)
        }

        fn call_on(
            &self,
            interface: &str,
            method: &str,
            args: Option<glib::Variant>,
        ) -> Result<glib::Variant, glib::Error> {
            self.call_at(PATH, interface, method, args)
        }

        fn call_at(
            &self,
            path: &str,
            interface: &str,
            method: &str,
            args: Option<glib::Variant>,
        ) -> Result<glib::Variant, glib::Error> {
            let _guard = self.context.acquire().unwrap();
            self.context
                .with_thread_default(|| {
                    let result: Rc<RefCell<Option<Result<glib::Variant, glib::Error>>>> =
                        Rc::default();
                    let out = result.clone();
                    let shell_name = self.backend_name();
                    self.client.call(
                        Some(&shell_name),
                        path,
                        interface,
                        method,
                        args.as_ref(),
                        None,
                        gio::DBusCallFlags::NONE,
                        5000,
                        gio::Cancellable::NONE,
                        move |reply| *out.borrow_mut() = Some(reply),
                    );
                    while result.borrow().is_none() {
                        self.context.iteration(true);
                    }
                    result.take().unwrap()
                })
                .unwrap()
        }

        /// The relay's connection's unique name (the shell owns no
        /// well-known name on the test bus).
        fn backend_name(&self) -> String {
            self._relay.connection.unique_name().unwrap().to_string()
        }
    }

    fn denied(result: Result<glib::Variant, glib::Error>) -> bool {
        result.is_err_and(|e| gio::DBusError::remote_error(&e).as_deref() == Some(ACCESS_DENIED))
    }

    #[test]
    fn refused_without_a_grant_then_asked_and_allowed_once_granted() {
        let Some(h) = harness() else {
            eprintln!("skipped: no dbus-daemon");
            return;
        };
        // Version is public: Compass probes it before calling anything.
        let version = h
            .call_on(
                "org.freedesktop.DBus.Properties",
                "Get",
                Some((INTERFACE, "Version").to_variant()),
            )
            .unwrap();
        assert_eq!(
            version.child_value(0).as_variant().unwrap().get::<u32>(),
            Some(4)
        );
        assert!(denied(h.call("ListWindows", None)));
        assert_eq!(*h.backend.asked.borrow(), ["org.tunaos.compass"]);
        assert!(denied(h.call("ActivateWindow", Some((1u32,).to_variant()))));
        assert!(h.backend.acted.borrow().is_empty());

        // A remembered Deny refuses without asking again.
        h.backend.asked.borrow_mut().clear();
        *h.backend.denied.borrow_mut() = vec!["org.tunaos.compass".into()];
        assert!(denied(h.call("ListWindows", None)));
        assert!(h.backend.asked.borrow().is_empty());

        // allowed-clients grants it (Ohio's pre-grant).
        *h.backend.allowed.borrow_mut() = vec!["org.tunaos.compass".into()];
        let list = h.call("ListWindows", None).unwrap();
        assert_eq!(list.type_().as_str(), "(aa{sv})");
        assert_eq!(list.child_value(0).n_children(), 1);
        let spaces = h.call("ListWorkspaces", None).unwrap();
        assert_eq!(spaces.child_value(0).n_children(), 1);
        h.call("ActivateWindow", Some((1u32,).to_variant()))
            .unwrap();
        h.call("CloseWindow", Some((1u32,).to_variant())).unwrap();
        h.call("ActivateWorkspace", Some((0i32,).to_variant()))
            .unwrap();
        h.call("ActivateWorkspace", Some((5i32,).to_variant()))
            .unwrap();
        h.call("ActivateWorkspace", Some((-1i32,).to_variant()))
            .unwrap();
        assert_eq!(
            *h.backend.acted.borrow(),
            ["activate 1", "close 1", "workspace 0"]
        );
    }

    #[test]
    fn refused_while_locked_even_with_a_grant() {
        let Some(h) = harness() else {
            eprintln!("skipped: no dbus-daemon");
            return;
        };
        *h.backend.allowed.borrow_mut() = vec!["org.tunaos.compass".into()];
        h.backend.locked.set(true);
        for (method, args) in [
            ("ListWindows", None),
            ("ListWorkspaces", None),
            ("ActivateWindow", Some((1u32,).to_variant())),
            ("CloseWindow", Some((1u32,).to_variant())),
            ("ActivateWorkspace", Some((0i32,).to_variant())),
        ] {
            assert!(denied(h.call(method, args)), "{method}");
        }
        assert!(h.backend.acted.borrow().is_empty());
        assert!(
            h.backend.asked.borrow().is_empty(),
            "no prompt while locked"
        );
        h.backend.locked.set(false);
        assert!(h.call("ListWindows", None).is_ok());
    }
}
