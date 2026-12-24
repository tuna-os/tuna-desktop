//! The keyring prompt's dialog: GNOME Shell 51's `KeyringDialog`
//! (`components/keyring.js`), a `prompt-dialog` modal over the dimmed
//! screen like the polkit agent's ([`crate::polkit`]): the message and
//! description, a password entry, a confirmation entry when the password
//! is new, a warning line, a choice check box and the cancel and continue
//! buttons. `ShellKeyringPrompt.complete` is here: a new password must be
//! typed twice the same.
//!
//! The dialog knows nothing of D-Bus. [`crate::keyring_prompter`] shows a
//! [`View`] and hears the user's [`Event`].

use std::cell::Cell;
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4::{gdk, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tuna_auth_prompt::secret_buffer;
use zeroize::Zeroizing;

use crate::keyring_prompter::{Kind, View};
use crate::transient::{fade, Frame, MotionBin, Player};

/// What the user did.
pub enum Event {
    /// Continue on a password prompt, with the choice check box.
    Password {
        secret: Zeroizing<String>,
        choice: bool,
    },
    /// Continue on a confirm prompt.
    Confirm { choice: bool },
    /// Cancel or Escape.
    Cancel,
    /// The dialog refused the input and says why (passwords differ).
    Warning(String),
}

pub const MISMATCH: &str = "Passwords do not match";
pub const BLANK: &str = "Password cannot be blank";
/// shellEntry.js `CapsLockWarning`.
const CAPS_LOCK_WARNING: &str = "Caps lock is on";

/// The card's width, its 24 px padding on each side included.
const CARD_WIDTH: i32 = 459;
/// Between the card's parts: header, fields and buttons.
const SPACING: i32 = 18;
/// Between the entries, and down to the warning.
const FIELD_SPACING: i32 = 8;
const BUTTON_SPACING: i32 = 12;

/// `shell_keyring_prompt_complete`'s checks on a new password: the two
/// entries match; with `GNOME_KEYRING_PARANOID` set it is not blank.
/// GNOME's own test there refuses every new password in paranoid mode,
/// whether or not it is blank; the check is applied as the message says.
pub fn check_new_password(
    password: &str,
    confirm: &str,
    paranoid: bool,
) -> Result<(), &'static str> {
    if password != confirm {
        return Err(MISMATCH);
    }
    if paranoid && password.is_empty() {
        return Err(BLANK);
    }
    Ok(())
}

/// `CapsLockWarning._sync`'s ease.
const CAPS_LOCK_MS: f64 = 200.0;

/// keyring.js `syncCapsLockWarningVisibility` and the warning's own `_sync`:
/// password prompts have it, new or not, while Caps Lock is on.
fn caps_warning(kind: Kind, caps_locked: bool) -> bool {
    kind == Kind::Password && caps_locked
}

/// The warning's height and opacity `t` into its ease from `from`.
fn caps_warning_frame(from: Frame, on: bool, t: f64) -> Frame {
    let to = if on { 1.0 } else { 0.0 };
    Frame {
        opacity: fade(from.opacity, to, t),
        extent: fade(from.extent, to, t),
        ..Frame::REST
    }
}

fn paranoid() -> bool {
    std::env::var_os("GNOME_KEYRING_PARANOID").is_some_and(|v| !v.is_empty())
}

pub struct KeyringDialog {
    window: gtk::Window,
    fade: crate::transient::ModalFade,
    message: gtk::Label,
    description: gtk::Label,
    password: gtk::PasswordEntry,
    password_wiggle: crate::lock_wiggle::Wiggle,
    confirm: gtk::PasswordEntry,
    caps_lock: MotionBin,
    caps_lock_player: Player,
    /// Whether the Caps Lock warning shows, or is on its way to.
    caps_lock_on: Cell<bool>,
    keyboard: Option<gdk::Device>,
    warning: gtk::Label,
    choice: gtk::CheckButton,
    cancel: gtk::Button,
    ok: gtk::Button,
    /// The unanswered prompt's kind.
    kind: Cell<Option<Kind>>,
    /// The kind of the prompt on screen, answered or not.
    shown: Cell<Kind>,
    new_password: Cell<bool>,
    on_event: Rc<dyn Fn(Event)>,
}

