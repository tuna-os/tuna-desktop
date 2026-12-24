//! Automatic screen brightness in Quick Settings: ahead of GNOME, off by
//! default (#1723).
//!
//! gnome-shell!4461 ("status/brightness: Add automatic brightness
//! toggle", open, "Needs Design") adds an "Automatic Screen Brightness"
//! switch to the brightness slider's menu. The switch is
//! gnome-settings-daemon's `org.gnome.settings-daemon.plugins.power
//! ambient-enabled`, which GNOME Settings offers under Power. The shell
//! only shows it while iio-sensor-proxy reports a light sensor
//! (`net.hadess.SensorProxy` `HasAmbientLight`); gsd-power does the
//! dimming.
//!
//! GNOME 51 has no such switch, so Tuna shows it only with
//! `org.tuna.shell.quick-settings auto-brightness` on (default off). The
//! slider's menu arrow appears only while the menu has the switch: Tuna's
//! brightness slider has no other menu items yet.

use std::cell::Cell;
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::gio;
use gtk4::prelude::*;

/// Tuna's switch for the feature.
pub const SCHEMA: &str = "org.tuna.shell.quick-settings";
pub const KEY: &str = "auto-brightness";
/// gnome-settings-daemon's key the menu switch reads and writes.
pub const POWER_SCHEMA: &str = "org.gnome.settings-daemon.plugins.power";
pub const AMBIENT_KEY: &str = "ambient-enabled";
/// The menu switch's label, as in gnome-shell!4461.
pub const SWITCH_LABEL: &str = "Automatic Screen Brightness";
/// The arrow's accessible label.
pub const ARROW_LABEL: &str = "Open brightness menu";

const SENSOR_NAME: &str = "net.hadess.SensorProxy";
const SENSOR_PATH: &str = "/net/hadess/SensorProxy";
const SENSOR_IFACE: &str = "net.hadess.SensorProxy";

/// Whether the brightness slider offers its menu: the Tuna key is on,
/// a light sensor is present and gsd-power's key exists to write.
pub fn menu_offered(enabled: bool, has_light: bool, ambient_key: bool) -> bool {
    enabled && has_light && ambient_key
}

/// A sensor proxy's `HasAmbientLight`: false without an owner (the
/// daemon left) or without the property.
fn has_light(proxy: &gio::DBusProxy) -> bool {
    proxy.name_owner().is_some()
        && proxy
            .cached_property("HasAmbientLight")
            .and_then(|value| value.get::<bool>())
            .unwrap_or(false)
}

/// Settings for `schema` with `key`, when both are installed.
fn settings_with(schema: &str, key: &str) -> Option<gio::Settings> {
    let source = gio::SettingsSchemaSource::default()?;
    source
        .lookup(schema, true)?
        .has_key(key)
        .then(|| gio::Settings::new(schema))
}

