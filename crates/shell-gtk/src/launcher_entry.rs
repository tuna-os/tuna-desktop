//! Unity LauncherEntry badges and progress on the dash's and the dock's
//! app icons, as Dash to Dock draws them (`appIconIndicators.js`'s
//! `UnityIndicator`). What apps say is in `launcher_entries.rs`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::glib;
use gtk4::prelude::*;

use crate::launcher_entries::{accessible_name, app_key, badge_scale, current, Entry};

/// The decorations on one app icon: the count badge, the progress bar and
/// the urgent mark.
#[derive(Clone)]
pub struct Decor(Rc<DecorInner>);

struct DecorInner {
    overlay: glib::WeakRef<gtk::Overlay>,
    image: glib::WeakRef<gtk::Image>,
    badge: glib::WeakRef<gtk::Label>,
    bar: glib::WeakRef<gtk::DrawingArea>,
    button: RefCell<Option<glib::WeakRef<gtk::Button>>>,
    fill: Rc<Cell<f64>>,
    app: RefCell<Option<String>>,
    name: RefCell<String>,
    shown: Cell<Option<Entry>>,
}

impl Decor {
    /// Put `image` in an overlay carrying its decorations; the overlay
    /// takes the image's place in the tile.
    pub fn wrap(image: &gtk::Image) -> (gtk::Overlay, Self) {
        let overlay = gtk::Overlay::new();
        overlay.add_css_class("launcher-entry");
        overlay.set_halign(image.halign());
        overlay.set_valign(image.valign());
        overlay.set_child(Some(image));
        let fill = Rc::new(Cell::new(0.0));
        let bar = gtk::DrawingArea::new();
        bar.add_css_class("launcher-progress");
        bar.set_can_target(false);
        bar.set_visible(false);
        {
            let fill = fill.clone();
            bar.set_draw_func(move |area, cr, w, h| {
                let rtl = area.direction() == gtk::TextDirection::Rtl;
                draw_progress(cr, f64::from(w.min(h)), w, h, fill.get(), rtl);
            });
        }
        overlay.add_overlay(&bar);
        let badge = gtk::Label::new(None);
        badge.add_css_class("launcher-badge");
        badge.set_halign(gtk::Align::End);
        badge.set_valign(gtk::Align::Start);
        badge.set_can_target(false);
        badge.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        badge.set_visible(false);
        overlay.add_overlay(&badge);
        let decor = Self(Rc::new(DecorInner {
            overlay: overlay.downgrade(),
            image: image.downgrade(),
            badge: badge.downgrade(),
            bar: bar.downgrade(),
            button: RefCell::new(None),
            fill,
            app: RefCell::new(None),
            name: RefCell::new(String::new()),
            shown: Cell::new(None),
        }));
        register(&decor);
        (overlay, decor)
    }

    /// The button whose accessible name carries the count.
    pub fn set_button(&self, button: &gtk::Button) {
        *self.0.button.borrow_mut() = Some(button.downgrade());
    }

    /// The app the icon is for (`None` for a place or a window without an
    /// app) and its name; shows its entry.
    pub fn set_app(&self, app_id: Option<&str>, name: &str) {
        let app_id = app_id.map(app_key);
        *self.0.app.borrow_mut() = app_id.map(str::to_owned);
        *self.0.name.borrow_mut() = name.to_owned();
        self.0.shown.set(None);
        let entry = app_id.map_or_else(Entry::default, current);
        self.show(entry);
    }

    /// Show `entry`, sized for the image's icon.
    fn show(&self, entry: Entry) {
        let inner = &self.0;
        let icon = inner.image.upgrade().map_or(64, |i| i.pixel_size());
        let same = inner.shown.get().unwrap_or_default() == entry;
        if let Some(badge) = inner.badge.upgrade() {
            match entry.badge() {
                Some(text) => {
                    badge.set_text(&text);
                    let attrs = gtk::pango::AttrList::new();
                    attrs.insert(gtk::pango::AttrFloat::new_scale(badge_scale(icon)));
                    badge.set_attributes(Some(&attrs));
                    badge.set_visible(true);
                }
                None => badge.set_visible(false),
            }
        }
        if let Some(bar) = inner.bar.upgrade() {
            match entry.bar() {
                Some(fill) => {
                    inner.fill.set(fill);
                    bar.set_visible(true);
                    bar.queue_draw();
                }
                None => bar.set_visible(false),
            }
        }
        if let Some(overlay) = inner.overlay.upgrade() {
            if entry.urgent {
                overlay.add_css_class("launcher-urgent");
            } else {
                overlay.remove_css_class("launcher-urgent");
            }
        }
        if let Some(button) = inner.button.borrow().as_ref().and_then(|b| b.upgrade()) {
            let count = if entry.badge().is_some() {
                entry.count
            } else {
                0
            };
            button.update_property(&[gtk::accessible::Property::Label(&accessible_name(
                &inner.name.borrow(),
                count,
            ))]);
        }
        if !same {
            if let Some(app) = inner.app.borrow().as_deref() {
                crate::dock::trace(format_args!(
                    "launcher-entry {app} badge={:?} progress={:?} urgent={}",
                    entry.badge(),
                    entry.bar(),
                    entry.urgent
                ));
            }
        }
        inner.shown.set(Some(entry));
    }

