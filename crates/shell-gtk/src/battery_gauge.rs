//! The battery gauge from GNOME Design's battery status mockup: ahead of
//! GNOME, off by default (#1724).
//!
//! os-mockups `battery-status/battery-status.png` ("A larger, more
//! dynamic indicator for battery level", restyled 2026-07-29, and named
//! again in "GNOME Shell Design Dreams", 2026-08-11) replaces the
//! Adwaita battery icons with a wider gauge drawn from the charge:
//!
//! - charging: green, with a bolt over it;
//! - discharging: the panel's foreground colour;
//! - low: a warning colour;
//! - very low: a red "!" in the outline;
//! - critical: the whole indicator red, outline and "!".
//!
//! No GNOME code exists. With `org.tuna.shell.panel battery-gauge` on,
//! the panel's battery and the quick-settings battery pill draw this
//! gauge in place of the Adwaita icon; off (the default) is GNOME 51.
//! The mockup gives no thresholds, only examples (15 % low, 5 % almost
//! empty, 1 % power off soon); Tuna uses 20, 10 and 5 %.

use std::cell::Cell;
use std::f64::consts::PI;
use std::rc::Rc;

use gio::prelude::*;
use gtk4 as gtk;
use gtk4::prelude::*;
use libadwaita as adw;

use crate::battery::{Battery, CHARGING, EMPTY, FULLY_CHARGED};

/// Tuna's switch for the gauge.
pub const SCHEMA: &str = "org.tuna.shell.panel";
pub const KEY: &str = "battery-gauge";
const A11Y_INTERFACE_SCHEMA: &str = "org.gnome.desktop.a11y.interface";
const HIGH_CONTRAST_KEY: &str = "high-contrast";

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Normal,
    Low,
    VeryLow,
    Critical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColourRole {
    Foreground,
    Success,
    Warning,
    Error,
}

/// Resolved colours used to draw the gauge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub fg: (f64, f64, f64),
    pub bg: (f64, f64, f64, f64),
    pub success: (f64, f64, f64),
    pub warning: (f64, f64, f64),
    pub error: (f64, f64, f64),
}

fn relative_luminance((r, g, b): (f64, f64, f64)) -> f64 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn approx_eq(a: (f64, f64, f64), b: (f64, f64, f64)) -> bool {
    (a.0 - b.0).abs() < 1e-4 && (a.1 - b.1).abs() < 1e-4 && (a.2 - b.2).abs() < 1e-4
}

impl Palette {
    /// Standard mockup palette on the panel with foreground colour `fg`.
    pub fn standard(fg: (f64, f64, f64)) -> Self {
        Self {
            fg,
            bg: (0.0, 0.0, 0.0, 0.7),
            success: GREEN,
            warning: YELLOW,
            error: RED,
        }
    }

    /// High-contrast palette resolved from the system theme colours, falling
    /// back to `fg` and an opaque contrasting background when absent.
    pub fn high_contrast(
        fg: (f64, f64, f64),
        bg: Option<(f64, f64, f64)>,
        success: Option<(f64, f64, f64)>,
        warning: Option<(f64, f64, f64)>,
        error: Option<(f64, f64, f64)>,
    ) -> Self {
        let bg_rgb = bg.filter(|c| !approx_eq(*c, fg)).unwrap_or_else(|| {
            if relative_luminance(fg) > 0.5 {
                (0.0, 0.0, 0.0)
            } else {
                (1.0, 1.0, 1.0)
            }
        });
        Self {
            fg,
            bg: (bg_rgb.0, bg_rgb.1, bg_rgb.2, 1.0),
            success: success.unwrap_or(fg),
            warning: warning.unwrap_or(fg),
            error: error.unwrap_or(fg),
        }
    }

    pub fn resolve(&self, role: ColourRole) -> (f64, f64, f64) {
        match role {
            ColourRole::Foreground => self.fg,
            ColourRole::Success => self.success,
            ColourRole::Warning => self.warning,
            ColourRole::Error => self.error,
        }
    }
}

/// What the gauge shows for a battery.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub level: Level,
    pub charging: bool,
    /// How full the bar is, 0 to 1.
    pub fill: f64,
}

