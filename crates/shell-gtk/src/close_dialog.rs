//! gnome-shell 51's CloseDialog (`js/ui/closeDialog.js`, created by
//! `js/ui/windowManager.js` `_createCloseDialog` for mutter's
//! `meta_window_show_close_dialog`): over a window that stopped answering
//! pings, "“%s” Is Not Responding" with Force Quit (the default button,
//! Enter) and Wait (Escape). The compositor decides when it shows, moves
//! and hides (`crates/compositor/src/unresponsive.rs`; it also re-checks
//! the window every `ALIVE_TIMEOUT` while shown) and gets the answer as
//! `RespondCloseDialog`; the dialog hides as it answers
//! (`meta_close_dialog_response`).
//!
//! Divergences, stated plainly: gnome-shell parents the dialog to the
//! window actor, so it covers the window, stacks with it, dims only the
//! window's surface (a -0.3 `BrightnessContrastEffect`) and takes key
//! focus with the window (`vfunc_focus`). Here it is a layer surface over
//! the window's frame on the Top layer: it covers and dims the window
//! (30% black, which is what brightness -0.3 does) and follows it as the
//! compositor resends the frame, but it stays above windows stacked over
//! its window and takes the keyboard when clicked, not with its window.
//! Its 150 ms `EASE_OUT_BACK` scale-in is not drawn.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gtk::prelude::*;
use gtk4 as gtk;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tuna_shell_control::CloseDialogResponse;
use tuna_shell_host::control::CloseDialogRequest;

/// closeDialog.js `_createDialogContent` description.
pub const DESCRIPTION: &str =
    "You may choose to wait a short while for it to continue or force the app to quit entirely";
/// closeDialog.js default button.
pub const FORCE_QUIT: &str = "Force Quit";
/// closeDialog.js Escape button.
pub const WAIT: &str = "Wait";

// The card's layout, with the paddings in style.css. The unit test
// `card_layout_adds_up_to_gnomes` holds both to GNOME's measured dialog
// (tests/gnome-reference/close-dialog-reference.json).

/// Width of the card's content, 28em at GNOME's font size.
const CONTENT_WIDTH: i32 = 411;
/// Between the title and the description.
const CONTENT_SPACING: i32 = 18;
/// Between the labels and the buttons, before the button box's padding.
const CARD_SPACING: i32 = 18;
/// Between the two buttons.
const BUTTON_SPACING: i32 = 12;

/// closeDialog.js title, `_('“%s” Is Not Responding').format(name)`.
pub fn title(app_name: &str) -> String {
    format!("“{app_name}” Is Not Responding")
}

/// `Shell.WindowTracker`'s app name for the window
/// (`shell_app_get_name`): its desktop entry's name, else the
/// window-backed app's, which is the window's class (a Wayland app id),
/// else `C_("program", "Unknown")`.
pub fn app_name(entry_name: Option<&str>, app_id: Option<&str>) -> String {
    let named = |name: &&str| !name.is_empty();
    entry_name
        .filter(named)
        .or(app_id.filter(named))
        .unwrap_or("Unknown")
        .to_owned()
}

/// `Dialog.Dialog` key bindings: the default button's Return, KP_Enter
/// and ISO_Enter, and Wait's Escape, whichever button has focus.
pub fn response_for_key(key: gtk::gdk::Key) -> Option<CloseDialogResponse> {
    use gtk::gdk::Key;
    if [Key::Return, Key::KP_Enter, Key::ISO_Enter].contains(&key) {
        Some(CloseDialogResponse::ForceClose)
    } else if key == Key::Escape {
        Some(CloseDialogResponse::Wait)
    } else {
        None
    }
}

/// One compositor update for the dialogs, in arrival order.
pub enum Update {
    Show(CloseDialogRequest),
    Hide(u64),
}

/// The shell's answer: Force Quit or Wait for a window.
pub type Answer = Rc<dyn Fn(u64, CloseDialogResponse)>;

