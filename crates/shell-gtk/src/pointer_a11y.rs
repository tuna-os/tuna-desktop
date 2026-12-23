//! GNOME's pointer accessibility in the shell (#350): the
//! `org.gnome.desktop.a11y.mouse` settings the compositor's pointer aids
//! follow, the hover-click chooser in the panel (GNOME Shell's
//! dwellClick.js) and the pie timer drawn at the pointer while a hover
//! or simulated secondary click counts down (pointerA11yTimeout.js).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gio::prelude::*;
use gtk4 as gtk;
use gtk4::cairo;
use gtk4::gdk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tuna_shell_control::gsettings::MOUSE_A11Y_SCHEMA;
use tuna_shell_control::{DwellClick, PointerTimeoutKind};

use crate::logic::{hex_rgb, lighten};

/// GNOME's pie timer is 60 px across.
const PIE_SIZE: i32 = 60;
/// The border around it.
const PIE_BORDER: f64 = 3.0;
/// Its success zoom-out.
const PIE_DONE_MS: u64 = 150;

/// GNOME's chooser entries: label and icon, in its menu order.
pub const CLICK_MODES: [(DwellClick, &str, &str); 4] = [
    (
        DwellClick::Primary,
        "Single Click",
        "pointer-primary-click-symbolic",
    ),
    (
        DwellClick::Double,
        "Double Click",
        "pointer-double-click-symbolic",
    ),
    (DwellClick::Drag, "Drag", "pointer-drag-symbolic"),
    (
        DwellClick::Secondary,
        "Secondary Click",
        "pointer-secondary-click-symbolic",
    ),
];

pub fn icon_of(click: DwellClick) -> &'static str {
    CLICK_MODES
        .iter()
        .find(|(c, _, _)| *c == click)
        .map(|(_, _, icon)| *icon)
        .unwrap_or("pointer-primary-click-symbolic")
}

/// Between a chooser row's icon and label.
const CHOOSER_SPACING: i32 = 6;

/// The chooser shows only while hover click is on in `window` mode.
pub fn chooser_visible(enabled: bool, mode: &str) -> bool {
    enabled && mode == "window"
}

/// The panel's hover-click chooser.
pub struct DwellChooser {
    pub button: gtk::MenuButton,
    icon: gtk::Image,
    _settings: Option<gio::Settings>,
}

impl DwellChooser {
    /// `pick` sends the chosen click to the compositor.
    pub fn new(pick: Rc<dyn Fn(DwellClick)>) -> Rc<Self> {
        let icon = gtk::Image::from_icon_name(icon_of(DwellClick::Primary));
        icon.add_css_class("system-status-icon");
        let popover = crate::transient::MenuPopover::new_popover();
        popover.add_css_class("panel-menu");
        popover.add_css_class("tuna-shell-popover");
        popover.add_css_class("tuna-dwell-menu");
        popover.set_has_arrow(false);
        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        list.add_css_class("popup-menu-content");
        let button = gtk::MenuButton::builder()
            .child(&icon)
            .popover(&popover)
            .always_show_arrow(false)
            .build();
        button.add_css_class("panel-button");
        button.add_css_class("dwell-click");
        button.update_property(&[gtk::accessible::Property::Label("Dwell Click")]);
        for (click, label, icon_name) in CLICK_MODES {
            let row = gtk::Button::new();
            row.add_css_class("flat");
            row.add_css_class("popup-menu-item");
            let content = gtk::Box::new(gtk::Orientation::Horizontal, CHOOSER_SPACING);
            content.append(&gtk::Image::from_icon_name(icon_name));
            content.append(&gtk::Label::new(Some(label)));
            row.set_child(Some(&content));
            row.update_property(&[gtk::accessible::Property::Label(label)]);
            let (pick, popover, icon) = (pick.clone(), popover.clone(), icon.clone());
            row.connect_clicked(move |_| {
                pick(click);
                icon.set_icon_name(Some(icon_of(click)));
                popover.popdown();
            });
            list.append(&row);
        }
        popover.set_child(Some(&list));
        let settings = crate::settings(MOUSE_A11Y_SCHEMA);
        let sync = {
            let button = button.clone();
            move |s: &gio::Settings| {
                button.set_visible(chooser_visible(
                    s.boolean("dwell-click-enabled"),
                    &s.string("dwell-mode"),
                ));
            }
        };
        match settings.as_ref() {
            Some(s) => {
                sync(s);
                s.connect_changed(None, move |s, _| sync(s));
            }
            None => button.set_visible(false),
        }
        Rc::new(Self {
            button,
            icon,
            _settings: settings,
        })
    }

