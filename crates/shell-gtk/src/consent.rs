//! What the shell's permission questions have in common: a title, a line
//! under it, and Deny and Allow. The rules of each are with its question;
//! `consent_window` draws them.

use std::rc::Rc;

/// What the user did with the question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Allow,
    Deny,
    /// Deny's key.
    Escape,
    /// The window went away without a button.
    Close,
}

/// Hands on the user's choice.
pub type OnChoice = Rc<dyn Fn(Choice)>;

/// Where the question is shown.
pub trait View {
    fn show(&self, title: &str, detail: &str);
    fn hide(&self);
}
