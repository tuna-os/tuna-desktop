//! GNOME Shell 51's audio device selection (`audioDeviceSelection.js`):
//! `org.gnome.Shell.AudioDeviceSelection` at
//! `/org/gnome/Shell/AudioDeviceSelection`. gnome-settings-daemon's
//! media-keys plugin opens it when a combined jack reports a plug it
//! cannot classify, with the candidate devices (`headphones`, `headset`,
//! `microphone`); the choice goes back to that caller as `DeviceSelected`
//! and gsd switches the jack's port. Like GNOME, a request naming fewer
//! than two known devices shows nothing, a second `Open` while one is
//! up is ignored, Cancel and Escape close, and Sound Settings opens the
//! Sound panel. Choosing a device also leaves the overview.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4::{gio, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::audio_selection_service::{selected, serve, Device, Selection};

struct Dialog {
    window: gtk::ApplicationWindow,
    fade: crate::transient::ModalFade,
    devices: gtk::Box,
    /// The `Open` caller, which alone receives `DeviceSelected`.
    caller: RefCell<Option<String>>,
    conn: RefCell<Option<gio::DBusConnection>>,
    leave_overview: Rc<dyn Fn()>,
}

impl Dialog {
    fn is_open(&self) -> bool {
        self.caller.borrow().is_some()
    }

    fn open(self: &Rc<Self>, devices: &[Device], caller: String) {
        while let Some(child) = self.devices.first_child() {
            self.devices.remove(&child);
        }
        for device in devices.iter().copied() {
            let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
            content.add_css_class("audio-selection-device-box");
            let icon = gtk::Image::from_icon_name(device.icon());
            icon.add_css_class("audio-selection-device-icon");
            icon.set_pixel_size(64);
            content.append(&icon);
            let label = gtk::Label::new(Some(device.label()));
            label.add_css_class("audio-selection-device-label");
            content.append(&label);
            let button = gtk::Button::new();
            button.add_css_class("audio-selection-device");
            button.set_child(Some(&content));
            let me = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(me) = me.upgrade() {
                    me.select(device);
                }
            });
            self.devices.append(&button);
        }
        *self.caller.borrow_mut() = Some(caller);
        self.fade.present();
    }

    fn close(&self) {
        if self.caller.borrow_mut().take().is_some() {
            self.fade.hide();
        }
    }

    fn select(&self, device: Device) {
        let caller = self.caller.borrow().clone();
        if let (Some(caller), Some(conn)) = (caller, self.conn.borrow().as_ref()) {
            selected(conn, &caller, device);
        }
        self.close();
        (self.leave_overview)();
    }
}

/// Build the dialog and own `org.gnome.Shell.AudioDeviceSelection`
/// (GNOME replaces an earlier owner).
pub fn start(app: &gtk::Application, leave_overview: Rc<dyn Fn()>) {
    let dialog = build(app, leave_overview);
    serve(Rc::new(dialog));
}

/// The dialog on screen with no D-Bus caller; dropping the value keeps it.
#[cfg(test)]
pub(crate) fn preview(app: &gtk::Application, devices: &[Device]) -> Box<dyn std::any::Any> {
    let dialog = build(app, Rc::new(|| {}));
    dialog.open(devices, ":1.0".to_owned());
    Box::new(dialog)
}

fn build(app: &gtk::Application, leave_overview: Rc<dyn Fn()>) -> Rc<Dialog> {
    let window = gtk::ApplicationWindow::new(app);
    window.add_css_class("tuna-audio-device-selection");
    window.init_layer_shell();
    window.set_layer(Layer::Overlay);
    window.set_namespace(Some("tuna-audio-device-selection"));
    for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
        window.set_anchor(edge, true);
    }
    window.set_exclusive_zone(-1);
    window.set_keyboard_mode(KeyboardMode::Exclusive);
    window.set_title(Some("Select Audio Device"));
    let card = gtk::Box::new(gtk::Orientation::Vertical, 18);
    card.add_css_class("modal-dialog");
    card.add_css_class("audio-device-selection-dialog");
    card.set_halign(gtk::Align::Center);
    card.set_valign(gtk::Align::Center);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 18);
    content.add_css_class("modal-dialog-content-box");
    let title = gtk::Label::new(Some("Select Audio Device"));
    title.add_css_class("message-dialog-title");
    content.append(&title);
    let devices = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    devices.add_css_class("audio-selection-box");
    devices.set_halign(gtk::Align::Center);
    devices.set_homogeneous(true);
    content.append(&devices);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    buttons.add_css_class("modal-dialog-button-box");
    buttons.set_homogeneous(true);
    let cancel = gtk::Button::with_label("Cancel");
    cancel.add_css_class("modal-dialog-button");
    let settings = gtk::Button::with_label("Sound Settings");
    settings.add_css_class("modal-dialog-button");
    buttons.append(&cancel);
    buttons.append(&settings);
    card.append(&content);
    card.append(&buttons);
    window.set_child(Some(&card));

    let dialog = Rc::new(Dialog {
        fade: crate::transient::ModalFade::new(&window),
        window,
        devices,
        caller: RefCell::new(None),
        conn: RefCell::new(None),
        leave_overview,
    });
    {
        let me = Rc::downgrade(&dialog);
        cancel.connect_clicked(move |_| {
            if let Some(me) = me.upgrade() {
                me.close();
            }
        });
    }
    {
        // `Main.sessionMode.allowSettings` holds in the user session.
        let me = Rc::downgrade(&dialog);
        settings.connect_clicked(move |_| {
            if let Some(me) = me.upgrade() {
                me.close();
                (me.leave_overview)();
                crate::open_settings_panel("sound");
            }
        });
    }
    {
        let keys = gtk::EventControllerKey::new();
        let me = Rc::downgrade(&dialog);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape {
                if let Some(me) = me.upgrade() {
                    me.close();
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        dialog.window.add_controller(keys);
    }
    dialog
}

impl Selection for Rc<Dialog> {
    fn connected(&self, conn: &gio::DBusConnection) {
        *self.conn.borrow_mut() = Some(conn.clone());
    }

    fn is_open(&self) -> bool {
        Dialog::is_open(self)
    }

    fn open(&self, devices: &[Device], caller: String) {
        Dialog::open(self, devices, caller);
    }

    fn close(&self) {
        Dialog::close(self);
    }
}
