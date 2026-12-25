//! The clipboard history consent dialog for
//! `org.tuna.Shell.ClipboardHistory1` (`read-clipboard-history`, #1651,
//! `docs/design/clipboard-history.md`).
//!
//! When an unknown app id calls the D-Bus interface, the compositor
//! replies `NotAllowed` and asks the shell to prompt once:
//! `"Allow “App” to see and paste your clipboard history?"` with Deny
//! and Allow (Escape is Deny). The stored grants, the verdict and the
//! pending request are `tuna_shell_agents::clipboard_consent`.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use gtk::prelude::*;
use gtk4 as gtk;
use gtk4::gio;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tuna_shell_agents::clipboard_consent::{Choice, ClipboardConsent, Question};

pub use tuna_shell_agents::clipboard_consent::settings;

fn desktop_id(app: &str) -> String {
    if app.ends_with(".desktop") {
        app.to_owned()
    } else {
        format!("{app}.desktop")
    }
}

/// Resolve an application's display name from XDG desktop entries,
/// falling back to the app id itself when no desktop file exists.
pub fn display_name(app: &str, dirs: &[PathBuf]) -> String {
    let file = desktop_id(app);
    let stem = file.trim_end_matches(".desktop");
    let desktop = (!stem.contains('/'))
        .then(|| dirs.iter().map(|dir| dir.join(&file)).find(|p| p.is_file()))
        .flatten();
    desktop
        .as_deref()
        .and_then(tuna_shell_host::apps::handler_entry_from_file)
        .map(|entry| entry.name)
        .unwrap_or_else(|| app.to_owned())
}

pub fn title(name: &str) -> String {
    format!("Allow “{name}” to see and paste your clipboard history?")
}

pub struct Consent {
    window: gtk::Window,
    title: gtk::Label,
    service: Rc<ClipboardConsent>,
    /// The request the dialog was last shown for.
    shown: Cell<u64>,
}

impl Consent {
    pub fn new(
        app: &gtk::Application,
        settings: Option<gio::Settings>,
        answer: Rc<dyn Fn(u64, Option<bool>)>,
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

        let hint = gtk::Label::new(Some("You can change this permission in settings."));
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
            service: ClipboardConsent::new(settings, answer),
            shown: Cell::new(0),
        });

        let weak = Rc::downgrade(&ui);
        ui.service.on_question(move |question| {
            if let Some(ui) = weak.upgrade() {
                ui.title.set_text(&self::title(&question.name));
                ui.shown.set(question.request);
                ui.window.present();
            }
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
        self.service.clients()
    }

    /// Run `changed` whenever a grant list changes.
    pub fn watch(&self, changed: impl Fn() + 'static) {
        self.service.watch(changed);
    }

    pub fn dismiss(&self) {
        self.service.dismiss();
        self.window.set_visible(false);
    }

    pub fn sync(&self, request: Option<(u64, String)>) {
        self.dismiss();
        let Some((id, app_id)) = request else {
            return;
        };
        let name = display_name(&app_id, &tuna_shell_host::apps::default_app_dirs());
        self.service.sync(Some(Question {
            request: id,
            app_id,
            name,
        }));
    }

    fn choose(&self, choice: Choice) {
        if self.service.answer(self.shown.get(), choice) {
            self.window.set_visible(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_title_uses_app_name_and_expected_question() {
        assert_eq!(
            title("Compass"),
            "Allow “Compass” to see and paste your clipboard history?"
        );
    }

    #[test]
    fn display_name_reads_desktop_entry_or_falls_back_to_app_id() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("org.tunaos.compass.desktop"),
            "[Desktop Entry]\nName=Compass\nExec=compass\nType=Application\n",
        )
        .unwrap();
        assert_eq!(
            display_name("org.tunaos.compass", &[dir.path().to_path_buf()]),
            "Compass"
        );
        assert_eq!(
            display_name("org.example.Missing", &[dir.path().to_path_buf()]),
            "org.example.Missing"
        );
    }
}
