//! `tuna-extensions`: the Extensions window (docs/extensions.md).
//!
//! Lists installed Tuna extensions with what each may do, turns them
//! on and off (`org.tuna.shell.extensions enabled-extensions`), revokes
//! and restores single capabilities (`revoked-capabilities`), and shows
//! why one stopped. A turned-off extension says so on its collapsed row,
//! with an error icon and a Restart button; a starting one spins. Each
//! extension has a Logs page: its own journal lines, which the shell
//! tags with the extension's id (#1924). `tuna-extensions --show ID`
//! opens the window at one extension. Running state comes from
//! the shell over `org.tuna.Shell.Extensions`; without a shell the
//! window still lists what is installed.
//!
//! Each extension with a `[settings]` table in its manifest, and each of
//! Tuna's built-in features that replace GNOME Shell extensions (Dock,
//! Blur, Caffeine…), gets a settings page bound to the keys the shell
//! and the extension watch (`extension_settings.rs`).
//!
//! It also serves `org.gnome.Shell.SearchProvider2`, so the overview finds
//! extensions, built-in features and their settings by name, and opens
//! the window on the page that holds one (`extensions_search.rs`, #1923).
//! `tuna-extensions --extension <id>` opens on a page directly.
//!
//! Where GTK can save state, the search service shows no window itself: it
//! leaves, and starts an ordinary run that does (docs/design/session-restore.md).

mod dev;
mod extension_settings;
mod extensions_search;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::OsString;
use std::os::unix::process::CommandExt;
use std::rc::Rc;

use extension_settings::{Notify, Store};
use extensions_search::Page;
use tuna_extension::discovery::Found;
use tuna_extension::manifest::SettingsSpec;

use gtk4 as gtk;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

const APP_ID: &str = "org.tuna.Extensions";
const SCHEMA: &str = "org.tuna.shell.extensions";
const BUS_NAME: &str = "org.tuna.Shell.Extensions";
const BUS_PATH: &str = "/org/tuna/Shell/Extensions";

thread_local! {
    /// The window's state, once built (for `--show` from a later launch).
    static UI: RefCell<Option<Rc<Ui>>> = const { RefCell::new(None) };
    static RESTORE: Cell<Option<tuna_restorable::Restore>> = const { Cell::new(None) };
    /// Whether this run leaves its windows to a new one.
    static HANDS_OVER: Cell<bool> = const { Cell::new(false) };
    /// The arguments of the run that takes over, once this one has left.
    static NEXT_RUN: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
}

const SEARCH_PATH: &str = "/org/tuna/Extensions/SearchProvider";
const SEARCH_IFACE: &str = "org.gnome.Shell.SearchProvider2";
const SEARCH_XML: &str = r#"<node>
  <interface name="org.gnome.Shell.SearchProvider2">
    <method name="GetInitialResultSet">
      <arg type="as" name="terms" direction="in"/>
      <arg type="as" name="results" direction="out"/>
    </method>
    <method name="GetSubsearchResultSet">
      <arg type="as" name="previous_results" direction="in"/>
      <arg type="as" name="terms" direction="in"/>
      <arg type="as" name="results" direction="out"/>
    </method>
    <method name="GetResultMetas">
      <arg type="as" name="identifiers" direction="in"/>
      <arg type="aa{sv}" name="metas" direction="out"/>
    </method>
    <method name="ActivateResult">
      <arg type="s" name="identifier" direction="in"/>
      <arg type="as" name="terms" direction="in"/>
      <arg type="u" name="timestamp" direction="in"/>
    </method>
    <method name="LaunchSearch">
      <arg type="as" name="terms" direction="in"/>
      <arg type="u" name="timestamp" direction="in"/>
    </method>
  </interface>
</node>"#;
const SEARCH_ICON: &str = APP_ID;

fn main() -> glib::ExitCode {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|command| command == "dev") {
        return dev::run(args);
    }
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    // Started by D-Bus for a search, it leaves soon after the last call.
    app.set_inactivity_timeout(10_000);
    // Where GTK can save state, the open page comes back after a logout.
    // GTK registers for that as it starts, so a search service, which may
    // never show a window, leaves it off and hands its windows over.
    if hands_windows_over(std::env::args_os(), tuna_restorable::available()) {
        HANDS_OVER.set(true);
    } else {
        RESTORE.set(tuna_restorable::enable(&app, |app| {
            build(app);
        }));
    }
    app.connect_startup(serve_search);
    app.connect_activate(|app| launch(app, &[APP_ID.to_owned()]));
    // The running instance gets every launch's arguments: `--show ID` (the
    // shell's notice about a failed extension) or `--extension ID` (a
    // search result; also `builtin:<id>`). Read by hand: with no options
    // registered, GApplication passes unknown ones through.
    app.connect_command_line(|app, line| {
        let args: Vec<String> = line
            .arguments()
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        launch(app, &args);
        glib::ExitCode::SUCCESS
    });
    let status = app.run();
    // The bus name is free by now, so the new run is the primary one.
    let Some(args) = NEXT_RUN.take() else {
        return status;
    };
    let error = std::env::current_exe()
        .map(|exe| std::process::Command::new(exe).args(args).exec())
        .unwrap_or_else(|error| error);
    eprintln!("tuna-extensions: starting again: {error}");
    glib::ExitCode::FAILURE
}

/// Whether a run started with `args` is a search service on a GTK that
/// `saves` state.
fn hands_windows_over(args: impl IntoIterator<Item = OsString>, saves: bool) -> bool {
    saves && args.into_iter().any(|a| a == "--gapplication-service")
}

/// What to start the run that takes over with: the launch's arguments, less
/// the program and the service's own flag.
fn next_run_args(args: &[String]) -> Vec<String> {
    args.iter()
        .skip(1)
        .filter(|a| *a != "--gapplication-service")
        .cloned()
        .collect()
}

/// Show what a launch with `args` asks for, here or in a new run.
fn launch(app: &adw::Application, args: &[String]) {
    if HANDS_OVER.get() {
        NEXT_RUN.set(Some(next_run_args(args)));
        app.quit();
        return;
    }
    let page = option_value(args, "--extension").and_then(|text| Page::parse(&text));
    show(app, page.as_ref());
    if let Some(id) = option_value(args, "--show") {
        show_row(&id);
    }
}

/// `FLAG VALUE` (or `FLAG=VALUE`) among the arguments.
fn option_value(args: &[String], flag: &str) -> Option<String> {
    let mut it = args.iter().skip(1);
    while let Some(a) = it.next() {
        if a == flag {
            return it.next().cloned();
        }
        if let Some(value) = a.strip_prefix(flag).and_then(|rest| rest.strip_prefix('=')) {
            return Some(value.to_owned());
        }
    }
    None
}

/// What the collapsed row shows besides its switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Badge {
    None,
    /// Starting or restarting: a spinner.
    Busy,
    /// Turned off after repeated failures: an error icon and Restart.
    Failed,
}

fn badge(state: &str) -> Badge {
    match state {
        "starting" | "restarting" => Badge::Busy,
        "failed" => Badge::Failed,
        _ => Badge::None,
    }
}

