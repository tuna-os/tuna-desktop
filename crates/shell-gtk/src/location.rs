//! The location consent dialog. The GeoClue agent behind it is
//! `tuna_shell_agents::location`.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk4 as gtk;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tuna_shell_agents::location::{accuracy_name, ACC_NONE};

/// First-use location consent: the overlay dialog behind the agent's `on_question`.
/// Allow answers at the requested level (clamped to the live ceiling
/// by the caller); Deny, Escape and close answer `NONE`. A prompt that
/// arrives while one is pending denies the older one first (latest
/// wins, fail closed).
pub struct LocationPrompt {
    window: gtk::Window,
    /// The modal fade in and out (`ModalDialog`, 100 ms).
    fade: crate::transient::ModalFade,
    title: gtk::Label,
    detail: gtk::Label,
    pending: RefCell<Option<PendingPrompt>>,
}

/// One pending consent: the app id, its requested level, and the
/// answer callback (the user's level, or `NONE`).
type PendingPrompt = (String, u32, Rc<dyn Fn(u32)>);

impl LocationPrompt {
    pub fn new(app: &gtk::Application) -> Rc<Self> {
        let window = gtk::Window::new();
        window.set_application(Some(app));
        window.set_title(Some("Location access"));
        window.add_css_class("tuna-end-session");
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some("tuna-location-consent"));
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        let card = gtk::Box::new(gtk::Orientation::Vertical, 18);
        card.add_css_class("modal-dialog");
        card.set_halign(gtk::Align::Center);
        card.set_valign(gtk::Align::Center);
        card.set_margin_top(24);
        card.set_margin_bottom(24);
        let title = gtk::Label::new(None);
        title.add_css_class("message-dialog-title");
        title.set_wrap(true);
        title.set_max_width_chars(50);
        card.append(&title);
        let detail = gtk::Label::new(None);
        detail.add_css_class("message-dialog-description");
        detail.set_wrap(true);
        card.append(&detail);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        buttons.add_css_class("modal-dialog-button-box");
        let deny = gtk::Button::with_label("Deny");
        let allow = gtk::Button::with_label("Allow");
        for button in [&deny, &allow] {
            button.add_css_class("modal-dialog-button");
            buttons.append(button);
        }
        card.append(&buttons);
        window.set_child(Some(&card));
        let ui = Rc::new(Self {
            fade: crate::transient::ModalFade::new(&window),
            window,
            title,
            detail,
            pending: RefCell::new(None),
        });
        let weak = Rc::downgrade(&ui);
        deny.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.respond(false);
            }
        });
        let weak = Rc::downgrade(&ui);
        allow.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.respond(true);
            }
        });
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(&ui);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape {
                if let Some(ui) = weak.upgrade() {
                    ui.respond(false);
                }
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        ui.window.add_controller(keys);
        let weak = Rc::downgrade(&ui);
        ui.window.connect_close_request(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.respond(false);
            }
            glib::Propagation::Stop
        });
        ui
    }

    /// Show first-use consent for `desktop_id` at `req`. Denies any
    /// older pending prompt first.
    pub fn show(&self, desktop_id: String, req: u32, respond: Rc<dyn Fn(u32)>) {
        if let Some((_, _, old)) = self.pending.borrow_mut().take() {
            old(ACC_NONE);
        }
        self.title.set_text(&format!(
            "Allow {} to access your location?",
            app_display_name(&desktop_id)
        ));
        let level = accuracy_name(req).to_ascii_lowercase();
        self.detail.set_text(&format!(
            "This app is asking for {level} location. You can change this later in Settings."
        ));
        *self.pending.borrow_mut() = Some((desktop_id, req, respond));
        self.fade.present();
    }

    fn respond(&self, allow: bool) {
        if let Some((_, req, respond)) = self.pending.borrow_mut().take() {
            self.fade.hide();
            respond(if allow { req } else { ACC_NONE });
        } else {
            self.fade.hide();
        }
    }
}

/// An app's display name for the consent dialog: its desktop entry's
/// name when installed, else the id stem.
fn app_display_name(desktop_id: &str) -> String {
    let file = format!("{desktop_id}.desktop");
    let desktop = (!desktop_id.contains('/'))
        .then(|| {
            tuna_shell_host::apps::default_app_dirs()
                .into_iter()
                .map(|dir| dir.join(&file))
                .find(|path| path.is_file())
        })
        .flatten();
    desktop
        .as_deref()
        .and_then(tuna_shell_host::apps::handler_entry_from_file)
        .map(|entry| entry.name)
        .unwrap_or_else(|| desktop_id.to_owned())
}
