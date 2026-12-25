//! The shell's mount operation: GNOME Shell 51 `js/ui/shellMountOperation.js`
//! `ShellMountOperation` with its `ShellMountPasswordDialog` (LUKS and
//! VeraCrypt passphrases, PIM, hidden/system volume, keyfiles, remember
//! password), `ShellMountQuestionDialog` and `ShellProcessesDialog`. The
//! automount component mounts hotplugged volumes with it
//! ([`crate::removable_media`]); [`crate::mount_handler`] shows the same
//! dialogs for other apps' operations.
//!
//! `GMountOperation`'s own class handlers answer every request
//! `G_MOUNT_OPERATION_UNHANDLED` from an idle, so each handler here stops
//! the emission first, as `Shell.MountOperation` replaces them in C.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{self as gtk, gio, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tuna_auth_prompt::secret_buffer;

use crate::network_secrets::Secret;

/// `REMEMBER_MOUNT_PASSWORD_KEY` in `org.gnome.shell`.
const REMEMBER_KEY: &str = "remember-mount-password";
/// GNOME's Disks, offered for keyfile volumes.
const DISKS_APP: &str = "org.gnome.DiskUtility.desktop";
const RETRY: &str = "Sorry, that didn’t work. Please try again.";
const BAD_PIM: &str = "The PIM must be a number or empty";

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

/// `LIST_ITEM_ICON_SIZE`.
const LIST_ITEM_ICON_SIZE: i32 = 48;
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

/// A layer-shell modal like the polkit dialog's.
pub(crate) fn modal_window(app: &gtk::Application, title: &str) -> gtk::Window {
    let window = gtk::Window::new();
    window.set_application(Some(app));
    window.add_css_class("tuna-end-session");
    window.add_css_class("tuna-polkit");
    window.add_css_class("tuna-mount-operation");
    window.set_title(Some(title));
    window.init_layer_shell();
    window.set_layer(Layer::Overlay);
    window.set_namespace(Some(tuna_shell_control::MOUNT_OPERATION_NAMESPACE));
    for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
        window.set_anchor(edge, true);
    }
    window.set_exclusive_zone(-1);
    window.set_keyboard_mode(KeyboardMode::Exclusive);
    window
}

pub(crate) fn card() -> (gtk::Box, gtk::Box) {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 18);
    card.add_css_class("modal-dialog");
    card.add_css_class("prompt-dialog");
    card.set_halign(gtk::Align::Center);
    card.set_valign(gtk::Align::Center);
    card.set_size_request(411, -1);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 18);
    content.add_css_class("modal-dialog-content-box");
    card.append(&content);
    (card, content)
}

/// `Dialog.MessageDialogContent`: a title and a wrapped description.
fn message_content(content: &gtk::Box, title: Option<&str>, description: Option<&str>) {
    let header = gtk::Box::new(gtk::Orientation::Vertical, 18);
    for (text, class) in [
        (title, "message-dialog-title"),
        (description, "message-dialog-description"),
    ] {
        let Some(text) = text.filter(|t| !t.is_empty()) else {
            continue;
        };
        let label = gtk::Label::new(Some(text));
        label.add_css_class(class);
        label.set_wrap(true);
        label.set_max_width_chars(1);
        label.set_hexpand(true);
        label.set_justify(gtk::Justification::Center);
        header.append(&label);
    }
    content.append(&header);
}

pub(crate) fn button_box() -> gtk::Box {
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    buttons.add_css_class("modal-dialog-button-box");
    buttons.set_homogeneous(true);
    buttons
}

pub(crate) fn dialog_button(label: &str) -> gtk::Button {
    let button = gtk::Button::with_label(label);
    button.add_css_class("modal-dialog-button");
    button
}

/// The window fades out, then goes.
pub(crate) fn close_window(window: &gtk::Window, fade: &crate::transient::ModalFade) {
    if !window.is_visible() {
        window.destroy();
        return;
    }
    window.connect_visible_notify(|w| {
        if !w.is_visible() {
            w.destroy();
        }
    });
    fade.hide();
}

/// `org.gnome.shell` when installed with the remember key.
fn shell_settings() -> Option<gio::Settings> {
    let source = gio::SettingsSchemaSource::default()?;
    let schema = source.lookup("org.gnome.shell", true)?;
    schema
        .has_key(REMEMBER_KEY)
        .then(|| gio::Settings::new("org.gnome.shell"))
}

/// Where the password dialog's answer goes (its `response` signal).
pub(crate) type OnPassword = Rc<dyn Fn(PasswordResponse)>;