/// `journalctl` reading one extension's lines in this boot: what it
/// printed and why the shell stopped it, both under its id. Not
/// `--user`: journald files lines from a process outside the user's
/// session units (a shell in a container, say) in the system journal,
/// so read every journal this user may open and keep to their own lines
/// (`_UID`).
fn journal_argv(id: &str, uid: u32) -> Vec<String> {
    [
        "journalctl",
        "--boot",
        "--no-pager",
        "--output=short-iso",
        "--lines=500",
    ]
    .into_iter()
    .map(str::to_owned)
    .chain([format!("_UID={uid}"), format!("SYSLOG_IDENTIFIER={id}")])
    .collect()
}

thread_local! {
    /// How to open each page of the window, by [`Page::key`]; rebuilt
    /// with the rows.
    static OPENERS: RefCell<HashMap<String, Rc<dyn Fn()>>> = RefCell::new(HashMap::new());
    static NAV: RefCell<Option<adw::NavigationView>> = const { RefCell::new(None) };
}

fn set_opener(page: Page, open: Rc<dyn Fn()>) {
    OPENERS.with(|o| o.borrow_mut().insert(page.key(), open));
}

/// Present the window, built on first use, on `page` when given.
fn show(app: &adw::Application, page: Option<&Page>) {
    let window = app.active_window().unwrap_or_else(|| build(app));
    if let Some(page) = page {
        open_page(page);
    }
    window.present();
}

/// Go to `page` in the built window.
fn open_page(page: &Page) {
    NAV.with(|nav| {
        if let Some(nav) = nav.borrow().as_ref() {
            nav.pop_to_tag("extensions");
        }
    });
    let open = OPENERS.with(|o| o.borrow().get(&page.key()).cloned());
    match (open, page) {
        (Some(open), _) => open(),
        // No settings page: its row, opened.
        (None, Page::Extension(id)) => show_row(id),
        (None, Page::Builtin(_)) => {}
    }
}

/// The state to save for the navigation page tagged `tag`: empty for the
/// list, a [`Page::key`], or `logs:ID`.
fn saved_page(tag: Option<&str>) -> String {
    match tag {
        None | Some("extensions") => String::new(),
        Some(logs) if logs.starts_with("logs:") => logs.to_owned(),
        Some(id) if extension_settings::builtins().iter().any(|b| b.id == id) => {
            Page::Builtin(id.to_owned()).key()
        }
        Some(id) => Page::Extension(id.to_owned()).key(),
    }
}

/// Reopen what [`saved_page`] named, if it is still there.
fn restore_page(saved: &str) {
    if let Some(id) = saved.strip_prefix("logs:") {
        let name = UI.with(|ui| {
            let ui = ui.borrow();
            let name = ui.as_ref()?.rows.borrow().get(id)?.title();
            Some(name.to_string())
        });
        let nav = NAV.with(|nav| nav.borrow().clone());
        if let (Some(name), Some(nav)) = (name, nav) {
            nav.push(&logs_page(id, &name));
        }
    } else if let Some(page) = Page::parse(saved) {
        open_page(&page);
    }
}

/// Expand extension `id`'s row, and keep it expanded across rebuilds
/// until the window closes.
fn show_row(id: &str) {
    UI.with(|ui| {
        if let Some(ui) = ui.borrow().as_ref() {
            ui.show(id);
        }
    });
}

/// The searchable index, read fresh: installed extensions and built-ins.
fn search_index() -> Vec<extensions_search::Item> {
    let found = tuna_extension::discovery::discover(&tuna_extension::discovery::default_dirs());
    let manifests: Vec<&tuna_extension::Manifest> =
        found.extensions.values().map(|e| &e.manifest).collect();
    let builtins = extension_settings::builtins();
    let infos: Vec<extensions_search::BuiltinInfo<'_>> = builtins
        .iter()
        .map(|b| extensions_search::BuiltinInfo {
            id: b.id,
            title: b.title,
            description: b.description,
            rows: b.rows.iter().map(|(_, row)| row).collect(),
        })
        .collect();
    extensions_search::index(&manifests, &infos)
}

fn strings(v: &glib::Variant) -> Vec<String> {
    v.get::<Vec<String>>().unwrap_or_default()
}

/// `org.gnome.Shell.SearchProvider2` on the application's own connection.
fn serve_search(app: &adw::Application) {
    let Some(conn) = app.dbus_connection() else {
        return;
    };
    let Ok(node) = gio::DBusNodeInfo::for_xml(SEARCH_XML) else {
        return;
    };
    let Some(info) = node.lookup_interface(SEARCH_IFACE) else {
        return;
    };
    let weak = app.downgrade();
    let registered =
        conn.register_object(SEARCH_PATH, &info)
            .method_call(move |_, _, _, _, method, params, invocation| {
                let Some(app) = weak.upgrade() else {
                    invocation.return_dbus_error("org.freedesktop.DBus.Error.Failed", "exiting");
                    return;
                };
                // Each call restarts the inactivity timeout.
                let _hold = app.hold();
                match method {
                    "GetInitialResultSet" => {
                        let terms = strings(&params.child_value(0));
                        let hits = extensions_search::search(&search_index(), &terms);
                        invocation.return_value(Some(&(hits,).to_variant()));
                    }
                    "GetSubsearchResultSet" => {
                        let previous = strings(&params.child_value(0));
                        let terms = strings(&params.child_value(1));
                        let hits = extensions_search::subsearch(&search_index(), &previous, &terms);
                        invocation.return_value(Some(&(hits,).to_variant()));
                    }
                    "GetResultMetas" => {
                        let items = search_index();
                        let metas: Vec<HashMap<String, glib::Variant>> =
                            strings(&params.child_value(0))
                                .iter()
                                .filter_map(|id| extensions_search::find(&items, id))
                                .map(|item| {
                                    HashMap::from([
                                        ("id".to_owned(), item.id.to_variant()),
                                        ("name".to_owned(), item.title.to_variant()),
                                        ("description".to_owned(), item.description.to_variant()),
                                        ("gicon".to_owned(), SEARCH_ICON.to_variant()),
                                    ])
                                })
                                .collect();
                        invocation.return_value(Some(&(metas,).to_variant()));
                    }
                    "ActivateResult" => {
                        let id = params.child_value(0).str().unwrap_or("").to_owned();
                        launch(&app, &[APP_ID.to_owned(), "--extension".to_owned(), id]);
                        invocation.return_value(None);
                    }
                    "LaunchSearch" => {
                        launch(&app, &[APP_ID.to_owned()]);
                        invocation.return_value(None);
                    }
                    _ => invocation
                        .return_dbus_error("org.freedesktop.DBus.Error.UnknownMethod", method),
                }
            })
            .build();
    if let Err(e) = registered {
        eprintln!("tuna-extensions: {SEARCH_PATH}: {e}");
    }
}

fn settings() -> Option<gio::Settings> {
    let source = gio::SettingsSchemaSource::default()?;
    source.lookup(SCHEMA, true)?;
    Some(gio::Settings::new(SCHEMA))
}

