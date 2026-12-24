//! Status shapes on the switches in the session shell's menus (P-A11Y-05,
//! #351).
//!
//! gnome-shell 51's popup menu switch shows its on or off shape while
//! `org.gnome.desktop.a11y.interface show-status-shapes` is on, and none
//! while it is off (`js/ui/popupMenu.js`, `Switch._updateIconOpacity`).
//! GtkSwitch already draws both shapes, under its handle, and shows them
//! by `gtk-show-status-shapes`; GTK 4.14 does not take that setting from
//! the GNOME key. So this sets the opacity of GTK's own two images on the
//! switches marked here, rather than draw shapes of its own.
use std::cell::{Cell, RefCell};

use gtk4 as gtk;
use gtk4::prelude::*;

const KEY: &str = "show-status-shapes";
/// What GtkSwitch itself shows its shapes by.
const GTK_SETTING: &str = "gtk-show-status-shapes";

#[derive(Default)]
struct Shapes {
    /// The key; `None` without the schema or its key.
    show: Option<bool>,
    switches: Vec<gtk::glib::WeakRef<gtk::Switch>>,
}

thread_local! {
    static SHAPES: RefCell<Shapes> = RefCell::default();
}

/// Follow `a11y`, the settings of org.gnome.desktop.a11y.interface where
/// installed, on every marked switch: now and on every change.
pub fn install(a11y: Option<gio::Settings>) {
    follow(a11y, |show| {
        let switches = SHAPES.with_borrow_mut(|shapes| {
            shapes.show = Some(show);
            shapes.switches.clone()
        });
        for switch in switches.iter().filter_map(|weak| weak.upgrade()) {
            apply(&switch);
        }
    });
}

/// Have `switch`, one in a shell menu, show the shapes the key asks for.
/// Only the images change: its size and what it tells assistive
/// technology stay.
pub fn mark(switch: &gtk::Switch) {
    SHAPES.with_borrow_mut(|shapes| {
        shapes.switches.retain(|weak| weak.upgrade().is_some());
        shapes.switches.push(switch.downgrade());
    });
    // GtkSwitch rewrites the opacity when its own setting changes. This
    // handler is connected after GtkSwitch's, so it has the last word.
    let settings = switch.settings();
    let weak = switch.downgrade();
    let handler = settings.connect_notify_local(Some(GTK_SETTING), move |_, _| {
        if let Some(switch) = weak.upgrade() {
            apply(&switch);
        }
    });
    let handler = Cell::new(Some(handler));
    // Menu rows are rebuilt: leave nothing behind on the settings.
    switch.connect_destroy(move |_| {
        if let Some(handler) = handler.take() {
            settings.disconnect(handler);
        }
    });
    apply(switch);
}

fn apply(switch: &gtk::Switch) {
    let Some(show) = SHAPES.with_borrow(|shapes| shapes.show) else {
        return;
    };
    let mut child = switch.first_child();
    while let Some(widget) = child {
        if widget.is::<gtk::Image>() {
            widget.set_opacity(if show { 1.0 } else { 0.0 });
        }
        child = widget.next_sibling();
    }
}

/// Hand `show` the key's value, now and on every change: nothing without
/// the schema or its key.
fn follow(a11y: Option<gio::Settings>, show: impl Fn(bool) + 'static) {
    let Some(a11y) = a11y.filter(|a11y| {
        a11y.settings_schema()
            .is_some_and(|schema| schema.has_key(KEY))
    }) else {
        return;
    };
    let apply = move |a11y: &gio::Settings| show(a11y.boolean(KEY));
    apply(&a11y);
    a11y.connect_changed(Some(KEY), move |a11y, _| apply(a11y));
    // Keep the live subscription for the shell process lifetime.
    std::mem::forget(a11y);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_settings::{dispatch_until, SettingsFixture};
    use std::rc::Rc;

    const SCHEMA: &str = "org.gnome.desktop.a11y.interface";

    fn gnome51() -> SettingsFixture {
        SettingsFixture::new(include_str!(
            "../../../tests/settings/gnome51-a11y-interface.gschema.xml"
        ))
    }

    /// Every value handed out so far.
    fn values(a11y: Option<gio::Settings>) -> Rc<RefCell<Vec<bool>>> {
        let values = Rc::new(RefCell::new(Vec::new()));
        let seen = values.clone();
        follow(a11y, move |show| seen.borrow_mut().push(show));
        values
    }

    #[test]
    fn status_shapes_follow_the_key_live() {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let settings = gnome51().settings(SCHEMA);
                let values = values(Some(settings.clone()));
                assert_eq!(*values.borrow(), [false], "off by default");
                settings.set_boolean(KEY, true).unwrap();
                dispatch_until(&context, || values.borrow().len() == 2);
                settings.set_boolean(KEY, false).unwrap();
                dispatch_until(&context, || values.borrow().len() == 3);
                assert_eq!(*values.borrow(), [false, true, false]);
            })
            .unwrap();
    }

    #[test]
    fn status_shapes_are_read_at_start_up() {
        let settings = gnome51().settings(SCHEMA);
        settings.set_boolean(KEY, true).unwrap();
        assert_eq!(*values(Some(settings)).borrow(), [true]);
    }

    #[test]
    fn status_shapes_are_left_to_gtk_without_the_schema_or_its_key() {
        assert!(values(None).borrow().is_empty());
        let older = SettingsFixture::new(
            r#"<schemalist><schema id="org.gnome.desktop.a11y.interface" path="/org/gnome/desktop/a11y/interface/">
            <key name="high-contrast" type="b"><default>false</default></key>
            </schema></schemalist>"#,
        );
        assert!(values(Some(older.settings(SCHEMA))).borrow().is_empty());
    }
}
