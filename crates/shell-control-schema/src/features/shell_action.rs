//! A shell key run by name, which the compositor sends once to the shell when
//! `org.tuna.Shell.Strip1.RunAction` names it (`org.tuna.shell.keybindings`
//! or `org.tuna.shell.clipboard`): the shell, not the compositor, carries out
//! what a chord of these would.

use serde::{Deserialize, Serialize};

/// Never change a shipped payload: a new shape is a new feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShellAction {
    /// `show-keyboard-shortcuts`.
    ShowKeyboardShortcuts,
    /// `speak-selection`.
    SpeakSelection,
    /// `read-window`.
    ReadWindow,
    /// `dictate`.
    Dictate,
    /// `open-agent`.
    OpenAgent,
    /// `toggle-clipboard-history` of `org.tuna.shell.clipboard`.
    ToggleClipboardHistory,
}

impl crate::Feature for ShellAction {
    const NAME: &'static str = "shell_action";

    fn is_valid(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::ShellAction;
    use crate::features::{decode, encode};

    #[test]
    fn each_action_round_trips() {
        for action in [
            ShellAction::ShowKeyboardShortcuts,
            ShellAction::SpeakSelection,
            ShellAction::ReadWindow,
            ShellAction::Dictate,
            ShellAction::OpenAgent,
            ShellAction::ToggleClipboardHistory,
        ] {
            let body = encode(&action).unwrap();
            assert_eq!(decode::<ShellAction>(&body), Ok(action));
        }
    }
}