/// One shown dialog: a layer surface over its window's frame.
struct Dialog {
    window: gtk::Window,
    shade: gtk::Box,
    card: gtk::Box,
    title: gtk::Label,
    force_quit: gtk::Button,
}

/// Every shown close dialog, by window id.
pub struct CloseDialogs {
    app: gtk::Application,
    answer: Answer,
    shown: RefCell<HashMap<u64, Dialog>>,
    /// The control connection the shown dialogs came from.
    generation: Cell<Option<u64>>,
}

impl CloseDialogs {
    pub fn new(app: &gtk::Application, answer: Answer) -> Rc<Self> {
        Rc::new(Self {
            app: app.clone(),
            answer,
            shown: RefCell::default(),
            generation: Cell::new(None),
        })
    }

    /// A new control connection replays the dialogs still shown; the old
    /// connection's go first.
    pub fn sync_connection(&self, generation: Option<u64>) {
        if self.generation.replace(generation) != generation {
            self.hide_all();
        }
    }

    /// Apply the compositor's updates, in order.
    pub fn apply(self: &Rc<Self>, updates: Vec<Update>, name: impl Fn(Option<&str>) -> String) {
        for update in updates {
            match update {
                Update::Show(request) => {
                    let app = name(request.app_id.as_deref());
                    self.show(&request, &app);
                }
                Update::Hide(window) => self.hide(window),
            }
        }
    }

    /// Show the dialog over `request`'s window, or move it there.
    fn show(self: &Rc<Self>, request: &CloseDialogRequest, app_name: &str) {
        let mut shown = self.shown.borrow_mut();
        let dialog = shown
            .entry(request.window)
            .or_insert_with(|| self.build(request.window));
        let title = title(app_name);
        dialog.title.set_label(&title);
        dialog.card.update_property(&[
            gtk::accessible::Property::Label(&title),
            gtk::accessible::Property::Description(DESCRIPTION),
        ]);
        let monitor = request
            .connector
            .as_deref()
            .and_then(crate::pad_osd::monitor_for_connector);
        dialog.window.set_monitor(monitor.as_ref());
        dialog.window.set_margin(Edge::Left, request.x);
        dialog.window.set_margin(Edge::Top, request.y);
        dialog.shade.set_size_request(request.width, request.height);
        dialog
            .window
            .set_default_size(request.width, request.height);
        let first = !dialog.window.is_visible();
        dialog.window.present();
        if first {
            // `Dialog.addButton`: the default button holds initial focus.
            dialog.force_quit.grab_focus();
        }
    }

    /// Hide `window`'s dialog without answering.
    pub fn hide(&self, window: u64) {
        let dialog = self.shown.borrow_mut().remove(&window);
        if let Some(dialog) = dialog {
            dialog.window.destroy();
        }
    }

    /// Hide every dialog without answering (lock, lost connection).
    pub fn hide_all(&self) {
        let dialogs: Vec<Dialog> = self.shown.borrow_mut().drain().map(|(_, d)| d).collect();
        for dialog in dialogs {
            dialog.window.destroy();
        }
    }

    /// `meta_close_dialog_response`: hide, then answer.
    fn respond(&self, window: u64, response: CloseDialogResponse) {
        let Some(dialog) = self.shown.borrow_mut().remove(&window) else {
            return;
        };
        dialog.window.destroy();
        (self.answer)(window, response);
    }

