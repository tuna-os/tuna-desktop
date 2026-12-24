//! Asks the user whether an app may use the clipboard history, or see and switch the windows. The
//! words, what is saved and where are the GTK shell's ([`client_grants`]); the interfaces
//! themselves refuse an app until it is allowed.

use tuna_shell_host::control::ControlClient;

use crate::client_grants::{self as grants, CLIPBOARD, Choice, Lists, WINDOWS};
use crate::session::{Cmd, Dialog};
use crate::words::trs;

struct Question {
    /// Another one for each question, so that an answer can't go to a later one.
    id: u64,
    lists: Lists,
    app: String,
    /// The compositor's number for it.
    request: Option<u64>,
}

/// The questions there are, at most one of each kind. The first is on screen.
#[derive(Default)]
pub struct Permits {
    last: u64,
    questions: Vec<Question>,
}

impl Permits {
    fn put(&mut self, lists: Lists, app: String, request: Option<u64>) {
        self.last += 1;
        self.questions.push(Question {
            id: self.last,
            lists,
            app,
            request,
        });
    }

    /// The compositor asks about an app that wants the clipboard history, or has its answer.
    pub fn clipboard(&mut self, request: Option<(u64, String)>) {
        self.questions.retain(|q| q.lists != CLIPBOARD);
        if let Some((request, app)) = request {
            self.put(CLIPBOARD, app, Some(request));
        }
    }

    /// An app wants the windows. While another one is asked about, it has to call again.
    pub fn windows(&mut self, app: String) {
        // Without the settings there is nowhere to keep the answer.
        let kept = grants::settings(WINDOWS).is_some();
        if kept && !self.questions.iter().any(|q| q.lists == WINDOWS) {
            self.put(WINDOWS, app, None);
        }
    }

    /// The session was locked: nobody is asked, and nothing is saved.
    pub fn dismiss(&mut self) {
        self.questions.clear();
    }

    pub fn dialog(&self) -> Option<Dialog> {
        let q = self.questions.first()?;
        let name = grants::display_name(&q.app, &tuna_shell_host::apps::default_app_dirs());
        let deny = Cmd::Grant(q.id, Choice::Deny);
        Some(Dialog {
            title: grants::title(q.lists, &name),
            body: grants::detail(q.lists).into(),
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
        let Some(at) = self.questions.iter().position(|q| q.id == id) else {
            return;
        };
        let q = self.questions.remove(at);
        let verdict = choice.verdict();
        if let Some(allow) = verdict {
            let settings = grants::settings(q.lists);
            grants::write_verdict(settings.as_ref(), q.lists, &q.app, allow);
        }
        if let (Some(request), Some(control)) = (q.request, control) {
            let _ = control.clipboard_consent(request, verdict);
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
        p.put(WINDOWS, "org.example.B".into(), None);
        let first = "Allow “org.example.A” to see and paste your clipboard history?";
        assert_eq!(
            shown(&p),
            Some((first.into(), Cmd::Grant(1, Choice::Escape)))
        );
        // Another app takes the place of the first; its question isn't answered by an old press.
        p.clipboard(Some((8, "org.example.C".into())));
        p.answer(1, Choice::Close, None);
        assert_eq!(p.questions.len(), 2);
        p.answer(2, Choice::Close, None);
        let last = "Allow “org.example.C” to see and paste your clipboard history?";
        assert_eq!(shown(&p).unwrap().0, last);
        p.clipboard(None);
        assert!(p.dialog().is_none());
    }

    #[test]
    fn locking_takes_the_questions_away_and_deny_is_first() {
        let mut p = Permits::default();
        p.put(WINDOWS, "org.example.B".into(), None);
        let d = p.dialog().unwrap();
        assert_eq!((d.buttons[0].0, d.default), ("Deny", 0));
        assert_eq!(d.body, grants::detail(WINDOWS));
        p.dismiss();
        assert!(p.dialog().is_none());
    }
}
