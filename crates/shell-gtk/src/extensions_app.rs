//! `tuna-extensions`: the Extensions window (docs/extensions.md).
//!
//! Lists installed Tuna extensions with what each may do, turns them
//! on and off (`org.tuna.shell.extensions enabled-extensions`), revokes
//! and restores single capabilities (`revoked-capabilities`), and shows
//! why one stopped, with a Restart button. Running state comes from
//! the shell over `org.tuna.Shell.Extensions`; without a shell the
//! window still lists what is installed.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

const APP_ID: &str = "org.tuna.Extensions";
const SCHEMA: &str = "org.tuna.shell.extensions";
const BUS_NAME: &str = "org.tuna.Shell.Extensions";
const BUS_PATH: &str = "/org/tuna/Shell/Extensions";

fn main() -> glib::ExitCode {
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_activate(activate);
    app.run()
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

struct Ui {
    page: adw::PreferencesPage,
    group: RefCell<Option<adw::PreferencesGroup>>,
    settings: Option<gio::Settings>,
    bus: Option<gio::DBusConnection>,
    subscription: RefCell<Option<gio::SignalSubscription>>,
}

impl Ui {
    fn refresh(self: &Rc<Self>) {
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
        row.add_action(&switch);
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

/// A row with a switch at its end (AdwSwitchRow needs libadwaita 1.4).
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

fn activate(app: &adw::Application) {
    let page = adw::PreferencesPage::new();
    let settings = settings();
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok();
    let ui = Rc::new(Ui {
        page: page.clone(),
        group: RefCell::new(None),
        settings: settings.clone(),
        bus: bus.clone(),
        subscription: RefCell::new(None),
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
            .description("Tuna Desktop's settings schema is not installed.")
            .build();
        page.add(&missing);
    }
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
    let header = adw::HeaderBar::new();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&header);
    content.append(&page);
    page.set_vexpand(true);
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Extensions")
        .default_width(560)
        .default_height(640)
        .content(&content)
        .build();
    window.present();
}