/// `ShellMountPasswordDialog`.
pub struct PasswordDialog {
    window: gtk::Window,
    fade: crate::transient::ModalFade,
    password: gtk::PasswordEntry,
    wiggle: crate::lock_wiggle::Wiggle,
    pim: Option<gtk::PasswordEntry>,
    hidden_volume: Option<gtk::CheckButton>,
    system_volume: Option<gtk::CheckButton>,
    remember: Option<gtk::CheckButton>,
    spinner: gtk::Spinner,
    error: gtk::Label,
    response: RefCell<Option<OnPassword>>,
}

impl PasswordDialog {
    pub fn new(app: &gtk::Application, message: &str, flags: gio::AskPasswordFlags) -> Rc<Self> {
        let (title, description) = password_labels(message);
        let window = modal_window(app, title.as_deref().unwrap_or("Unlock"));
        // `lookup_app` (gio 0.22 has no `DesktopAppInfo`).
        let disks = gio::AppInfo::all()
            .into_iter()
            .find(|app| app.id().as_deref() == Some(DISKS_APP));
        let (card, content) = card();
        message_content(&content, title.as_deref(), description.as_deref());

        let tcrypt = flags.contains(gio::AskPasswordFlags::TCRYPT);
        let check = |label: &str| {
            let b = gtk::CheckButton::with_label(label);
            content.append(&b);
            b
        };
        let (hidden_volume, system_volume, keyfiles) = if tcrypt {
            (
                Some(check("Hidden Volume")),
                Some(check("Windows System Volume")),
                Some(check("Uses Keyfiles")),
            )
        } else {
            (None, None, None)
        };
        let keyfiles_label = gtk::Label::new(None);
        keyfiles_label.set_wrap(true);
        keyfiles_label.set_visible(false);
        match &disks {
            Some(disks) => keyfiles_label.set_markup(&format!(
                "To unlock a volume that uses keyfiles, use the <i>{}</i> utility instead",
                glib::markup_escape_text(&disks.name())
            )),
            None => keyfiles_label.set_markup(
                "You need an external utility like <i>Disks</i> to unlock a volume that uses keyfiles",
            ),
        }
        if tcrypt {
            content.append(&keyfiles_label);
        }
        let entry = |hint: &str| {
            let e = gtk::PasswordEntry::new();
            e.add_css_class("prompt-dialog-password-entry");
            e.set_hexpand(true);
            e.set_property("placeholder-text", hint);
            e.update_property(&[gtk::accessible::Property::Label(hint)]);
            crate::lockdown::bind_password_entry(&e);
            e
        };
        let grid = gtk::Grid::new();
        grid.add_css_class("prompt-dialog-password-grid");
        grid.set_row_spacing(6);
        grid.set_column_spacing(6);
        let mut row = 0;
        let pim = tcrypt.then(|| {
            let pim = entry("PIM Number");
            grid.attach(&pim, 0, row, 1, 1);
            row += 1;
            pim
        });
        let password = entry("Password");
        let wiggle = crate::lock_wiggle::Wiggle::new(&password);
        wiggle.set_hexpand(true);
        let spinner = gtk::Spinner::new();
        spinner.set_size_request(16, 16);
        grid.attach(&wiggle, 0, row, 1, 1);
        grid.attach(&spinner, 1, row, 1, 1);
        row += 1;
        let error = gtk::Label::new(None);
        error.add_css_class("prompt-dialog-error-label");
        error.set_wrap(true);
        error.set_opacity(0.0);
        grid.attach(&error, 0, row, 2, 1);
        content.append(&grid);
        let remember = flags
            .contains(gio::AskPasswordFlags::SAVING_SUPPORTED)
            .then(|| {
                let b = check("Remember Password");
                b.set_active(shell_settings().is_some_and(|s| s.boolean(REMEMBER_KEY)));
                b
            });

        let buttons = button_box();
        let cancel = dialog_button("Cancel");
        let unlock = dialog_button("Unlock");
        let open_disks = disks
            .as_ref()
            .map(|d| dialog_button(&format!("Open {}", d.name())));
        buttons.append(&cancel);
        buttons.append(&unlock);
        if let Some(b) = &open_disks {
            b.set_visible(false);
            buttons.append(b);
        }
        card.append(&buttons);
        window.set_child(Some(&card));

        let dialog = Rc::new(Self {
            fade: crate::transient::ModalFade::new(&window),
            window,
            password,
            wiggle,
            pim,
            hidden_volume,
            system_volume,
            remember,
            spinner,
            error,
            response: RefCell::new(None),
        });
        let weak = Rc::downgrade(&dialog);
        cancel.connect_clicked(move |_| {
            if let Some(d) = weak.upgrade() {
                d.respond(PasswordResponse::Cancel);
            }
        });
        let weak = Rc::downgrade(&dialog);
        unlock.connect_clicked(move |_| {
            if let Some(d) = weak.upgrade() {
                d.activate();
            }
        });
        for e in std::iter::once(&dialog.password).chain(dialog.pim.as_ref()) {
            let weak = Rc::downgrade(&dialog);
            e.connect_activate(move |_| {
                if let Some(d) = weak.upgrade() {
                    d.activate();
                }
            });
        }
        if let Some(b) = &open_disks {
            let weak = Rc::downgrade(&dialog);
            let disks = disks.clone();
            b.connect_clicked(move |_| {
                if let Some(disks) = &disks {
                    let context = tuna_shell_host::apps::application_launch_context();
                    let _ = disks.launch(&[], Some(&context));
                }
                if let Some(d) = weak.upgrade() {
                    d.respond(PasswordResponse::Cancel);
                }
            });
        }
        // `_onKeyfilesCheckboxClicked`: keyfile volumes go to Disks.
        if let Some(keyfiles) = keyfiles {
            let weak = Rc::downgrade(&dialog);
            keyfiles.connect_toggled(move |k| {
                let Some(d) = weak.upgrade() else { return };
                let on = k.is_active();
                d.password.set_sensitive(!on);
                if let Some(p) = &d.pim {
                    p.set_sensitive(!on);
                }
                if let Some(r) = &d.remember {
                    r.set_sensitive(!on);
                }
                keyfiles_label.set_visible(on);
                unlock.set_visible(!on);
                if let Some(b) = &open_disks {
                    b.set_visible(on);
                }
            });
        }
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(&dialog);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape {
                if let Some(d) = weak.upgrade() {
                    d.respond(PasswordResponse::Cancel);
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        dialog.window.add_controller(keys);
        dialog
    }

    pub(crate) fn set_response(&self, response: Option<OnPassword>) {
        *self.response.borrow_mut() = response;
    }

    fn respond(&self, answer: PasswordResponse) {
        let response = self.response.borrow().clone();
        if let Some(response) = response {
            response(answer);
        }
    }

    pub fn open(&self) {
        self.fade.present();
        self.password.grab_focus();
    }

    /// `reaskPassword`.
    pub fn reask(&self) {
        self.spinner.stop();
        self.password.set_text("");
        self.error.set_label(RETRY);
        self.error.set_opacity(1.0);
        self.wiggle.start();
        self.password.grab_focus();
    }

    /// `_onEntryActivate`.
    fn activate(&self) {
        let mut pim = 0;
        if let Some(entry) = &self.pim {
            match parse_pim(&secret_buffer::typed(entry)) {
                Some(value) => pim = value,
                None => {
                    entry.set_text("");
                    self.error.set_label(BAD_PIM);
                    self.error.set_opacity(1.0);
                    return;
                }
            }
            self.error.set_opacity(0.0);
        }
        let remember = self.remember.as_ref().is_some_and(|r| r.is_active());
        if let Some(settings) = shell_settings() {
            let _ = settings.set_boolean(REMEMBER_KEY, remember);
        }
        self.spinner.start();
        self.respond(PasswordResponse::Unlock {
            password: Secret::new(secret_buffer::typed(&self.password).to_string()),
            remember,
            hidden_volume: self.hidden_volume.as_ref().is_some_and(|c| c.is_active()),
            system_volume: self.system_volume.as_ref().is_some_and(|c| c.is_active()),
            pim,
        });
    }

    pub fn close(&self) {
        self.set_response(None);
        close_window(&self.window, &self.fade);
    }
}

/// What `ShellMountQuestionDialog` and `ShellProcessesDialog` draw, each
/// part replaced as the caller updates the request.
struct ChoiceCard {
    card: gtk::Box,
    message: gtk::Box,
    section: gtk::Box,
    list: gtk::Box,
    buttons: gtk::Box,
    choices: RefCell<Vec<String>>,
    respond: Rc<dyn Fn(i32)>,
}

impl ChoiceCard {
    fn new(respond: Rc<dyn Fn(i32)>) -> Self {
        let (card, content) = card();
        let message = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&message);
        // `Dialog.ListSection`, without a title.
        let (section, list) = crate::power::list_section("");
        content.append(&section);
        let buttons = button_box();
        card.append(&buttons);
        Self {
            card,
            message,
            section,
            list,
            buttons,
            choices: RefCell::default(),
            respond,
        }
    }

    /// `update`. The buttons stay, and keep the focus, while the choices
    /// are the same.
    fn update(&self, message: &str, apps: &[tuna_shell_host::apps::AppEntry], choices: &[String]) {
        let (title, description) = question_labels(message);
        clear(&self.message);
        message_content(&self.message, Some(&title), Some(&description));
        clear(&self.list);
        for app in apps {
            self.list.append(&app_row(app));
        }
        self.section.set_visible(!apps.is_empty());
        if *self.choices.borrow() == choices {
            return;
        }
        *self.choices.borrow_mut() = choices.to_vec();
        clear(&self.buttons);
        for (choice, label) in choice_buttons(choices) {
            let button = dialog_button(&label);
            let respond = self.respond.clone();
            button.connect_clicked(move |_| respond(choice));
            self.buttons.append(&button);
        }
        if let Some(first) = self.buttons.first_child() {
            first.grab_focus();
        }
    }
}

fn clear(parent: &gtk::Box) {
    while let Some(child) = parent.first_child() {
        parent.remove(&child);
    }
}

/// `Dialog.ListSectionItem` with the app's icon and name.
fn app_row(app: &tuna_shell_host::apps::AppEntry) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.add_css_class("dialog-list-item");
    let icon = app
        .icon
        .as_deref()
        .and_then(crate::notify::source_icon)
        .map(|icon| gtk::Image::from_gicon(&icon))
        .unwrap_or_else(|| gtk::Image::from_icon_name("application-x-executable"));
    icon.set_pixel_size(LIST_ITEM_ICON_SIZE);
    let name = gtk::Label::new(Some(&app.name));
    name.add_css_class("dialog-list-item-title");
    name.set_xalign(0.0);
    name.set_wrap(true);
    row.append(&icon);
    row.append(&name);
    row
}

