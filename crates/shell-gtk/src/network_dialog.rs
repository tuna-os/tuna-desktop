//! NetworkManager's secret agent's dialog: GNOME's "Authentication
//! required" (`networkAgent.js`), a `prompt-dialog` modal over the dimmed
//! screen. [`crate::network_agent`] is the agent and tells it what to ask.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk4 as gtk;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::network_agent::{live_entry_visibility, reveal_toggle_visibility, Dialog, NetworkAgent};
use crate::network_secrets::{Field, Secret};

struct Ui {
    /// The modal fade in and out (`ModalDialog`, 100 ms).
    fade: crate::transient::ModalFade,
    window: gtk::Window,
    title: gtk::Label,
    message: gtk::Label,
    content: gtk::Box,
    entries: RefCell<Vec<(Field, gtk::Entry)>>,
    ok: gtk::Button,
    agent: Weak<NetworkAgent>,
}

struct NetworkDialog(Rc<Ui>);

/// Serve the agent with this dialog.
pub fn start(app: &gtk::Application) {
    crate::network_agent::start(NetworkAgent::new(|agent| {
        Box::new(NetworkDialog(Ui::new(app, agent)))
    }));
}

impl Dialog for NetworkDialog {
    fn show(&self, title: &str, message: &str, fields: Vec<Field>) {
        self.0.show(title, message, fields);
    }

    fn close(&self) {
        self.0.fade.hide();
        for (_, entry) in self.0.entries.borrow().iter() {
            entry.set_text("");
        }
    }
}

