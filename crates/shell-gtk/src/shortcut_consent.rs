//! The shortcuts-inhibitor consent dialog. The rules and the stored verdicts
//! behind it are `tuna_shell_agents::shortcut_consent`.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use gtk::prelude::*;
use gtk4 as gtk;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tuna_shell_agents::shortcut_consent::{Choice, Question, ShortcutConsent};

/// The desktop id the compositor's app id names.
fn desktop_id(app: &str) -> String {
    if app.ends_with(".desktop") {
        app.to_owned()
    } else {
        format!("{app}.desktop")
    }
}

/// The app's stable desktop id (only when a desktop file backs it, the
/// first in `dirs`' precedence, NoDisplay ones included) and its name.
/// Ids with a path separator never resolve.
fn identify(app: &str, dirs: &[PathBuf]) -> (Option<String>, Option<String>) {
    let desktop_id = desktop_id(app);
    let stem = desktop_id.trim_end_matches(".desktop");
    let desktop = (!stem.contains('/'))
        .then(|| {
            dirs.iter()
                .map(|dir| dir.join(&desktop_id))
                .find(|path| path.is_file())
        })
        .flatten();
    let name = desktop
        .as_deref()
        .and_then(tuna_shell_host::apps::handler_entry_from_file)
        .map(|entry| entry.name);
    let known = desktop.is_some();
    let name = name.or_else(|| known.then(|| desktop_id.clone()));
    (known.then_some(desktop_id), name)
}

/// The prompt's question.
fn title(name: Option<&str>) -> String {
    name.map(|n| format!("Allow {n} to inhibit shortcuts?"))
        .unwrap_or_else(|| "Allow this app to inhibit shortcuts?".into())
}

pub struct Consent {
    window: gtk::Window,
    /// The modal fade in and out (`ModalDialog`, 100 ms).
    fade: crate::transient::ModalFade,
    title: gtk::Label,
    service: Rc<ShortcutConsent>,
    /// The request the dialog was last shown for.
    shown: Cell<u64>,
}

impl Consent {
    pub fn new(app: &gtk::Application, answer: Rc<dyn Fn(u64, bool)>) -> Rc<Self> {
        let window = gtk::Window::new();
        window.set_application(Some(app));
        window.set_title(Some("Allow inhibiting shortcuts"));
        window.add_css_class("tuna-end-session");
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some(tuna_shell_control::SHORTCUT_CONSENT_NAMESPACE));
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
        let hint = gtk::Label::new(Some("You can restore shortcuts by pressing Super+Escape"));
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
            service: ShortcutConsent::new(answer),
            shown: Cell::new(0),
        });
        let weak = Rc::downgrade(&ui);
        ui.service.on_question(move |question| {
            if let Some(ui) = weak.upgrade() {
                ui.title.set_text(&self::title(question.name.as_deref()));
                ui.shown.set(question.request);
                ui.fade.present();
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

    pub fn dismiss(&self) {
        self.service.dismiss();
        self.fade.hide();
    }

    pub fn sync(self: &Rc<Self>, request: Option<(u64, String)>) {
        self.dismiss();
        let Some((id, app)) = request else {
            return;
        };
        // Consent also identifies NoDisplay apps, which catalog discovery
        // excludes. Resolve the first desktop file in XDG precedence order.
        let (app_id, name) = identify(&app, &tuna_shell_host::apps::default_app_dirs());
        self.service.sync(Some(Question {
            request: id,
            app_id,
            name,
        }));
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
    fn apps_are_identified_by_their_first_desktop_file_only() {
        let user = tempfile::tempdir().unwrap();
        let system = tempfile::tempdir().unwrap();
        let entry = |dir: &std::path::Path, file: &str, name: &str, extra: &str| {
            std::fs::write(
                dir.join(file),
                format!("[Desktop Entry]\nType=Application\nName={name}\nExec=true\n{extra}"),
            )
            .unwrap();
        };
        entry(system.path(), "org.example.Vm.desktop", "System VM", "");
        entry(user.path(), "org.example.Vm.desktop", "User VM", "");
        entry(
            system.path(),
            "org.example.Hidden.desktop",
            "Hidden Tool",
            "NoDisplay=true\n",
        );
        let dirs = [user.path().to_path_buf(), system.path().to_path_buf()];

        // XDG precedence: the user's file wins; ".desktop" is optional.
        let (id, name) = identify("org.example.Vm", &dirs);
        assert_eq!(id.as_deref(), Some("org.example.Vm.desktop"));
        assert_eq!(name.as_deref(), Some("User VM"));
        assert_eq!(identify("org.example.Vm.desktop", &dirs).0, id);
        assert_eq!(
            title(name.as_deref()),
            "Allow User VM to inhibit shortcuts?"
        );
        // NoDisplay apps are still apps.
        assert_eq!(
            identify("org.example.Hidden", &dirs).0.as_deref(),
            Some("org.example.Hidden.desktop")
        );
        // Unknown, empty and path-like ids stay anonymous (never saved).
        std::fs::create_dir(system.path().join("sub")).unwrap();
        entry(system.path(), "sub/Evil.desktop", "Evil", "");
        for app in [
            "org.example.Missing",
            "",
            "sub/Evil",
            "../applications/org.example.Vm",
        ] {
            assert_eq!(identify(app, &dirs), (None, None), "{app:?}");
        }
        assert_eq!(title(None), "Allow this app to inhibit shortcuts?");
        // An unparseable desktop file still identifies the app by id.
        std::fs::write(
            system.path().join("org.example.Broken.desktop"),
            b"\xff\xfe",
        )
        .unwrap();
        assert_eq!(
            identify("org.example.Broken", &dirs),
            (
                Some("org.example.Broken.desktop".into()),
                Some("org.example.Broken.desktop".into())
            )
        );
    }
}
