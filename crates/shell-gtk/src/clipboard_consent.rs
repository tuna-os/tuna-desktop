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
use std::path::PathBuf;
use std::rc::Rc;

use gtk::prelude::*;
use gtk4 as gtk;
use gtk4::gio;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::compass_windows::{update_client_lists, SCHEMA};

pub const ALLOWED_KEY: &str = "clipboard-history-allowed-clients";
pub const DENIED_KEY: &str = "clipboard-history-denied-clients";

/// Sends the user's answer for a request: `Some(allow)`, or `None` when
/// the prompt was closed unanswered.
type Answer = Rc<dyn Fn(u64, Option<bool>)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    Allow,
    Deny,
    Escape,
    Close,
}

impl Choice {
    /// The verdict to save and send; `None` saves nothing.
    fn verdict(self) -> Option<bool> {
        match self {
            Self::Allow => Some(true),
            Self::Deny | Self::Escape => Some(false),
            Self::Close => None,
        }
    }
}

/// `org.tuna.shell.launcher`, when installed with the clipboard grant keys.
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
            .map(|v| v.to_string())
            .filter(|v| !v.is_empty())
            .collect()
    };
    (read(ALLOWED_KEY), read(DENIED_KEY))
}

fn write_verdict(settings: Option<&gio::Settings>, app_id: &str, allow: bool) {
    let Some(settings) = settings else {
        return;
    };
    let (allowed, denied) = read_clients(Some(settings));
    let (next_allowed, next_denied) = update_client_lists(&allowed, &denied, app_id, allow);
    let allowed_refs: Vec<&str> = next_allowed.iter().map(String::as_str).collect();
    let denied_refs: Vec<&str> = next_denied.iter().map(String::as_str).collect();
    let _ = settings.set_strv(ALLOWED_KEY, allowed_refs.as_slice());
    let _ = settings.set_strv(DENIED_KEY, denied_refs.as_slice());
}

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
        read_clients(self.settings.as_ref())
    }

    /// Run `changed` whenever a grant list changes (a verdict here, or a
    /// revocation with `gsettings`), so the compositor hears of it at once.
    pub fn watch(&self, changed: impl Fn() + 'static) {
        if let Some(settings) = &self.settings {
            settings.connect_changed(None, move |_, key| {
                if key == ALLOWED_KEY || key == DENIED_KEY {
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
        self.title.set_text(&title(&name));
        self.pending.borrow_mut().show(id, app_id);
        self.window.present();
    }

    fn choose(&self, choice: Choice) {
        let Some((id, app_id)) = self.pending.borrow_mut().take() else {
            return;
        };
        let verdict = choice.verdict();
        if let Some(allow) = verdict {
            write_verdict(self.settings.as_ref(), &app_id, allow);
        }
        (self.answer)(id, verdict);
        self.window.set_visible(false);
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

    #[test]
    fn choices_map_allow_deny_escape_and_close() {
        assert_eq!(Choice::Allow.verdict(), Some(true));
        assert_eq!(Choice::Deny.verdict(), Some(false));
        assert_eq!(Choice::Escape.verdict(), Some(false));
        // Closing unanswered saves nothing and denies nothing.
        assert_eq!(Choice::Close.verdict(), None);
    }

    #[test]
    fn pending_answers_once() {
        let mut pending = Pending::default();
        pending.show(7, "org.tunaos.compass".into());
        assert_eq!(pending.take(), Some((7, "org.tunaos.compass".into())));
        assert_eq!(pending.take(), None);
    }

    #[test]
    fn verdicts_are_saved_to_the_launcher_clipboard_keys() {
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
        assert_eq!(read_clients(Some(&settings)), (vec![], vec![]));
        write_verdict(Some(&settings), "org.tunaos.compass", true);
        write_verdict(Some(&settings), "org.example.Spy", false);
        assert_eq!(
            read_clients(Some(&settings)),
            (
                vec!["org.tunaos.compass".to_owned()],
                vec!["org.example.Spy".to_owned()]
            )
        );
        // The list-windows grant is separate.
        assert!(settings
            .strv(crate::compass_windows::ALLOWED_KEY)
            .is_empty());
        // The clipboard preferences schema carries no grant.
        let prefs = source.lookup("org.tuna.shell.clipboard", false).unwrap();
        assert!(!prefs.has_key("allowed-clients") && !prefs.has_key(ALLOWED_KEY));
    }
}
