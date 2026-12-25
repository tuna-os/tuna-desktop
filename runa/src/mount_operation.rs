//! The dialogs of `mount_rules` and `mount_handler`, the GTK shell's files: the password of an
//! encrypted drive or a server, a question about a mount, and the apps that keep one busy. Each is
//! a question of [`crate::prompts`], which shows it in its turn.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gio::prelude::*;
use tuna_shell_host::apps::AppEntry;

pub use crate::mount_rules::ShellMountOperation;
use crate::mount_rules::{
    self as rules, BAD_PIM, DISMISSED, OnPassword, PasswordResponse, RETRY, choice_buttons,
    parse_pim, password_labels, question_labels,
};
use crate::network_secrets::Secret;
use crate::prompts::{Board, MountAnswer};
use crate::session::{Needs, Prompt, PromptField};
use crate::words::{fill, tr};

/// Where the dialogs are shown.
pub type Host = Rc<Board>;

/// Asks for a password, and again after a wrong one, until it is closed.
pub struct PasswordDialog {
    board: Host,
    /// Its question, which goes to the board when it is opened.
    prompt: RefCell<Option<Prompt>>,
    mount: Cell<Option<u64>>,
    /// VeraCrypt's: with a PIM and three check boxes.
    tcrypt: bool,
    response: RefCell<Option<OnPassword>>,
}

/// Without the markup of GNOME's text.
fn plain(text: &str) -> String {
    text.replace("<i>", "").replace("</i>", "")
}

impl PasswordDialog {
    pub fn new(board: &Host, message: &str, flags: gio::AskPasswordFlags) -> Rc<Self> {
        let (title, description) = password_labels(message);
        let tcrypt = flags.contains(gio::AskPasswordFlags::TCRYPT);
        let field = |label, needs| PromptField {
            label,
            needs,
            ..Default::default()
        };
        let pim = tcrypt.then(|| field(tr("PIM Number"), Needs::Pim));
        let options = || {
            let (hidden, system) = (tr("Hidden Volume"), tr("Windows System Volume"));
            vec![hidden, system, tr("Uses Keyfiles")]
        };
        let instead = || {
            let disks = rules::disks_app().map(|d| d.name().to_string());
            let text = match &disks {
                Some(disks) => fill(rules::KEYFILES_WITH_DISKS, &[disks]),
                None => tr(rules::KEYFILES_ELSEWHERE),
            };
            (plain(&text), disks.map(|d| fill("Open %s", &[&d])))
        };
        let remember = flags.contains(gio::AskPasswordFlags::SAVING_SUPPORTED);
        let prompt = Prompt {
            title: title.unwrap_or_default(),
            body: description.unwrap_or_default(),
            options: tcrypt.then(options).unwrap_or_default(),
            instead: tcrypt.then(instead),
            fields: pim
                .into_iter()
                .chain([field(tr("Password"), Needs::Nothing)])
                .collect(),
            check: remember.then(|| (tr("Remember Password"), rules::remembers())),
            // There is always room for it.
            error: Some(String::new()),
            cancel: tr("Cancel"),
            ok: tr("Unlock"),
            open: true,
            ..Default::default()
        };
        Rc::new(Self {
            board: board.clone(),
            prompt: RefCell::new(Some(prompt)),
            mount: Cell::default(),
            tcrypt,
            response: RefCell::default(),
        })
    }

    pub fn set_response(&self, response: Option<OnPassword>) {
        *self.response.borrow_mut() = response;
    }

    /// Shows it, if it isn't there yet.
    pub fn open(self: &Rc<Self>) {
        let Some(prompt) = self.prompt.take() else {
            return;
        };
        let weak = Rc::downgrade(self);
        let answered = move |answer| {
            if let Some(dialog) = weak.upgrade() {
                dialog.answered(answer);
            }
        };
        self.mount
            .set(Some(self.board.ask_mount(prompt, Rc::new(answered))));
    }

    fn edit(&self, change: impl FnOnce(&mut Prompt)) {
        if let Some(mount) = self.mount.get() {
            self.board.edit_mount(mount, change);
        }
    }

