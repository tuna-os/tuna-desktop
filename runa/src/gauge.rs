//! The battery as a gauge, for who asked for it. When it shows what is the GTK shell's
//! `battery_gauge_rules`, and so is its picture.

use adw::shell;
use gio::prelude::SettingsExt;
use rune::*;

use crate::battery_gauge_rules::{HEIGHT, KEY, Look, SCHEMA, WIDTH};
use crate::core::has;
use crate::session::Battery;
use tuna_shell_control::gsettings::settings;

const BODY: f64 = 11.0;
/// Between the outline and the bar in it.
const INSET: f64 = 2.5;

/// Whether the battery is to be shown as a gauge.
pub fn wanted() -> bool {
    settings(SCHEMA).is_some_and(|s| has(&s, KEY) && s.boolean(KEY))
}

/// Calls `changed` whenever that changes, for as long as the shell runs.
pub fn watch(changed: impl Fn() + 'static) {
    let Some(s) = settings(SCHEMA).filter(|s| has(s, KEY)) else {
        return;
    };
    // It only tells of a key that was read.
    let _ = s.boolean(KEY);
    s.connect_changed(Some(KEY), move |_, _| changed());
    std::mem::forget(s);
}

/// The battery in the top bar.
pub fn in_bar(b: &Battery) -> El {
    match b.gauge {
        true => picture(b.look).label(b.summary.clone()),
        false => shell::panel_icon(&b.icon),
    }
}

/// The battery in quick settings, with `color` for its icon and text.
pub fn pill(b: &Battery, label: &str, color: Color) -> El {
    let picture = match b.gauge {
        true => picture(b.look),
        false => adw::icon::symbolic(&b.icon, 16.0, color),
    };
    shell::quick_pill_with("battery", label, picture, &b.title, color)
}

fn picture(mut look: Look) -> El {
    look.high_contrast = shell::look().high_contrast;
    canvas(shape(&look))
        .size(WIDTH as f32, HEIGHT as f32)
        .role("image")
        .key("battery-gauge")
}

fn color(of: Option<(f64, f64, f64)>) -> Color {
    let byte = |part: f64| (part * 255.0).round() as u32;
    of.map_or(Color::WHITE, |(r, g, b)| {
        Color::srgb(byte(r) << 16 | byte(g) << 8 | byte(b))
    })
}

/// A rectangle with round corners.
fn rounded([x, y, w, h]: [f64; 4], radius: f64) -> Vec<[f32; 2]> {
    const STEPS: usize = 6;
    let corners = [
        (x + w - radius, y + radius),
        (x + w - radius, y + h - radius),
        (x + radius, y + h - radius),
        (x + radius, y + radius),
    ];
    let points = corners.into_iter().enumerate().flat_map(|(i, (x, y))| {
        (0..=STEPS).map(move |step| {
            let turn = i as f64 - 1.0 + step as f64 / STEPS as f64;
            let (sin, cos) = (turn * std::f64::consts::FRAC_PI_2).sin_cos();
            [(x + radius * cos) as f32, (y + radius * sin) as f32]
        })
    });
    points.collect()
}

fn shape(look: &Look) -> Shape {
    let (left, top) = (1.0, (f64::from(HEIGHT) - BODY) / 2.0);
    let width = f64::from(WIDTH) - 5.0;
    let (outline, fill) = (color(look.outline_colour()), color(look.fill_colour()));
    let body = rounded([left + 0.75, top + 0.75, width - 1.5, BODY - 1.5], 3.0);
    let nub = [left + width + 1.0, top + 3.5, 2.0, BODY - 7.0];
    let mut shape = Shape::new()
        .stroke_with(body, true, 1.5, LineCap::Butt, outline)
        .fill(rounded(nub, 1.0), outline);
    let bar = look.bar_width(width - 2.0 * INSET);
    if bar > 0.0 && !look.warns() {
        let at = [left + INSET, top + INSET, bar, BODY - 2.0 * INSET];
        shape = shape.fill(rounded(at, f64::min(1.5, bar / 2.0)), fill);
    }
    let (x, y) = (left + width / 2.0, top + BODY / 2.0);
    if look.charging {
        let bolt = [
            (1.5, -5.0),
            (-3.0, 1.0),
            (-0.2, 1.0),
            (-1.5, 5.0),
            (3.0, -1.0),
            (0.2, -1.0),
        ];
        let bolt = bolt.map(|(dx, dy)| [(x + dx) as f32, (y + dy) as f32]);
        // The edge lets it be seen on the bar.
        let edge = Color::BLACK.alpha(0.7);
        shape = shape.fill(bolt.to_vec(), Color::WHITE).stroke_with(
            bolt.to_vec(),
            true,
            0.8,
            LineCap::Butt,
            edge,
        );
    } else if look.warns() {
        for [dy, height] in [[-3.5, 4.5], [2.0, 1.6]] {
            let (l, r) = ((x - 0.9) as f32, (x + 0.9) as f32);
            let (t, b) = ((y + dy) as f32, (y + dy + height) as f32);
            shape = shape.fill(vec![[l, t], [r, t], [r, b], [l, b]], fill);
        }
    }
    shape
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battery::{self, CHARGING, DISCHARGING};
    use crate::panel::{self, Panel};
    use crate::session::Session;
    use crate::tests::{Surface, session};

    fn battery(percentage: f64, state: u32, gauge: bool) -> Battery {
        let known = battery::Battery {
            percentage,
            state,
            ..Default::default()
        };
        Battery {
            percent: percentage as u8,
            icon: known.icon(),
            title: known.title(),
            summary: known.summary(),
            look: Look::of(&known, false),
            gauge,
            in_bar: false,
        }
    }

    fn bar(battery: Battery) -> Surface<Panel> {
        let make = |session, cmds| {
            let mut panel = Panel::new(cmds);
            panel.session = session;
            panel
        };
        let session = Session {
            battery: Some(battery),
            ..session()
        };
        Surface::new(make, panel::view, (1280.0, 32.0), session)
    }

    #[test]
    fn the_gauge_takes_the_place_of_the_icon() {
        assert!(
            bar(battery(60.0, DISCHARGING, false))
                .runtime
                .find("battery-gauge")
                .is_none()
        );
        let bar = bar(battery(60.0, DISCHARGING, true));
        assert!(bar.runtime.find("battery-gauge").is_some());
        let summary = battery(60.0, DISCHARGING, true).summary;
        assert!(bar.read().contains(&summary), "{}", bar.read());
    }

    #[test]
    fn its_colours_are_those_of_the_gtk_shell() {
        let of = |percentage, state| battery(percentage, state, true).look;
        assert_eq!(
            color(of(60.0, CHARGING).fill_colour()),
            Color::srgb(0x57e389)
        );
        assert_eq!(color(of(60.0, DISCHARGING).fill_colour()), Color::WHITE);
        assert_eq!(
            color(of(15.0, DISCHARGING).fill_colour()),
            Color::srgb(0xf6d32d)
        );
        assert_eq!(
            color(of(3.0, DISCHARGING).outline_colour()),
            Color::srgb(0xed333b)
        );
    }

    #[test]
    fn a_rounded_rectangle_stays_within_its_sides() {
        for [x, y] in rounded([1.0, 2.0, 20.0, 10.0], 3.0) {
            assert!(
                (1.0..=21.0).contains(&x) && (2.0..=12.0).contains(&y),
                "{x} {y}"
            );
        }
    }
}