    fn build(self: &Rc<Self>, id: u64) -> Dialog {
        let window = gtk::Window::new();
        window.set_application(Some(&self.app));
        window.set_title(Some("Not Responding"));
        window.add_css_class("tuna-close-dialog");
        window.init_layer_shell();
        window.set_layer(Layer::Top);
        window.set_namespace(Some(tuna_shell_control::CLOSE_DIALOG_NAMESPACE));
        window.set_anchor(Edge::Top, true);
        window.set_anchor(Edge::Left, true);
        // Margins count from the output's edge, under the top bar too.
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::OnDemand);
        // The window dimmed as by closeDialog.js FROZEN_WINDOW_BRIGHTNESS.
        let shade = gtk::Box::new(gtk::Orientation::Vertical, 0);
        shade.add_css_class("close-dialog-shade");
        let card = gtk::Box::new(gtk::Orientation::Vertical, CARD_SPACING);
        card.set_property("accessible-role", gtk::AccessibleRole::AlertDialog);
        card.add_css_class("modal-dialog");
        card.add_css_class("close-dialog");
        card.set_halign(gtk::Align::Center);
        card.set_valign(gtk::Align::Center);
        card.set_vexpand(true);
        let content = gtk::Box::new(gtk::Orientation::Vertical, CONTENT_SPACING);
        content.add_css_class("message-dialog-content");
        content.add_css_class("modal-dialog-content-box");
        // The labels fill this width and wrap in it, whatever the font.
        content.set_size_request(CONTENT_WIDTH, -1);
        let title = gtk::Label::new(None);
        title.add_css_class("message-dialog-title");
        title.set_wrap(true);
        title.set_justify(gtk::Justification::Center);
        title.set_max_width_chars(1);
        title.set_hexpand(true);
        content.append(&title);
        let description = gtk::Label::new(Some(DESCRIPTION));
        description.add_css_class("message-dialog-description");
        description.set_wrap(true);
        description.set_justify(gtk::Justification::Center);
        description.set_max_width_chars(1);
        description.set_hexpand(true);
        content.append(&description);
        card.append(&content);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, BUTTON_SPACING);
        buttons.set_homogeneous(true);
        buttons.add_css_class("modal-dialog-button-box");
        let force_quit = gtk::Button::with_label(FORCE_QUIT);
        let wait = gtk::Button::with_label(WAIT);
        for button in [&force_quit, &wait] {
            button.add_css_class("modal-dialog-button");
            button.set_hexpand(true);
            buttons.append(button);
        }
        force_quit.add_css_class("suggested-action");
        card.append(&buttons);
        shade.append(&card);
        window.set_child(Some(&shade));
        window.set_default_widget(Some(&force_quit));
        for (button, response) in [
            (&force_quit, CloseDialogResponse::ForceClose),
            (&wait, CloseDialogResponse::Wait),
        ] {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.respond(id, response);
                }
            });
        }
        // Dialog.Dialog binds the keys for the whole dialog, so they
        // answer before the focused button sees them.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| match response_for_key(key) {
            Some(response) => {
                if let Some(ui) = weak.upgrade() {
                    ui.respond(id, response);
                }
                glib::Propagation::Stop
            }
            None => glib::Propagation::Proceed,
        });
        window.add_controller(keys);
        // closeDialog.js answers Wait when the shell shuts down.
        let weak = Rc::downgrade(self);
        window.connect_close_request(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.respond(id, CloseDialogResponse::Wait);
            }
            glib::Propagation::Stop
        });
        Dialog {
            window,
            shade,
            card,
            title,
            force_quit,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_match_gnome_shell_51() {
        assert_eq!(title("Text Editor"), "“Text Editor” Is Not Responding");
        assert_eq!(
            DESCRIPTION,
            "You may choose to wait a short while for it to continue or force the app to quit entirely"
        );
        assert_eq!((FORCE_QUIT, WAIT), ("Force Quit", "Wait"));
    }

    #[test]
    fn app_name_follows_the_window_tracker() {
        assert_eq!(
            app_name(Some("Text Editor"), Some("org.gnome.TextEditor")),
            "Text Editor"
        );
        assert_eq!(app_name(None, Some("hung-tool")), "hung-tool");
        assert_eq!(app_name(Some(""), Some("hung-tool")), "hung-tool");
        assert_eq!(app_name(None, None), "Unknown");
        assert_eq!(app_name(None, Some("")), "Unknown");
    }

    #[test]
    fn enter_forces_quit_and_escape_waits() {
        for key in [
            gtk::gdk::Key::Return,
            gtk::gdk::Key::KP_Enter,
            gtk::gdk::Key::ISO_Enter,
        ] {
            assert_eq!(response_for_key(key), Some(CloseDialogResponse::ForceClose));
        }
        assert_eq!(
            response_for_key(gtk::gdk::Key::Escape),
            Some(CloseDialogResponse::Wait)
        );
        assert_eq!(response_for_key(gtk::gdk::Key::space), None);
    }

    /// `property` of the style.css rule whose last selector is `selector`.
    fn css(selector: &str, property: &str) -> &'static str {
        let body = include_str!("style.css")
            .split_once(&format!("\n{selector} {{"))
            .unwrap_or_else(|| panic!("no rule for {selector}"))
            .1;
        body[..body.find('}').unwrap()]
            .split(';')
            .find_map(|d| d.trim().strip_prefix(&format!("{property}: ")))
            .unwrap_or_else(|| panic!("{selector} has no {property}"))
    }

    /// A one- or two-value CSS length, in px.
    fn px(selector: &str, property: &str) -> Vec<i64> {
        css(selector, property)
            .split(' ')
            .map(|v| v.trim_end_matches("px").parse().unwrap())
            .collect()
    }

    #[test]
    fn card_layout_adds_up_to_gnomes() {
        let gnome: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/gnome-reference/close-dialog-reference.json"
        ))
        .expect("the reference parses");
        let rect = |v: &serde_json::Value| [0, 1, 2, 3].map(|i| v["rect"][i].as_i64().unwrap());
        let card = rect(&gnome["card"]);
        let title = rect(&gnome["title"]);
        let description = rect(&gnome["description"]);
        let [force_quit, wait] = [0, 1].map(|i| rect(&gnome["buttons"][i]));
        assert_eq!(gnome["buttons"][0]["label"], FORCE_QUIT);
        assert_eq!(gnome["buttons"][1]["label"], WAIT);

        let [content_width, content_spacing, card_spacing, button_spacing] =
            [CONTENT_WIDTH, CONTENT_SPACING, CARD_SPACING, BUTTON_SPACING].map(i64::from);
        let padding = px(".tuna-close-dialog .modal-dialog", "padding")[0];
        let top = px(
            ".tuna-close-dialog .modal-dialog-content-box",
            "padding-top",
        )[0];
        let button_top = px(".tuna-close-dialog .modal-dialog-button-box", "padding-top")[0];
        let button = ".tuna-close-dialog .modal-dialog-button";
        let button_height = px(button, "min-height")[0] + 2 * px(button, "padding")[0];

        // Across: the padded content, and two equal buttons in it.
        assert_eq!(content_width, title[2]);
        assert_eq!(content_width, description[2]);
        assert_eq!(content_width + 2 * padding, card[2]);
        assert_eq!(padding, title[0] - card[0]);
        assert_eq!(button_spacing, wait[0] - force_quit[0] - force_quit[2]);
        assert_eq!(content_width - button_spacing, force_quit[2] + wait[2]);
        // Down: each gap, then the whole card.
        assert_eq!(padding + top, title[1] - card[1]);
        assert_eq!(content_spacing, description[1] - title[1] - title[3]);
        assert_eq!(
            card_spacing + button_top,
            force_quit[1] - description[1] - description[3]
        );
        assert_eq!([button_height; 2], [force_quit[3], wait[3]]);
        assert_eq!(
            2 * padding
                + top
                + title[3]
                + content_spacing
                + description[3]
                + card_spacing
                + button_top
                + button_height,
            card[3]
        );
    }

    #[test]
    fn focused_force_quit_has_gnomes_default_button_background() {
        // #d7e8fc24 in the reference: 0x24 / 255 is 0.14.
        assert_eq!(
            css(
                ".tuna-close-dialog .modal-dialog-button.suggested-action:focus",
                "background-color"
            ),
            "rgba(215, 232, 252, 0.14)"
        );
    }
}
