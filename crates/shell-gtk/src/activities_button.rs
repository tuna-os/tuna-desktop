//! The top bar's Activities button.

use gtk4 as gtk;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct ActivitiesButton;

    #[glib::object_subclass]
    impl ObjectSubclass for ActivitiesButton {
        const NAME: &'static str = "TunaActivitiesButton";
        type Type = super::ActivitiesButton;
        type ParentType = gtk::Button;
        type Interfaces = (gtk::Accessible,);
    }

    impl ObjectImpl for ActivitiesButton {}
    impl WidgetImpl for ActivitiesButton {}
    impl ButtonImpl for ActivitiesButton {}

    impl AccessibleImpl for ActivitiesButton {
        /// The dots are decoration, but GTK's `GetAccessibleAtPoint` walks
        /// every accessible child by its bounds, whatever its role or hidden
        /// state, so Orca's mouse review would present a nameless box and
        /// never say "Activities" (#3898). Offer no children unless scroll
        /// mode's rows, a control of their own, are showing.
        fn first_accessible_child(&self) -> Option<gtk::Accessible> {
            let rows = self.obj().child().and_then(|row| row.last_child())?;
            if rows.accessible_role() == gtk::AccessibleRole::Slider && rows.get_visible() {
                self.parent_first_accessible_child()
            } else {
                None
            }
        }
    }
}

glib::wrapper! {
    pub struct ActivitiesButton(ObjectSubclass<imp::ActivitiesButton>)
        @extends gtk::Button, gtk::Widget,
        @implements gtk::Accessible, gtk::Actionable, gtk::Buildable, gtk::ConstraintTarget;
}

/// The button around `row`, the workspace indicator, whose last child is
/// scroll mode's rows.
pub fn new(row: &gtk::Box) -> gtk::Button {
    glib::Object::builder::<ActivitiesButton>()
        .property("child", row)
        .property("accessible-role", gtk::AccessibleRole::ToggleButton)
        .build()
        .upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GTK's `GetAccessibleAtPoint` (gtkatspicomponent.c, 4.22): the
    /// deepest, last accessible child whose bounds hold the point,
    /// whatever its role or visibility to hit testing.
    fn at_point(
        parent: &gtk::Accessible,
        x: i32,
        y: i32,
        children_only: bool,
    ) -> Option<gtk::Accessible> {
        let (px, py, width, height) = parent.bounds()?;
        let mut hit = (!children_only && x >= px && x <= px + width && y >= py && y <= py + height)
            .then(|| parent.clone());
        let mut child = parent.first_accessible_child();
        while let Some(accessible) = child {
            if let Some(found) = at_point(&accessible, x - px, y - py, false) {
                hit = Some(found);
            }
            child = accessible.next_accessible_sibling();
        }
        hit
    }

    fn pump() {
        let context = gtk::glib::MainContext::default();
        let until = std::time::Instant::now() + std::time::Duration::from_millis(300);
        while std::time::Instant::now() < until {
            context.iteration(false);
        }
    }

    /// Orca's mouse review asks what is under the pointer and speaks it:
    /// over the workspace dots that must be the button, which has the name.
    #[test]
    fn the_point_over_the_dots_is_the_activities_button() {
        if std::env::var("TUNA_REQUIRE_DISPLAY").as_deref() != Ok("1") {
            eprintln!("skipping: needs TUNA_REQUIRE_DISPLAY=1");
            return;
        }
        gtk::init().expect("a GTK display");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let pills = gtk::Box::new(gtk::Orientation::Horizontal, 5);
        let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        dot.set_size_request(40, 8);
        pills.append(&dot);
        row.append(&pills);
        let rows = gtk::DrawingArea::builder()
            .accessible_role(gtk::AccessibleRole::Slider)
            .content_width(40)
            .content_height(8)
            .visible(false)
            .build();
        row.append(&rows);
        let button = new(&row);
        assert_eq!(button.accessible_role(), gtk::AccessibleRole::ToggleButton);
        let window = gtk::Window::new();
        window.set_child(Some(&button));
        window.present();
        pump();

        let hit = |widget: &gtk::Widget| {
            let bounds = widget.compute_bounds(&window).expect("laid out");
            let centre = bounds.center();
            at_point(
                window.upcast_ref(),
                centre.x() as i32,
                centre.y() as i32,
                true,
            )
            .expect("something under the point")
        };
        assert_eq!(
            hit(dot.upcast_ref()),
            *button.upcast_ref::<gtk::Accessible>()
        );

        // Scroll mode: the rows are a control of their own and stay reachable.
        pills.set_visible(false);
        rows.set_visible(true);
        pump();
        assert_eq!(
            hit(rows.upcast_ref()),
            *rows.upcast_ref::<gtk::Accessible>()
        );
    }
}
