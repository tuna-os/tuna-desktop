//! What the shell's permission questions have in common: a title, a line
//! under it, and Deny and Allow. The rules of each are with its question;
//! `consent_window` draws them.

use std::rc::Rc;

pub use tuna_shell_agents::shortcut_consent::Choice;

/// Hands on the user's choice.
pub type OnChoice = Rc<dyn Fn(Choice)>;

/// Where the question is shown.
pub trait View {
    fn show(&self, title: &str, detail: &str);
    fn hide(&self);
}
