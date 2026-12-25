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

use crate::compass_windows::{update_client_lists, ALLOWED_KEY, DENIED_KEY, SCHEMA};

/// `org.tuna.shell.launcher`, when installed with the grant keys.
pub fn settings() -> Option<gio::Settings> {
    let schema = gio::SettingsSchemaSource::default()?.lookup(SCHEMA, true)?;
    (schema.has_key(ALLOWED_KEY) && schema.has_key(DENIED_KEY)).then(|| gio::Settings::new(SCHEMA))
}

/// `(allowed, denied)` from the settings; both empty without the schema.
pub fn read_clients(settings: Option<&gio::Settings>) -> (Vec<String>, Vec<String>) {
    let Some(settings) = settings else {
        return (Vec::new(), Vec::new());
    };
    let read = |key: &str| {
        settings
            .strv(key)
            .iter()
            .map(|id| id.to_string())
            .filter(|id| !id.is_empty())
            .collect()
    };
    (read(ALLOWED_KEY), read(DENIED_KEY))
}

fn write_verdict(settings: Option<&gio::Settings>, app_id: &str, allow: bool) {
    let Some(settings) = settings else {
        return;
    };
    let (allowed, denied) = read_clients(Some(settings));
    let (allowed, denied) = update_client_lists(&allowed, &denied, app_id, allow);
    let allowed: Vec<&str> = allowed.iter().map(String::as_str).collect();
    let denied: Vec<&str> = denied.iter().map(String::as_str).collect();
    let _ = settings.set_strv(ALLOWED_KEY, allowed.as_slice());
    let _ = settings.set_strv(DENIED_KEY, denied.as_slice());
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    Allow,
    Deny,
    Close,
}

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
                ui.choose(Choice::Deny);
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
        read_clients(self.settings.as_ref())
    }

    /// Ask about `app_id`, unless a prompt is already up. Without the
    /// settings schema there is nowhere to keep a verdict: no prompt.
    pub fn ask(&self, app_id: &str) {
        if self.settings.is_none() || self.pending.borrow().is_some() {
            return;
        }
        self.prompt(app_id);
    }

    /// Put the question about `app_id` on screen.
    pub(crate) fn prompt(&self, app_id: &str) {
        self.title.set_text(&title(&display_name(app_id)));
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
        match choice {
            Choice::Allow => write_verdict(self.settings.as_ref(), &app_id, true),
            Choice::Deny => write_verdict(self.settings.as_ref(), &app_id, false),
            Choice::Close => {}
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

    #[test]
    fn verdicts_are_saved_to_the_launcher_keys() {
        let dir = tempfile::tempdir().unwrap();
        let xml = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        std::fs::write(dir.path().join("org.tuna.shell.gschema.xml"), xml).unwrap();
        let status = std::process::Command::new("glib-compile-schemas")
            .arg(dir.path())
            .status();
        if !status.is_ok_and(|s| s.success()) {
            eprintln!("skipped: no glib-compile-schemas");
            return;
        }
        let source = gio::SettingsSchemaSource::from_directory(dir.path(), None, false).unwrap();
        let schema = source.lookup(SCHEMA, false).unwrap();
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&schema, Some(&backend), None);
        assert_eq!(
            read_clients(Some(&settings)),
            (vec![], vec![]),
            "empty by default"
        );
        write_verdict(Some(&settings), "org.tunaos.compass", true);
        write_verdict(Some(&settings), "org.example.Spy", false);
        assert_eq!(
            read_clients(Some(&settings)),
            (
                vec!["org.tunaos.compass".to_owned()],
                vec!["org.example.Spy".to_owned()]
            )
        );
        write_verdict(Some(&settings), "org.tunaos.compass", false);
        assert_eq!(
            read_clients(Some(&settings)).1,
            ["org.example.Spy", "org.tunaos.compass"]
        );
    }
}