/// An entry that assistive technology calls `name`; like GNOME's it shows no
/// placeholder.
fn entry(name: &str) -> gtk::PasswordEntry {
    let entry = gtk::PasswordEntry::new();
    entry.add_css_class("prompt-dialog-password-entry");
    entry.set_halign(gtk::Align::Center);
    entry.update_property(&[gtk::accessible::Property::Label(name)]);
    crate::lockdown::bind_password_entry(&entry);
    entry
}

fn heading(class: &str) -> gtk::Label {
    let label = gtk::Label::new(None);
    label.add_css_class(class);
    label.set_wrap(true);
    label.set_max_width_chars(1);
    label.set_hexpand(true);
    label.set_justify(gtk::Justification::Center);
    label
}

impl KeyringDialog {
    pub fn new(app: &gtk::Application, on_event: Rc<dyn Fn(Event)>) -> Rc<Self> {
        let window = gtk::Window::new();
        window.set_application(Some(app));
        window.add_css_class("tuna-end-session");
        window.add_css_class("tuna-polkit");
        window.add_css_class("tuna-keyring-prompt");
        window.set_title(Some("Keyring Prompt"));
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some(tuna_shell_control::KEYRING_PROMPT_NAMESPACE));
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::Exclusive);

        let card = gtk::Box::new(gtk::Orientation::Vertical, SPACING);
        card.add_css_class("modal-dialog");
        card.add_css_class("prompt-dialog");
        card.set_halign(gtk::Align::Center);
        card.set_valign(gtk::Align::Center);
        card.set_size_request(CARD_WIDTH, -1);
        let content = gtk::Box::new(gtk::Orientation::Vertical, SPACING);
        content.add_css_class("modal-dialog-content-box");
        let header = gtk::Box::new(gtk::Orientation::Vertical, SPACING);
        let message = heading("message-dialog-title");
        let description = heading("message-dialog-description");
        header.append(&message);
        header.append(&description);
        content.append(&header);

        let fields = gtk::Box::new(gtk::Orientation::Vertical, FIELD_SPACING);
        fields.add_css_class("prompt-dialog-password-layout");
        let password = entry("Password");
        let password_wiggle = crate::lock_wiggle::Wiggle::new(&password);
        password_wiggle.set_halign(gtk::Align::Center);
        let confirm = entry("Confirm Password");
        // GNOME's `warningBox`: the Caps Lock warning right over the
        // client's, with no room of its own while the lock is off.
        let warnings = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let caps_label = gtk::Label::new(Some(&crate::i18n::tr(CAPS_LOCK_WARNING)));
        caps_label.add_css_class("caps-lock-warning-label");
        caps_label.set_wrap(true);
        caps_label.set_justify(gtk::Justification::Center);
        let caps_lock = MotionBin::new(&caps_label);
        caps_lock.set_visible(false);
        let warning = gtk::Label::new(None);
        warning.add_css_class("prompt-dialog-error-label");
        warning.set_wrap(true);
        warning.set_opacity(0.0);
        fields.append(&password_wiggle);
        fields.append(&confirm);
        warnings.append(&caps_lock);
        warnings.append(&warning);
        fields.append(&warnings);
        content.append(&fields);
        let choice = gtk::CheckButton::new();
        content.append(&choice);
        card.append(&content);

        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, BUTTON_SPACING);
        buttons.add_css_class("modal-dialog-button-box");
        buttons.set_homogeneous(true);
        let cancel = gtk::Button::with_label("Cancel");
        cancel.add_css_class("modal-dialog-button");
        let ok = gtk::Button::with_label("Continue");
        ok.add_css_class("modal-dialog-button");
        buttons.append(&cancel);
        buttons.append(&ok);
        card.append(&buttons);
        window.set_child(Some(&card));

        let dialog = Rc::new(Self {
            fade: crate::transient::ModalFade::new(&window),
            window,
            message,
            description,
            password,
            password_wiggle,
            confirm,
            caps_lock,
            caps_lock_player: Player::new("caps-lock-warning"),
            caps_lock_on: Cell::new(false),
            keyboard: gdk::Display::default()
                .and_then(|display| display.default_seat())
                .and_then(|seat| seat.keyboard()),
            warning,
            choice,
            cancel,
            ok,
            kind: Cell::new(None),
            shown: Cell::new(Kind::Confirm),
            new_password: Cell::new(false),
            on_event,
        });
        let weak = Rc::downgrade(&dialog);
        dialog.cancel.connect_clicked({
            let weak = weak.clone();
            move |_| {
                if let Some(d) = weak.upgrade() {
                    d.cancelled();
                }
            }
        });
        dialog.ok.connect_clicked({
            let weak = weak.clone();
            move |_| {
                if let Some(d) = weak.upgrade() {
                    d.continued();
                }
            }
        });
        // Enter in the password goes on to the confirmation when there is
        // one, and continues otherwise; Enter in the confirmation continues.
        dialog.password.connect_activate({
            let weak = weak.clone();
            move |_| {
                if let Some(d) = weak.upgrade() {
                    if d.confirm.is_visible() {
                        d.confirm.grab_focus();
                    } else {
                        d.continued();
                    }
                }
            }
        });
        dialog.confirm.connect_activate({
            let weak = weak.clone();
            move |_| {
                if let Some(d) = weak.upgrade() {
                    d.continued();
                }
            }
        });
        if let Some(keyboard) = &dialog.keyboard {
            let weak = weak.clone();
            keyboard.connect_caps_lock_state_notify(move |keyboard| {
                if let Some(d) = weak.upgrade() {
                    d.sync_caps_lock(keyboard.is_caps_locked(), true);
                }
            });
        }
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                if let Some(d) = weak.upgrade() {
                    d.cancelled();
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        dialog.window.add_controller(keys);
        dialog
    }

    fn emit(&self, event: Event) {
        (self.on_event)(event);
    }

    /// Show a prompt (`_onShowPassword` and `_onShowConfirm`): the labels,
    /// the entries empty and live.
    pub fn show(&self, view: &View) {
        let props = &view.props;
        for (label, text) in [
            (&self.message, &props.message),
            (&self.description, &props.description),
        ] {
            label.set_label(text);
            label.set_visible(!text.is_empty());
        }
        self.cancel.set_label(&props.cancel_label);
        self.ok.set_label(&props.continue_label);
        self.choice.set_label(Some(&props.choice_label));
        self.choice.set_visible(!props.choice_label.is_empty());
        self.choice.set_active(props.choice_chosen);
        self.set_warning(&props.warning);
        self.kind.set(Some(view.kind));
        self.shown.set(view.kind);
        let caps_locked = self.keyboard.as_ref().is_some_and(|k| k.is_caps_locked());
        self.sync_caps_lock(caps_locked, false);
        self.new_password.set(props.password_new);
        let password = view.kind == Kind::Password;
        self.password_wiggle.set_visible(password);
        self.confirm.set_visible(password && props.password_new);
        self.password.set_text("");
        self.confirm.set_text("");
        self.set_sensitive(true);
        self.fade.present();
        if password {
            self.password.grab_focus();
        } else {
            self.ok.grab_focus();
        }
    }

    /// The warning line; a new one wiggles the password entry
    /// (`notify::warning` in keyring.js).
    fn set_warning(&self, text: &str) {
        self.warning.set_label(text);
        self.warning
            .set_opacity(if text.is_empty() { 0.0 } else { 1.0 });
        if !text.is_empty() && self.password_wiggle.is_visible() {
            self.password_wiggle.start();
        }
    }

    /// Show or hide the Caps Lock warning for the prompt on screen: eased as
    /// the lock turns, at once with a new prompt (`CapsLockWarning._sync`).
    fn sync_caps_lock(&self, caps_locked: bool, animate: bool) {
        let on = caps_warning(self.shown.get(), caps_locked);
        if self.caps_lock_on.replace(on) == on {
            return;
        }
        let bin = &self.caps_lock;
        if !animate {
            self.caps_lock_player.stop();
            bin.set_frame(Frame::REST);
            bin.set_visible(on);
            return;
        }
        let from = if bin.get_visible() {
            bin.frame()
        } else {
            caps_warning_frame(Frame::REST, false, 1.0)
        };
        bin.set_visible(true);
        let done = bin.downgrade();
        bin.animate(
            &self.caps_lock_player,
            CAPS_LOCK_MS,
            move |_, t| caps_warning_frame(from, on, t),
            move || {
                if let Some(bin) = done.upgrade() {
                    bin.set_visible(on);
                }
            },
        );
    }

    /// `_updateSensitivity`.
    fn set_sensitive(&self, sensitive: bool) {
        self.password.set_sensitive(sensitive);
        self.confirm.set_sensitive(sensitive);
        self.ok.set_sensitive(sensitive);
        self.ok.set_can_focus(sensitive);
    }

    /// `_onContinueButton`.
    fn continued(&self) {
        let Some(kind) = self.kind.get() else { return };
        let choice = self.choice.is_visible() && self.choice.is_active();
        if kind == Kind::Confirm {
            self.finish(Event::Confirm { choice });
            return;
        }
        let secret = Zeroizing::new(secret_buffer::typed(&self.password).to_string());
        if self.new_password.get() {
            let confirm = Zeroizing::new(secret_buffer::typed(&self.confirm).to_string());
            if let Err(why) = check_new_password(&secret, &confirm, paranoid()) {
                // Let the user correct it.
                self.set_warning(why);
                self.emit(Event::Warning(why.to_owned()));
                self.password.grab_focus();
                return;
            }
        }
        self.finish(Event::Password { secret, choice });
    }

    /// `_onCancelButton`: also after the answer, when it closes a dialog
    /// whose client has gone quiet.
    fn cancelled(&self) {
        self.finish(Event::Cancel);
    }

    /// The prompt is answered: the entries go empty and dead until the
    /// client asks again or stops.
    fn finish(&self, event: Event) {
        self.kind.set(None);
        self.set_sensitive(false);
        self.emit(event);
        self.password.set_text("");
        self.confirm.set_text("");
    }

    /// `_onHidePrompt`.
    pub fn close(&self) {
        self.kind.set(None);
        self.password.set_text("");
        self.confirm.set_text("");
        self.fade.hide();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::close_dialog::tests::{css, px};

    #[test]
    fn a_new_password_must_be_typed_twice_the_same() {
        assert_eq!(check_new_password("a", "a", false), Ok(()));
        assert_eq!(check_new_password("a", "b", false), Err(MISMATCH));
        assert_eq!(check_new_password("", "", false), Ok(()));
    }

    #[test]
    fn paranoid_mode_refuses_a_blank_password() {
        assert_eq!(check_new_password("", "", true), Err(BLANK));
        assert_eq!(check_new_password("x", "x", true), Ok(()));
        assert_eq!(check_new_password("x", "", true), Err(MISMATCH));
    }

    #[test]
    fn the_caps_lock_warning_belongs_to_password_prompts() {
        assert_eq!(CAPS_LOCK_WARNING, "Caps lock is on");
        assert!(caps_warning(Kind::Password, true));
        assert!(!caps_warning(Kind::Password, false));
        assert!(!caps_warning(Kind::Confirm, true));
        assert!(!caps_warning(Kind::Confirm, false));
    }

    #[test]
    fn the_caps_lock_warning_eases_from_where_it_is() {
        let hidden = caps_warning_frame(Frame::REST, false, 1.0);
        assert_eq!((hidden.opacity, hidden.extent), (0.0, 0.0));
        assert_eq!(caps_warning_frame(hidden, true, 1.0), Frame::REST);
        // The lock turned off half way in: no jump.
        let half = caps_warning_frame(hidden, true, 0.5);
        assert!(half.extent > 0.0 && half.extent < 1.0);
        assert_eq!(caps_warning_frame(half, false, 0.0), half);
    }

    /// `.caps-lock-warning-label` (_misc.scss) in the error label's amber.
    #[test]
    fn the_caps_lock_warning_has_gnomes_style() {
        let label = ".tuna-keyring-prompt .caps-lock-warning-label";
        assert_eq!(
            clutter_colour(css(label, "color")),
            gnome("25b-keyring-wrong")["warning"]["color"]
                .as_str()
                .unwrap()
        );
        assert_eq!(css(label, "font-size"), "0.818em");
        assert_eq!(px(label, "padding-bottom")[0], 8);
    }

    /// GNOME 51's own dialog, as `scripts/tuna-gnome-reference
    /// --keyring-prompt` recorded it.
    fn gnome(state: &str) -> serde_json::Value {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/gnome-reference/keyring-prompt-reference.json"
        ))
        .expect("the reference parses");
        reference["states"][state].clone()
    }

    fn rect(actor: &serde_json::Value) -> [i64; 4] {
        [0, 1, 2, 3].map(|i| actor["rect"][i].as_i64().expect("a rectangle"))
    }

    const ENTRY: &str = ".tuna-keyring-prompt entry.prompt-dialog-password-entry";

    #[test]
    fn the_layout_adds_up_to_gnomes_keyring_dialog() {
        let [card_width, spacing, field_spacing, button_spacing] =
            [CARD_WIDTH, SPACING, FIELD_SPACING, BUTTON_SPACING].map(i64::from);
        let padding = px(".tuna-close-dialog .modal-dialog", "padding")[0];
        let top = px(
            ".tuna-close-dialog .modal-dialog-content-box",
            "padding-top",
        )[0];
        let button_top = px(".tuna-close-dialog .modal-dialog-button-box", "padding-top")[0];
        let button = ".tuna-close-dialog .modal-dialog-button";
        let button_height = px(button, "min-height")[0] + 2 * px(button, "padding")[0];
        let entry_padding = px(".tuna-polkit entry.prompt-dialog-password-entry", "padding");
        let entry_height = px(
            ".tuna-polkit entry.prompt-dialog-password-entry",
            "min-height",
        )[0] + 2 * entry_padding[0];
        let warning_margin = px(".tuna-polkit .prompt-dialog-info-label", "margin")[0];

        for state in ["25-keyring-unlock", "25b-keyring-wrong", "25c-keyring-new"] {
            let gnome = gnome(state);
            let [card, title, description, warning] =
                ["card", "title", "description", "warning"].map(|part| rect(&gnome[part]));
            let entries: Vec<_> = gnome["entries"]
                .as_array()
                .unwrap()
                .iter()
                .map(rect)
                .collect();
            let [cancel, ok] = [0, 1].map(|i| rect(&gnome["buttons"][i]));

            // Across: the card, its padded content and two equal buttons in it.
            assert_eq!(card_width, card[2], "{state}");
            assert_eq!(card_width - 2 * padding, title[2], "{state}");
            assert_eq!(button_spacing, ok[0] - cancel[0] - cancel[2], "{state}");
            // Down: each gap, then the whole card.
            assert_eq!(padding + top, title[1] - card[1], "{state}");
            assert_eq!(spacing, description[1] - title[1] - title[3], "{state}");
            assert_eq!(
                spacing,
                entries[0][1] - description[1] - description[3],
                "{state}"
            );
            for entry in &entries {
                assert_eq!(px(ENTRY, "min-width")[0] + 2 * entry_padding[1], entry[2]);
                assert_eq!(entry_height, entry[3], "{state}");
            }
            for pair in entries.windows(2) {
                assert_eq!(field_spacing, pair[1][1] - pair[0][1] - pair[0][3]);
            }
            let last = entries.last().unwrap();
            assert_eq!(
                field_spacing + warning_margin,
                warning[1] - last[1] - last[3],
                "{state}"
            );
            assert_eq!(
                warning_margin + spacing + button_top,
                cancel[1] - warning[1] - warning[3],
                "{state}"
            );
            assert_eq!([button_height; 2], [cancel[3], ok[3]], "{state}");
            assert_eq!(
                button_height + padding,
                card[1] + card[3] - cancel[1],
                "{state}"
            );
        }
    }

    /// A style.css colour, `#rrggbb` or `rgba(r, g, b, a)`, as the reference
    /// writes it: `#rrggbbaa`.
    fn clutter_colour(css: &str) -> String {
        let Some(rgba) = css.strip_prefix("rgba(") else {
            return format!("{css}ff");
        };
        let parts: Vec<f64> = rgba
            .trim_end_matches(')')
            .split(", ")
            .map(|part| part.parse().unwrap())
            .collect();
        let [r, g, b, a] = parts.try_into().expect("four parts");
        format!(
            "#{:02x}{:02x}{:02x}{:02x}",
            r as u8,
            g as u8,
            b as u8,
            (a * 255.0).round() as u8
        )
    }

    #[test]
    fn the_entries_have_gnomes_colours() {
        let gnome = gnome("25c-keyring-new");
        let icon = format!("{ENTRY} > image");
        for (i, selector) in [format!("{ENTRY}:focus-within"), ENTRY.to_owned()]
            .iter()
            .enumerate()
        {
            let entry = &gnome["entries"][i];
            for (property, key) in [("background-color", "background_color"), ("color", "color")] {
                assert_eq!(
                    clutter_colour(css(selector, property)),
                    entry[key].as_str().unwrap(),
                    "{selector} {property}"
                );
            }
            // The peek icon has its entry's colour, undimmed.
            assert_eq!(gnome["peek_icons"][i]["color"], entry["color"]);
        }
        assert_eq!(css(&icon, "opacity"), "1");
    }

    /// GNOME draws the 16 px peek icon in the middle of a 24 px box that ends
    /// at the entry's padding.
    #[test]
    fn the_peek_icon_and_button_corners_are_gnomes() {
        let padding = px(".tuna-polkit entry.prompt-dialog-password-entry", "padding")[1];
        let margin = px(&format!("{ENTRY} > image"), "margin-right")[0];
        for state in ["25-keyring-unlock", "25b-keyring-wrong", "25c-keyring-new"] {
            let gnome = gnome(state);
            let icons = gnome["peek_icons"].as_array().unwrap();
            assert!(!icons.is_empty());
            for (icon, entry) in icons.iter().zip(gnome["entries"].as_array().unwrap()) {
                let (icon, entry) = (rect(icon), rect(entry));
                assert_eq!(padding, entry[0] + entry[2] - icon[0] - icon[2], "{state}");
                assert_eq!(margin, (icon[2] - ICON_SIZE) / 2, "{state}");
            }
        }
        // As drawn in GNOME's frames; the reference records no radii.
        assert_eq!(
            css(".tuna-keyring-prompt .modal-dialog-button", "border-radius"),
            "12px"
        );
    }

    const ICON_SIZE: i64 = 16;

    /// The Caps Lock warning's label, while it is on screen.
    fn caps_label(dialog: &KeyringDialog) -> Option<gtk::Widget> {
        fn find(widget: &gtk::Widget) -> Option<gtk::Widget> {
            let label = widget.downcast_ref::<gtk::Label>();
            if widget.is_mapped() && label.is_some_and(|l| l.label() == CAPS_LOCK_WARNING) {
                return Some(widget.clone());
            }
            std::iter::successors(widget.first_child(), |child| child.next_sibling())
                .find_map(|child| find(&child))
        }
        find(dialog.window.upcast_ref())
    }

    /// The dialog itself, laid out by GTK: its entries show no placeholder and
    /// have GNOME's size, with the peek icon where GNOME draws it. The
    /// gtk-shell job runs this alone under private Xvfb with
    /// `TUNA_REQUIRE_KEYRING_DIALOG_GTK=1`, as libadwaita::init() takes the
    /// default main context for good, and requires its pass marker; anywhere
    /// else it skips.
    #[test]
    fn actual_gtk_entries_show_what_gnomes_do() {
        if std::env::var("TUNA_REQUIRE_KEYRING_DIALOG_GTK").as_deref() != Ok("1") {
            eprintln!("skipping actual_gtk_entries_show_what_gnomes_do: needs TUNA_REQUIRE_KEYRING_DIALOG_GTK=1");
            return;
        }
        assert!(std::env::var_os("WAYLAND_DISPLAY").is_none());
        libadwaita::init().expect("actual GTK display required");
        let css = gtk::CssProvider::new();
        css.load_from_string(include_str!("style.css"));
        gtk::style_context_add_provider_for_display(
            &gdk::Display::default().unwrap(),
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        let app = gtk::Application::new(None::<&str>, gtk::gio::ApplicationFlags::NON_UNIQUE);
        app.register(gtk::gio::Cancellable::NONE).unwrap();
        let dialog = KeyringDialog::new(&app, Rc::new(|_| {}));
        dialog.show(&View {
            kind: Kind::Password,
            props: crate::keyring_prompter::Props {
                message: "Choose password for new keyring".to_owned(),
                password_new: true,
                ..Default::default()
            },
        });
        let settle = || {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(1);
            while std::time::Instant::now() < end {
                glib::MainContext::default().iteration(false);
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        };
        settle();
        // The X server's own Caps Lock is not the test's business.
        dialog.sync_caps_lock(false, false);
        settle();

        let gnome = gnome("25c-keyring-new");
        for (i, entry) in [&dialog.password, &dialog.confirm].into_iter().enumerate() {
            let placeholder = entry.placeholder_text().unwrap_or_default();
            assert_eq!(placeholder, "", "a placeholder");
            let want = rect(&gnome["entries"][i]);
            let size = entry.compute_bounds(&dialog.window).expect("a drawn entry");
            assert_eq!(
                [size.width(), size.height()].map(f64::from),
                [want[2], want[3]].map(|v| v as f64)
            );
            let icon = std::iter::successors(entry.first_child(), |child| child.next_sibling())
                .filter(|child| child.is_visible() && child.is::<gtk::Image>())
                .last()
                .expect("a peek icon");
            let drawn = icon.compute_bounds(&dialog.window).expect("a drawn icon");
            let from_right = f64::from(size.x() + size.width() - drawn.x() - drawn.width() / 2.0);
            let peek = rect(&gnome["peek_icons"][i]);
            let gnomes = (want[0] + want[2] - peek[0]) as f64 - peek[2] as f64 / 2.0;
            assert_eq!(from_right, gnomes, "the peek icon's middle");
        }

        // The Caps Lock warning: under the entries, over the client's
        // warning, and with no room kept for it while the lock is off.
        let bounds = |widget: &gtk::Widget| {
            let b = widget.compute_bounds(&dialog.window).expect("drawn");
            [b.y(), b.height()].map(f64::from)
        };
        let gap =
            || bounds(dialog.warning.upcast_ref())[0] - bounds(dialog.confirm.upcast_ref())[0];
        let [entry, warning] = [&gnome["entries"][1], &gnome["warning"]].map(rect);
        let gnomes_gap = (warning[1] - entry[1]) as f64;
        assert_eq!(gap(), gnomes_gap, "Caps Lock off");
        assert!(caps_label(&dialog).is_none(), "Caps Lock off");

        dialog.sync_caps_lock(true, true);
        settle();
        let label = caps_label(&dialog).expect("a warning while Caps Lock is on");
        let [top, height] = bounds(&label);
        let [confirm_top, confirm_height] = bounds(dialog.confirm.upcast_ref());
        assert_eq!(
            top,
            confirm_top + confirm_height + f64::from(FIELD_SPACING),
            "the warning is under the entries"
        );
        assert_eq!(gap(), gnomes_gap + height, "the warning takes its height");

        dialog.sync_caps_lock(false, true);
        settle();
        assert!(caps_label(&dialog).is_none(), "Caps Lock off again");
        assert_eq!(gap(), gnomes_gap, "Caps Lock off again");

        // An unlock prompt has it too, a confirm prompt never.
        for (kind, shown) in [(Kind::Password, true), (Kind::Confirm, false)] {
            dialog.show(&View {
                kind,
                props: Default::default(),
            });
            dialog.sync_caps_lock(true, true);
            settle();
            assert_eq!(caps_label(&dialog).is_some(), shown, "{kind:?}");
        }
        println!("KEYRING-DIALOG-ENTRIES pass the keyring dialog's two entries show no placeholder and have GNOME 51's size, with the peek icon where GNOME draws it; the Caps Lock warning shows under them on password prompts only and takes no room while the lock is off");
    }
}
