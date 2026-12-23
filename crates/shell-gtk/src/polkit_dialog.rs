//! The polkit agent's dialog: GNOME's "Authentication Required"
//! (`polkitAgent.js`), a `prompt-dialog` modal over the dimmed screen.
//! [`crate::polkit`] is the agent and tells it what to show.

use std::rc::Weak;

use gtk4 as gtk;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::polkit::{Dialog, PolkitAgent};

struct PolkitDialog {
    window: gtk::Window,
    /// The modal fade in and out (`ModalDialog`, 100 ms).
    fade: crate::transient::ModalFade,
    message: gtk::Label,
    user_label: gtk::Label,
    entry: gtk::PasswordEntry,
    error: gtk::Label,
    info: gtk::Label,
    ok: gtk::Button,
}

/// Serve the agent with this dialog.
pub fn start(app: &gtk::Application) {
    crate::polkit::start(PolkitAgent::new(|agent| {
        Box::new(PolkitDialog::new(app, agent))
    }));
}

impl PolkitDialog {
    fn new(app: &gtk::Application, agent: Weak<PolkitAgent>) -> Self {
        let window = gtk::Window::new();
        window.set_application(Some(app));
        window.add_css_class("tuna-end-session");
        window.add_css_class("tuna-polkit");
        window.set_title(Some("Authentication Required"));
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some(tuna_shell_control::POLKIT_NAMESPACE));
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::Exclusive);

        // GNOME's prompt-dialog: a 28em modal card.
        let card = gtk::Box::new(gtk::Orientation::Vertical, 18);
        card.add_css_class("modal-dialog");
        card.add_css_class("prompt-dialog");
        card.set_halign(gtk::Align::Center);
        card.set_valign(gtk::Align::Center);
        card.set_size_request(411, -1);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 18);
        content.add_css_class("modal-dialog-content-box");
        let header = gtk::Box::new(gtk::Orientation::Vertical, 18);
        let title = gtk::Label::new(Some("Authentication Required"));
        title.add_css_class("message-dialog-title");
        let message = gtk::Label::new(None);
        message.add_css_class("message-dialog-description");
        message.set_wrap(true);
        message.set_max_width_chars(1);
        message.set_hexpand(true);
        message.set_justify(gtk::Justification::Center);
        header.append(&title);
        header.append(&message);
        content.append(&header);
        // The user (avatar and name) and the password.
        let user_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
        user_box.add_css_class("polkit-dialog-user-layout");
        let avatar = gtk::Image::from_icon_name("avatar-default-symbolic");
        avatar.add_css_class("polkit-user-icon");
        avatar.set_halign(gtk::Align::Center);
        let user_label = gtk::Label::new(None);
        user_label.add_css_class("polkit-dialog-user-label");
        user_box.append(&avatar);
        user_box.append(&user_label);
        content.append(&user_box);
        let entry = gtk::PasswordEntry::new();
        entry.add_css_class("prompt-dialog-password-entry");
        entry.set_halign(gtk::Align::Center);
        entry.set_property("placeholder-text", "Password");
        // GNOME's polkit dialog is an StPasswordEntry: peek icon shown
        // unless `disable-show-password` denies, live (#357).
        crate::lockdown::bind_password_entry(&entry);
        entry.update_property(&[gtk::accessible::Property::Label("Password")]);
        content.append(&entry);
        let error = gtk::Label::new(None);
        error.add_css_class("prompt-dialog-error-label");
        error.set_wrap(true);
        error.set_visible(false);
        let info = gtk::Label::new(None);
        info.add_css_class("prompt-dialog-info-label");
        info.set_wrap(true);
        info.set_visible(false);
        content.append(&error);
        content.append(&info);
        card.append(&content);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        buttons.add_css_class("modal-dialog-button-box");
        buttons.set_homogeneous(true);
        let cancel = gtk::Button::with_label("Cancel");
        cancel.add_css_class("modal-dialog-button");
        let ok = gtk::Button::with_label("Authenticate");
        ok.add_css_class("modal-dialog-button");
        ok.set_sensitive(false);
        buttons.append(&cancel);
        buttons.append(&ok);
        card.append(&buttons);
        window.set_child(Some(&card));

        cancel.connect_clicked({
            let agent = agent.clone();
            move |_| {
                if let Some(a) = agent.upgrade() {
                    a.finish(false);
                }
            }
        });
        ok.connect_clicked({
            let (agent, entry) = (agent.clone(), entry.clone());
            move |_| {
                if let Some(a) = agent.upgrade() {
                    a.submit(&entry.text());
                }
            }
        });
        entry.connect_activate({
            let agent = agent.clone();
            move |entry| {
                if let Some(a) = agent.upgrade() {
                    a.submit(&entry.text());
                }
            }
        });
        entry.connect_changed({
            let ok = ok.clone();
            move |e| ok.set_sensitive(!e.text().is_empty())
        });
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape {
                if let Some(a) = agent.upgrade() {
                    a.finish(false);
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(keys);
        Self {
            fade: crate::transient::ModalFade::new(&window),
            window,
            message,
            user_label,
            entry,
            error,
            info,
            ok,
        }
    }
}

fn say(label: &gtk::Label, text: Option<&str>) {
    label.set_label(text.unwrap_or_default());
    label.set_visible(text.is_some());
}

impl Dialog for PolkitDialog {
    fn present(&self, message: &str, user: &str, administrator: bool) {
        self.message.set_label(message);
        self.user_label.set_label(user);
        if administrator {
            self.user_label
                .add_css_class("polkit-dialog-user-root-label");
        } else {
            self.user_label
                .remove_css_class("polkit-dialog-user-root-label");
        }
        self.entry.set_text("");
        self.ok.set_sensitive(false);
        self.fade.present();
        self.entry.grab_focus();
    }

    fn hide(&self) {
        self.fade.hide();
    }

    fn ask(&self, hint: &str) {
        self.entry.set_property("placeholder-text", hint);
    }

    fn set_open(&self, open: bool) {
        if open {
            self.entry.set_sensitive(true);
            self.entry.grab_focus();
            return;
        }
        // Let GtkText leave focus before making its entry insensitive.
        gtk::prelude::GtkWindowExt::set_focus(&self.window, gtk::Widget::NONE);
        self.entry.set_sensitive(false);
        self.ok.set_sensitive(false);
    }

    fn clear(&self) {
        self.entry.set_text("");
        self.ok.set_sensitive(false);
    }

    fn set_error(&self, text: Option<&str>) {
        say(&self.error, text);
    }

    fn set_info(&self, text: Option<&str>) {
        say(&self.info, text);
    }

    fn offer_retry(&self) {
        self.ok.set_sensitive(true);
    }
}
