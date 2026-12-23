//! The window of the shell's permission questions ([`crate::consent`]):
//! GNOME's modal over the dimmed screen, with Deny first.

use std::rc::Rc;

use gtk::prelude::*;
use gtk4 as gtk;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::consent::{Choice, OnChoice, View};

pub struct ConsentWindow {
    /// The modal fade in and out (`ModalDialog`, 100 ms).
    fade: crate::transient::ModalFade,
    title: gtk::Label,
    detail: gtk::Label,
}

impl ConsentWindow {
    /// Makes the window called `name`, on a layer surface of `namespace`.
    #[allow(clippy::new_ret_no_self)] // Only its questions are of use to others.
    pub fn new(
        app: &gtk::Application,
        name: &str,
        namespace: &str,
        chosen: OnChoice,
    ) -> Rc<dyn View> {
        let window = gtk::Window::new();
        window.set_application(Some(app));
        window.set_title(Some(name));
        window.add_css_class("tuna-end-session");
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some(namespace));
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        let card = gtk::Box::new(gtk::Orientation::Vertical, 18);
        card.add_css_class("modal-dialog");
        card.set_halign(gtk::Align::Center);
        card.set_valign(gtk::Align::Center);
        card.set_margin_top(24);
        card.set_margin_bottom(24);
        let title = gtk::Label::new(None);
        title.add_css_class("message-dialog-title");
        title.set_wrap(true);
        title.set_max_width_chars(50);
        card.append(&title);
        let detail = gtk::Label::new(None);
        detail.add_css_class("message-dialog-description");
        detail.set_wrap(true);
        card.append(&detail);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        buttons.add_css_class("modal-dialog-button-box");
        for (label, choice) in [("Deny", Choice::Deny), ("Allow", Choice::Allow)] {
            let button = gtk::Button::with_label(label);
            button.add_css_class("modal-dialog-button");
            let chosen = chosen.clone();
            button.connect_clicked(move |_| chosen(choice));
            buttons.append(&button);
        }
        card.append(&buttons);
        window.set_child(Some(&card));
        let keys = gtk::EventControllerKey::new();
        let escaped = chosen.clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape {
                escaped(Choice::Escape);
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        window.add_controller(keys);
        window.connect_close_request(move |_| {
            chosen(Choice::Close);
            glib::Propagation::Stop
        });
        Rc::new(Self {
            fade: crate::transient::ModalFade::new(&window),
            title,
            detail,
        })
    }
}

impl View for ConsentWindow {
    fn show(&self, title: &str, detail: &str) {
        self.title.set_text(title);
        self.detail.set_text(detail);
        self.fade.present();
    }

    fn hide(&self) {
        self.fade.hide();
    }
}