/// The shell's list, or a local scan when no shell answers.
fn list(bus: Option<&gio::DBusConnection>) -> Vec<serde_json::Value> {
    let from_shell = bus.and_then(|bus| {
        bus.call_sync(
            Some(BUS_NAME),
            BUS_PATH,
            BUS_NAME,
            "List",
            None,
            Some(glib::VariantTy::new("(s)").ok()?),
            gio::DBusCallFlags::NO_AUTO_START,
            2000,
            gio::Cancellable::NONE,
        )
        .ok()
        .and_then(|v| v.child_value(0).str().map(str::to_owned))
        .and_then(|json| serde_json::from_str::<Vec<serde_json::Value>>(&json).ok())
    });
    if let Some(mut list) = from_shell {
        // A development lease is owned by its CLI, not by saved settings.
        list.retain(|item| text(item, "origin") != "development");
        return list;
    }
    let found = tuna_extension::discovery::discover(&tuna_extension::discovery::default_dirs());
    fallback_list(found)
}

fn fallback_list(found: Found) -> Vec<serde_json::Value> {
    found
        .extensions
        .values()
        .map(|e| {
            let m = &e.manifest;
            serde_json::json!({
                "id": m.id,
                "name": m.name,
                "description": m.description,
                "license": m.license,
                "url": m.url,
                "state": "unknown",
                "capabilities": m.capabilities.iter().map(|c| serde_json::json!({
                    "name": c.as_str(),
                    "description": m.describe(*c),
                    "sensitive": c.sensitive(),
                    "revoked": false,
                })).collect::<Vec<_>>(),
                "sandbox": m.sandbox.as_ref().map(|sandbox| serde_json::json!({
                    "fs_read": sandbox.fs_read,
                    "fs_write": sandbox.fs_write,
                    "net_connect": sandbox.net_connect,
                    "dbus_talk": sandbox.dbus_talk,
                })),
                "sandbox_status": "unknown",
            })
        })
        .collect()
}

fn text<'a>(v: &'a serde_json::Value, key: &str) -> &'a str {
    v.get(key).and_then(|v| v.as_str()).unwrap_or("")
}

fn flag(v: &serde_json::Value, key: &str) -> bool {
    v.get(key).and_then(|v| v.as_bool()).unwrap_or(false)
}

/// What turning `item` on would let it see of what the user types: the
/// descriptions of its sensitive capabilities, except revoked ones.
fn sensitive_grants(item: &serde_json::Value) -> Vec<String> {
    item.get("capabilities")
        .and_then(|c| c.as_array())
        .into_iter()
        .flatten()
        .filter(|c| flag(c, "sensitive") && !flag(c, "revoked"))
        .map(|c| text(c, "description").to_owned())
        .collect()
}

/// Ask before turning on an extension with sensitive capabilities;
/// `answer` gets whether to. Closing the dialog is a no.
fn confirm_sensitive(
    parent: Option<&gtk::Window>,
    name: &str,
    grants: &[String],
    answer: impl Fn(bool) + 'static,
) -> adw::MessageDialog {
    let dialog = adw::MessageDialog::new(
        parent,
        Some(&format!("Turn On {name}?")),
        Some(&format!(
            "This extension has a sensitive permission:\n{}",
            grants.join("\n")
        )),
    );
    dialog.add_responses(&[("cancel", "_Cancel"), ("enable", "_Turn On")]);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.connect_response(None, move |_, response| answer(response == "enable"));
    dialog.present();
    dialog
}

/// Add or remove `id` in `enabled-extensions`.
fn set_enabled(settings: &gio::Settings, id: &str, on: bool) {
    let mut list: Vec<String> = settings
        .strv("enabled-extensions")
        .iter()
        .map(|v| v.to_string())
        .collect();
    list.retain(|v| v != id);
    if on {
        list.push(id.to_owned());
    }
    let list: Vec<&str> = list.iter().map(String::as_str).collect();
    let _ = settings.set_strv("enabled-extensions", list.as_slice());
}

fn state_label(state: &str) -> &'static str {
    match state {
        "running" => "Running",
        "starting" => "Starting",
        "restarting" => "Restarting",
        "failed" => "Stopped after repeated failures",
        "quarantined" => "Held back after a shell crash",
        "off" => "Off",
        "invalid" => "Not valid",
        _ => "",
    }
}

fn sandbox_rows(sandbox: Option<&serde_json::Value>, status: &str) -> Vec<(String, String)> {
    let Some(sandbox) = sandbox.filter(|value| !value.is_null()) else {
        return vec![("OS sandbox".to_owned(), "Not sandboxed".to_owned())];
    };
    let mut rows = vec![("OS sandbox".to_owned(), status.to_owned())];
    for (key, title) in [
        ("fs_read", "Filesystem read"),
        ("fs_write", "Filesystem write"),
        ("net_connect", "TCP connect"),
    ] {
        let values = sandbox
            .get(key)
            .and_then(|values| values.as_array())
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .collect::<Vec<_>>();
        if !values.is_empty() {
            rows.push((title.to_owned(), values.join(", ")));
        }
    }
    // Undeclared (null) means unfiltered, an empty list means no service.
    if let Some(names) = sandbox.get("dbus_talk").and_then(|names| names.as_array()) {
        let names: Vec<&str> = names.iter().filter_map(serde_json::Value::as_str).collect();
        let value = if names.is_empty() {
            "None".to_owned()
        } else {
            names.join(", ")
        };
        rows.push(("D-Bus services".to_owned(), value));
    }
    rows
}

/// Each installed extension's `[settings]` table, by id. Manifests
/// that have none get the generic page of a schema named after the
/// extension's id, when one is installed.
fn settings_specs() -> HashMap<String, SettingsSpec> {
    let found = tuna_extension::discovery::discover(&tuna_extension::discovery::default_dirs());
    found
        .extensions
        .values()
        .map(|e| {
            let m = &e.manifest;
            let spec = m.settings.clone().unwrap_or_else(|| SettingsSpec {
                schema: m.id.clone(),
                rows: Vec::new(),
            });
            (m.id.clone(), spec)
        })
        .collect()
}

struct Ui {
    page: adw::PreferencesPage,
    group: RefCell<Option<adw::PreferencesGroup>>,
    /// Each extension's row, by id, as last built.
    rows: RefCell<HashMap<String, adw::ExpanderRow>>,
    /// The extension `--show` asked for, expanded on every rebuild until
    /// the window closes.
    shown: RefCell<Option<String>>,
    settings: Option<gio::Settings>,
    bus: Option<gio::DBusConnection>,
    subscription: RefCell<Option<gio::SignalSubscription>>,
    nav: adw::NavigationView,
    store: Rc<Store>,
    specs: HashMap<String, SettingsSpec>,
    notify: Notify,
    open_pages: RefCell<HashMap<String, Rc<extension_settings::Page>>>,
}

impl Ui {
    fn refresh(self: &Rc<Self>) {
        OPENERS.with(|o| o.borrow_mut().retain(|k, _| !k.starts_with("extension:")));
        if let Some(group) = self.group.borrow_mut().take() {
            self.page.remove(&group);
        }
        let group = adw::PreferencesGroup::builder()
            .title("Installed Extensions")
            .description(
                "Extensions run as their own processes and can only do what is listed under them.",
            )
            .build();
        self.rows.borrow_mut().clear();
        let items = list(self.bus.as_ref());
        if items.is_empty() {
            let row = adw::ActionRow::builder()
                .title("No extensions installed")
                .build();
            group.add(&row);
        }
        let enabled: Vec<String> = self
            .settings
            .as_ref()
            .map(|s| {
                s.strv("enabled-extensions")
                    .iter()
                    .map(|v| v.to_string())
                    .collect()
            })
            .unwrap_or_default();
        for item in items {
            group.add(&self.row(&item, &enabled));
        }
        self.page.add(&group);
        *self.group.borrow_mut() = Some(group);
        if let Some(id) = self.shown.borrow().clone() {
            self.expand(&id);
        }
    }

