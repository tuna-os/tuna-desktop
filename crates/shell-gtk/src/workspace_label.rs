//! The widgets that show the active workspace's name and colour in scroll
//! mode. What they show is in [`workspace_names`](crate::workspace_names),
//! which has no GTK in it.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk4 as gtk;

use crate::workspace_names::Rgb;

/// The panel label's CSS class, which also tells extension placement that
/// the label is no panel item of its own.
pub const LABEL_CLASS: &str = "workspace-name";
const MAX_WIDTH_CHARS: i32 = 20;
/// The swatch's CSS class, which tells extension placement the same.
pub const SWATCH_CLASS: &str = "workspace-swatch";
const SWATCH_SIZE: i32 = 10;

/// The hidden panel label.
pub fn label() -> gtk::Label {
    let label = gtk::Label::new(None);
    label.add_css_class(LABEL_CLASS);
    label.set_single_line_mode(true);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_max_width_chars(MAX_WIDTH_CHARS);
    label.set_visible(false);
    label
}

/// Show `text` (plain, never markup) on `label`, or hide it.
pub fn show(label: &gtk::Label, text: Option<&str>) {
    let name = text.unwrap_or_default();
    label.set_text(name);
    label.update_property(&[gtk::accessible::Property::Label(name)]);
    label.set_visible(text.is_some());
}

/// The colour mark before the name. It is decorative: the label carries the
/// name.
pub struct Swatch {
    area: gtk::DrawingArea,
    color: Rc<Cell<Option<Rgb>>>,
}

impl Swatch {
    /// The hidden swatch.
    pub fn new() -> Self {
        let color = Rc::new(Cell::new(None::<Rgb>));
        let area = gtk::DrawingArea::builder()
            .accessible_role(gtk::AccessibleRole::Presentation)
            .content_width(SWATCH_SIZE)
            .content_height(SWATCH_SIZE)
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        area.add_css_class(SWATCH_CLASS);
        {
            let color = color.clone();
            area.set_draw_func(move |_, cr, w, h| {
                if let Some([r, g, b]) = color.get() {
                    let (w, h) = (f64::from(w), f64::from(h));
                    cr.arc(w / 2.0, h / 2.0, w.min(h) / 2.0, 0.0, std::f64::consts::TAU);
                    cr.set_source_rgb(r, g, b);
                    let _ = cr.fill();
                }
            });
        }
        Self { area, color }
    }

    pub fn widget(&self) -> &gtk::DrawingArea {
        &self.area
    }

    /// Show `color`, or hide the swatch.
    pub fn set(&self, color: Option<Rgb>) {
        if self.color.replace(color) != color {
            self.area.queue_draw();
            self.area.set_visible(color.is_some());
        }
    }
}
