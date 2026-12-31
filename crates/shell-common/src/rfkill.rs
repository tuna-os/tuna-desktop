//! GNOME's Airplane Mode toggle (gnome-shell 51 `js/ui/status/rfkill.js`:
//! `RfkillManager`, `RfkillToggle` and `Indicator`), backed by
//! gnome-settings-daemon's rfkill plugin on the session bus
//! (`org.gnome.SettingsDaemon.Rfkill`).
//!
//! The toggle shows while `HasAirplaneMode && ShouldShowAirplaneMode`
//! (`show-airplane-mode`), is checked with `AirplaneMode`, and a click
//! writes `AirplaneMode = !AirplaneMode`. The panel's airplane icon shows
//! while the toggle is both visible and checked. No
//! `org.gnome.desktop.lockdown` key gates it in GNOME 51.
//!
//! GNOME 51's toggle never reads `HardwareAirplaneMode`: the manager
//! exposes it as `hw-airplane-mode`, but nothing in the 51 shell binds
//! it, so a hardware kill switch leaves the tile clickable and without
//! a subtitle. Tuna matches that and does not read the property either.
//!
//! Recorded divergence: GNOME's `_changed` notifies only for keys in the
//! changed dict, so a gsd-rfkill that exits leaves its toggle on screen
//! and one that restarts is not re-read until a property changes. Here
//! the tile hides when the daemon leaves the bus and every property is
//! re-read when it returns, as the other service tiles do.

pub const BUS_NAME: &str = "org.gnome.SettingsDaemon.Rfkill";
pub const OBJECT_PATH: &str = "/org/gnome/SettingsDaemon/Rfkill";
pub const IFACE: &str = "org.gnome.SettingsDaemon.Rfkill";
pub const PROPS: &str = "org.freedesktop.DBus.Properties";
/// Bound on every D-Bus round trip (ms), as in `services`.
pub const CALL_TIMEOUT_MS: i32 = 2000;

/// `RfkillToggle`'s title and icon; the panel indicator uses the icon too.
pub const TITLE: &str = "Airplane Mode";
pub const ICON: &str = "airplane-mode-symbolic";

/// The rfkill properties the 51 toggle reads. A property the daemon
/// does not report reads `false`, as an unset GDBusProxy property is
/// falsy in GNOME's bindings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RfkillState {
    pub airplane_mode: bool,
    pub has_airplane_mode: bool,
    pub should_show_airplane_mode: bool,
}

impl RfkillState {
    /// Read the state from a `GetAll` reply.
    pub fn from_props(props: &glib::VariantDict) -> Self {
        let flag = |key: &str| {
            props
                .lookup_value(key, None)
                .and_then(|v| v.get::<bool>())
                .unwrap_or(false)
        };
        Self {
            airplane_mode: flag("AirplaneMode"),
            has_airplane_mode: flag("HasAirplaneMode"),
            should_show_airplane_mode: flag("ShouldShowAirplaneMode"),
        }
    }

    /// `show-airplane-mode`, bound to the toggle's `visible`.
    pub fn toggle_visible(self) -> bool {
        self.has_airplane_mode && self.should_show_airplane_mode
    }

    /// `airplane-mode`, bound to the toggle's `checked`.
    pub fn toggle_checked(self) -> bool {
        self.airplane_mode
    }

    /// `Indicator._sync`: the panel icon only while airplane mode is on
    /// and the toggle is shown.
    pub fn indicator_visible(self) -> bool {
        self.toggle_visible() && self.toggle_checked()
    }

    /// The `AirplaneMode` value a click writes.
    pub fn after_click(self) -> bool {
        !self.airplane_mode
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gio::prelude::*;

    fn props(entries: &[(&str, bool)]) -> glib::VariantDict {
        let dict = glib::VariantDict::new(None);
        for (key, value) in entries {
            dict.insert_value(key, &value.to_variant());
        }
        dict
    }

    #[test]
    fn airplane_toggle_hidden_without_should_show() {
        let state = RfkillState::from_props(&props(&[
            ("HasAirplaneMode", true),
            ("ShouldShowAirplaneMode", false),
            ("AirplaneMode", true),
        ]));
        assert!(!state.toggle_visible());
        // The indicator needs a visible toggle, even with airplane mode on.
        assert!(!state.indicator_visible());
        let no_radios = RfkillState::from_props(&props(&[
            ("HasAirplaneMode", false),
            ("ShouldShowAirplaneMode", true),
        ]));
        assert!(!no_radios.toggle_visible());
        let shown = RfkillState::from_props(&props(&[
            ("HasAirplaneMode", true),
            ("ShouldShowAirplaneMode", true),
        ]));
        assert!(shown.toggle_visible());
    }

    #[test]
    fn missing_daemon_properties_hide_the_toggle() {
        let state = RfkillState::from_props(&props(&[]));
        assert_eq!(state, RfkillState::default());
        assert!(!state.toggle_visible());
        assert!(!state.indicator_visible());
    }

    #[test]
    fn airplane_toggle_checks_with_airplane_mode_and_flips_it() {
        let on = RfkillState::from_props(&props(&[
            ("HasAirplaneMode", true),
            ("ShouldShowAirplaneMode", true),
            ("AirplaneMode", true),
        ]));
        assert!(on.toggle_checked());
        assert!(on.indicator_visible());
        assert!(!on.after_click());
        let off = RfkillState {
            airplane_mode: false,
            ..on
        };
        assert!(!off.toggle_checked());
        assert!(!off.indicator_visible());
        assert!(off.after_click());
    }

    #[test]
    fn hardware_airplane_mode_leaves_the_toggle_as_gnome_51_does() {
        // GNOME 51's RfkillToggle binds only show-airplane-mode and
        // airplane-mode; a hardware kill switch changes neither the
        // toggle's visibility nor what a click writes.
        let state = RfkillState::from_props(&props(&[
            ("HasAirplaneMode", true),
            ("ShouldShowAirplaneMode", true),
            ("AirplaneMode", true),
            ("HardwareAirplaneMode", true),
        ]));
        let soft_only = RfkillState::from_props(&props(&[
            ("HasAirplaneMode", true),
            ("ShouldShowAirplaneMode", true),
            ("AirplaneMode", true),
        ]));
        assert_eq!(state, soft_only);
        assert!(state.toggle_visible());
        assert!(!state.after_click());
    }

    #[test]
    fn wrongly_typed_properties_read_as_unset() {
        let dict = glib::VariantDict::new(None);
        dict.insert_value("HasAirplaneMode", &1u32.to_variant());
        dict.insert_value("ShouldShowAirplaneMode", &true.to_variant());
        assert!(!RfkillState::from_props(&dict).toggle_visible());
    }
}