    /// Open the window at extension `id` (`--show`).
    fn show(self: &Rc<Self>, id: &str) {
        self.nav.pop_to_tag("extensions");
        *self.shown.borrow_mut() = Some(id.to_owned());
        self.expand(id);
    }

    fn expand(&self, id: &str) {
        if let Some(row) = self.rows.borrow().get(id) {
            row.set_expanded(true);
            row.grab_focus();
            // Bring the row into view once it is laid out: focus alone
            // does not scroll a window that is unfocused or not yet
            // allocated (a launch from the turned-off notice's Details).
            row.add_tick_callback(|row, _| {
                let Some(viewport) = row
                    .ancestor(gtk::Viewport::static_type())
                    .and_downcast::<gtk::Viewport>()
                else {
                    return glib::ControlFlow::Break;
                };
                if row.height() == 0 || row.compute_bounds(&viewport).is_none() {
                    return glib::ControlFlow::Continue;
                }
                viewport.scroll_to(row, None);
                glib::ControlFlow::Break
            });
        }
    }

    fn restart_button(&self, id: &str, name: &str) -> gtk::Button {
        let restart = gtk::Button::builder()
            .label("Restart")
            .valign(gtk::Align::Center)
            .build();
        restart.update_property(&[gtk::accessible::Property::Label(&format!("Restart {name}"))]);
        let (bus, id) = (self.bus.clone(), id.to_owned());
        restart.connect_clicked(move |button| {
            if let Some(bus) = bus.as_ref() {
                button.set_sensitive(false);
                bus.call(
                    Some(BUS_NAME),
                    BUS_PATH,
                    BUS_NAME,
                    "Restart",
                    Some(&(id.as_str(),).to_variant()),
                    None,
                    gio::DBusCallFlags::NO_AUTO_START,
                    2000,
                    gio::Cancellable::NONE,
                    |_| {},
                );
            }
        });
        restart
    }

    fn logs_button(self: &Rc<Self>, id: &str, name: &str) -> gtk::Button {
        let button = gtk::Button::builder()
            .label("Show Logs")
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        button.update_property(&[gtk::accessible::Property::Label(&format!(
            "Show logs of {name}"
        ))]);
        let (nav, id, name) = (self.nav.clone(), id.to_owned(), name.to_owned());
        button.connect_clicked(move |_| nav.push(&logs_page(&id, &name)));
        button
    }

    fn row(self: &Rc<Self>, item: &serde_json::Value, enabled: &[String]) -> gtk::Widget {
        let id = text(item, "id").to_owned();
        let state = text(item, "state");
        if id.is_empty() {
            // A manifest the shell refused.
            return adw::ActionRow::builder()
                .title(text(item, "path"))
                .subtitle(text(item, "error"))
                .use_markup(false)
                .build()
                .upcast();
        }
        let mut subtitle = text(item, "description").to_owned();
        let name = text(item, "name").to_owned();
        let error = item.get("error").and_then(|e| e.as_str());
        let status = match (badge(state), error) {
            (Badge::Failed, Some(error)) => format!("Turned off: the extension {error}"),
            _ => state_label(state).to_owned(),
        };
        if !status.is_empty() {
            subtitle = if subtitle.is_empty() {
                status.to_owned()
            } else {
                format!("{subtitle}\n{status}")
            };
        }
        let row = adw::ExpanderRow::builder()
            .title(text(item, "name"))
            .subtitle(&subtitle)
            .use_markup(false)
            .build();
        let switch = gtk::Switch::builder()
            .valign(gtk::Align::Center)
            .active(enabled.contains(&id))
            .build();
        switch.update_property(&[gtk::accessible::Property::Label(&format!(
            "Turn on {}",
            text(item, "name")
        ))]);
        {
            let (settings, id) = (self.settings.clone(), id.clone());
            let (name, grants) = (name.clone(), sensitive_grants(item));
            switch.connect_active_notify(move |switch| {
                let Some(settings) = settings.clone() else {
                    return;
                };
                let on = switch.is_active();
                if settings.strv("enabled-extensions").contains(id.as_str()) == on {
                    return;
                }
                if !on || grants.is_empty() {
                    set_enabled(&settings, &id, on);
                    return;
                }
                let window = switch.root().and_downcast::<gtk::Window>();
                let (id, switch) = (id.clone(), switch.clone());
                confirm_sensitive(window.as_ref(), &name, &grants, move |yes| {
                    if yes {
                        set_enabled(&settings, &id, true);
                    } else {
                        switch.set_active(false);
                    }
                });
            });
        }
        row.add_suffix(&switch);
        self.rows.borrow_mut().insert(id.clone(), row.clone());
        if let Some(spec) = self.specs.get(&id) {
            // Left of the switch (an expander row stacks suffixes
            // inward). Only when the schema is installed and has something to show.
            if let Some(page) = extension_settings::extension_page(&self.store, spec, &self.notify)
            {
                let name = text(item, "name").to_owned();
                let button = extension_settings::settings_button(&name);
                let sub = extension_settings::subpage(&name, &id, &page.page);
                let page = Rc::new(page);
                let weak = Rc::downgrade(self);
                let page_id = id.clone();
                let open: Rc<dyn Fn()> = Rc::new(move || {
                    let Some(ui) = weak.upgrade() else {
                        return;
                    };
                    // Keep `page` (and its editors) alive until `sub` is popped,
                    // even if `ui.refresh()` rebuilds this row in the meantime.
                    ui.open_pages
                        .borrow_mut()
                        .insert(page_id.clone(), Rc::clone(&page));
                    ui.nav.push(&sub);
                });
                set_opener(Page::Extension(id.clone()), open.clone());
                button.connect_clicked(move |_| open());
                row.add_suffix(&button);
            }
        }
        // Left of the switch and settings: the state, visible collapsed.
        match badge(state) {
            Badge::Failed => {
                row.add_suffix(&self.restart_button(&id, &name));
                let icon = gtk::Image::builder()
                    .icon_name("dialog-error-symbolic")
                    .css_classes(["error"])
                    .valign(gtk::Align::Center)
                    .build();
                icon.update_property(&[gtk::accessible::Property::Label(
                    "Turned off after failures",
                )]);
                row.add_suffix(&icon);
                row.add_css_class("extension-failed");
                // Its problem and logs are the first thing to see.
                row.set_expanded(true);
            }
            Badge::Busy => {
                let spinner = gtk::Spinner::builder()
                    .spinning(true)
                    .valign(gtk::Align::Center)
                    .build();
                spinner.update_property(&[gtk::accessible::Property::Label(state_label(state))]);
                row.add_suffix(&spinner);
            }
            Badge::None => {}
        }
        if let Some(error) = error {
            let failed = badge(state) == Badge::Failed;
            let error_row = adw::ActionRow::builder()
                .title(if failed {
                    "Why it was turned off"
                } else {
                    "Last problem"
                })
                .subtitle(format!("The extension {error}."))
                .use_markup(false)
                .build();
            if failed {
                error_row.add_css_class("error");
            }
            error_row.add_suffix(&self.logs_button(&id, &name));
            if !failed {
                // Turned off, Restart is on the row itself.
                error_row.add_suffix(&self.restart_button(&id, &name));
            }
            row.add_row(&error_row);
        }
        {
            let logs = adw::ActionRow::builder()
                .title("Logs")
                .subtitle("What the extension printed this session, and why it stopped")
                .activatable(true)
                .build();
            logs.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
            let (nav, id, name) = (self.nav.clone(), id.clone(), name.clone());
            logs.connect_activated(move |_| nav.push(&logs_page(&id, &name)));
            row.add_row(&logs);
        }
        let caps = item
            .get("capabilities")
            .and_then(|c| c.as_array())
            .cloned()
            .unwrap_or_default();
        for cap in caps {
            let name = text(&cap, "name").to_owned();
            let (cap_row, cap_switch) = switch_row(
                text(&cap, "description"),
                &if flag(&cap, "sensitive") {
                    format!("{name} · Sensitive permission")
                } else {
                    name.clone()
                },
                !flag(&cap, "revoked"),
            );
            if flag(&cap, "sensitive") {
                let icon = gtk::Image::from_icon_name("dialog-warning-symbolic");
                icon.add_css_class("warning");
                cap_row.add_prefix(&icon);
            }
            let (settings, id) = (self.settings.clone(), id.clone());
            cap_switch.connect_active_notify(move |switch| {
                if let Some(settings) = settings.as_ref() {
                    set_revoked(settings, &id, &name, !switch.is_active());
                }
            });
            row.add_row(&cap_row);
        }
        for (title, subtitle) in sandbox_rows(item.get("sandbox"), text(item, "sandbox_status")) {
            row.add_row(
                &adw::ActionRow::builder()
                    .title(title)
                    .subtitle(subtitle)
                    .use_markup(false)
                    .build(),
            );
        }
        // Who owns each anchor the extension may decorate (one
        // decoration per anchor; the most recently enabled wins).
        for anchor in item
            .get("anchors")
            .and_then(|a| a.as_array())
            .cloned()
            .unwrap_or_default()
        {
            let owner = match anchor.get("owner").and_then(|o| o.as_str()) {
                Some(_) if anchor.get("mine").and_then(|m| m.as_bool()) == Some(true) => {
                    "Currently marked by this extension".to_owned()
                }
                Some(name) => format!("Currently marked by {name}"),
                None => "Not currently marked".to_owned(),
            };
            row.add_row(
                &adw::ActionRow::builder()
                    .title(text(&anchor, "label"))
                    .subtitle(owner)
                    .use_markup(false)
                    .build(),
            );
        }
        let about = [text(item, "license"), text(item, "url")]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        if !about.is_empty() {
            row.add_row(
                &adw::ActionRow::builder()
                    .title("About")
                    .subtitle(about)
                    .use_markup(false)
                    .build(),
            );
        }
        row.upcast()
    }
}