    /// The password was wrong.
    pub fn reask(&self) {
        self.edit(|p| {
            p.error = Some(tr(RETRY));
            p.open = true;
            p.clears += 1;
            p.wiggles += 1;
        });
    }

    fn answered(&self, answer: MountAnswer) {
        let (values, checks, remember) = match answer {
            MountAnswer::Refused => return self.respond(PasswordResponse::Cancel),
            MountAnswer::Chosen(_) => return,
            MountAnswer::Typed(values, checks, remember) => (values, checks, remember),
        };
        let mut values = values.into_iter();
        let pim = match self.tcrypt {
            true => values.next().and_then(|pim| pim.expose(parse_pim)),
            false => Some(0),
        };
        let checked = |i: usize| checks.get(i) == Some(&true);
        let (Some(pim), Some(password)) = (pim, values.next()) else {
            // The dialog sends no such thing.
            return self.edit(|p| {
                p.error = Some(tr(BAD_PIM));
                p.clears += 1;
            });
        };
        if checked(2) {
            return;
        }
        rules::remember(remember);
        self.edit(|p| {
            p.open = false;
            p.error = Some(String::new());
            p.clears += 1;
        });
        self.respond(PasswordResponse::Unlock {
            password: Secret::new(password.into_string()),
            remember,
            hidden_volume: checked(0),
            system_volume: checked(1),
            pim,
        });
    }

    fn respond(&self, answer: PasswordResponse) {
        let response = self.response.borrow().clone();
        if let Some(response) = response {
            response(answer);
        }
    }

    pub fn close(&self) {
        self.set_response(None);
        self.prompt.take();
        if let Some(mount) = self.mount.take() {
            self.board.close_mount(mount);
        }
    }
}

/// Asks something about a mount. With apps it lists those that use it.
pub struct QuestionDialog {
    board: Host,
    mount: u64,
}

/// What both of these say. The buttons are the caller's.
fn question(p: &mut Prompt, message: &str, apps: &[AppEntry], choices: &[String]) {
    (p.title, p.body) = question_labels(message);
    let id = |app: &AppEntry| app.app_id.clone();
    p.apps = apps.iter().map(|app| (id(app), app.name.clone())).collect();
    p.choices = choice_buttons(choices);
}

impl QuestionDialog {
    /// `respond` gets the number of the choice, or [`DISMISSED`] for Escape.
    pub fn open(
        board: &Host,
        message: &str,
        apps: &[AppEntry],
        choices: &[String],
        respond: Rc<dyn Fn(i32)>,
    ) -> Self {
        let mut prompt = Prompt {
            open: true,
            choosing: true,
            ..Default::default()
        };
        question(&mut prompt, message, apps, choices);
        let answered = move |answer| match answer {
            MountAnswer::Chosen(choice) => respond(choice),
            MountAnswer::Refused => respond(DISMISSED),
            MountAnswer::Typed(..) => {}
        };
        Self {
            board: board.clone(),
            mount: board.ask_mount(prompt, Rc::new(answered)),
        }
    }

    /// The same request asked again: the open dialog shows the new text.
    pub fn update(&self, message: &str, apps: &[AppEntry], choices: &[String]) {
        self.board
            .edit_mount(self.mount, |p| question(p, message, apps, choices));
    }