impl Ui {
    fn new(app: &gtk::Application, agent: Weak<NetworkAgent>) -> Rc<Self> {
        let window = gtk::Window::new();
        window.set_application(Some(app));
        window.add_css_class("tuna-end-session");
        window.add_css_class("tuna-network-agent");
        window.set_title(Some("Authentication required"));
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some(tuna_shell_control::NETWORK_AGENT_NAMESPACE));
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        let card = gtk::Box::new(gtk::Orientation::Vertical, 18);
        card.add_css_class("modal-dialog");
        card.add_css_class("prompt-dialog");
        card.set_halign(gtk::Align::Center);
        card.set_valign(gtk::Align::Center);
        card.set_size_request(411, -1);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 18);
        content.add_css_class("modal-dialog-content-box");
        let title = gtk::Label::new(Some("Authentication required"));
        title.add_css_class("message-dialog-title");
        let message = gtk::Label::new(None);
        message.add_css_class("message-dialog-description");
        message.set_wrap(true);
        message.set_max_width_chars(1);
        message.set_hexpand(true);
        message.set_justify(gtk::Justification::Center);
        content.append(&title);
        content.append(&message);
        card.append(&content);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        buttons.add_css_class("modal-dialog-button-box");
        buttons.set_homogeneous(true);
        let cancel = gtk::Button::with_label("Cancel");
        cancel.add_css_class("modal-dialog-button");
        let ok = gtk::Button::with_label("Connect");
        ok.add_css_class("modal-dialog-button");
        ok.set_sensitive(false);
        buttons.append(&cancel);
        buttons.append(&ok);
        card.append(&buttons);
        window.set_child(Some(&card));
        let ui = Rc::new(Self {
            fade: crate::transient::ModalFade::new(&window),
            window,
            title,
            message,
            content,
            entries: RefCell::default(),
            ok,
            agent,
        });
        let weak = Rc::downgrade(&ui);
        cancel.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.dismiss();
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.ok.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.submit();
            }
        });
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(&ui);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape {
                if let Some(ui) = weak.upgrade() {
                    ui.dismiss();
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        ui.window.add_controller(keys);
        // Administrative lockdown (#357 follow-up): live-reset open
        // secret entries when `disable-show-password` flips (GNOME 51).
        if let Some(lockdown) = crate::lockdown::settings() {
            let weak = Rc::downgrade(&ui);
            lockdown.connect_changed(None, move |_, _| {
                if let Some(ui) = weak.upgrade() {
                    ui.apply_lockdown(&crate::lockdown::read().entry_visibility());
                }
            });
            // Keep the settings object (and its signal) alive.
            std::mem::forget(lockdown);
        }
        ui
    }

    /// Apply the live `disable-show-password` policy to the open prompt
    /// (GNOME 51 live-reset): deny hides revealed answers and drops the
    /// toggle; lift restores the toggle with answers still hidden, so
    /// the prior state returns only through a fresh reveal. Harmless
    /// with no prompt open.
    fn apply_lockdown(&self, visibility: &crate::lockdown::EntryVisibility) {
        for (field, entry) in self.entries.borrow().iter() {
            entry.set_visibility(live_entry_visibility(
                field.password,
                gtk::prelude::EntryExt::is_visible(entry),
                visibility.password_reveal,
            ));
            let icon = crate::lockdown::password_reveal_icon(field.password, visibility);
            entry.set_icon_from_icon_name(gtk::EntryIconPosition::Secondary, icon);
        }
    }

    fn show(self: &Rc<Self>, title: &str, message: &str, fields: Vec<Field>) {
        self.title.set_text(title);
        self.window.set_title(Some(title));
        self.message.set_text(message);
        for (_, entry) in self.entries.take() {
            self.content.remove(&entry);
        }
        let mut entries = vec![];
        for mut field in fields {
            let entry = gtk::Entry::new();
            entry.add_css_class("prompt-dialog-password-entry");
            entry.set_halign(gtk::Align::Center);
            entry.set_placeholder_text(Some(&field.label));
            // The entry has the only use for the value.
            entry.set_text(std::mem::take(&mut field.value).expose());
            entry.set_visibility(!field.password);
            entry.set_editable(field.key.is_some());
            entry.set_can_focus(field.key.is_some());
            entry.update_property(&[gtk::accessible::Property::Label(&field.label)]);
            // Administrative lockdown (#357): no reveal toggle while
            // `disable-show-password` denies (live read per prompt, so
            // lifting the policy restores the toggle on the next one).
            // The toggle handler stays wired while denied (no icon to
            // press), so the follow-up's live `apply_lockdown` restores
            // reveal on the open prompt when the policy lifts.
            if field.password {
                entry.connect_icon_press(|e, _| {
                    // Stale-action guard (#357 fd3): re-read the live
                    // `disable-show-password` policy on every press — an
                    // icon shown while allowed must not reveal once the
                    // policy denies.
                    let allowed = crate::lockdown::read().entry_visibility().password_reveal;
                    e.set_visibility(reveal_toggle_visibility(
                        gtk::prelude::EntryExt::is_visible(e),
                        allowed,
                    ));
                });
            }
            if let Some(icon) = crate::lockdown::password_reveal_icon(
                field.password,
                &crate::lockdown::read().entry_visibility(),
            ) {
                entry.set_icon_from_icon_name(gtk::EntryIconPosition::Secondary, Some(icon));
            }
            let weak = Rc::downgrade(self);
            entry.connect_changed(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.validate();
                }
            });
            let weak = Rc::downgrade(self);
            entry.connect_activate(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.submit();
                }
            });
            self.content.append(&entry);
            entries.push((field, entry));
        }
        *self.entries.borrow_mut() = entries;
        self.validate();
        self.fade.present();
        if let Some(entry) = self
            .entries
            .borrow()
            .iter()
            .map(|(_, e)| e)
            .find(|e| e.is_editable())
        {
            entry.grab_focus();
        }
    }

    fn validate(&self) {
        let entries = self.entries.borrow();
        self.ok
            .set_sensitive(entries.iter().all(|(f, e)| f.valid(&e.text())));
    }

    fn submit(&self) {
        let values = self
            .entries
            .borrow()
            .iter()
            .map(|(_, e)| Secret::new(e.text().to_string()))
            .collect();
        if let Some(agent) = self.agent.upgrade() {
            agent.submit(values);
        }
    }

    fn dismiss(&self) {
        if let Some(agent) = self.agent.upgrade() {
            agent.dismiss();
        }
    }
}
