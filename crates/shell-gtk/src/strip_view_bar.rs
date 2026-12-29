//! The widget of the top panel's position bar for scroll mode. What it shows
//! is in [`strip_view`], which has no GTK in it.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk4 as gtk;
use tuna_shell_control::StripView;

use crate::strip_view::{shown, text, thumb};

/// The bar's CSS class, which also tells extension placement that the bar
/// is no panel item of its own.
pub const CLASS: &str = "strip-view";
const WIDTH: i32 = 64;
const HEIGHT: i32 = 6;
/// The track's opacity, that of an inactive workspace dot.
const TRACK_ALPHA: f64 = 0.35;

/// The bar's widget and the view it shows.
#[derive(Clone)]
pub struct Bar {
    area: gtk::DrawingArea,
    view: Rc<Cell<Option<StripView>>>,
    folded: Rc<Cell<bool>>,
}

impl Bar {
    /// The hidden bar.
    pub fn new() -> Self {
        let view = Rc::new(Cell::new(None));
        let area = gtk::DrawingArea::builder()
            .accessible_role(gtk::AccessibleRole::Img)
            .content_width(WIDTH)
            .content_height(HEIGHT)
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        area.add_css_class(CLASS);
        {
            let view = view.clone();
            area.set_draw_func(move |area, cr, w, h| {
                if let Some(view) = view.get() {
                    draw(cr, area.color(), f64::from(w), f64::from(h), view);
                }
            });
        }
        Self {
            area,
            view,
            folded: Rc::default(),
        }
    }

    pub fn widget(&self) -> &gtk::DrawingArea {
        &self.area
    }

    /// The view last shown: `None` unless there are columns to move between.
    pub fn view(&self) -> Option<StripView> {
        self.view.get()
    }

    /// Whether the workspace indicator shows the view in its own rows, so the bar hides.
    pub fn fold(&self, folded: bool) {
        self.folded.set(folded);
        self.area
            .set_visible(self.view.get().is_some() && !folded);
    }

    /// Show `view`, or hide the bar.
    pub fn set(&self, view: Option<StripView>) {
        let view = shown(view);
        if self.view.replace(view) == view {
            return;
        }
        if let Some(view) = view {
            let text = text(view);
            self.area.set_tooltip_text(Some(&text));
            self.area
                .update_property(&[gtk::accessible::Property::Label(&text)]);
            self.area.queue_draw();
        }
        self.area.set_visible(view.is_some() && !self.folded.get());
    }
}

fn draw(cr: &gtk::cairo::Context, color: gtk::gdk::RGBA, w: f64, h: f64, view: StripView) {
    let pill = |x: f64, width: f64, alpha: f64| {
        let r = h.min(width) / 2.0;
        let quarter = std::f64::consts::FRAC_PI_2;
        cr.new_sub_path();
        cr.arc(x + r, h / 2.0, r, quarter, 3.0 * quarter);
        cr.arc(x + width - r, h / 2.0, r, -quarter, quarter);
        cr.close_path();
        cr.set_source_rgba(
            f64::from(color.red()),
            f64::from(color.green()),
            f64::from(color.blue()),
            f64::from(color.alpha()) * alpha,
        );
        let _ = cr.fill();
    };
    pill(0.0, w, TRACK_ALPHA);
    let (x, width) = thumb(view, w);
    pill(x, width, 1.0);
}