    /// The compositor reports the click the next dwell makes.
    pub fn set_click_type(&self, click: DwellClick) {
        self.icon.set_icon_name(Some(icon_of(click)));
    }
}

/// GNOME's pie timer: a 60 px pie filling clockwise from the top over
/// the timeout, around the point it started at.
pub struct PieTimer {
    window: gtk::Window,
    area: gtk::DrawingArea,
    /// Start, duration, and the success zoom when it ran out.
    run: Rc<Cell<Option<(Instant, Duration)>>>,
    done: Rc<Cell<Option<Instant>>>,
    /// Where the pie's centre is in the surface.
    centre: Rc<Cell<(f64, f64)>>,
    /// The accent color when the timeout started, `#rrggbb`.
    accent: Rc<Cell<&'static str>>,
    tick: RefCell<Option<glib::SourceId>>,
    /// The output the surface is on now.
    monitor: RefCell<Option<gdk::Monitor>>,
}

/// The monitor (by index into `rects`, each `(x, y, width, height)` in
/// compositor coordinates) holding the point, and the point relative to
/// that monitor. Falls back to the first monitor for a point outside
/// them all (GNOME draws on the pointer's own output).
pub fn monitor_for_point(
    rects: &[(i32, i32, i32, i32)],
    x: i32,
    y: i32,
) -> Option<(usize, i32, i32)> {
    let found = rects
        .iter()
        .position(|&(rx, ry, w, h)| x >= rx && x < rx + w && y >= ry && y < ry + h)
        .or(if rects.is_empty() { None } else { Some(0) })?;
    let (rx, ry, _, _) = rects[found];
    Some((found, x - rx, y - ry))
}

/// The pie's angle (0 to a full turn) `elapsed` into `duration`.
pub fn pie_angle(elapsed: Duration, duration: Duration) -> f64 {
    if duration.is_zero() {
        return std::f64::consts::TAU;
    }
    (elapsed.as_secs_f64() / duration.as_secs_f64()).clamp(0.0, 1.0) * std::f64::consts::TAU
}

/// The pie's opacity `elapsed` into `duration`: GNOME fades it in over
/// the first quarter (ease-in-quad).
fn pie_fade_in(elapsed: Duration, duration: Duration) -> f64 {
    let quarter = duration.as_secs_f64() / 4.0;
    if quarter <= 0.0 {
        return 1.0;
    }
    (elapsed.as_secs_f64() / quarter).min(1.0).powi(2)
}

/// The scale and opacity `elapsed` into the success zoom: the pie grows
/// to twice its size while it fades out (ease-out-quad).
fn pie_zoom(elapsed: Duration) -> (f64, f64) {
    let t = (elapsed.as_secs_f64() * 1000.0 / PIE_DONE_MS as f64).min(1.0);
    let eased = 1.0 - (1.0 - t) * (1.0 - t);
    (1.0 + eased, 1.0 - eased)
}

/// Along one axis, the margin of the surface (twice the pie) and the
/// pie's centre in it for a pointer at `at` on the output. The surface
/// never leaves the output's top or left edge, so near one the centre
/// moves in the surface instead and the edge clips the pie, as in GNOME.
fn pie_place(at: i32) -> (i32, f64) {
    ((at - PIE_SIZE).max(0), f64::from(at.min(PIE_SIZE)))
}

/// The pie's border and fill for `accent`: `-st-accent-color`, and
/// `st-lighten(st-transparentize(-st-accent-color, 0.7), 40%)`.
fn pie_colors(accent: &str) -> ([f64; 3], [f64; 4]) {
    let [r, g, b] = hex_rgb(&lighten(accent, 0.4));
    (hex_rgb(accent), [r, g, b, 0.3])
}

