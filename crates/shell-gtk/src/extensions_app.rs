//! `tuna-extensions`: the Extensions window (docs/extensions.md).
//!
//! Lists installed Tuna extensions with what each may do, turns them
//! on and off (`org.tuna.shell.extensions enabled-extensions`), revokes
//! and restores single capabilities (`revoked-capabilities`), and shows
//! why one stopped, with a Restart button. Running state comes from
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

mod extension_settings;
mod extensions_search;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use extension_settings::{Notify, Store};
use extensions_search::Page;
use tuna_extension::manifest::SettingsSpec;

use gtk4 as gtk;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

const APP_ID: &str = "org.tuna.Extensions";
const SCHEMA: &str = "org.tuna.shell.extensions";
const BUS_NAME: &str = "org.tuna.Shell.Extensions";
const BUS_PATH: &str = "/org/tuna/Shell/Extensions";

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
const SEARCH_ICON: &str = "application-x-addon-symbolic";

fn main() -> glib::ExitCode {
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    // Started by D-Bus for a search, it leaves soon after the last call.
    app.set_inactivity_timeout(10_000);
    app.add_main_option(
        "extension",
        glib::Char::from(b'e'),
        glib::OptionFlags::NONE,
        glib::OptionArg::String,
        "Open on a page: an extension's id, or builtin:<id>",
        Some("ID"),
    );
    app.connect_startup(serve_search);
    app.connect_activate(|app| show(app, None));
    app.connect_command_line(|app, line| {
        let page = line
            .options_dict()
            .lookup::<String>("extension")
            .ok()
            .flatten()
            .and_then(|text| Page::parse(&text));
        show(app, page.as_ref());
        glib::ExitCode::SUCCESS
    });
    app.run()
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
        NAV.with(|nav| {
            if let Some(nav) = nav.borrow().as_ref() {
                nav.pop_to_tag("extensions");
            }
        });
        let open = OPENERS.with(|o| o.borrow().get(&page.key()).cloned());
        if let Some(open) = open {
            open();
        }
    }
    window.present();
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
                        show(&app, Page::parse(&id).as_ref());
                        invocation.return_value(None);
                    }
                    "LaunchSearch" => {
                        show(&app, None);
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
    if let Some(list) = from_shell {
        return list;
    }
    let found = tuna_extension::discovery::discover(&tuna_extension::discovery::default_dirs());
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
                    "description": c.describe(),
                    "revoked": false,
                })).collect::<Vec<_>>(),
            })
        })
        .collect()
}

fn text<'a>(v: &'a serde_json::Value, key: &str) -> &'a str {
    v.get(key).and_then(|v| v.as_str()).unwrap_or("")
}

fn state_label(state: &str) -> &'static str {
    match state {
        "running" => "Running",
        "starting" => "Starting",
        "restarting" => "Restarting",
        "failed" => "Stopped after repeated failures",
        "off" => "Off",
        "invalid" => "Not valid",
        _ => "",
    }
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
    settings: Option<gio::Settings>,
    bus: Option<gio::DBusConnection>,
    subscription: RefCell<Option<gio::SignalSubscription>>,
    nav: adw::NavigationView,
    store: Rc<Store>,
    specs: HashMap<String, SettingsSpec>,
    notify: Notify,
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
        let status = state_label(state);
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
            switch.connect_active_notify(move |switch| {
                let Some(settings) = settings.as_ref() else {
                    return;
                };
                let mut list: Vec<String> = settings
                    .strv("enabled-extensions")
                    .iter()
                    .map(|v| v.to_string())
                    .collect();
                list.retain(|v| *v != id);
                if switch.is_active() {
                    list.push(id.clone());
                }
                let list: Vec<&str> = list.iter().map(String::as_str).collect();
                let _ = settings.set_strv("enabled-extensions", list.as_slice());
            });
        }
        row.add_suffix(&switch);
        if let Some(spec) = self.specs.get(&id) {
            // Left of the switch (an expander row stacks suffixes
            // inward). Only when the schema is installed and has something to show.
            if let Some(page) = extension_settings::extension_page(&self.store, spec, &self.notify)
            {
                let name = text(item, "name").to_owned();
                let button = extension_settings::settings_button(&name);
                let sub = extension_settings::subpage(&name, &id, &page.page);
                let nav = self.nav.clone();
                let open: Rc<dyn Fn()> = Rc::new(move || {
                    // `page` (and the editors it owns) lives with the opener.
                    let _ = &page;
                    nav.push(&sub);
                });
                set_opener(Page::Extension(id.clone()), open.clone());
                button.connect_clicked(move |_| open());
                row.add_suffix(&button);
            }
        }
        if !OPENERS.with(|o| o.borrow().contains_key(&Page::Extension(id.clone()).key())) {
            // No settings page: its row, opened.
            let row = row.downgrade();
            set_opener(
                Page::Extension(id.clone()),
                Rc::new(move || {
                    if let Some(row) = row.upgrade() {
                        row.set_expanded(true);
                        row.grab_focus();
                    }
                }),
            );
        }
        if let Some(error) = item.get("error").and_then(|e| e.as_str()) {
            let error_row = adw::ActionRow::builder()
                .title("Last problem")
                .subtitle(format!("The extension {error}."))
                .use_markup(false)
                .build();
            let restart = gtk::Button::builder()
                .label("Restart")
                .valign(gtk::Align::Center)
                .build();
            let (bus, id) = (self.bus.clone(), id.clone());
            restart.connect_clicked(move |_| {
                if let Some(bus) = bus.as_ref() {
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
            error_row.add_suffix(&restart);
            row.add_row(&error_row);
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
                &name,
                !cap.get("revoked")
                    .and_then(|r| r.as_bool())
                    .unwrap_or(false),
            );
            let (settings, id) = (self.settings.clone(), id.clone());
            cap_switch.connect_active_notify(move |switch| {
                if let Some(settings) = settings.as_ref() {
                    set_revoked(settings, &id, &name, !switch.is_active());
                }
            });
            row.add_row(&cap_row);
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
        settings: settings.clone(),
        bus: bus.clone(),
        subscription: RefCell::new(None),
        nav: nav.clone(),
        store: store.clone(),
        specs: settings_specs(),
        notify: notify.clone(),
    });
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
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Extensions")
        .default_width(560)
        .default_height(640)
        .width_request(360)
        .height_request(294)
        .content(&toasts)
        .build();
    window.upcast()
}
