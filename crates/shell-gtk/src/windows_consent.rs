//! The `list-windows` prompt for `org.tunaos.compass.Shell.Windows`
//! (#1687): "Allow “App” to see and switch your windows?" with Deny and
//! Allow (Escape is Deny). The stored grants, the verdict and the pending
//! request are `tuna_shell_agents::windows_consent`.
//!
//! The same shape as the clipboard history's `read-clipboard-history`
//! prompt (#1651); the two can share one dialog once both have landed.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk4 as gtk;
use gtk4::gio;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tuna_shell_agents::windows_consent::{Choice, WindowsConsent};

pub use tuna_shell_agents::windows_consent::settings;

/// The app's name from its desktop file, else its id.
fn display_name(app: &str) -> String {
    let file = format!("{}.desktop", app.trim_end_matches(".desktop"));
    if file.contains('/') {
        return app.to_owned();
    }
    tuna_shell_host::apps::default_app_dirs()
        .iter()
        .map(|dir| dir.join(&file))
        .find(|path| path.is_file())
        .as_deref()
        .and_then(tuna_shell_host::apps::handler_entry_from_file)
        .map(|entry| entry.name)
        .unwrap_or_else(|| app.to_owned())
}

pub fn title(name: &str) -> String {
    format!("Allow “{name}” to see and switch your windows?")
}

pub struct Consent {
    window: gtk::Window,
    fade: crate::transient::ModalFade,
    title: gtk::Label,
    service: Rc<WindowsConsent>,
    /// The request the dialog was last shown for.
    shown: Cell<u64>,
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
        let hint = gtk::Label::new(Some(
            "It will see the titles of your open windows, and can focus or close them.",
        ));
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
            service: WindowsConsent::new(settings),
            shown: Cell::default(),
        });
        let weak = Rc::downgrade(&ui);
        ui.service.on_question(move |question| {
            if let Some(ui) = weak.upgrade() {
                ui.title.set_text(&self::title(&question.name));
                ui.shown.set(question.request);
                ui.fade.present();
            }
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
        self.service.clients()
    }

    /// Ask about `app_id`, unless a prompt is already up.
    pub fn ask(&self, app_id: &str) {
        self.service.ask(app_id, &display_name(app_id));
    }

    /// Put the question about `app_id` on screen.
    #[cfg(test)]
    pub(crate) fn prompt(&self, app_id: &str) {
        self.service.prompt(app_id, &display_name(app_id));
    }

    /// Take the prompt down unanswered (the session locked).
    pub fn dismiss(&self) {
        if self.service.dismiss() {
            self.fade.hide();
        }
    }

    fn choose(&self, choice: Choice) {
        if self.service.answer(self.shown.get(), choice) {
            self.fade.hide();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_question_names_the_app() {
        assert_eq!(
            title("Compass"),
            "Allow “Compass” to see and switch your windows?"
        );
        assert_eq!(display_name("sub/evil"), "sub/evil");
    }
}
