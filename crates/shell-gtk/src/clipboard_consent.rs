//! Consent prompt for `org.tuna.Shell.ClipboardHistory1` (`read-clipboard-history`,
//! #1651, `docs/design/clipboard-history.md`).
//!
//! When an unknown app id calls the D-Bus interface, the compositor
//! replies `NotAllowed` and asks the shell to prompt once:
//! `"Allow “App” to see and paste your clipboard history?"` with Deny
//! and Allow (Escape is Deny). The verdict is saved in
//! `org.tuna.shell.launcher` `clipboard-history-allowed-clients` /
//! `clipboard-history-denied-clients`, next to the `list-windows` grant
//! (#1940), and sent back over the control socket. Closing the prompt
//! otherwise saves nothing. The grant keys live in the launcher schema,
//! not `org.tuna.shell.clipboard`, so that an agent's settings tools,
//! which may write the clipboard preferences, can never grant access.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk4 as gtk;
use gtk4::gio;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::client_grants::{
    detail, display_name, read_clients, title, write_verdict, Choice, CLIPBOARD,
};

/// Sends the user's answer for a request: `Some(allow)`, or `None` when
/// the prompt was closed unanswered.
type Answer = Rc<dyn Fn(u64, Option<bool>)>;

#[derive(Debug, Default)]
struct Pending(Option<(u64, String)>);

impl Pending {
    fn show(&mut self, id: u64, app_id: String) {
        self.0 = Some((id, app_id));
    }

    fn clear(&mut self) {
        self.0 = None;
    }

    fn take(&mut self) -> Option<(u64, String)> {
        self.0.take()
    }
}

pub struct Consent {
    window: gtk::Window,
    title: gtk::Label,
    pending: RefCell<Pending>,
    settings: Option<gio::Settings>,
    answer: Answer,
}

impl Consent {
    pub fn new(
        app: &gtk::Application,
        settings: Option<gio::Settings>,
        answer: Answer,
    ) -> Rc<Self> {
        let window = gtk::Window::new();
        window.set_application(Some(app));
        window.set_title(Some("Clipboard history access"));
        window.add_css_class("tuna-end-session");
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some(tuna_shell_control::CLIPBOARD_CONSENT_NAMESPACE));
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

        let hint = gtk::Label::new(Some(detail(CLIPBOARD)));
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
            window,
            title,
            pending: RefCell::default(),
            settings,
            answer,
        });

        let weak = Rc::downgrade(&ui);
        deny.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.choose(Choice::Deny);
            }
        });

        let weak = Rc::downgrade(&ui);
        allow.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.choose(Choice::Allow);
            }
        });

        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(&ui);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape {
                if let Some(ui) = weak.upgrade() {
                    ui.choose(Choice::Escape);
                }
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        ui.window.add_controller(keys);

        let weak = Rc::downgrade(&ui);
        ui.window.connect_close_request(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.choose(Choice::Close);
            }
            glib::Propagation::Stop
        });

        ui
    }

    /// The grant lists as saved.
    pub fn clients(&self) -> (Vec<String>, Vec<String>) {
        read_clients(self.settings.as_ref(), CLIPBOARD)
    }

    /// Run `changed` whenever a grant list changes (a verdict here, or a
    /// revocation with `gsettings`), so the compositor hears of it at once.
    pub fn watch(&self, changed: impl Fn() + 'static) {
        if let Some(settings) = &self.settings {
            settings.connect_changed(None, move |_, key| {
                if key == CLIPBOARD.allowed || key == CLIPBOARD.denied {
                    changed();
                }
            });
        }
    }

    pub fn dismiss(&self) {
        self.pending.borrow_mut().clear();
        self.window.set_visible(false);
    }

    pub fn sync(&self, request: Option<(u64, String)>) {
        self.dismiss();
        let Some((id, app_id)) = request else {
            return;
        };
        let name = display_name(&app_id, &tuna_shell_host::apps::default_app_dirs());
        self.title.set_text(&title(CLIPBOARD, &name));
        self.pending.borrow_mut().show(id, app_id);
        self.window.present();
    }

    fn choose(&self, choice: Choice) {
        let Some((id, app_id)) = self.pending.borrow_mut().take() else {
            return;
        };
        let verdict = choice.verdict();
        if let Some(allow) = verdict {
            write_verdict(self.settings.as_ref(), CLIPBOARD, &app_id, allow);
        }
        (self.answer)(id, verdict);
        self.window.set_visible(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_answers_once() {
        let mut pending = Pending::default();
        pending.show(7, "org.tunaos.compass".into());
        assert_eq!(pending.take(), Some((7, "org.tunaos.compass".into())));
        assert_eq!(pending.take(), None);
    }
}
