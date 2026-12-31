//! The colour of a place on the screen, for an app that asks for one (`PickColor`), as in GNOME 51:
//! the pointer becomes an eyedropper that shows the colour under it, a click picks that, and Escape
//! doesn't. It is on the screenshot tool's surfaces, so only one of the two can be open.

use gio::prelude::*;
use rune::image::svg_rgba;
use rune::*;
use tuna_shell_control::gsettings::settings;

use crate::capture::Picture;

/// Red, green and blue, each 0 to 1.
pub type Color = (f64, f64, f64);
pub type Rgb = Color;
/// Told the colour, or `None` when nothing was picked.
pub type Done = Box<dyn FnOnce(Option<Color>)>;

/// What `screenshot_request` asks for a colour.
pub struct ColorPicker(pub Box<dyn Fn(Done)>);

impl ColorPicker {
    pub fn pick(&self, done: Done) {
        (self.0)(done);
    }
}

const ICON: &[u8] =
    include_bytes!("../../crates/shell-common/icons/scalable/actions/color-pick.svg");
/// The coloured disc of the icon: its middle and its radius, in parts of the icon's width.
const DISC: (f32, f32, f32) = (0.5007, 0.4396, 0.3408);

/// How big the user's pointer is.
pub fn pointer_size() -> f32 {
    let size = settings("org.gnome.desktop.interface").map_or(24, |s| s.int("cursor-size"));
    // GNOME's own sizes end at 96.
    if size > 0 { size.min(256) as f32 } else { 24.0 }
}

/// A surface that shows a monitor to pick from.
pub trait Picks: 'static {
    fn under(&mut self) -> &mut Option<(f32, f32)>;
    fn picked(&mut self, color: Rgb);
}

/// The pixel of a picture of `size` under a point of a surface this large, kept inside the picture.
fn pixel_at(at: (f32, f32), surface: (f32, f32), size: (u32, u32)) -> (u32, u32) {
    let along = |at: f32, surface: f32, size: u32| {
        // A cast takes what is below zero, or no number, to zero.
        let pixel = f64::from(at) * f64::from(size) / f64::from(surface);
        (pixel as u32).min(size.saturating_sub(1))
    };
    (
        along(at.0, surface.0, size.0),
        along(at.1, surface.1, size.1),
    )
}

fn color_at(picture: &Picture, at: (f32, f32), surface: (f32, f32)) -> Option<Rgb> {
    picture.pixels.with_rgba(|w, h, rgba| {
        let (x, y) = pixel_at(at, surface, (w, h));
        let start = (y as usize * w as usize + x as usize) * 4;
        let part = |i: usize| rgba.get(start + i).map(|p| f64::from(*p) / 255.0);
        Some((part(0)?, part(1)?, part(2)?))
    })?
}

/// The eyedropper `size` pixels wide with this colour in it.
fn drawn(size: u32, (r, g, b): Rgb) -> Option<(u32, u32, Vec<u8>)> {
    let (w, h, mut rgba) = svg_rgba(ICON, size).ok()?;
    let width = w as f32;
    let (x, y, radius) = (DISC.0 * width, DISC.1 * width, DISC.2 * width);
    for (i, pixel) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let at = (i as u32 % w, i as u32 / w);
        let away = (at.0 as f32 + 0.5 - x).hypot(at.1 as f32 + 0.5 - y);
        // Smooth at its edge.
        let of = f64::from((radius + 0.5 - away).clamp(0.0, 1.0));
        for (old, new) in pixel.iter_mut().zip([r, g, b, 1.0]) {
            *old = (f64::from(*old) * (1.0 - of) + new * 255.0 * of).round() as u8;
        }
    }
    Some((w, h, rgba))
}