impl Look {
    pub fn of(battery: &Battery) -> Self {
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
        }
    }

    pub fn fill_role(&self) -> ColourRole {
        if self.charging {
            return ColourRole::Success;
        }
        match self.level {
            Level::Normal => ColourRole::Foreground,
            Level::Low => ColourRole::Warning,
            Level::VeryLow | Level::Critical => ColourRole::Error,
        }
    }

    pub fn outline_role(&self) -> ColourRole {
        if self.level == Level::Critical && !self.charging {
            ColourRole::Error
        } else {
            ColourRole::Foreground
        }
    }

    /// The bar's colour, or the "!"'s while it [`Look::warns`]; `None`
    /// is the foreground colour.
    pub fn fill_colour(&self) -> Option<(f64, f64, f64)> {
        match self.fill_role() {
            ColourRole::Foreground => None,
            ColourRole::Success => Some(GREEN),
            ColourRole::Warning => Some(YELLOW),
            ColourRole::Error => Some(RED),
        }
    }

    /// The outline's colour; `None` is the foreground colour.
    pub fn outline_colour(&self) -> Option<(f64, f64, f64)> {
        (self.outline_role() == ColourRole::Error).then_some(RED)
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

/// A gauge beside (in place of, while on) a battery icon.
pub struct Gauge {
    pub area: gtk::DrawingArea,
    icon: gtk::Image,
    look: Rc<Cell<Option<Look>>>,
    _a11y: Option<gio::Settings>,
}

fn rgba_rgb(c: gtk::gdk::RGBA) -> (f64, f64, f64) {
    (
        f64::from(c.red()),
        f64::from(c.green()),
        f64::from(c.blue()),
    )
}

fn colour_probe(parent: &gtk::Box, class: &str) -> gtk::Box {
    let probe = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    probe.add_css_class("tuna-colour-probe");
    probe.add_css_class(class);
    probe.set_accessible_role(gtk::AccessibleRole::Presentation);
    probe.set_can_target(false);
    probe.set_visible(false);
    parent.append(&probe);
    probe
}

fn high_contrast_enabled(a11y: Option<&gio::Settings>) -> bool {
    let gsettings = a11y.is_some_and(|s| {
        s.settings_schema()
            .is_some_and(|schema| schema.has_key(HIGH_CONTRAST_KEY))
            && s.boolean(HIGH_CONTRAST_KEY)
    });
    gsettings || adw::StyleManager::default().is_high_contrast()
}

fn sync_high_contrast(area: &gtk::DrawingArea, a11y: Option<&gio::Settings>) -> bool {
    let hc = high_contrast_enabled(a11y);
    if hc {
        area.add_css_class("high-contrast");
    } else {
        area.remove_css_class("high-contrast");
    }
    hc
}

impl Gauge {
    /// A gauge right after `icon` in `parent`, hidden until [`Gauge::show`].
    pub fn beside(parent: &gtk::Box, icon: &gtk::Image) -> Rc<Self> {
        let area = gtk::DrawingArea::new();
        area.set_content_width(WIDTH);
        area.set_content_height(HEIGHT);
        area.set_valign(gtk::Align::Center);
        area.add_css_class("tuna-battery-gauge");
        area.set_accessible_role(gtk::AccessibleRole::Img);
        area.set_visible(false);
        parent.insert_child_after(&area, Some(icon));
        let probe_bg = colour_probe(parent, "bg");
        let probe_success = colour_probe(parent, "success");
        let probe_warning = colour_probe(parent, "warning");
        let probe_error = colour_probe(parent, "error");
        let a11y = crate::settings(A11Y_INTERFACE_SCHEMA);
        sync_high_contrast(&area, a11y.as_ref());
        if let Some(a11y_ref) = &a11y {
            if a11y_ref
                .settings_schema()
                .is_some_and(|schema| schema.has_key(HIGH_CONTRAST_KEY))
            {
                let area_weak = area.downgrade();
                a11y_ref.connect_changed(Some(HIGH_CONTRAST_KEY), move |s, _| {
                    if let Some(area) = area_weak.upgrade() {
                        sync_high_contrast(&area, Some(s));
                        area.queue_draw();
                    }
                });
            }
        }
        {
            let area_weak = area.downgrade();
            let a11y_hc = a11y.clone();
            adw::StyleManager::default().connect_high_contrast_notify(move |_| {
                if let Some(area) = area_weak.upgrade() {
                    sync_high_contrast(&area, a11y_hc.as_ref());
                    area.queue_draw();
                }
            });
        }
        let look: Rc<Cell<Option<Look>>> = Rc::default();
        {
            let look = look.clone();
            let a11y_draw = a11y.clone();
            area.set_draw_func(move |area, cr, w, h| {
                if let Some(look) = look.get() {
                    let fg = rgba_rgb(area.color());
                    let palette = if sync_high_contrast(area, a11y_draw.as_ref()) {
                        Palette::high_contrast(
                            fg,
                            Some(rgba_rgb(probe_bg.color())),
                            Some(rgba_rgb(probe_success.color())),
                            Some(rgba_rgb(probe_warning.color())),
                            Some(rgba_rgb(probe_error.color())),
                        )
                    } else {
                        Palette::standard(fg)
                    };
                    let rtl = area.direction() == gtk::TextDirection::Rtl;
                    draw(cr, f64::from(w), f64::from(h), &look, &palette, rtl);
                }
            });
        }
        Rc::new(Self {
            area,
            icon: icon.clone(),
            look,
            _a11y: a11y,
        })
    }

    /// Show `battery` as a gauge (`on`) or leave the icon (off).
    pub fn show(&self, battery: &Battery, on: bool, name: &str) {
        self.area.set_visible(on);
        self.icon.set_visible(!on);
        if on {
            let look = Look::of(battery);
            if self.look.get() != Some(look) {
                self.look.set(Some(look));
                self.area.queue_draw();
            }
            self.area
                .update_property(&[gtk::accessible::Property::Label(name)]);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Geometry {
    bx: f64,
    by: f64,
    bw: f64,
    bh: f64,
    nub_x: f64,
    bar_x: f64,
    bar_w: f64,
    cx: f64,
    cy: f64,
}

impl Geometry {
    fn compute(w: f64, h: f64, look: &Look, rtl: bool) -> Self {
        let (by, bw, bh) = ((h - 11.0) / 2.0, w - 5.0, 11.0);
        let inner = bw - 5.0;
        let bar_w = if look.warns() {
            0.0
        } else {
            look.bar_width(inner)
        };
        let (bx, nub_x, bar_x) = if rtl {
            let bx = 4.0;
            (bx, 1.0, bx + bw - 2.5 - bar_w)
        } else {
            let bx = 1.0;
            (bx, bx + bw + 1.0, bx + 2.5)
        };
        Self {
            bx,
            by,
            bw,
            bh,
            nub_x,
            bar_x,
            bar_w,
            cx: bx + bw / 2.0,
            cy: by + bh / 2.0,
        }
    }
}

fn rounded(cr: &gtk::cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI / 2.0);
    cr.arc(x + r, y + h - r, r, PI / 2.0, PI);
    cr.arc(x + r, y + r, r, PI, 3.0 * PI / 2.0);
    cr.close_path();
}

/// Draw the gauge into a `w` x `h` area using `palette`.
fn draw(cr: &gtk::cairo::Context, w: f64, h: f64, look: &Look, palette: &Palette, rtl: bool) {
    let set = |c: (f64, f64, f64)| cr.set_source_rgb(c.0, c.1, c.2);
    let geom = Geometry::compute(w, h, look, rtl);
    // Body: a rounded rectangle with a nub on the trailing side.
    set(palette.resolve(look.outline_role()));
    cr.set_line_width(1.5);
    rounded(
        cr,
        geom.bx + 0.75,
        geom.by + 0.75,
        geom.bw - 1.5,
        geom.bh - 1.5,
        3.0,
    );
    let _ = cr.stroke();
    rounded(cr, geom.nub_x, geom.by + 3.5, 2.0, geom.bh - 7.0, 1.0);
    let _ = cr.fill();
    // The bar, inset by 2.5 px. Very low and critical show the "!"
    // instead, as the mockup draws them.
    if geom.bar_w > 0.0 {
        set(palette.resolve(look.fill_role()));
        rounded(
            cr,
            geom.bar_x,
            geom.by + 2.5,
            geom.bar_w,
            geom.bh - 5.0,
            1.5,
        );
        let _ = cr.fill();
    }
    if look.charging {
        // A bolt over the bar, edged in the background colour so it reads on green.
        cr.move_to(geom.cx + 1.5, geom.cy - 5.0);
        cr.line_to(geom.cx - 3.0, geom.cy + 1.0);
        cr.line_to(geom.cx - 0.2, geom.cy + 1.0);
        cr.line_to(geom.cx - 1.5, geom.cy + 5.0);
        cr.line_to(geom.cx + 3.0, geom.cy - 1.0);
        cr.line_to(geom.cx + 0.2, geom.cy - 1.0);
        cr.close_path();
        set(palette.fg);
        let _ = cr.fill_preserve();
        let (br, bg, bb, ba) = palette.bg;
        cr.set_source_rgba(br, bg, bb, ba);
        cr.set_line_width(0.8);
        let _ = cr.stroke();
    } else if look.warns() {
        // An error "!".
        set(palette.error);
        cr.rectangle(geom.cx - 0.9, geom.cy - 3.5, 1.8, 4.5);
        let _ = cr.fill();
        cr.rectangle(geom.cx - 0.9, geom.cy + 2.0, 1.8, 1.6);
        let _ = cr.fill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battery::{DISCHARGING, PENDING_CHARGE};

    fn at(percentage: f64, state: u32) -> Look {
        Look::of(&Battery {
            percentage,
            state,
            ..Battery::default()
        })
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
    fn high_contrast_palette_uses_system_colours() {
        let fg = (0.95, 0.95, 0.95);
        let bg = (0.05, 0.05, 0.05);
        let success = (0.56, 0.94, 0.64);
        let warning = (0.97, 0.89, 0.36);
        let error = (1.0, 0.48, 0.39);
        let palette =
            Palette::high_contrast(fg, Some(bg), Some(success), Some(warning), Some(error));
        assert_eq!(palette.fg, fg);
        assert_eq!(palette.bg, (bg.0, bg.1, bg.2, 1.0));
        assert_eq!(palette.resolve(at(37.0, CHARGING).fill_role()), success);
        assert_eq!(palette.resolve(at(60.0, DISCHARGING).fill_role()), fg);
        assert_eq!(palette.resolve(at(15.0, DISCHARGING).fill_role()), warning);
        assert_eq!(palette.resolve(at(8.0, DISCHARGING).fill_role()), error);
        assert_eq!(palette.resolve(at(8.0, DISCHARGING).outline_role()), fg);
        assert_eq!(palette.resolve(at(3.0, DISCHARGING).outline_role()), error);
    }

    #[test]
    fn high_contrast_palette_falls_back_when_system_colours_missing() {
        let light_fg = (1.0, 1.0, 1.0);
        let dark_bg_fallback = Palette::high_contrast(light_fg, Some(light_fg), None, None, None);
        assert_eq!(dark_bg_fallback.bg, (0.0, 0.0, 0.0, 1.0));
        assert_eq!(dark_bg_fallback.success, light_fg);
        assert_eq!(dark_bg_fallback.warning, light_fg);
        assert_eq!(dark_bg_fallback.error, light_fg);

        let dark_fg = (0.0, 0.0, 0.0);
        let light_bg_fallback = Palette::high_contrast(dark_fg, None, None, None, None);
        assert_eq!(light_bg_fallback.bg, (1.0, 1.0, 1.0, 1.0));
    }

    #[test]
    fn rtl_geometry_mirrors_body_and_bar() {
        let half = at(50.0, DISCHARGING);
        let ltr = Geometry::compute(f64::from(WIDTH), f64::from(HEIGHT), &half, false);
        let rtl = Geometry::compute(f64::from(WIDTH), f64::from(HEIGHT), &half, true);
        assert_eq!(ltr.nub_x, 23.0);
        assert_eq!(ltr.bar_x, 3.5);
        assert_eq!(ltr.bar_w, 8.0);
        // RTL places the nub on the leading (left) edge and grows the bar from the right.
        assert_eq!(rtl.nub_x, 1.0);
        assert_eq!(rtl.bx, 4.0);
        assert_eq!(rtl.bar_w, 8.0);
        assert_eq!(rtl.bar_x + rtl.bar_w, rtl.bx + rtl.bw - 2.5);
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