/// One extension's journal lines (`journal_argv`), read without blocking
/// the window, with Copy and Refresh.
fn logs_page(id: &str, name: &str) -> adw::NavigationPage {
    let view = gtk::TextView::builder()
        .editable(false)
        .cursor_visible(false)
        .monospace(true)
        // Wrapped: the reason sits after the timestamp, host and
        // identifier, past the window's edge on an unwrapped line.
        .wrap_mode(gtk::WrapMode::WordChar)
        .top_margin(12)
        .bottom_margin(12)
        .left_margin(12)
        .right_margin(12)
        .build();
    view.update_property(&[gtk::accessible::Property::Label(&format!("Logs of {name}"))]);
    let scroller = gtk::ScrolledWindow::builder()
        .child(&view)
        .vexpand(true)
        .build();
    let header = adw::HeaderBar::new();
    let copy = gtk::Button::from_icon_name("edit-copy-symbolic");
    copy.set_tooltip_text(Some("Copy"));
    let refresh = gtk::Button::from_icon_name("view-refresh-symbolic");
    refresh.set_tooltip_text(Some("Refresh"));
    header.pack_end(&copy);
    header.pack_end(&refresh);
    {
        let view = view.clone();
        copy.connect_clicked(move |button| {
            let buffer = view.buffer();
            let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
            button.clipboard().set_text(&text);
        });
    }
    let load: Rc<dyn Fn()> = {
        let (view, id) = (view.clone(), id.to_owned());
        Rc::new(move || load_logs(&view, &id))
    };
    {
        let load = load.clone();
        refresh.connect_clicked(move |_| load());
    }
    load();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&scroller));
    let page = adw::NavigationPage::new(&toolbar, &format!("{name} Logs"));
    page.set_tag(Some(&format!("logs:{id}")));
    page
}

fn load_logs(view: &gtk::TextView, id: &str) {
    view.buffer().set_text("Reading the journal…");
    let argv = journal_argv(id, rustix::process::getuid().as_raw());
    let argv: Vec<&std::ffi::OsStr> = argv.iter().map(std::ffi::OsStr::new).collect();
    let process = match gio::Subprocess::newv(
        &argv,
        gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_MERGE,
    ) {
        Ok(p) => p,
        Err(_) => {
            view.buffer().set_text(&format!(
                "journalctl is not available here. The extension's lines are in the \
                 journal under its id:\n\n  journalctl -b -t {id}"
            ));
            return;
        }
    };
    let view = view.clone();
    let id = id.to_owned();
    process.communicate_utf8_async(None, gio::Cancellable::NONE, move |result| {
        let text = match result {
            Ok((Some(out), _))
                if !out.trim().is_empty() && !out.trim().starts_with("-- No entries") =>
            {
                out.to_string()
            }
            Ok(_) => format!(
                "No log lines from this extension in this session.\n\n\
                 Lines it printed, and the shell's reasons for stopping it, appear here \
                 under its id ({id})."
            ),
            Err(e) => format!("Could not read the journal: {e}"),
        };
        let buffer = view.buffer();
        buffer.set_text(&text);
        // Newest at the bottom, in view.
        let end = buffer.end_iter();
        let mark = buffer.create_mark(None, &end, false);
        view.scroll_mark_onscreen(&mark);
    });
}

/// A row with a switch at its end.
fn switch_row(title: &str, subtitle: &str, active: bool) -> (adw::ActionRow, gtk::Switch) {
    let switch = gtk::Switch::builder()
        .valign(gtk::Align::Center)
        .active(active)
        .build();
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .activatable_widget(&switch)
        .build();
    row.add_suffix(&switch);
    (row, switch)
}

/// Add or remove one capability in `revoked-capabilities`.
fn set_revoked(settings: &gio::Settings, id: &str, cap: &str, revoked: bool) {
    let mut map: HashMap<String, Vec<String>> = settings
        .value("revoked-capabilities")
        .get()
        .unwrap_or_default();
    let caps = map.entry(id.to_owned()).or_default();
    caps.retain(|c| c != cap);
    if revoked {
        caps.push(cap.to_owned());
    }
    if caps.is_empty() {
        map.remove(id);
    }
    let _ = settings.set_value("revoked-capabilities", &map.to_variant());
}