/// Draw the pie around `centre`, scaled as a whole (the border too) and
/// faded as one group, as GNOME scales and fades the actor.
fn draw_pie(
    cr: &cairo::Context,
    centre: (f64, f64),
    angle: f64,
    scale: f64,
    opacity: f64,
    accent: &str,
) -> Result<(), cairo::Error> {
    let ([r, g, b], [fr, fg, fb, fa]) = pie_colors(accent);
    cr.save()?;
    cr.translate(centre.0, centre.1);
    cr.scale(scale, scale);
    cr.push_group();
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    let start = 3.0 * std::f64::consts::FRAC_PI_2;
    let full = angle >= std::f64::consts::TAU;
    if !full {
        cr.move_to(0.0, 0.0);
    }
    cr.arc(
        0.0,
        0.0,
        f64::from(PIE_SIZE) / 2.0 - PIE_BORDER,
        start,
        start + angle,
    );
    if !full {
        cr.line_to(0.0, 0.0);
    }
    cr.close_path();
    cr.set_source_rgba(fr, fg, fb, fa);
    cr.fill_preserve()?;
    cr.set_line_width(PIE_BORDER);
    cr.set_source_rgb(r, g, b);
    cr.stroke()?;
    cr.pop_group_to_source()?;
    cr.paint_with_alpha(opacity)?;
    cr.restore()
}