/// Add the menu arrow to the brightness `row` and the switch to `menu`.
/// Both live for the session.
pub fn install(row: &gtk::Box, menu: &crate::QsMenu) {
    let arrow = gtk::ToggleButton::new();
    arrow.set_icon_name("go-next-symbolic");
    arrow.add_css_class("qs-slider-menu-button");
    arrow.update_property(&[gtk::accessible::Property::Label(ARROW_LABEL)]);
    arrow.set_visible(false);
    {
        let motion = menu.motion.clone();
        arrow.connect_toggled(move |a| motion.set_open(a.is_active()));
    }
    {
        let arrow = arrow.clone();
        menu.revealer.connect_visible_notify(move |r| {
            if arrow.is_active() != r.is_visible() {
                arrow.set_active(r.is_visible());
            }
        });
    }
    row.append(&arrow);
    {
        let arrow = arrow.downgrade();
        crate::on_popup_menu_key(row, move || {
            arrow
                .upgrade()
                .filter(|arrow| arrow.is_visible())
                .map(|arrow| arrow.set_active(true))
                .is_some()
        });
    }

    // GNOME's PopupSwitchMenuItem: the label, then the switch.
    let item = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    item.add_css_class("qs-menu-item");
    let label = gtk::Label::new(Some(SWITCH_LABEL));
    label.set_hexpand(true);
    label.set_xalign(0.0);
    item.append(&label);
    let switch = gtk::Switch::new();
    switch.set_valign(gtk::Align::Center);
    switch.update_property(&[gtk::accessible::Property::Label(SWITCH_LABEL)]);
    crate::status_shapes::mark(&switch);
    item.append(&switch);
    menu.section.append(&item);

    let tuna = settings_with(SCHEMA, KEY);
    let power = settings_with(POWER_SCHEMA, AMBIENT_KEY);
    if let Some(power) = power.as_ref() {
        // The switch and gsd's key follow each other.
        power
            .bind(AMBIENT_KEY, &switch, "active")
            .flags(gio::SettingsBindFlags::DEFAULT)
            .build();
    } else {
        switch.set_sensitive(false);
    }

    let light = Rc::new(Cell::new(false));
    let sync: Rc<dyn Fn()> = {
        let (arrow, light, tuna) = (arrow.clone(), light.clone(), tuna.clone());
        let ambient_key = power.is_some();
        Rc::new(move || {
            let enabled = tuna.as_ref().is_some_and(|s| s.boolean(KEY));
            let offered = menu_offered(enabled, light.get(), ambient_key);
            if !offered && arrow.is_active() {
                arrow.set_active(false);
            }
            arrow.set_visible(offered);
        })
    };
    if let Some(tuna) = tuna.as_ref() {
        let sync = sync.clone();
        tuna.connect_changed(Some(KEY), move |_, _| sync());
    }

    // iio-sensor-proxy on the system bus, as gnome-shell!4461's
    // BrightnessManager watches it: the property and the owner.
    {
        let (light, sync) = (light.clone(), sync.clone());
        gio::DBusProxy::for_bus(
            gio::BusType::System,
            gio::DBusProxyFlags::NONE,
            None,
            SENSOR_NAME,
            SENSOR_PATH,
            SENSOR_IFACE,
            gio::Cancellable::NONE,
            move |result| {
                let proxy = match result {
                    Ok(proxy) => proxy,
                    Err(e) => {
                        eprintln!("tuna-shell-gtk: auto brightness: no sensor proxy: {e}");
                        return;
                    }
                };
                let update = {
                    let (light, sync) = (light.clone(), sync.clone());
                    move |proxy: &gio::DBusProxy| {
                        light.set(has_light(proxy));
                        sync();
                    }
                };
                update(&proxy);
                {
                    let (update, weak) = (update.clone(), proxy.downgrade());
                    proxy.connect_local("g-properties-changed", false, move |_| {
                        if let Some(proxy) = weak.upgrade() {
                            update(&proxy);
                        }
                        None
                    });
                }
                proxy.connect_notify_local(Some("g-name-owner"), move |proxy, _| update(proxy));
                // The proxy (and its signals) live for the session.
                std::mem::forget(proxy);
            },
        );
    }
    sync();
    // The settings objects carry the bindings and signals.
    std::mem::forget(tuna);
    std::mem::forget(power);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_needs_the_key_a_sensor_and_gsd() {
        assert!(menu_offered(true, true, true));
        // Off by default: GNOME 51's slider has no such menu.
        assert!(!menu_offered(false, true, true));
        // No light sensor: nothing to switch, as gnome-shell!4461.
        assert!(!menu_offered(true, false, true));
        // No gsd-power key to write: hidden rather than inert.
        assert!(!menu_offered(true, true, false));
    }

    #[test]
    fn the_schema_ships_the_key_off() {
        let xml = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        let schema = xml
            .split("<schema id=\"org.tuna.shell.quick-settings\"")
            .nth(1)
            .and_then(|rest| rest.split("</schema>").next())
            .expect("org.tuna.shell.quick-settings schema");
        let key = schema
            .split("<key name=\"auto-brightness\" type=\"b\">")
            .nth(1)
            .expect("auto-brightness key");
        assert!(key.trim_start().starts_with("<default>false</default>"));
    }
}