/// `ShellMountQuestionDialog`, and `ShellProcessesDialog` when it is given
/// apps to list.
pub(crate) struct QuestionDialog {
    window: gtk::Window,
    fade: crate::transient::ModalFade,
    card: ChoiceCard,
}

impl QuestionDialog {
    pub(crate) fn close(&self) {
        close_window(&self.window, &self.fade);
    }

    /// `respond` gets the choice's index, or [`DISMISSED`] for Escape.
    pub(crate) fn open(
        app: &gtk::Application,
        message: &str,
        apps: &[tuna_shell_host::apps::AppEntry],
        choices: &[String],
        respond: Rc<dyn Fn(i32)>,
    ) -> Self {
        let window = modal_window(app, &question_labels(message).0);
        let card = ChoiceCard::new(respond.clone());
        window.set_child(Some(&card.card));
        card.update(message, apps, choices);
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape {
                respond(DISMISSED);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(keys);
        let fade = crate::transient::ModalFade::new(&window);
        fade.present();
        Self { window, fade, card }
    }

    /// The same request asked again: the open dialog shows the new text.
    pub(crate) fn update(
        &self,
        message: &str,
        apps: &[tuna_shell_host::apps::AppEntry],
        choices: &[String],
    ) {
        self.window.set_title(Some(&question_labels(message).0));
        self.card.update(message, apps, choices);
    }
}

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
    pub fn new(
        app: &gtk::Application,
        volume: &gio::Volume,
        existing: Option<Rc<PasswordDialog>>,
    ) -> Rc<Self> {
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
    fn ask_question(self: &Rc<Self>, app: &gtk::Application, message: &str, choices: &[String]) {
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
    fn ask_password(
        self: &Rc<Self>,
        app: &gtk::Application,
        message: &str,
        flags: gio::AskPasswordFlags,
    ) {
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

    /// Every label shown under `widget`, in order.
    fn labels(widget: &gtk::Widget) -> Vec<String> {
        if !widget.get_visible() {
            return Vec::new();
        }
        if let Some(label) = widget.downcast_ref::<gtk::Label>() {
            return vec![label.text().to_string()];
        }
        let mut out = Vec::new();
        let mut child = widget.first_child();
        while let Some(c) = child {
            out.extend(labels(&c));
            child = c.next_sibling();
        }
        out
    }

    #[test]
    fn actual_gtk_processes_card_updates_in_place() {
        // GTK belongs to one thread: the gtk-shell lane runs this test alone.
        if std::env::var_os("TUNA_REQUIRE_MOUNT_DIALOG").is_none() {
            return;
        }
        assert!(std::env::var_os("WAYLAND_DISPLAY").is_none());
        gtk::init().expect("actual GTK display required");
        let app = |name: &str| tuna_shell_host::apps::AppEntry {
            app_id: format!("{name}.desktop"),
            name: name.to_owned(),
            generic_name: None,
            keywords: Vec::new(),
            argv: Vec::new(),
            icon: None,
            categories: Vec::new(),
            new_window: Default::default(),
            terminal: false,
            startup_wm_class: None,
        };
        let choices = ["Cancel".to_owned(), "Unmount Anyway".to_owned()];
        let answered = Rc::new(Cell::new(None));
        let card = ChoiceCard::new({
            let answered = answered.clone();
            Rc::new(move |choice| answered.set(Some(choice)))
        });
        card.update(
            "Volume is busy\nTwo apps",
            &[app("Files"), app("Loupe")],
            &choices,
        );
        assert_eq!(
            labels(card.card.upcast_ref()),
            [
                "Volume is busy",
                "Two apps",
                "Files",
                "Loupe",
                "Unmount Anyway",
                "Cancel"
            ]
        );
        let button = card.buttons.first_child().unwrap();
        card.update("Volume is busy\nOne app", &[app("Loupe")], &choices);
        assert_eq!(
            labels(card.card.upcast_ref()),
            [
                "Volume is busy",
                "One app",
                "Loupe",
                "Unmount Anyway",
                "Cancel"
            ]
        );
        assert_eq!(card.buttons.first_child().unwrap(), button, "same buttons");
        button.downcast::<gtk::Button>().unwrap().emit_clicked();
        assert_eq!(answered.get(), Some(1));
        // With no app left to name, the list goes.
        card.update("Volume is busy", &[], &choices[..1]);
        assert_eq!(labels(card.card.upcast_ref()), ["Volume is busy", "Cancel"]);
        println!(
            "MOUNT-PROCESSES pass the busy-volume card lists the apps, updates in place with the same buttons, answers the clicked choice and drops an empty list"
        );
    }

    /// Where AT-SPI says a widget is in its window: GTK adds up each
    /// widget's bounds in its parent, which leaves out every ancestor's CSS
    /// padding and border. V-ENCRYPTED-MEDIA and V-MOUNT-HANDLER click
    /// there.
    fn accessible_centre(widget: &gtk::Widget) -> (f32, f32) {
        let (mut x, mut y) = (0, 0);
        let (_, _, width, height) = widget.bounds().expect("allocated");
        let mut next = Some(widget.clone());
        while let Some(current) = next {
            let (dx, dy, _, _) = current.bounds().expect("allocated");
            (x, y) = (x + dx, y + dy);
            next = current.parent();
        }
        ((x + width / 2) as f32, (y + height / 2) as f32)
    }

    #[test]
    fn actual_gtk_mount_dialog_buttons_are_hit_by_their_accessible_extents() {
        // GTK belongs to one thread: the gtk-shell lane runs this test alone.
        if std::env::var_os("TUNA_REQUIRE_MOUNT_DIALOG").is_none() {
            return;
        }
        assert!(std::env::var_os("WAYLAND_DISPLAY").is_none());
        gtk::init().expect("actual GTK display required");
        let style = gtk::CssProvider::new();
        style.load_from_string(include_str!("style.css"));
        gtk::style_context_add_provider_for_display(
            &gtk::gdk::Display::default().expect("display"),
            &style,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        let window = gtk::Window::new();
        for class in ["tuna-end-session", "tuna-polkit", "tuna-mount-operation"] {
            window.add_css_class(class);
        }
        let card = ChoiceCard::new(Rc::new(|_| {}));
        card.update(
            "Authentication Required\nA passphrase is needed",
            &[],
            &["Unlock".to_owned(), "Cancel".to_owned()],
        );
        window.set_child(Some(&card.card));
        window.set_default_size(800, 600);
        window.present();
        let context = glib::MainContext::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while card.card.width() == 0 {
            assert!(std::time::Instant::now() < deadline, "never allocated");
            context.iteration(false);
        }
        let mut button = card.buttons.first_child();
        let mut checked = 0;
        while let Some(current) = button {
            let drawn = current.compute_bounds(&window).expect("allocated");
            let label = current.first_child().expect("a label");
            // The gate clicks the innermost node of the button's name.
            let (x, y) = accessible_centre(&label);
            assert!(
                drawn.contains_point(&gtk::graphene::Point::new(x, y)),
                "accessible centre ({x}, {y}) is outside the button at {drawn:?}"
            );
            checked += 1;
            button = current.next_sibling();
        }
        assert_eq!(checked, 2);
        window.destroy();
        println!(
            "MOUNT-BUTTON-EXTENTS pass the mount dialog's buttons are drawn where a click on their accessible extents lands"
        );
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
