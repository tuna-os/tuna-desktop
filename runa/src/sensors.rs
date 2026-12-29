//! What a tablet's and a laptop's sensors do by themselves, and the switches for it in quick
//! settings: the screen turns with the device, and its light follows the room's.

use std::cell::Cell;
use std::rc::Rc;

use gio::prelude::*;
use tuna_shell_control::gsettings::{TOUCHSCREEN_SCHEMA, settings};

use crate::core::has;
use crate::session::{Cmd, Quick, QuickMenu, QuickRow};
use crate::words::{tr, trs};

const LOCK: &str = "orientation-lock";
/// Tuna's own, off unless the user turns it on: GNOME has no such switch yet.
const OFFERED: &str = "auto-brightness";
/// GNOME's settings daemon follows it.
const AMBIENT: &str = "ambient-enabled";
/// The button of the brightness slider's menu.
pub const BRIGHTNESS_MENU: &str = "brightness-menu";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Follow {
    /// The screen turns with the device.
    Rotation(bool),
    /// The brightness goes with the light in the room.
    Light(bool),
}

pub struct Sensors {
    touch: Option<gio::Settings>,
    offered: Option<gio::Settings>,
    power: Option<gio::Settings>,
    /// The compositor would turn the screen: there is an accelerometer, and no keyboard in use.
    turns: Cell<bool>,
    /// There is a light sensor.
    light: Cell<bool>,
}

fn with(schema: &str, key: &str) -> Option<gio::Settings> {
    settings(schema).filter(|s| has(s, key))
}

/// Tells of a yes or no of a service whenever it changes, and no while nobody is there to ask.
fn ask(
    bus: gio::BusType,
    (name, path): (&'static str, &'static str),
    property: &'static str,
    told: impl Fn(bool) + Clone + 'static,
) {
    glib::spawn_future_local(async move {
        let flags = gio::DBusProxyFlags::DO_NOT_AUTO_START;
        let proxy = gio::DBusProxy::for_bus_future(bus, flags, None, name, path, name).await;
        let Ok(proxy) = proxy else { return };
        let look = move |proxy: &gio::DBusProxy| {
            let value = proxy.name_owner().and(proxy.cached_property(property));
            told(value.and_then(|v| v.get()) == Some(true));
        };
        look(&proxy);
        let changed = look.clone();
        proxy.connect_local("g-properties-changed", false, move |values| {
            if let Ok(proxy) = values[0].get::<gio::DBusProxy>() {
                changed(&proxy);
            }
            None
        });
        proxy.connect_notify_local(Some("g-name-owner"), move |proxy, _| look(proxy));
        // It tells for as long as it lives, which is as long as the shell does.
        std::mem::forget(proxy);
    });
}

impl Sensors {
    /// `changed` runs whenever something here may differ.
    pub fn start(changed: impl Fn() + Clone + 'static) -> Rc<Self> {
        let sensors = Rc::new(Self {
            touch: with(TOUCHSCREEN_SCHEMA, LOCK),
            offered: with("org.tuna.shell.quick-settings", OFFERED),
            power: with("org.gnome.settings-daemon.plugins.power", AMBIENT),
            turns: Cell::default(),
            light: Cell::default(),
        });
        let all = [&sensors.touch, &sensors.offered, &sensors.power];
        for settings in all.into_iter().flatten() {
            let changed = changed.clone();
            settings.connect_changed(None, move |_, _| changed());
        }
        let follow = |of: fn(&Self) -> &Cell<bool>| {
            let (sensors, changed) = (sensors.clone(), changed.clone());
            move |on| {
                if of(&sensors).replace(on) != on {
                    changed();
                }
            }
        };
        let displays = (
            "org.gnome.Mutter.DisplayConfig",
            "/org/gnome/Mutter/DisplayConfig",
        );
        ask(
            gio::BusType::Session,
            displays,
            "PanelOrientationManaged",
            follow(|s| &s.turns),
        );
        let proxy = ("net.hadess.SensorProxy", "/net/hadess/SensorProxy");
        ask(
            gio::BusType::System,
            proxy,
            "HasAmbientLight",
            follow(|s| &s.light),
        );
        sensors
    }

