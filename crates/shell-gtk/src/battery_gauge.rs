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

use gtk4 as gtk;
use gtk4::prelude::*;

use crate::battery::Battery;
pub use crate::battery_gauge_rules::{Look, HEIGHT, KEY, SCHEMA, WIDTH};

/// A gauge beside (in place of, while on) a battery icon.
pub struct Gauge {
    pub area: gtk::DrawingArea,
    icon: gtk::Image,
    look: Rc<Cell<Option<Look>>>,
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
        let look: Rc<Cell<Option<Look>>> = Rc::default();
        {
            let look = look.clone();
            area.set_draw_func(move |area, cr, w, h| {
                if let Some(look) = look.get() {
                    let fg = area.color();
                    draw(
                        cr,
                        f64::from(w),
                        f64::from(h),
                        &look,
                        (
                            f64::from(fg.red()),
                            f64::from(fg.green()),
                            f64::from(fg.blue()),
                        ),
                    );
                }
            });
        }
        Rc::new(Self {
            area,
            icon: icon.clone(),
            look,
        })
    }

    /// Show `battery` as a gauge (`on`) or leave the icon (off).
    pub fn show(&self, battery: &Battery, on: bool, name: &str) {
        self.area.set_visible(on);
        self.icon.set_visible(!on);
        if on {
            let look = Look::of(battery, high_contrast());
            if self.look.get() != Some(look) {
                self.look.set(Some(look));
                self.area.queue_draw();
            }
            self.area
                .update_property(&[gtk::accessible::Property::Label(name)]);
        }
    }
}

/// GNOME's high contrast switch.
pub const A11Y_SCHEMA: &str = "org.gnome.desktop.a11y.interface";
pub const HIGH_CONTRAST_KEY: &str = "high-contrast";

fn high_contrast() -> bool {
    crate::settings(A11Y_SCHEMA).is_some_and(|s| {
        s.settings_schema()
            .is_some_and(|schema| schema.has_key(HIGH_CONTRAST_KEY))
            && s.boolean(HIGH_CONTRAST_KEY)
    })
}

fn rounded(cr: &gtk::cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI / 2.0);
    cr.arc(x + r, y + h - r, r, PI / 2.0, PI);
    cr.arc(x + r, y + r, r, PI, 3.0 * PI / 2.0);
    cr.close_path();
}

/// Draw the gauge into a `w` x `h` area with foreground colour `fg`.
fn draw(cr: &gtk::cairo::Context, w: f64, h: f64, look: &Look, fg: (f64, f64, f64)) {
    let set = |c: (f64, f64, f64)| cr.set_source_rgb(c.0, c.1, c.2);
    // Body: a rounded rectangle with a nub on the right.
    let (bx, by, bh) = (1.0, (h - 11.0) / 2.0, 11.0);
    let bw = w - 5.0;
    set(look.outline_colour().unwrap_or(fg));
    cr.set_line_width(1.5);
    rounded(cr, bx + 0.75, by + 0.75, bw - 1.5, bh - 1.5, 3.0);
    let _ = cr.stroke();
    rounded(cr, bx + bw + 1.0, by + 3.5, 2.0, bh - 7.0, 1.0);
    let _ = cr.fill();
    // The bar, inset by 2.5 px. Very low and critical show the "!"
    // instead, as the mockup draws them.
    let inner = bw - 5.0;
    let bar = if look.warns() {
        0.0
    } else {
        look.bar_width(inner)
    };
    if bar > 0.0 {
        set(look.fill_colour().unwrap_or(fg));
        rounded(cr, bx + 2.5, by + 2.5, bar, bh - 5.0, 1.5);
        let _ = cr.fill();
    }
    let (cx, cy) = (bx + bw / 2.0, by + bh / 2.0);
    if look.charging {
        // A bolt over the bar, edged in black so it reads on green.
        cr.move_to(cx + 1.5, cy - 5.0);
        cr.line_to(cx - 3.0, cy + 1.0);
        cr.line_to(cx - 0.2, cy + 1.0);
        cr.line_to(cx - 1.5, cy + 5.0);
        cr.line_to(cx + 3.0, cy - 1.0);
        cr.line_to(cx + 0.2, cy - 1.0);
        cr.close_path();
        set(fg);
        let _ = cr.fill_preserve();
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.7);
        cr.set_line_width(0.8);
        let _ = cr.stroke();
    } else if look.warns() {
        // A red "!".
        set(look.fill_colour().unwrap_or(fg));
        cr.rectangle(cx - 0.9, cy - 3.5, 1.8, 4.5);
        let _ = cr.fill();
        cr.rectangle(cx - 0.9, cy + 2.0, 1.8, 1.6);
        let _ = cr.fill();
    }
}
