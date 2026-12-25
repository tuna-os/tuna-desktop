//! The rules of the shell's mount dialogs, GNOME Shell 51
//! `js/ui/shellMountOperation.js`, and its `ShellMountOperation`, which the
//! automount component mounts with ([`crate::removable_media`]). The dialogs
//! themselves are [`crate::mount_operation`]'s, which Runa Tuna has its own of.
//!
//! `GMountOperation`'s own class handlers answer every request
//! `G_MOUNT_OPERATION_UNHANDLED` from an idle, so each handler here stops
//! the emission first, as `Shell.MountOperation` replaces them in C.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gio::prelude::*;

use crate::mount_operation::{Host, PasswordDialog, QuestionDialog};
use crate::network_secrets::Secret;

/// `REMEMBER_MOUNT_PASSWORD_KEY` in `org.gnome.shell`.
const REMEMBER_KEY: &str = "remember-mount-password";
/// GNOME's Disks, offered for keyfile volumes.
const DISKS_APP: &str = "org.gnome.DiskUtility.desktop";
pub const RETRY: &str = "Sorry, that didn’t work. Please try again.";
pub const BAD_PIM: &str = "The PIM must be a number or empty";

/// What stands in for the password of a volume that uses keyfiles, with the
/// name of GNOME's Disks and without that app.
pub const KEYFILES_WITH_DISKS: &str =
    "To unlock a volume that uses keyfiles, use the <i>%s</i> utility instead";
pub const KEYFILES_ELSEWHERE: &str =
    "You need an external utility like <i>Disks</i> to unlock a volume that uses keyfiles";

/// `lookup_app` for GNOME's Disks (gio 0.22 has no `DesktopAppInfo`).
pub fn disks_app() -> Option<gio::AppInfo> {
    let mut apps = gio::AppInfo::all().into_iter();
    apps.find(|app| app.id().as_deref() == Some(DISKS_APP))
}

/// Open Disks, for a volume the dialog cannot unlock.
pub fn open_disks() {
    if let Some(disks) = disks_app() {
        let context = tuna_shell_host::apps::application_launch_context();
        let _ = disks.launch(&[], Some(&context));
    }
}

/// `_setLabelsForMessage` (question): the first line is the title, the
/// rest the description.
pub fn question_labels(message: &str) -> (String, String) {
    let mut lines = message.split('\n');
    let title = lines.next().unwrap_or_default().to_owned();
    (title, lines.collect::<Vec<_>>().join("\n"))
}

/// `ShellMountPasswordDialog._init`: line one the title, line two the
/// description, each absent when empty.
pub fn password_labels(message: &str) -> (Option<String>, Option<String>) {
    let mut lines = message.split('\n');
    let mut next = || lines.next().filter(|l| !l.is_empty()).map(str::to_owned);
    let title = next();
    (title, next())
}

/// Pids of one request looked up at most: the list is the caller's.
const MAX_PIDS: usize = 256;
/// `ShellMountQuestionDialog` and `ShellProcessesDialog` answer Escape so.
pub const DISMISSED: i32 = -1;

/// The apps `_setAppsForPids` lists: each pid's app in the caller's order.
/// Pids of no known app are left out, and an app with several busy
/// processes is listed once.
pub fn apps_for_pids(pids: &[i32], app_of: impl Fn(u32) -> Option<String>) -> Vec<String> {
    let mut apps = Vec::new();
    for pid in pids.iter().take(MAX_PIDS) {
        let app = u32::try_from(*pid)
            .ok()
            .filter(|p| *p > 0)
            .and_then(&app_of);
        if let Some(app) = app.filter(|app| !apps.contains(app)) {
            apps.push(app);
        }
    }
    apps
}

/// `_setButtonsForChoices`: GNOME unshifts each choice, so the buttons
/// run last choice first; each answers its own index.
pub fn choice_buttons(choices: &[String]) -> Vec<(i32, String)> {
    choices
        .iter()
        .enumerate()
        .rev()
        .map(|(i, label)| (i as i32, label.clone()))
        .collect()
}

