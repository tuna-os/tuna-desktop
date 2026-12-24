//! What the battery gauge (`battery_gauge`, #1724) shows for a charge:
//! its thresholds, colours and size, without GTK. Runa includes this file
//! too.

use crate::battery::{Battery, CHARGING, EMPTY, FULLY_CHARGED};

/// Tuna's switch for the gauge.
pub const SCHEMA: &str = "org.tuna.shell.panel";
pub const KEY: &str = "battery-gauge";

/// At or below these percentages, discharging: low, very low, critical.
pub const LOW: f64 = 20.0;
pub const VERY_LOW: f64 = 10.0;
pub const CRITICAL: f64 = 5.0;

/// The gauge's size: wider than a 16 px status icon, as in the mockup.
pub const WIDTH: i32 = 26;
pub const HEIGHT: i32 = 16;

/// Adwaita's palette on the dark panel (green 2, yellow 3, red 2).
pub const GREEN: (f64, f64, f64) = (
    0x57 as f64 / 255.0,
    0xe3 as f64 / 255.0,
    0x89 as f64 / 255.0,
);
pub const YELLOW: (f64, f64, f64) = (
    0xf6 as f64 / 255.0,
    0xd3 as f64 / 255.0,
    0x2d as f64 / 255.0,
);
pub const RED: (f64, f64, f64) = (
    0xed as f64 / 255.0,
    0x33 as f64 / 255.0,
    0x3b as f64 / 255.0,
);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Level {
    #[default]
    Normal,
    Low,
    VeryLow,
    Critical,
}

/// What the gauge shows for a battery.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Look {
    pub level: Level,
    pub charging: bool,
    /// How full the bar is, 0 to 1.
    pub fill: f64,
    /// High contrast: system colours only, no green, yellow or red.
    pub high_contrast: bool,
}

impl Look {
    pub fn of(battery: &Battery, high_contrast: bool) -> Self {
        let percentage = battery.percentage.clamp(0.0, 100.0);
        let charging = battery.state == CHARGING;
        let fill = if battery.state == FULLY_CHARGED {
            1.0
        } else {
            percentage / 100.0
        };
        let level = if charging || battery.state == FULLY_CHARGED {
            Level::Normal
        } else if battery.state == EMPTY || percentage <= CRITICAL {
            Level::Critical
        } else if percentage <= VERY_LOW {
            Level::VeryLow
        } else if percentage <= LOW {
            Level::Low
        } else {
            Level::Normal
        };
        Self {
            level,
            charging,
            fill,
            high_contrast,
        }
    }

    /// The bar's colour, or the "!"'s while it [`Look::warns`]; `None`
    /// is the foreground colour.
    pub fn fill_colour(&self) -> Option<(f64, f64, f64)> {
        if self.high_contrast {
            return None;
        }
        if self.charging {
            return Some(GREEN);
        }
        match self.level {
            Level::Normal => None,
            Level::Low => Some(YELLOW),
            Level::VeryLow | Level::Critical => Some(RED),
        }
    }

    /// The outline's colour; `None` is the foreground colour.
    pub fn outline_colour(&self) -> Option<(f64, f64, f64)> {
        (self.level == Level::Critical && !self.charging && !self.high_contrast).then_some(RED)
    }

    /// Very low and critical carry a "!".
    pub fn warns(&self) -> bool {
        !self.charging && matches!(self.level, Level::VeryLow | Level::Critical)
    }

