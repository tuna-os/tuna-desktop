//! The dialogs of GNOME Shell 51's `js/ui/shellMountOperation.js`:
//! `ShellMountPasswordDialog` (LUKS and VeraCrypt passphrases, PIM,
//! hidden/system volume, keyfiles, remember password),
//! `ShellMountQuestionDialog` and `ShellProcessesDialog`. The shell's own
//! mount operation ([`crate::mount_rules`]) and other apps'
//! ([`crate::mount_handler`]) show the same ones.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{self as gtk, gio, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tuna_auth_prompt::secret_buffer;
use tuna_shell_agents::Secret;

pub use crate::mount_rules::ShellMountOperation;
use crate::mount_rules::{
    self as rules, choice_buttons, parse_pim, password_labels, question_labels, OnPassword,
    PasswordResponse, BAD_PIM, DISMISSED, RETRY,
};

/// `LIST_ITEM_ICON_SIZE`.
const LIST_ITEM_ICON_SIZE: i32 = 48;

/// What the dialogs belong to.
pub type Host = gtk::Application;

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
        let disks = rules::disks_app();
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
        keyfiles_label.set_markup(&match &disks {
            Some(disks) => rules::KEYFILES_WITH_DISKS.replacen(
                "%s",
                &glib::markup_escape_text(&disks.name()),
                1,
            ),
            None => rules::KEYFILES_ELSEWHERE.to_owned(),
        });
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
                b.set_active(rules::remembers());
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
            b.connect_clicked(move |_| {
                rules::open_disks();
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
        rules::remember(remember);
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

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
}