/// The eyedropper this big. Its tip is its top left corner, as GNOME places it.
fn eyedropper(size: f32, color: Rgb) -> El {
    // Sharp on a monitor of twice the scale.
    let icon = drawn((size * 2.0) as u32, color).map(|(w, h, rgba)| {
        let height = size * h as f32 / w as f32;
        let icon = el().absolute(0.0, (size - height) / 2.0).size(size, height);
        icon.pixels(&Pixels::from_rgba(w, h, rgba))
    });
    el().size(size, size).children(icon)
}

/// The monitor as it was, and the eyedropper in place of the pointer.
pub fn view<S: Picks>(
    picture: &Picture,
    size: (f32, f32),
    pointer: f32,
    under: Option<(f32, f32)>,
) -> El {
    let own = picture.clone();
    let shown = under.and_then(|at| Some((at, color_at(picture, at, size)?)));
    let canvas = el()
        .key("canvas")
        .role("img")
        .label("Pick a color")
        .absolute(0.0, 0.0)
        .size(size.0, size.1)
        .cursor(Cursor::Hidden)
        .pixels(&picture.pixels)
        .on_pointer_move_local(|s: &mut S, p, _| *s.under() = Some((p.x, p.y)))
        .on_hover_change(|s: &mut S, on, _| {
            if !on {
                *s.under() = None;
            }
        })
        // On release, so that the app below never sees half a click.
        .on_drag(move |s: &mut S, d, _| {
            let at = (d.start_x + d.dx, d.start_y + d.dy);
            *s.under() = Some(at);
            if d.phase == Phase::Up
                && let Some(color) = color_at(&own, at, size)
            {
                s.picked(color);
            }
        });
    el().role("dialog")
        .label("Pick a color")
        .size(size.0, size.1)
        .child(canvas)
        .children(
            shown.map(|((x, y), color)| eyedropper(pointer, color).absolute(x, y).a11y_hidden()),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_finds_the_pictures_own_pixel_at_any_scale() {
        let one = |x, y| pixel_at((x, y), (1280.0, 800.0), (1280, 800));
        assert_eq!(one(300.0, 200.9), (300, 200));
        // The far edge itself, and anything outside, is clamped.
        assert_eq!(one(1280.0, 800.0), (1279, 799));
        assert_eq!(one(-3.0, 5000.0), (0, 799));
        let two = |x, y| pixel_at((x, y), (1280.0, 800.0), (2560, 1600));
        assert_eq!(two(300.5, 200.49), (601, 400));
        assert_eq!(pixel_at((0.0, 0.0), (0.0, 0.0), (4, 4)), (0, 0));
    }

    /// Two pixels wide, as the compositor writes them: gamma and primaries noted in the file must
    /// not change the values.
    #[test]
    fn the_color_is_the_pictures_untouched_pixel() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tagged.png");
        let png =
            include_bytes!("../../crates/shell-common/tests/fixtures/color-picker-tagged.png");
        std::fs::write(&path, png).unwrap();
        let picture = Picture::take(&path).unwrap();
        let at = |x| color_at(&picture, (x, 0.5), (2.0, 1.0)).unwrap();
        let of = |r: u8, g: u8, b: u8| {
            let part = |p| f64::from(p) / 255.0;
            (part(r), part(g), part(b))
        };
        assert_eq!(at(0.5), of(53, 132, 228));
        assert_eq!(at(1.5), of(255, 1, 0));
    }

    #[test]
    fn the_icon_has_the_color_in_place_of_its_own() {
        let (w, h, rgba) = drawn(48, (1.0, 0.0, 0.0)).unwrap();
        let at = |x: f32, y: f32| {
            let i = ((y * w as f32) as u32 * w + (x * w as f32) as u32) as usize * 4;
            &rgba[i..i + 4]
        };
        assert!(h <= w);
        assert_eq!(at(DISC.0, DISC.1), [255, 0, 0, 255]);
        // None of the icon's green is left.
        let green = |p: &[u8; 4]| p[3] > 200 && p[1] > p[0].saturating_add(40);
        assert!(!rgba.as_chunks::<4>().0.iter().any(green));
    }
}