    /// The bar's width inside a body `inner` pixels wide: a charge that
    /// is not zero always shows at least two pixels.
    pub fn bar_width(&self, inner: f64) -> f64 {
        if self.fill <= 0.0 {
            0.0
        } else {
            (inner * self.fill).clamp(2.0, inner)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battery::{DISCHARGING, PENDING_CHARGE};

    fn at(percentage: f64, state: u32) -> Look {
        Look::of(
            &Battery {
                percentage,
                state,
                ..Battery::default()
            },
            false,
        )
    }

    #[test]
    fn high_contrast_uses_system_colours_only() {
        for (percentage, state) in [
            (80.0, DISCHARGING),
            (15.0, DISCHARGING),
            (3.0, DISCHARGING),
            (50.0, CHARGING),
        ] {
            let battery = Battery {
                percentage,
                state,
                ..Battery::default()
            };
            let look = Look::of(&battery, true);
            assert_eq!((look.fill_colour(), look.outline_colour()), (None, None));
        }
        // The "!" stays, so the state is not carried by colour alone.
        assert!(Look::of(
            &Battery {
                percentage: 3.0,
                state: DISCHARGING,
                ..Battery::default()
            },
            true
        )
        .warns());
    }

    #[test]
    fn levels_follow_the_mockup() {
        assert_eq!(at(80.0, DISCHARGING).level, Level::Normal);
        assert_eq!(at(20.5, DISCHARGING).level, Level::Normal);
        assert_eq!(at(20.0, DISCHARGING).level, Level::Low);
        assert_eq!(at(15.0, DISCHARGING).level, Level::Low);
        assert_eq!(at(10.0, DISCHARGING).level, Level::VeryLow);
        assert_eq!(at(5.0, DISCHARGING).level, Level::Critical);
        assert_eq!(at(1.0, DISCHARGING).level, Level::Critical);
        assert_eq!(at(40.0, EMPTY).level, Level::Critical);
    }

    #[test]
    fn colours_and_glyphs() {
        // Discharging at normal levels: the foreground colour, no glyph.
        let normal = at(60.0, DISCHARGING);
        assert_eq!(
            (normal.fill_colour(), normal.outline_colour()),
            (None, None)
        );
        assert!(!normal.charging && !normal.warns());
        assert_eq!(at(15.0, DISCHARGING).fill_colour(), Some(YELLOW));
        let very_low = at(8.0, DISCHARGING);
        assert_eq!(very_low.fill_colour(), Some(RED));
        assert_eq!(very_low.outline_colour(), None);
        assert!(very_low.warns());
        // Critical: the whole indicator red.
        let critical = at(3.0, DISCHARGING);
        assert_eq!(critical.outline_colour(), Some(RED));
        assert!(critical.warns());
    }

    #[test]
    fn charging_is_green_with_a_bolt_whatever_the_level() {
        for percentage in [3.0, 15.0, 37.0, 99.0] {
            let look = at(percentage, CHARGING);
            assert!(look.charging);
            assert_eq!(look.fill_colour(), Some(GREEN));
            assert_eq!(look.outline_colour(), None);
            assert!(!look.warns());
        }
        // Plugged in but held by a charge threshold: not charging.
        assert!(!at(80.0, PENDING_CHARGE).charging);
        // Fully charged: a full bar in the foreground colour.
        let full = at(97.0, FULLY_CHARGED);
        assert_eq!(
            (full.fill, full.level, full.charging),
            (1.0, Level::Normal, false)
        );
    }

    #[test]
    fn the_bar_tracks_the_charge_and_never_vanishes_early() {
        assert_eq!(at(50.0, DISCHARGING).bar_width(16.0), 8.0);
        assert_eq!(at(100.0, DISCHARGING).bar_width(16.0), 16.0);
        assert_eq!(at(1.0, DISCHARGING).bar_width(16.0), 2.0);
        assert_eq!(at(0.0, DISCHARGING).bar_width(16.0), 0.0);
    }

    #[test]
    fn the_schema_ships_the_key_off() {
        let xml = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        let schema = xml
            .split("<schema id=\"org.tuna.shell.panel\"")
            .nth(1)
            .and_then(|rest| rest.split("</schema>").next())
            .expect("org.tuna.shell.panel schema");
        let key = schema
            .split("<key name=\"battery-gauge\" type=\"b\">")
            .nth(1)
            .expect("battery-gauge key");
        assert!(key.trim_start().starts_with("<default>false</default>"));
    }
}
