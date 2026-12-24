//! Uninstalls a Flatpak app from its menu: finds where it is installed, asks what is to become of
//! its data, and says how it went. The commands and the words are the GTK shell's ([`uninstall`]).

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use crate::session::{Cmd, Dialog};
use crate::uninstall::{
    Plan, SCOPES, Scope, Store, flatpak_id, info_argv, notify, plan, run, text, uninstall_argv,
};
use crate::words::trs;

/// What the user does with the question.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Also deletes the app's data, or keeps it.
    DeleteData(bool),
    Uninstall,
    Close,
}

struct App {
    /// Its desktop entry, without the extension.
    id: String,
    name: String,
    store: Store,
}

struct Question {
    app: Rc<App>,
    /// `None`: the store has to choose between several.
    scope: Option<Scope>,
    delete_data: bool,
}

#[derive(Default)]
struct State {
    question: Option<Question>,
    /// Apps that are being uninstalled.
    leaving: BTreeSet<String>,
}

/// `changed` runs when there is a question, or an app is being uninstalled.
#[derive(Clone)]
pub struct Removal {
    state: Rc<RefCell<State>>,
    changed: Rc<dyn Fn()>,
}

impl Removal {
    pub fn new(changed: Rc<dyn Fn()>) -> Self {
        Self {
            state: Rc::default(),
            changed,
        }
    }

    /// Finds the app, and asks about it when it is installed once.
    pub fn start(&self, id: &str, name: &str, store: &gio::AppInfo) {
        let app = Rc::new(App {
            id: id.into(),
            name: name.into(),
            store: Store::from_app_info(store),
        });
        let this = self.clone();
        glib::spawn_future_local(async move {
            let mut found = Vec::new();
            for scope in SCOPES {
                if run(&info_argv(scope, flatpak_id(&app.id)), true).await {
                    found.push(scope);
                }
            }
            let scope = match plan(&found) {
                Plan::NotInstalled => {
                    let words = text::not_installed(&app.name);
                    return notify(&app.store, text::CANNOT_UNINSTALL, &words);
                }
                Plan::Several => None,
                Plan::One(scope) => Some(scope),
            };
            this.ask(app, scope);
        });
    }

    fn ask(&self, app: Rc<App>, scope: Option<Scope>) {
        self.state.borrow_mut().question = Some(Question {
            app,
            scope,
            delete_data: false,
        });
        (self.changed)();
    }

    /// The question, and whether data is to be deleted when that is to be chosen.
    pub fn dialog(&self) -> Option<(Dialog, Option<bool>)> {
        let state = self.state.borrow();
        let q = state.question.as_ref()?;
        let close = Cmd::Remove(Answer::Close);
        let name = &q.app.name;
        let (body, buttons) = match q.scope {
            Some(_) => {
                let go = (text::UNINSTALL, Cmd::Remove(Answer::Uninstall));
                (text::body(name), vec![(trs("Cancel"), close.clone()), go])
            }
            None => (
                text::several(name, &q.app.store.name),
                vec![(text::OK, close.clone())],
            ),
        };
        let dialog = Dialog {
            title: text::title(name),
            body,
            busy: Vec::new(),
            buttons,
            default: 0,
            cancel: close,
        };
        Some((dialog, q.scope.map(|_| q.delete_data)))
    }

    pub fn answer(&self, answer: Answer) {
        let mut state = self.state.borrow_mut();
        match (answer, &mut state.question) {
            (Answer::DeleteData(on), Some(q)) => q.delete_data = on,
            (_, question) => {
                let gone = question.take();
                drop(state);
                if let (Answer::Uninstall, Some(q)) = (answer, gone)
                    && let Some(scope) = q.scope
                {
                    self.uninstall(q.app, scope, q.delete_data);
                }
            }
        }
    }

    /// The session was locked.
    pub fn dismiss(&self) {
        self.state.borrow_mut().question = None;
    }

    pub fn leaving(&self) -> Vec<String> {
        self.state.borrow().leaving.iter().cloned().collect()
    }

    fn uninstall(&self, app: Rc<App>, scope: Scope, delete_data: bool) {
        self.state.borrow_mut().leaving.insert(app.id.clone());
        (self.changed)();
        let this = self.clone();
        glib::spawn_future_local(async move {
            let argv = uninstall_argv(flatpak_id(&app.id), scope, delete_data);
            eprintln!("runa-tuna: uninstall: {}", argv.join(" "));
            let (title, body) = match run(&argv, false).await {
                true => (
                    text::removed_title(&app.name),
                    text::removed_body(&app.name),
                ),
                false => (
                    text::failed_title(&app.name),
                    text::failed_body(&app.name, &app.store.name),
                ),
            };
            this.state.borrow_mut().leaving.remove(&app.id);
            (this.changed)();
            notify(&app.store, &title, &body);
        });
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// What is asked about an app.
    pub fn question() -> (Dialog, Option<bool>) {
        asked(Some(Scope::User)).dialog().unwrap()
    }

    fn asked(scope: Option<Scope>) -> Removal {
        let removal = Removal::new(Rc::new(|| {}));
        let app = App {
            id: "org.example.Draw".into(),
            name: "Draw".into(),
            store: Store {
                name: "Bazaar".into(),
                icon: String::new(),
            },
        };
        removal.ask(Rc::new(app), scope);
        removal
    }

    #[test]
    fn data_is_kept_unless_the_user_says_otherwise() {
        let removal = asked(Some(Scope::User));
        let (dialog, delete) = removal.dialog().unwrap();
        assert_eq!(dialog.title, "Remove Draw?");
        // Enter and Escape both leave the app alone.
        assert_eq!(dialog.buttons[dialog.default].1, dialog.cancel);
        assert_eq!(delete, Some(false));
        removal.answer(Answer::DeleteData(true));
        assert_eq!(removal.dialog().unwrap().1, Some(true));
        removal.answer(Answer::Close);
        assert!(removal.dialog().is_none() && removal.leaving().is_empty());
    }

    #[test]
    fn an_app_that_is_installed_twice_is_left_to_the_store() {
        let removal = asked(None);
        let (dialog, delete) = removal.dialog().unwrap();
        assert!(dialog.body.contains("Please use Bazaar") && delete.is_none());
        assert_eq!(dialog.buttons.len(), 1);
        removal.answer(Answer::Uninstall);
        assert!(removal.leaving().is_empty(), "nothing is uninstalled");
        let removal = asked(Some(Scope::System));
        removal.dismiss();
        assert!(removal.dialog().is_none());
    }
}