impl PieTimer {
    pub fn new(app: &gtk::Application) -> Rc<Self> {
        let window = gtk::Window::new();
        window.set_application(Some(app));
        window.set_title(Some("Pointer Accessibility"));
        window.add_css_class("tuna-pie-timer");
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some(tuna_shell_control::POINTER_A11Y_NAMESPACE));
        window.set_anchor(Edge::Top, true);
        window.set_anchor(Edge::Left, true);
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::None);
        // Never in the pointer's way: it sits right under it.
        window.connect_realize(|w| {
            if let Some(surface) = w.surface() {
                surface.set_input_region(Some(&cairo::Region::create()));
            }
        });
        let area = gtk::DrawingArea::new();
        // Twice the pie, so the success zoom has room to grow.
        area.set_content_width(2 * PIE_SIZE);
        area.set_content_height(2 * PIE_SIZE);
        window.set_child(Some(&area));
        let run: Rc<Cell<Option<(Instant, Duration)>>> = Rc::default();
        let done: Rc<Cell<Option<Instant>>> = Rc::default();
        let centre: Rc<Cell<(f64, f64)>> = Rc::default();
        let accent = Rc::new(Cell::new(crate::logic::accent_hex("")));
        {
            let (run, done) = (run.clone(), done.clone());
            let (centre, accent) = (centre.clone(), accent.clone());
            area.set_draw_func(move |_, cr, _, _| {
                let Some((start, duration)) = run.get() else {
                    return;
                };
                let elapsed = start.elapsed();
                let (scale, opacity) = match done.get() {
                    Some(at) => pie_zoom(at.elapsed()),
                    None => (1.0, pie_fade_in(elapsed, duration)),
                };
                let angle = pie_angle(elapsed, duration);
                let _ = draw_pie(cr, centre.get(), angle, scale, opacity, accent.get());
            });
        }
        Rc::new(Self {
            window,
            area,
            run,
            done,
            centre,
            accent,
            tick: RefCell::default(),
            monitor: RefCell::default(),
        })
    }

    /// A timeout started at `(x, y)`.
    pub fn start(self: &Rc<Self>, x: i32, y: i32, duration_ms: u32) {
        self.stop_tick();
        // On the output holding the pointer, not the primary one.
        let (mut x, mut y) = (x, y);
        if let Some(display) = gdk::Display::default() {
            let monitors = display.monitors();
            let (mut rects, mut objs) = (Vec::new(), Vec::new());
            for i in 0..monitors.n_items() {
                if let Some(m) = monitors
                    .item(i)
                    .and_then(|o| o.downcast::<gdk::Monitor>().ok())
                {
                    let g = m.geometry();
                    rects.push((g.x(), g.y(), g.width(), g.height()));
                    objs.push(m);
                }
            }
            if let Some((i, lx, ly)) = monitor_for_point(&rects, x, y) {
                // A move to another output needs the surface remapped.
                if self.monitor.borrow().as_ref() != Some(&objs[i]) {
                    self.window.set_visible(false);
                    self.window.set_monitor(Some(&objs[i]));
                    *self.monitor.borrow_mut() = Some(objs[i].clone());
                }
                (x, y) = (lx, ly);
            }
        }
        let ((left, cx), (top, cy)) = (pie_place(x), pie_place(y));
        self.window.set_margin(Edge::Left, left);
        self.window.set_margin(Edge::Top, top);
        self.centre.set((cx, cy));
        self.accent.set(crate::pad_osd::current_accent());
        self.run.set(Some((
            Instant::now(),
            Duration::from_millis(u64::from(duration_ms)),
        )));
        self.done.set(None);
        self.window.present();
        let me = Rc::downgrade(self);
        let id = glib::timeout_add_local(Duration::from_millis(16), move || {
            let Some(me) = me.upgrade() else {
                return glib::ControlFlow::Break;
            };
            me.area.queue_draw();
            if me
                .done
                .get()
                .is_some_and(|at| at.elapsed() >= Duration::from_millis(PIE_DONE_MS))
            {
                me.tick.borrow_mut().take();
                me.hide();
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
        *self.tick.borrow_mut() = Some(id);
    }

    /// The timeout ended: zoom out when it acted, vanish when cancelled.
    pub fn stop(&self, clicked: bool) {
        if self.run.get().is_none() {
            return;
        }
        if clicked && self.tick.borrow().is_some() {
            self.done.set(Some(Instant::now()));
        } else {
            self.stop_tick();
            self.hide();
        }
    }

    fn hide(&self) {
        self.run.set(None);
        self.done.set(None);
        self.window.set_visible(false);
    }

    fn stop_tick(&self) {
        if let Some(id) = self.tick.borrow_mut().take() {
            id.remove();
        }
    }
}

/// What the shell does with a pointer timeout report.
pub fn on_timeout(
    pie: &Rc<PieTimer>,
    _kind: PointerTimeoutKind,
    duration_ms: Option<u32>,
    clicked: bool,
    x: i32,
    y: i32,
) {
    match duration_ms {
        Some(ms) => pie.start(x, y, ms),
        None => pie.stop(clicked),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chooser_matches_gnome() {
        let labels: Vec<&str> = CLICK_MODES.iter().map(|(_, l, _)| *l).collect();
        assert_eq!(
            labels,
            ["Single Click", "Double Click", "Drag", "Secondary Click"]
        );
        assert_eq!(icon_of(DwellClick::Drag), "pointer-drag-symbolic");
        assert!(chooser_visible(true, "window"));
        assert!(!chooser_visible(true, "gesture"));
        assert!(!chooser_visible(false, "window"));
    }

    #[test]
    fn the_pie_follows_the_output_under_the_pointer() {
        let rects = [(0, 0, 1920, 1080), (1920, 0, 1280, 1024)];
        assert_eq!(monitor_for_point(&rects, 100, 50), Some((0, 100, 50)));
        assert_eq!(monitor_for_point(&rects, 1920, 10), Some((1, 0, 10)));
        assert_eq!(monitor_for_point(&rects, 2000, 500), Some((1, 80, 500)));
        // Outside every output: the first one.
        assert_eq!(monitor_for_point(&rects, -5, 5), Some((0, -5, 5)));
        assert_eq!(monitor_for_point(&[], 1, 1), None);
    }

    #[test]
    fn pie_fills_a_turn_over_the_timeout() {
        let d = Duration::from_millis(1000);
        assert_eq!(pie_angle(Duration::ZERO, d), 0.0);
        assert!((pie_angle(Duration::from_millis(500), d) - std::f64::consts::PI).abs() < 1e-9);
        assert_eq!(
            pie_angle(Duration::from_millis(1500), d),
            std::f64::consts::TAU
        );
        assert_eq!(
            pie_angle(Duration::ZERO, Duration::ZERO),
            std::f64::consts::TAU
        );
    }

    /// GNOME 51's measured pie timer and chooser.
    fn reference() -> serde_json::Value {
        serde_json::from_str(include_str!(
            "../../../tests/gnome-reference/pointer-a11y-reference.json"
        ))
        .expect("the reference parses")
    }

    fn num(value: &serde_json::Value) -> f64 {
        value.as_f64().expect("a number")
    }

    fn ms(value: &serde_json::Value) -> Duration {
        Duration::from_secs_f64(num(value) / 1000.0)
    }

    /// `#rrggbbaa` as four channels, 0 to 255.
    fn rgba(value: &serde_json::Value) -> [f64; 4] {
        let hex = value.as_str().expect("a color");
        [1, 3, 5, 7].map(|i| f64::from(u8::from_str_radix(&hex[i..i + 2], 16).unwrap()))
    }

    fn assert_color(got: &[f64], want: [f64; 4]) {
        for (got, want) in got.iter().zip(want) {
            assert!((got * 255.0 - want).abs() <= 1.0, "{got} is not {want}/255");
        }
    }

    #[test]
    fn the_pie_has_gnomes_border_and_accent_colors() {
        let gnome = reference();
        let style = &gnome["pie"]["style"];
        assert_eq!(PIE_BORDER, num(&style["border_width"]));
        assert_eq!(
            f64::from(PIE_SIZE),
            num(&gnome["pie"]["timeout"]["samples"][0]["width"])
        );
        let accent = crate::logic::accent_hex(gnome["gnome"]["accent_color"].as_str().unwrap());
        let (border, fill) = pie_colors(accent);
        assert_color(&border, rgba(&style["border_color"]));
        assert_color(&fill, rgba(&style["background_color"]));
        // Another accent changes both.
        let (red_border, red_fill) = pie_colors(crate::logic::accent_hex("red"));
        assert_color(&red_border, [230.0, 45.0, 66.0, 255.0]);
        assert_ne!(red_border, border);
        assert_ne!(red_fill, fill);
    }

    #[test]
    fn the_pie_fills_fades_and_zooms_like_gnome() {
        let gnome = reference();
        let near = |got: f64, want: f64, slack: f64, what: &str| {
            assert!((got - want).abs() <= slack, "{what}: {got} is not {want}");
        };
        let opacity_slack = 2.0 / 255.0;
        let timeout = &gnome["pie"]["timeout"];
        let duration = ms(&timeout["duration_ms"]);
        for sample in timeout["samples"].as_array().unwrap() {
            let at = ms(&sample["t_ms"]);
            near(
                pie_angle(at, duration),
                num(&sample["angle"]),
                1e-4,
                "angle",
            );
            let opacity = num(&sample["opacity"]) / 255.0;
            near(pie_fade_in(at, duration), opacity, opacity_slack, "fade in");
        }
        // No sample falls inside the fade: hold its length and ease too.
        let fade = &timeout["transitions"][0];
        assert_eq!(fade["property"], "opacity");
        assert_eq!(fade["mode"], "EASE_IN_QUAD");
        let length = ms(&fade["duration_ms"]);
        near(
            pie_fade_in(length / 2, duration),
            0.25,
            1e-9,
            "half the fade",
        );
        near(pie_fade_in(length, duration), 1.0, 1e-9, "the whole fade");

        let success = &gnome["pie"]["success"];
        assert_eq!(PIE_DONE_MS as f64, num(&success["duration_ms"]));
        for sample in success["samples"].as_array().unwrap() {
            let (scale, opacity) = pie_zoom(ms(&sample["t_ms"]));
            near(scale, num(&sample["scale_x"]), 0.01, "zoom scale");
            let want = num(&sample["opacity"]) / 255.0;
            near(opacity, want, opacity_slack, "zoom opacity");
        }
    }

    #[test]
    fn the_pie_stays_centred_on_the_pointer_near_the_edges() {
        let gnome = reference();
        let corner = &gnome["corner"];
        for axis in 0..2 {
            let pointer = corner["pointer"][axis].as_i64().unwrap() as i32;
            let (margin, centre) = pie_place(pointer);
            assert_eq!(margin, 0, "the surface stays on the output");
            assert_eq!(
                f64::from(margin) + centre - f64::from(pointer),
                num(&corner["centre_offset"][axis])
            );
        }
        assert_eq!(pie_place(59), (0, 59.0));
        assert_eq!(pie_place(60), (0, 60.0));
        assert_eq!(pie_place(640), (580, 60.0));
    }

    /// The pie drawn at `centre` in a 120 px surface, as premultiplied
    /// `[r, g, b, a]` by pixel.
    fn drawn(
        centre: (f64, f64),
        angle: f64,
        scale: f64,
        opacity: f64,
    ) -> impl Fn(usize, usize) -> [u8; 4] {
        let side = 2 * PIE_SIZE;
        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, side, side).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        draw_pie(&cr, centre, angle, scale, opacity, "#3584e4").unwrap();
        drop(cr);
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap().to_vec();
        move |x, y| {
            let i = y * stride + 4 * x;
            let pixel = u32::from_ne_bytes(data[i..i + 4].try_into().unwrap());
            let [a, r, g, b] = pixel.to_be_bytes();
            [r, g, b, a]
        }
    }

    #[test]
    fn the_drawn_border_grows_with_the_zoom_and_the_pie_fades_as_one() {
        let turn = std::f64::consts::TAU;
        // Opaque pixels on the way out from the centre: only the border,
        // 25.5 to 28.5 px out, then all of 51 to 57 px.
        let border = |scale: f64| {
            let pixel = drawn((60.0, 60.0), turn, scale, 1.0);
            (60..120).filter(|&x| pixel(x, 60)[3] > 200).count()
        };
        assert_eq!(border(1.0), 2);
        assert_eq!(border(2.0), 6);
        // Half faded, the border over the fill is as opaque as outside it.
        let pixel = drawn((60.0, 60.0), turn, 1.0, 0.5);
        for x in [86, 87] {
            assert!(pixel(x, 60)[3].abs_diff(128) <= 2, "{:?}", pixel(x, 60));
        }
        // The light fill at 0.3, premultiplied.
        let pixel = drawn((60.0, 60.0), turn, 1.0, 1.0);
        for (got, want) in pixel(50, 50).into_iter().zip([70u8, 72, 76, 77]) {
            assert!(got.abs_diff(want) <= 1, "{:?}", pixel(50, 50));
        }
        // At a pointer 10 px from the corner the edge clips the pie: a
        // quarter in, the slice lies up and right of the pointer.
        let pixel = drawn((10.0, 10.0), turn / 4.0, 1.0, 1.0);
        assert!(pixel(20, 5)[3] > 0);
        assert_eq!(pixel(20, 20)[3], 0);
    }

    #[test]
    fn the_chooser_is_laid_out_like_gnomes() {
        let gnome = reference();
        let chooser = &gnome["chooser"];
        assert_eq!(
            chooser["button"]["icon"].as_str(),
            Some(icon_of(DwellClick::Primary))
        );
        let rows = chooser["rows"].as_array().unwrap();
        let want: Vec<_> = rows
            .iter()
            .map(|r| (r["label"].as_str().unwrap(), r["icon"].as_str().unwrap()))
            .collect();
        assert_eq!(CLICK_MODES.map(|(_, label, icon)| (label, icon)), *want);

        let css = include_str!("style.css");
        let px = |selector: &str, property: &str| -> Vec<f64> {
            let body = css
                .split_once(&format!("{selector} {{"))
                .unwrap_or_else(|| panic!("no rule for {selector}"))
                .1;
            let body = &body[..body.find('}').unwrap()];
            body.split(';')
                .find_map(|d| d.trim().strip_prefix(&format!("{property}: ")))
                .unwrap_or_else(|| panic!("{selector} has no {property}"))
                .split(' ')
                .map(|v| v.trim_end_matches("px").parse().unwrap())
                .collect()
        };
        let row = "popover.tuna-dwell-menu button.popup-menu-item";
        let padding = px(row, "padding");
        for r in rows {
            let [rect, icon, label] =
                ["rect", "icon_rect", "label_rect"].map(|k| [0, 1, 2, 3].map(|i| num(&r[k][i])));
            assert_eq!(px(row, "min-height")[0] + 2.0 * padding[0], rect[3]);
            assert_eq!(padding[1], icon[0] - rect[0]);
            let gap = label[0] - icon[0] - icon[2];
            assert_eq!(f64::from(CHOOSER_SPACING), gap);
            let width = px("popover.tuna-dwell-menu .popup-menu-content", "min-width");
            assert_eq!(width, [rect[2]]);
        }
        // 16 px of icon with 4 px margins, in a pill 3 px from the edges.
        let button = ".tuna-panel menubutton.panel-button.dwell-click > button";
        assert_eq!(
            16.0 + 2.0 * (4.0 + px(button, "padding")[1] + 3.0),
            num(&chooser["button"]["rect"][2])
        );
    }
}