    fn alive(&self) -> bool {
        self.0.overlay.upgrade().is_some()
    }
}

/// Dash to Dock's `_drawProgressOverlay` in a `w`×`h` area holding an
/// `icon`-sized icon at its centre: a rounded track along the icon's
/// bottom and the finished part over it, from the right in RTL.
fn draw_progress(cr: &gtk::cairo::Context, icon: f64, w: i32, h: i32, fill: f64, rtl: bool) {
    let mut x = ((f64::from(w) - icon) / 2.0).floor();
    let mut y = ((f64::from(h) - icon) / 2.0).floor();
    let h_pad = icon * 0.05;
    let v_pad = icon * 0.05;
    let mut width = icon - 2.0 * h_pad;
    let mut height = (18.0f64).min(0.2 * icon).floor();
    x += h_pad;
    y += icon - height - v_pad;
    let line = 1.0;
    cr.set_line_width(line);
    // The track: #404040 to #595959 between 0.4 and 0.9 of its height,
    // edged with white at 10% to 40%.
    x += line;
    y += line;
    width -= 2.0 * line;
    height -= 2.0 * line;
    let gradient = |stops: [(f64, (f64, f64, f64, f64)); 2]| {
        let g = gtk::cairo::LinearGradient::new(0.0, y, 0.0, y + height);
        for (offset, (r, gr, b, a)) in stops {
            g.add_color_stop_rgba(offset, r / 255.0, gr / 255.0, b / 255.0, a / 255.0);
        }
        g
    };
    let track_fill = gradient([
        (0.4, (64.0, 64.0, 64.0, 255.0)),
        (0.9, (89.0, 89.0, 89.0, 255.0)),
    ]);
    let track_edge = gradient([
        (0.5, (128.0, 128.0, 128.0, 26.0)),
        (0.9, (204.0, 204.0, 204.0, 102.0)),
    ]);
    rounded_line(
        cr,
        x + line / 2.0,
        y + line / 2.0,
        width,
        height,
        &track_edge,
        &track_fill,
    );
    // The finished part: #cccccc edged with #e6e6e6.
    x += line;
    y += line;
    width -= 2.0 * line;
    height -= 2.0 * line;
    let done = (fill.clamp(0.0, 1.0) * width).ceil();
    if done <= 0.0 {
        return;
    }
    let bar_fill = gtk::cairo::SolidPattern::from_rgb(0.8, 0.8, 0.8);
    let bar_edge = gtk::cairo::SolidPattern::from_rgb(0.9, 0.9, 0.9);
    let start = if rtl { x + width - done } else { x };
    rounded_line(
        cr,
        start + line / 2.0,
        y + line / 2.0,
        done,
        height,
        &bar_edge,
        &bar_fill,
    );
}

/// Dash to Dock's `Utils.drawRoundedLine` with both ends rounded.
fn rounded_line(
    cr: &gtk::cairo::Context,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    stroke: &impl AsRef<gtk::cairo::Pattern>,
    fill: &impl AsRef<gtk::cairo::Pattern>,
) {
    if height > width {
        let shift = (height - width) / 2.0;
        return rounded_line_inner(cr, x - shift, y, height, height, stroke, fill);
    }
    rounded_line_inner(cr, x, y, width, height, stroke, fill);
}

fn rounded_line_inner(
    cr: &gtk::cairo::Context,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    stroke: &impl AsRef<gtk::cairo::Pattern>,
    fill: &impl AsRef<gtk::cairo::Pattern>,
) {
    let r = height / 2.0;
    cr.new_path();
    cr.arc(
        x + r,
        y + r,
        r,
        std::f64::consts::FRAC_PI_2,
        3.0 * std::f64::consts::FRAC_PI_2,
    );
    cr.arc(
        x + width - r,
        y + r,
        r,
        -std::f64::consts::FRAC_PI_2,
        std::f64::consts::FRAC_PI_2,
    );
    cr.close_path();
    let _ = cr.set_source(fill.as_ref());
    let _ = cr.fill_preserve();
    let _ = cr.set_source(stroke.as_ref());
    let _ = cr.stroke();
}

thread_local! {
    /// The icons showing entries.
    static DECORS: RefCell<Vec<Decor>> = RefCell::default();
}

fn register(decor: &Decor) {
    DECORS.with(|d| {
        let mut decors = d.borrow_mut();
        decors.retain(Decor::alive);
        decors.push(decor.clone());
    });
}

/// Redraw the icons of `app_id`.
fn changed(app_id: &str) {
    let entry = current(app_id);
    let decors: Vec<Decor> = DECORS.with(|d| {
        let mut decors = d.borrow_mut();
        decors.retain(Decor::alive);
        decors
            .iter()
            .filter(|d| d.0.app.borrow().as_deref() == Some(app_id))
            .cloned()
            .collect()
    });
    for decor in decors {
        decor.show(entry);
    }
}

/// Follow the launcher entries on the session bus, once.
pub fn attach() {
    crate::launcher_entries::attach(changed);
}