/// `_onEntryActivate`'s PIM: empty is 0, otherwise a decimal number
/// (VeraCrypt's PIM is a non-negative decimal integer); anything else
/// is refused with "The PIM must be a number or empty".
pub fn parse_pim(text: &str) -> Option<u32> {
    let text = text.trim();
    if text.is_empty() {
        return Some(0);
    }
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// The password dialog's answer (`response` signal).
#[derive(Debug)]
pub enum PasswordResponse {
    Cancel,
    Unlock {
        password: Secret,
        remember: bool,
        hidden_volume: bool,
        system_volume: bool,
        pim: u32,
    },
}

/// `org.gnome.shell` when installed with the remember key.
fn shell_settings() -> Option<gio::Settings> {
    let source = gio::SettingsSchemaSource::default()?;
    let schema = source.lookup("org.gnome.shell", true)?;
    schema
        .has_key(REMEMBER_KEY)
        .then(|| gio::Settings::new("org.gnome.shell"))
}

/// Whether "Remember Password" starts out checked.
pub fn remembers() -> bool {
    shell_settings().is_some_and(|s| s.boolean(REMEMBER_KEY))
}

/// The user's choice, for the next time.
pub fn remember(on: bool) {
    if let Some(settings) = shell_settings() {
        let _ = settings.set_boolean(REMEMBER_KEY, on);
    }
}

/// Where the password dialog's answer goes (its `response` signal).
pub(crate) type OnPassword = Rc<dyn Fn(PasswordResponse)>;

enum Open {
    Password(Rc<PasswordDialog>),
    Question(QuestionDialog),
}

impl Open {
    fn close(&self) {
        match self {
            Open::Password(d) => d.close(),
            Open::Question(d) => d.close(),
        }
    }
}

/// `ShellMountOperation`.
pub struct ShellMountOperation {
    op: gio::MountOperation,
    dialog: RefCell<Option<Open>>,
    existing: RefCell<Option<Rc<PasswordDialog>>>,
    drive: RefCell<Option<(gio::Drive, glib::SignalHandlerId)>>,
    closed: Cell<bool>,
}

impl ShellMountOperation {
    pub fn new(app: &Host, volume: &gio::Volume, existing: Option<Rc<PasswordDialog>>) -> Rc<Self> {
        let me = Rc::new(Self {
            op: gio::MountOperation::new(),
            dialog: RefCell::new(None),
            existing: RefCell::new(existing),
            drive: RefCell::new(None),
            closed: Cell::new(false),
        });
        let weak = Rc::downgrade(&me);
        let app_for_password = app.clone();
        me.op
            .connect_ask_password(move |op, message, _user, _domain, flags| {
                op.stop_signal_emission_by_name("ask-password");
                if let Some(me) = weak.upgrade() {
                    me.ask_password(&app_for_password, message, flags);
                }
            });
        let weak = Rc::downgrade(&me);
        let app_for_question = app.clone();
        me.op.connect_local("ask-question", false, move |args| {
            let op = args[0].get::<gio::MountOperation>().ok()?;
            op.stop_signal_emission_by_name("ask-question");
            let message = args[1].get::<String>().unwrap_or_default();
            let choices: Vec<String> = args[2].get::<Vec<String>>().unwrap_or_default();
            if let Some(me) = weak.upgrade() {
                me.ask_question(&app_for_question, &message, &choices);
            }
            None
        });
        let weak = Rc::downgrade(&me);
        me.op.connect_aborted(move |_| {
            if let Some(me) = weak.upgrade() {
                me.close();
            }
        });
        if let Some(drive) = volume.drive() {
            let weak = Rc::downgrade(&me);
            let id = drive.connect_disconnected(move |_| {
                if let Some(me) = weak.upgrade() {
                    me.close();
                }
            });
            *me.drive.borrow_mut() = Some((drive, id));
        }
        me
    }

    pub fn mount_op(&self) -> &gio::MountOperation {
        &self.op
    }

    fn close_existing(&self) {
        if let Some(existing) = self.existing.borrow_mut().take() {
            existing.close();
        }
    }

    /// `_onAskQuestion`.
    fn ask_question(self: &Rc<Self>, app: &Host, message: &str, choices: &[String]) {
        self.close_existing();
        let weak = Rc::downgrade(self);
        let dialog = QuestionDialog::open(
            app,
            message,
            &[],
            choices,
            Rc::new(move |choice| {
                if let Some(me) = weak.upgrade() {
                    me.op.set_choice(choice);
                    me.op.reply(gio::MountOperationResult::Handled);
                    me.close();
                }
            }),
        );
        if let Some(old) = self.dialog.replace(Some(Open::Question(dialog))) {
            old.close();
        }
    }

    /// `_onAskPassword`: a re-ask keeps the dialog the failed attempt used.
    fn ask_password(self: &Rc<Self>, app: &Host, message: &str, flags: gio::AskPasswordFlags) {
        let existing = self.existing.borrow_mut().take();
        let dialog = match existing {
            Some(dialog) => {
                dialog.reask();
                dialog
            }
            None => PasswordDialog::new(app, message, flags),
        };
        let op = self.op.clone();
        dialog.set_response(Some(Rc::new(move |answer| match answer {
            PasswordResponse::Cancel => op.reply(gio::MountOperationResult::Aborted),
            PasswordResponse::Unlock {
                password,
                remember,
                hidden_volume,
                system_volume,
                pim,
            } => {
                op.set_password_save(if remember {
                    gio::PasswordSave::Permanently
                } else {
                    gio::PasswordSave::Never
                });
                op.set_password(Some(password.expose()));
                op.set_is_tcrypt_hidden_volume(hidden_volume);
                op.set_is_tcrypt_system_volume(system_volume);
                op.set_pim(pim);
                op.reply(gio::MountOperationResult::Handled);
            }
        })));
        dialog.open();
        *self.dialog.borrow_mut() = Some(Open::Password(dialog));
    }

    /// `borrowDialog`: the password dialog, detached from this operation.
    pub fn borrow_dialog(&self) -> Option<Rc<PasswordDialog>> {
        match self.dialog.borrow_mut().take() {
            Some(Open::Password(dialog)) => {
                dialog.set_response(None);
                Some(dialog)
            }
            Some(other) => {
                *self.dialog.borrow_mut() = Some(other);
                None
            }
            None => None,
        }
    }

    /// `close`.
    pub fn close(&self) {
        if self.closed.replace(true) {
            return;
        }
        self.close_existing();
        if let Some(dialog) = self.dialog.borrow_mut().take() {
            dialog.close();
        }
        if let Some((drive, id)) = self.drive.borrow_mut().take() {
            drive.disconnect(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mount_prompts_split_messages_like_gnome() {
        assert_eq!(
            password_labels("Authentication Required\nEnter a passphrase to unlock “STICK”"),
            (
                Some("Authentication Required".to_owned()),
                Some("Enter a passphrase to unlock “STICK”".to_owned())
            )
        );
        // Only two lines are used; empty ones are absent.
        assert_eq!(
            password_labels("\nsecond\nthird"),
            (None, Some("second".to_owned()))
        );
        assert_eq!(
            question_labels("Title\nline one\nline two"),
            ("Title".to_owned(), "line one\nline two".to_owned())
        );
    }

    #[test]
    fn question_buttons_run_last_choice_first() {
        let choices = vec!["Cancel".to_owned(), "Unmount Anyway".to_owned()];
        assert_eq!(
            choice_buttons(&choices),
            vec![(1, "Unmount Anyway".to_owned()), (0, "Cancel".to_owned())]
        );
    }

    #[test]
    fn busy_apps_are_listed_once_in_the_callers_order() {
        let app_of = |pid: u32| match pid {
            10 | 11 => Some("org.gnome.Loupe".to_owned()),
            20 => Some("org.gnome.Nautilus".to_owned()),
            _ => None,
        };
        assert_eq!(
            apps_for_pids(&[20, 5, 10, 0, -10, 11], app_of),
            ["org.gnome.Nautilus", "org.gnome.Loupe"]
        );
        assert!(apps_for_pids(&[], app_of).is_empty());
        // A caller's endless list does not keep the shell reading /proc.
        let looked_up = Cell::new(0);
        apps_for_pids(&vec![1; 100_000], |_| {
            looked_up.set(looked_up.get() + 1);
            None
        });
        assert_eq!(looked_up.get(), MAX_PIDS);
    }

    #[test]
    fn pim_is_empty_or_a_decimal_number() {
        assert_eq!(parse_pim(""), Some(0));
        assert_eq!(parse_pim(" 485 "), Some(485));
        assert_eq!(parse_pim("12ab"), None);
        assert_eq!(parse_pim("-5"), None);
        assert_eq!(parse_pim("99999999999"), None);
    }
}