    pub fn close(&self) {
        self.board.close_mount(self.mount);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prompts::tests::{prompts, secrets};

    type Heard = Rc<RefCell<Vec<String>>>;

    /// Asks for a password, and returns what the mount is told.
    fn asks(
        board: &Host,
        message: &str,
        flags: gio::AskPasswordFlags,
    ) -> (Rc<PasswordDialog>, Heard) {
        let dialog = PasswordDialog::new(board, message, flags);
        let heard = Heard::default();
        let tell = heard.clone();
        dialog.set_response(Some(Rc::new(move |answer| {
            tell.borrow_mut().push(match answer {
                PasswordResponse::Cancel => "cancel".into(),
                PasswordResponse::Unlock {
                    password,
                    remember,
                    hidden_volume,
                    system_volume,
                    pim,
                } => format!(
                    "{} {remember} {hidden_volume} {system_volume} {pim}",
                    password.expose()
                ),
            });
        })));
        dialog.open();
        (dialog, heard)
    }

    #[test]
    fn a_drive_is_asked_for_again_until_its_password_is_right() {
        let (p, _) = prompts();
        let message = "Authentication Required\nThe passphrase of “STICK”";
        let (dialog, heard) = asks(p.board(), message, gio::AskPasswordFlags::NEED_PASSWORD);
        let shown = p.first().unwrap();
        assert_eq!(shown.title, "Authentication Required");
        assert_eq!(shown.body, "The passphrase of “STICK”");
        assert!(shown.options.is_empty() && shown.check.is_none() && shown.fields.len() == 1);
        p.reply(shown.id, secrets(&["wrong"]), false, &[]);
        assert_eq!(*heard.borrow(), ["wrong false false false 0"]);
        assert!(!p.first().unwrap().open, "it waits for the mount");
        dialog.reask();
        dialog.open();
        let again = p.first().unwrap();
        assert!(again.open && again.id == shown.id && again.clears > shown.clears);
        assert_eq!(again.error.as_deref(), Some(RETRY));
        p.refuse(again.id);
        assert_eq!(heard.borrow()[1..], ["cancel"]);
        dialog.close();
        assert!(p.first().is_none());
        // Nothing late reaches it.
        p.reply(again.id, secrets(&["late"]), false, &[]);
        assert_eq!(heard.borrow().len(), 2);
    }

    #[test]
    fn a_veracrypt_volume_has_a_pim_and_more_to_say() {
        let (p, _) = prompts();
        let flags = gio::AskPasswordFlags::TCRYPT | gio::AskPasswordFlags::SAVING_SUPPORTED;
        let (_dialog, heard) = asks(p.board(), "Unlock", flags);
        let shown = p.first().unwrap();
        assert_eq!(shown.options.len(), 3);
        assert_eq!(shown.fields[0].needs, Needs::Pim);
        assert!(shown.fields.iter().all(|f| f.kind.is_secret()));
        let (text, _) = shown.instead.unwrap();
        assert!(text.contains("keyfiles") && !text.contains('<'), "{text}");
        let id = shown.id;
        p.reply(id, secrets(&["12ab", "typed"]), false, &[false; 3]);
        assert!(heard.borrow().is_empty());
        assert_eq!(p.first().unwrap().error.as_deref(), Some(BAD_PIM));
        // Keyfiles aren't for here.
        p.reply(id, secrets(&["", "typed"]), false, &[false, false, true]);
        assert!(heard.borrow().is_empty());
        p.reply(id, secrets(&["485", "typed"]), true, &[true, false, false]);
        assert_eq!(*heard.borrow(), ["typed true true false 485"]);
    }

    #[test]
    fn a_question_is_answered_with_the_number_of_a_choice() {
        let (p, _) = prompts();
        let heard = Rc::<RefCell<Vec<i32>>>::default();
        let tell = heard.clone();
        let respond = Rc::new(move |choice| tell.borrow_mut().push(choice));
        let choices = ["Unmount Anyway", "Cancel"].map(str::to_owned);
        let dialog = QuestionDialog::open(p.board(), "Busy\nFiles", &[], &choices, respond);
        let shown = p.first().unwrap();
        // GNOME's order: the last one is first, and has the keys.
        let buttons = [(1, "Cancel".to_owned()), (0, "Unmount Anyway".to_owned())];
        assert_eq!(shown.choices, buttons);
        dialog.update("Still busy", &[], &choices);
        let updated = p.first().unwrap();
        assert!(updated.id == shown.id && updated.title == "Still busy");
        p.choose(shown.id, 7);
        assert!(heard.borrow().is_empty(), "there is no such choice");
        p.choose(shown.id, 0);
        p.refuse(shown.id);
        assert_eq!(*heard.borrow(), [0, DISMISSED]);
        dialog.close();
        p.choose(shown.id, 0);
        assert!(p.first().is_none() && heard.borrow().len() == 2);
    }
}
