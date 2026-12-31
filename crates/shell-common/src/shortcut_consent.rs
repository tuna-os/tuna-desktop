//! The shortcuts-inhibitor consent dialog: which app asks, and its question.
//! The rules and the stored verdicts behind it are
//! `tuna_shell_agents::shortcut_consent`; the shell draws the [`View`].

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use tuna_shell_agents::shortcut_consent::{Question, ShortcutConsent};

use crate::consent::{Choice, OnChoice, View};

const HINT: &str = "You can restore shortcuts by pressing Super+Escape";

pub type Answer = Rc<dyn Fn(u64, bool)>;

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
    view: Rc<dyn View>,
    service: Rc<ShortcutConsent>,
    /// The request the dialog was last shown for.
    shown: Cell<u64>,
}

impl Consent {
    pub fn new(make: impl FnOnce(OnChoice) -> Rc<dyn View>, answer: Answer) -> Rc<Self> {
        let ui = Rc::new_cyclic(|weak: &Weak<Self>| {
            let weak = weak.clone();
            Self {
                view: make(Rc::new(move |choice| {
                    if let Some(ui) = weak.upgrade() {
                        ui.choose(choice);
                    }
                })),
                service: ShortcutConsent::new(answer),
                shown: Cell::new(0),
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.service.on_question(move |question| {
            if let Some(ui) = weak.upgrade() {
                ui.shown.set(question.request);
                ui.view.show(&title(question.name.as_deref()), HINT);
            }
        });
        ui
    }

    pub fn dismiss(&self) {
        self.service.dismiss();
        self.view.hide();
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
            self.view.hide();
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
