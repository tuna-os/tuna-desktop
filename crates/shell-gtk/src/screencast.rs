//! The GTK shell's recording indicator, over the recorder it shares with Runa
//! (`screencast_recorder.rs`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::glib;
use gtk4::prelude::*;

pub use crate::screencast_recorder::{elapsed, serve, supported, Recorder, TEMPLATE};

/// `org.tuna.shell.screenshot recording-indicator`; shown where the
/// installed schema predates the key.
fn indicator_wanted() -> bool {
    const SCHEMA: &str = "org.tuna.shell.screenshot";
    const KEY: &str = "recording-indicator";
    let known = gtk4::gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup(SCHEMA, true))
        .is_some_and(|schema| schema.has_key(KEY));
    !known || gtk4::gio::Settings::new(SCHEMA).boolean(KEY)
}

/// GNOME's recording indicator (status/remoteAccess.js
/// `ScreenRecordingIndicator`): a red panel button with the elapsed time
/// and a stop icon, shown while recording; pressing it stops.
pub fn indicator(recorder: &Rc<Recorder>) -> gtk4::Button {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let label = gtk4::Label::new(Some("0:00"));
    row.append(&label);
    row.append(&gtk4::Image::from_icon_name("screencast-stop-symbolic"));
    let button = gtk4::Button::builder().child(&row).build();
    button.add_css_class("panel-button");
    button.add_css_class("screen-recording-indicator");
    button.update_property(&[gtk4::accessible::Property::Label("Stop Screencast")]);
    button.set_visible(false);
    {
        let recorder = recorder.clone();
        button.connect_clicked(move |_| recorder.stop(|_| {}));
    }
    let ticker: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let weak_button = button.downgrade();
    recorder.watch(Rc::new(move |recording| {
        let Some(button) = weak_button.upgrade() else {
            return;
        };
        if let Some(id) = ticker.borrow_mut().take() {
            id.remove();
        }
        button.set_visible(recording && indicator_wanted());
        if recording {
            label.set_text(&elapsed(0));
            let label = label.clone();
            let seconds = Cell::new(0u64);
            *ticker.borrow_mut() = Some(glib::timeout_add_seconds_local(1, move || {
                seconds.set(seconds.get() + 1);
                label.set_text(&elapsed(seconds.get()));
                glib::ControlFlow::Continue
            }));
        }
    }));
    button
}
