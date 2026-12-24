//! The `list-windows` prompt for `org.tunaos.compass.Shell.Windows`
//! (#1687): when an app with no verdict calls the contract, the call is
//! refused and the user is asked once, "Allow “App” to see and switch your
//! windows?". Allow and Deny (and Escape, Deny's key) are saved to
//! `org.tuna.shell.launcher list-windows-allowed-clients` /
//! `list-windows-denied-clients`; closing the prompt otherwise saves
//! nothing. The app calls again after a grant, as it does after any change.
//!
//! The same shape as the clipboard history's `read-clipboard-history`
//! prompt (#1651); the two can share one dialog once both have landed.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk4 as gtk;
use gtk4::gio;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::client_grants::{
    detail, display_name, read_clients, title, write_verdict, Choice, WINDOWS,
};

pub struct Consent {
    window: gtk::Window,
    fade: crate::transient::ModalFade,
    title: gtk::Label,
    /// The app on screen; one prompt at a time, later ones wait for the
    /// app's next call.
    pending: RefCell<Option<String>>,
    settings: Option<gio::Settings>,
}

impl Consent {
    pub fn new(app: &gtk::Application, settings: Option<gio::Settings>) -> Rc<Self> {
        let window = gtk::Window::new();
        window.set_application(Some(app));
        window.set_title(Some("Window access"));
        window.add_css_class("tuna-end-session");
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some(
            tuna_shell_control::layer_namespaces::WINDOWS_CONSENT_NAMESPACE,
        ));
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        let card = gtk::Box::new(gtk::Orientation::Vertical, 18);
        card.add_css_class("modal-dialog");
        card.set_halign(gtk::Align::Center);
        card.set_valign(gtk::Align::Center);
        let title = gtk::Label::new(None);
        title.add_css_class("message-dialog-title");
        title.set_wrap(true);
        title.set_max_width_chars(50);
        card.append(&title);
        let hint = gtk::Label::new(Some(detail(WINDOWS)));
        hint.add_css_class("message-dialog-description");
        hint.set_wrap(true);
        card.append(&hint);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        buttons.add_css_class("modal-dialog-button-box");
        let deny = gtk::Button::with_label("Deny");
        let allow = gtk::Button::with_label("Allow");
        for button in [&deny, &allow] {
            button.add_css_class("modal-dialog-button");
            buttons.append(button);
        }
        card.append(&buttons);
        window.set_child(Some(&card));
        let ui = Rc::new(Self {
            fade: crate::transient::ModalFade::new(&window),
            window,
            title,
            pending: RefCell::default(),
            settings,
        });
        for (button, choice) in [(&deny, Choice::Deny), (&allow, Choice::Allow)] {
            let weak = Rc::downgrade(&ui);
            button.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.choose(choice);
                }
            });
        }
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(&ui);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key != gtk::gdk::Key::Escape {
                return gtk::glib::Propagation::Proceed;
            }
            if let Some(ui) = weak.upgrade() {
                ui.choose(Choice::Escape);
            }
            gtk::glib::Propagation::Stop
        });
        ui.window.add_controller(keys);
        let weak = Rc::downgrade(&ui);
        ui.window.connect_close_request(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.choose(Choice::Close);
            }
            gtk::glib::Propagation::Stop
        });
        ui
    }

    /// The grant lists as saved.
    pub fn clients(&self) -> (Vec<String>, Vec<String>) {
        read_clients(self.settings.as_ref(), WINDOWS)
    }

    /// Ask about `app_id`, unless a prompt is already up. Without the
    /// settings schema there is nowhere to keep a verdict: no prompt.
    pub fn ask(&self, app_id: &str) {
        if self.settings.is_none() || self.pending.borrow().is_some() {
            return;
        }
        let dirs = tuna_shell_host::apps::default_app_dirs();
        self.title
            .set_text(&title(WINDOWS, &display_name(app_id, &dirs)));
        *self.pending.borrow_mut() = Some(app_id.to_owned());
        self.fade.present();
    }

    /// Take the prompt down unanswered (the session locked).
    pub fn dismiss(&self) {
        if self.pending.borrow_mut().take().is_some() {
            self.fade.hide();
        }
    }

    fn choose(&self, choice: Choice) {
        let Some(app_id) = self.pending.borrow_mut().take() else {
            return;
        };
        self.fade.hide();
        if let Some(allow) = choice.verdict() {
            write_verdict(self.settings.as_ref(), WINDOWS, &app_id, allow);
        }
    }
}
