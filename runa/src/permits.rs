//! Asks the user whether an app may use the clipboard history, or see and switch the windows. The
//! words are the GTK shell's ([`client_grants`]); what is asked and saved is
//! [`tuna_shell_agents`]'s, and the interfaces themselves refuse an app until it is allowed.

use std::cell::RefCell;
use std::rc::Rc;

use tuna_shell_agents::clipboard_consent::{self, Choice, ClipboardConsent};
use tuna_shell_agents::windows_consent::{self, WindowsConsent};
use tuna_shell_host::control::ControlClient;

use crate::client_grants::{self as grants, Access, CLIPBOARD, WINDOWS};
use crate::session::{Cmd, Dialog};
use crate::words::trs;

struct Question {
    /// Another one for each question, so that an answer can't go to a later one.
    id: u64,
    access: Access,
    /// The app's.
    name: String,
    /// The service's number for it.
    request: u64,
}

/// The compositor's request, and whether the app may.
type Answer = (u64, Option<bool>);

#[derive(Default)]
struct Questions {
    last: u64,
    all: Vec<Question>,
}

impl Questions {
    fn put(&mut self, access: Access, name: String, request: u64) {
        self.last += 1;
        self.all.push(Question {
            id: self.last,
            access,
            name,
            request,
        });
    }
}

/// The questions there are, at most one of each kind. The first is on screen.
pub struct Permits {
    questions: Rc<RefCell<Questions>>,
    clipboard: Rc<ClipboardConsent>,
    windows: Rc<WindowsConsent>,
    /// What the compositor has to hear.
    answers: Rc<RefCell<Vec<Answer>>>,
}

impl Default for Permits {
    fn default() -> Self {
        let (questions, answers) = (Rc::new(RefCell::new(Questions::default())), Rc::default());
        let answered: Rc<RefCell<Vec<Answer>>> = Rc::clone(&answers);
        let clipboard = ClipboardConsent::new(
            clipboard_consent::settings(),
            Rc::new(move |request, allow| answered.borrow_mut().push((request, allow))),
        );
        let ask = questions.clone();
        clipboard.on_question(move |q| ask.borrow_mut().put(CLIPBOARD, q.name, q.request));
        let windows = WindowsConsent::new(windows_consent::settings());
        let ask = questions.clone();
        windows.on_question(move |q| ask.borrow_mut().put(WINDOWS, q.name, q.request));
        Self {
            questions,
            clipboard,
            windows,
            answers,
        }
    }
}

fn name_of(app: &str) -> String {
    grants::display_name(app, &tuna_shell_host::apps::default_app_dirs())
}

impl Permits {
    /// The compositor asks about an app that wants the clipboard history, or has its answer.
    pub fn clipboard(&mut self, request: Option<(u64, String)>) {
        let mut questions = self.questions.borrow_mut();
        questions.all.retain(|q| q.access != CLIPBOARD);
        drop(questions);
        self.clipboard.sync(
            request.map(|(request, app_id)| clipboard_consent::Question {
                request,
                name: name_of(&app_id),
                app_id,
            }),
        );
    }

    /// An app wants the windows. While another one is asked about, it has to call again.
    pub fn windows(&mut self, app: String) {
        self.windows.ask(&app, &name_of(&app));
    }

    /// The session was locked: nobody is asked, and nothing is saved.
    pub fn dismiss(&mut self) {
        self.clipboard.dismiss();
        self.windows.dismiss();
        self.questions.borrow_mut().all.clear();
    }

    pub fn dialog(&self) -> Option<Dialog> {
        let questions = self.questions.borrow();
        let q = questions.all.first()?;
        let deny = Cmd::Grant(q.id, Choice::Deny);
        Some(Dialog {
            title: grants::title(q.access, &q.name),
            body: grants::detail(q.access).into(),
            busy: Vec::new(),
            buttons: vec![
                (trs("Deny"), deny),
                (trs("Allow"), Cmd::Grant(q.id, Choice::Allow)),
            ],
            default: 0,
            cancel: Cmd::Grant(q.id, Choice::Escape),
        })
    }

    /// Saves the answer, and tells the compositor when it asked.
    pub fn answer(&mut self, id: u64, choice: Choice, control: Option<&mut ControlClient>) {
        let mut questions = self.questions.borrow_mut();
        let Some(at) = questions.all.iter().position(|q| q.id == id) else {
            return;
        };
        let q = questions.all.remove(at);
        drop(questions);
        match q.access {
            Access::Clipboard => self.clipboard.answer(q.request, choice),
            Access::Windows => self.windows.answer(q.request, choice),
        };
        let answers = self.answers.take();
        if let Some(control) = control {
            for (request, allow) in answers {
                let _ = control.clipboard_consent(request, allow);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(p: &Permits) -> Option<(String, Cmd)> {
        p.dialog().map(|d| (d.title, d.cancel))
    }

    #[test]
    fn it_asks_one_thing_at_a_time_and_an_answer_is_for_one_question() {
        let mut p = Permits::default();
        assert!(p.dialog().is_none());
        p.clipboard(Some((7, "org.example.A".into())));
        p.windows.prompt("org.example.B", "org.example.B");
        let first = "Allow “org.example.A” to see and paste your clipboard history?";
        assert_eq!(
            shown(&p),
            Some((first.into(), Cmd::Grant(1, Choice::Escape)))
        );
        // Another app takes the place of the first; its question isn't answered by an old press.
        p.clipboard(Some((8, "org.example.C".into())));
        p.answer(1, Choice::Close, None);
        assert_eq!(p.questions.borrow().all.len(), 2);
        p.answer(2, Choice::Close, None);
        let last = "Allow “org.example.C” to see and paste your clipboard history?";
        assert_eq!(shown(&p).unwrap().0, last);
        p.clipboard(None);
        assert!(p.dialog().is_none());
    }

    #[test]
    fn locking_takes_the_questions_away_and_deny_is_first() {
        let mut p = Permits::default();
        p.windows.prompt("org.example.B", "org.example.B");
        let d = p.dialog().unwrap();
        assert_eq!((d.buttons[0].0, d.default), ("Deny", 0));
        assert_eq!(d.body, grants::detail(WINDOWS));
        p.dismiss();
        assert!(p.dialog().is_none());
    }
}