    /// GNOME's Auto Rotate, where the screen can turn.
    pub fn rotation(&self) -> Option<Quick> {
        let touch = self.touch.as_ref().filter(|_| self.turns.get())?;
        Some(rotation(!touch.boolean(LOCK)))
    }

    /// Whether the screen is locked in its orientation, where it can turn.
    pub fn orientation_locked(&self) -> Option<bool> {
        let touch = self.touch.as_ref().filter(|_| self.turns.get())?;
        Some(touch.boolean(LOCK))
    }

    /// What the brightness slider's menu has in it, where there is a sensor for it.
    pub fn brightness(&self) -> Option<QuickMenu> {
        let offered = self.offered.as_ref().filter(|_| self.light.get())?;
        let power = self.power.as_ref().filter(|_| offered.boolean(OFFERED))?;
        Some(brightness(power.boolean(AMBIENT)))
    }

    pub fn follow(&self, what: Follow) {
        let written = match what {
            // As GNOME, not while nothing turns.
            Follow::Rotation(on) => {
                let touch = self.touch.as_ref().filter(|_| self.turns.get());
                touch.map(|s| s.set_boolean(LOCK, !on))
            }
            Follow::Light(on) => self.power.as_ref().map(|s| s.set_boolean(AMBIENT, on)),
        };
        if let Some(Err(e)) = written {
            eprintln!("runa-tuna: {what:?}: {e}");
        }
    }
}

pub fn rotation_name() -> &'static str {
    trs("Auto Rotate")
}

fn rotation(on: bool) -> Quick {
    let icon = match on {
        true => "rotation-allowed-symbolic",
        false => "rotation-locked-symbolic",
    };
    Quick {
        key: "auto-rotate",
        title: rotation_name(),
        subtitle: None,
        icon: icon.into(),
        on,
        cmd: Cmd::Follow(Follow::Rotation(!on)),
        menu: None,
    }
}

fn brightness(on: bool) -> QuickMenu {
    QuickMenu {
        icon: "display-brightness-symbolic".into(),
        title: tr("Brightness"),
        rows: vec![QuickRow {
            label: "Automatic Screen Brightness".into(),
            switch: Some(on),
            cmd: Some(Cmd::Follow(Follow::Light(!on))),
            ..QuickRow::default()
        }],
        ..QuickMenu::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panel::system_menu;
    use crate::session::{Level, Session};
    use crate::tests::{menu, session};

    fn with_sensors(turns: bool, light: bool) -> Session {
        Session {
            more: vec![rotation(turns)],
            brightness: Some(Level {
                icon: "display-brightness-symbolic".into(),
                percent: 50.0,
                limit: 100.0,
                muted: false,
            }),
            brightness_menu: Some(brightness(light)),
            ..session()
        }
    }

    #[test]
    fn auto_rotate_is_on_while_the_screen_is_not_locked() {
        for on in [true, false] {
            let mut m = menu(system_menu, with_sensors(on, false));
            assert!(m.read().contains("Auto Rotate"));
            let sent = m.click("auto-rotate");
            assert_eq!(sent, [Cmd::Follow(Follow::Rotation(!on))]);
        }
    }

    #[test]
    fn the_brightness_menu_has_a_switch() {
        for on in [true, false] {
            let mut m = menu(system_menu, with_sensors(true, on));
            assert!(!m.read().contains("Automatic Screen Brightness"));
            m.click(BRIGHTNESS_MENU);
            assert!(m.read().contains("Automatic Screen Brightness"));
            let sent = m.click("brightness-menu-0");
            assert_eq!(sent, [Cmd::Follow(Follow::Light(!on))]);
        }
        let plain = Session {
            brightness_menu: None,
            ..with_sensors(true, true)
        };
        let m = menu(system_menu, plain);
        assert!(m.runtime.find(BRIGHTNESS_MENU).is_none());
    }
}