/// The "Built-in Features" group: Tuna's own replacements for GNOME
/// Shell extensions, each with its switch and settings page.
fn builtins_group(
    store: &Rc<Store>,
    nav: &adw::NavigationView,
    notify: &Notify,
) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title("Built-in Features")
        .description("Part of Tuna Desktop, in place of the GNOME Shell extensions they replace.")
        .build();
    for builtin in extension_settings::builtins() {
        let page = extension_settings::builtin_page(store, &builtin, notify);
        let open: Option<Rc<dyn Fn()>> = page.map(|page| {
            let sub = extension_settings::subpage(builtin.title, builtin.id, &page.page);
            let nav = nav.clone();
            let open = Rc::new(move || {
                // `page` (and the editors it owns) lives with the row.
                let _ = &page;
                nav.push(&sub);
            }) as Rc<dyn Fn()>;
            set_opener(Page::Builtin(builtin.id.to_owned()), open.clone());
            open
        });
        if let Some((row, _)) = extension_settings::builtin_row(store, &builtin, open) {
            group.add(&row);
        }
    }
    group
}

/// The window, with every page's opener registered.
fn build(app: &adw::Application) -> gtk::Window {
    let page = adw::PreferencesPage::new();
    let settings = settings();
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok();
    let nav = adw::NavigationView::new();
    NAV.with(|n| *n.borrow_mut() = Some(nav.clone()));
    let toasts = adw::ToastOverlay::new();
    let notify: Notify = {
        let toasts = toasts.clone();
        Rc::new(move |toast| toasts.add_toast(toast))
    };
    let store = Rc::new(Store::system());
    let ui = Rc::new(Ui {
        page: page.clone(),
        group: RefCell::new(None),
        rows: RefCell::new(HashMap::new()),
        shown: RefCell::new(None),
        settings: settings.clone(),
        bus: bus.clone(),
        subscription: RefCell::new(None),
        nav: nav.clone(),
        store: store.clone(),
        specs: settings_specs(),
        notify: notify.clone(),
        open_pages: RefCell::new(HashMap::new()),
    });
    {
        let weak = Rc::downgrade(&ui);
        nav.connect_popped(move |_, popped| {
            if let (Some(ui), Some(tag)) = (weak.upgrade(), popped.tag()) {
                ui.open_pages.borrow_mut().remove(tag.as_str());
            }
        });
    }
    if settings.is_some() {
        let user = adw::PreferencesGroup::new();
        let (row, switch) = switch_row(
            "Turn Off User Extensions",
            "Run only extensions installed with the system",
            false,
        );
        if let Some(settings) = settings.as_ref() {
            settings
                .bind("disable-user-extensions", &switch, "active")
                .build();
        }
        user.add(&row);
        page.add(&user);
    } else {
        let missing = adw::PreferencesGroup::builder()
            .description("Tuna Desktop’s settings schema is not installed.")
            .build();
        page.add(&missing);
    }
    page.add(&builtins_group(&store, &nav, &notify));
    ui.refresh();
    UI.with(|slot| *slot.borrow_mut() = Some(ui.clone()));
    if let Some(bus) = bus.as_ref() {
        let weak = Rc::downgrade(&ui);
        // The shell signals each start, stop and failure.
        let subscription = bus.subscribe_to_signal(
            Some(BUS_NAME),
            Some(BUS_NAME),
            Some("Changed"),
            Some(BUS_PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.refresh();
                }
            },
        );
        *ui.subscription.borrow_mut() = Some(subscription);
    }
    let main = adw::ToolbarView::new();
    main.add_top_bar(&adw::HeaderBar::new());
    main.set_content(Some(&page));
    let root = adw::NavigationPage::new(&main, "Extensions");
    root.set_tag(Some("extensions"));
    nav.add(&root);
    toasts.set_child(Some(&nav));
    let restore = RESTORE.get();
    let open = nav.clone();
    let window: adw::ApplicationWindow = tuna_restorable::window(
        restore.as_ref(),
        tuna_restorable::Hooks {
            save: Box::new(move || {
                let tag = open.visible_page().and_then(|page| page.tag());
                [("page".to_owned(), saved_page(tag.as_deref()))].into()
            }),
            restore: Box::new(|state| {
                if let Some(page) = state.get("page") {
                    restore_page(page);
                }
            }),
            keys: &["page"],
        },
    );
    window.set_title(Some("Extensions"));
    window.set_default_size(560, 640);
    window.set_size_request(360, 294);
    window.set_content(Some(&toasts));
    window.set_application(Some(app));
    window.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_service_leaves_windows_to_another_run_where_gtk_saves() {
        let service = ["tuna-extensions", "--gapplication-service"].map(OsString::from);
        assert!(hands_windows_over(service.clone(), true));
        assert!(!hands_windows_over(service, false), "stock GTK");
        assert!(!hands_windows_over(["tuna-extensions".into()], true));
        let args = [APP_ID, "--extension", "builtin:dock"].map(str::to_owned);
        assert_eq!(next_run_args(&args), ["--extension", "builtin:dock"]);
        let args = ["tuna-extensions", "--gapplication-service"].map(str::to_owned);
        assert!(next_run_args(&args).is_empty());
    }

    #[test]
    fn the_saved_page_names_what_is_open() {
        assert_eq!(saved_page(None), "");
        assert_eq!(saved_page(Some("extensions")), "");
        assert_eq!(saved_page(Some("dock")), "builtin:dock");
        assert_eq!(
            saved_page(Some("org.example.Demo")),
            "extension:org.example.Demo"
        );
        assert_eq!(
            saved_page(Some("logs:org.example.Demo")),
            "logs:org.example.Demo"
        );
    }
    use tuna_extension::discovery::{Found, Installed, Origin};
    use tuna_extension::Manifest;

    fn scrolled_windows(root: &gtk::Widget, out: &mut Vec<gtk::ScrolledWindow>) {
        if let Some(scroller) = root.downcast_ref::<gtk::ScrolledWindow>() {
            out.push(scroller.clone());
        }
        let mut child = root.first_child();
        while let Some(widget) = child {
            scrolled_windows(&widget, out);
            child = widget.next_sibling();
        }
    }

    fn settle() {
        let end = std::time::Instant::now() + std::time::Duration::from_millis(500);
        while std::time::Instant::now() < end {
            while glib::MainContext::default().iteration(false) {}
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// Every overflowing scroller's bar, with overlay scrolling on and then
    /// off. Returns how many there are.
    fn check_overflowing(window: &gtk::Window) -> usize {
        let settings = gtk::Settings::default().unwrap();
        let mut checked = 0;
        for overlay in [true, false] {
            settings.set_gtk_overlay_scrolling(overlay);
            settle();
            let mut scrollers = Vec::new();
            scrolled_windows(window.upcast_ref(), &mut scrollers);
            scrollers.retain(|s| {
                let a = s.vadjustment();
                s.is_mapped() && a.upper() > a.page_size() + 1.0
            });
            checked = scrollers.len();
            for scroller in scrollers {
                let bar = scroller.vscrollbar();
                assert_eq!(bar.has_css_class("overlay-indicator"), overlay);
                if !overlay {
                    assert!(bar.is_mapped() && bar.width() > 0);
                    assert!(scroller.child().unwrap().width() < scroller.width());
                }
            }
        }
        settings.set_gtk_overlay_scrolling(true);
        checked
    }

    fn check_scrollbars(window: &gtk::Window, page: &str) {
        assert!(check_overflowing(window) > 0, "{page}: nothing overflows");
    }

    /// Session restore (#4014): what a built-in's page saves as reopens
    /// it. CI runs it alone under Xvfb; else it skips.
    #[test]
    fn actual_gtk_a_saved_page_reopens() {
        if std::env::var("TUNA_REQUIRE_SCROLLBARS").as_deref() != Ok("1") {
            eprintln!("skipping: needs TUNA_REQUIRE_SCROLLBARS=1");
            return;
        }
        // An installed extension, for its log page. This test runs alone.
        let data = std::env::temp_dir().join(format!("tuna-restore-page-{}", std::process::id()));
        std::fs::create_dir_all(data.join("tuna/extensions")).unwrap();
        std::fs::write(
            data.join("tuna/extensions/org.example.Demo.toml"),
            "id = \"org.example.Demo\"\nname = \"Demo\"\ndescription = \"A demo\"\n\
             exec = \"/bin/true\"\napi = 1\ncapabilities = []\nlicense = \"MIT\"\n",
        )
        .unwrap();
        std::env::set_var("XDG_DATA_HOME", &data);
        adw::init().expect("actual GTK display required");
        let app = adw::Application::builder()
            .application_id("org.tuna.ExtensionsRestoreProof")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let _window = build(&app);
        let nav = NAV.with(|n| n.borrow().clone()).expect("a navigation view");
        let shown = || saved_page(nav.visible_page().and_then(|p| p.tag()).as_deref());
        assert_eq!(shown(), "");
        restore_page("builtin:dock");
        assert_eq!(shown(), "builtin:dock");
        nav.pop_to_tag("extensions");
        // A page that is gone leaves the list.
        restore_page("logs:org.example.Gone");
        assert_eq!(shown(), "");
        restore_page("logs:org.example.Demo");
        assert_eq!(shown(), "logs:org.example.Demo");
        std::fs::remove_dir_all(data).unwrap();
    }

    /// P-A11Y-05 (#351): the window's page shows a bar of its own with
    /// overlay scrolling off. CI runs it alone under Xvfb; else it skips.
    #[test]
    fn actual_gtk_window_scrollbar_follows_overlay_scrolling() {
        if std::env::var("TUNA_REQUIRE_SCROLLBARS").as_deref() != Ok("1") {
            eprintln!("skipping: needs TUNA_REQUIRE_SCROLLBARS=1");
            return;
        }
        adw::init().expect("actual GTK display required");
        let app = adw::Application::builder()
            .application_id("org.tuna.ExtensionsScrollbarProof")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let window = build(&app);
        window.set_default_size(360, 294);
        window.present();
        check_scrollbars(&window, "the list page");
        // Each built-in feature's settings page, then a log page.
        let nav = NAV.with(|n| n.borrow().clone()).expect("a navigation view");
        let mut settings_pages = 0;
        for builtin in extension_settings::builtins() {
            let key = Page::Builtin(builtin.id.to_owned()).key();
            let Some(open) = OPENERS.with(|o| o.borrow().get(&key).cloned()) else {
                continue;
            };
            open();
            settings_pages += usize::from(check_overflowing(&window) > 0);
            nav.pop_to_tag("extensions");
            settle();
        }
        assert!(settings_pages > 0, "no settings page overflows");
        let logs = logs_page("demo", "Demo");
        nav.push(&logs);
        let mut widgets = Vec::new();
        scrolled_windows(logs.upcast_ref(), &mut widgets);
        let buffer = widgets
            .iter()
            .find_map(|s| s.child().and_downcast::<gtk::TextView>())
            .expect("the log view")
            .buffer();
        // A later answer from the journal would replace the lines below.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), false)
            .starts_with("Reading the journal")
        {
            assert!(
                std::time::Instant::now() < end,
                "the journal did not answer"
            );
            settle();
        }
        buffer.set_text(&"a line of the log\n".repeat(200));
        check_scrollbars(&window, "the log page");
        window.destroy();
        println!("EXTENSIONS-SCROLLBAR pass the Extensions window's list, log and {settings_pages} overflowing settings pages show a bar beside overflowing content with overlay scrolling off");
    }

    #[test]
    fn sandbox_needs_are_rendered_in_the_expanded_row() {
        let initialized_elsewhere = gtk::is_initialized() && !gtk::is_initialized_main_thread();
        if initialized_elsewhere || gtk::init().is_err() {
            assert!(
                std::env::var_os("TUNA_REQUIRE_DISPLAY").is_none(),
                "a display is required: run under xvfb-run with GDK_BACKEND=x11"
            );
            eprintln!("extension widget tests: no display, skipped");
            return;
        }

        let ui = Rc::new(Ui {
            page: adw::PreferencesPage::new(),
            group: RefCell::new(None),
            rows: RefCell::new(HashMap::new()),
            shown: RefCell::new(None),
            settings: None,
            bus: None,
            subscription: RefCell::new(None),
            nav: adw::NavigationView::new(),
            store: Rc::new(Store::system()),
            specs: HashMap::new(),
            notify: Rc::new(|_| {}),
            open_pages: RefCell::new(HashMap::new()),
        });
        let item = serde_json::json!({
            "id": "org.tuna.extensions.SandboxRows",
            "name": "Sandbox rows",
            "state": "running",
            "capabilities": [{
                "name": "add-search-provider",
                "description": "See what you type in search after “ts ”",
                "sensitive": true,
                "revoked": false,
            }],
            "sandbox": {
                "fs_read": ["~/Documents"],
                "fs_write": [],
                "net_connect": ["127.0.0.1:8384"],
            },
            "sandbox_status": "filesystem confined, network denied",
        });
        let row = ui
            .row(&item, &[])
            .downcast::<adw::ExpanderRow>()
            .expect("extension row is an ExpanderRow");
        row.set_expanded(true);

        fn labels(widget: &gtk::Widget, found: &mut Vec<String>) {
            if let Ok(label) = widget.clone().downcast::<gtk::Label>() {
                found.push(label.text().to_string());
            }
            let mut child = widget.first_child();
            while let Some(current) = child {
                labels(&current, found);
                child = current.next_sibling();
            }
        }

        let mut rendered = Vec::new();
        labels(row.upcast_ref(), &mut rendered);
        for expected in [
            "OS sandbox",
            "filesystem confined, network denied",
            "Filesystem read",
            "~/Documents",
            "TCP connect",
            "127.0.0.1:8384",
            "See what you type in search after “ts ”",
            "add-search-provider · Sensitive permission",
        ] {
            assert!(
                rendered.iter().any(|label| label == expected),
                "expanded sandbox row is missing {expected:?}; rendered labels: {rendered:?}"
            );
        }

        // Turning it on asks first, naming the grant; only Turn On is a yes.
        let grants = sensitive_grants(&item);
        let answers = Rc::new(RefCell::new(Vec::new()));
        for response in ["cancel", "enable"] {
            let answers = answers.clone();
            let dialog = confirm_sensitive(None, "Sample", &grants, move |yes| {
                answers.borrow_mut().push(yes)
            });
            assert_eq!(dialog.heading().as_deref(), Some("Turn On Sample?"));
            assert!(dialog.body().contains("after “ts ”"));
            dialog.response(response);
            dialog.destroy();
        }
        assert_eq!(*answers.borrow(), [false, true]);
    }

    #[test]
    fn a_sensitive_grant_is_listed_with_its_prefix_until_revoked() {
        let id = "org.tuna.extensions.Search";
        let manifest = Manifest::parse(
            &format!(
                "id = \"{id}\"\nname = \"S\"\nexec = \"/bin/true\"\napi = 1\n\
                 capabilities = [\"add-indicator\", \"add-search-provider\"]\nsearch-prefix = \"ts \"\n"
            ),
            std::path::Path::new(&format!("/x/{id}.toml")),
            true,
        )
        .unwrap();
        let installed = Installed {
            manifest,
            path: format!("/x/{id}.toml").into(),
            origin: Origin::System,
        };
        let mut item = fallback_list(Found {
            extensions: [(id.to_owned(), installed)].into(),
            problems: Vec::new(),
        })
        .remove(0);
        assert_eq!(
            sensitive_grants(&item),
            ["See what you type in search after “ts ”"]
        );
        for cap in item["capabilities"].as_array_mut().unwrap() {
            cap["revoked"] = true.into();
        }
        assert!(sensitive_grants(&item).is_empty());
    }

    #[test]
    fn fallback_list_includes_sandbox_needs_and_null_when_absent() {
        let with_sandbox = Manifest::parse(
            "id = \"org.tuna.extensions.FallbackSandbox\"\n\
             name = \"Fallback sandbox\"\n\
             exec = \"/bin/true\"\n\
             api = 1\n\
             [sandbox]\n\
             fs-read = [\"~/Documents\"]\n\
             fs-write = [\"$XDG_RUNTIME_DIR/example\"]\n\
             dbus-talk = []\n",
            std::path::Path::new("/x/org.tuna.extensions.FallbackSandbox.toml"),
            true,
        )
        .unwrap();
        let without_sandbox = Manifest::parse(
            "id = \"org.tuna.extensions.FallbackPlain\"\n\
             name = \"Fallback plain\"\n\
             exec = \"/bin/true\"\n\
             api = 1\n",
            std::path::Path::new("/x/org.tuna.extensions.FallbackPlain.toml"),
            true,
        )
        .unwrap();
        let found = Found {
            extensions: [with_sandbox, without_sandbox]
                .into_iter()
                .map(|manifest| {
                    let id = manifest.id.clone();
                    (
                        id.clone(),
                        Installed {
                            manifest,
                            path: format!("/x/{id}.toml").into(),
                            origin: Origin::User,
                        },
                    )
                })
                .collect(),
            problems: Vec::new(),
        };
        let listed = fallback_list(found);
        let sandboxed = listed
            .iter()
            .find(|item| item["id"] == "org.tuna.extensions.FallbackSandbox")
            .unwrap();
        assert_eq!(
            sandboxed["sandbox"],
            serde_json::json!({
                "fs_read": ["~/Documents"],
                "fs_write": ["$XDG_RUNTIME_DIR/example"],
                "net_connect": [],
                "dbus_talk": [],
            })
        );
        assert_eq!(sandboxed["sandbox_status"], "unknown");
        let plain = listed
            .iter()
            .find(|item| item["id"] == "org.tuna.extensions.FallbackPlain")
            .unwrap();
        assert!(plain["sandbox"].is_null());
        assert_eq!(plain["sandbox_status"], "unknown");
    }

    #[test]
    fn sandbox_rows_show_status_and_only_declared_needs() {
        let mut sandbox = serde_json::json!({
            "fs_read": ["~/Documents"],
            "fs_write": [],
            "net_connect": ["127.0.0.1:8384"],
            "dbus_talk": null,
        });
        assert_eq!(
            sandbox_rows(Some(&sandbox), "filesystem confined, network denied"),
            [
                (
                    "OS sandbox".to_owned(),
                    "filesystem confined, network denied".to_owned()
                ),
                ("Filesystem read".to_owned(), "~/Documents".to_owned()),
                ("TCP connect".to_owned(), "127.0.0.1:8384".to_owned()),
            ]
        );
        for (names, shown) in [
            (serde_json::json!([]), "None"),
            (
                serde_json::json!(["org.freedesktop.UPower", "ca.desrt.dconf"]),
                "org.freedesktop.UPower, ca.desrt.dconf",
            ),
        ] {
            sandbox["dbus_talk"] = names;
            assert_eq!(
                sandbox_rows(Some(&sandbox), "D-Bus filtered").last(),
                Some(&("D-Bus services".to_owned(), shown.to_owned()))
            );
        }
        assert_eq!(
            sandbox_rows(None, "unknown"),
            [("OS sandbox".to_owned(), "Not sandboxed".to_owned())]
        );
    }

    #[test]
    fn failed_and_busy_states_show_on_the_collapsed_row() {
        assert_eq!(badge("failed"), Badge::Failed);
        assert_eq!(badge("starting"), Badge::Busy);
        assert_eq!(badge("restarting"), Badge::Busy);
        for quiet in ["running", "off", "invalid", "unknown", ""] {
            assert_eq!(badge(quiet), Badge::None, "{quiet}");
        }
    }

    #[test]
    fn options_take_the_next_argument_or_an_equals_value() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let show_arg = |a: &[String]| option_value(a, "--show");
        assert_eq!(
            option_value(
                &args(&["tuna-extensions", "--extension=builtin:dock"]),
                "--extension"
            ),
            Some("builtin:dock".into())
        );
        // A longer option that starts with the flag is not it.
        assert_eq!(
            option_value(&args(&["tuna-extensions", "--showing=x"]), "--show"),
            None
        );
        assert_eq!(
            show_arg(&args(&[
                "tuna-extensions",
                "--show",
                "org.tuna.extensions.Tailscale"
            ])),
            Some("org.tuna.extensions.Tailscale".into())
        );
        assert_eq!(
            show_arg(&args(&["tuna-extensions", "--show=org.x.Y"])),
            Some("org.x.Y".into())
        );
        assert_eq!(show_arg(&args(&["tuna-extensions"])), None);
        assert_eq!(show_arg(&args(&["tuna-extensions", "--show"])), None);
        // The program name is never read as an option.
        assert_eq!(show_arg(&args(&["--show=x"])), None);
    }

    #[test]
    fn logs_read_one_extensions_identifier_in_this_boot() {
        let argv = journal_argv("org.tuna.extensions.Tailscale", 1000);
        assert_eq!(argv[0], "journalctl");
        assert!(argv.contains(&"--boot".to_owned()));
        // Only this user's lines, wherever journald filed them.
        assert!(argv.contains(&"_UID=1000".to_owned()));
        assert!(!argv.contains(&"--user".to_owned()));
        assert_eq!(
            argv.last().unwrap(),
            "SYSLOG_IDENTIFIER=org.tuna.extensions.Tailscale"
        );
        // A match, never a free-text argument journalctl could parse as
        // an option.
        assert!(argv
            .iter()
            .skip(1)
            .all(|a| a.starts_with("--") || a.contains('=')));
    }
}
