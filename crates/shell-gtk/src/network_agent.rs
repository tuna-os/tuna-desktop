//! The GTK shell's end of the NetworkManager secret agent: the service is
//! `tuna_shell_agents::network_agent`; this draws its prompts as GNOME's
//! "Authentication required" dialog.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk4 as gtk;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tuna_auth_prompt::secret_buffer;
use tuna_shell_agents::network_agent::{NetworkAgent, Surface, View, ViewField};
use tuna_shell_agents::Secret;

#[cfg(test)]
pub use tuna_shell_agents::network_agent::wifi_message;

/// Live visibility for an open secret entry under the policy (GNOME 51
/// live-reset): deny hides a revealed password answer; lift never
/// unhides — the prior state returns only through a fresh reveal.
/// Non-password entries are untouched.
pub fn live_entry_visibility(
    password_field: bool,
    currently_visible: bool,
    reveal_allowed: bool,
) -> bool {
    currently_visible && (!password_field || reveal_allowed)
}

/// Next visibility for a reveal-icon press under the live policy
/// (stale-action guard): deny forces hidden — a reveal authorized while
/// allowed never lands once `disable-show-password` engages — and lift
/// alone never restores; only a fresh press while allowed toggles.
pub fn reveal_toggle_visibility(currently_visible: bool, reveal_allowed: bool) -> bool {
    reveal_allowed && !currently_visible
}

/// The modal dialog.
pub struct NetworkDialog {
    window: gtk::Window,
    /// The modal fade in and out (`ModalDialog`, 100 ms).
    fade: crate::transient::ModalFade,
    title: gtk::Label,
    message: gtk::Label,
    content: gtk::Box,
    /// The entries, and whether each holds a password.
    entries: RefCell<Vec<(gtk::Entry, bool)>>,
    ok: gtk::Button,
    /// The request on screen.
    request: Cell<u64>,
    agent: OnceCell<Weak<NetworkAgent>>,
}
impl NetworkDialog {
    fn new(app: &gtk::Application) -> Rc<Self> {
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
        let agent = Rc::new(Self {
            fade: crate::transient::ModalFade::new(&window),
            window,
            title,
            message,
            content,
            entries: RefCell::default(),
            ok,
            request: Cell::new(0),
            agent: OnceCell::new(),
        });
        let weak = Rc::downgrade(&agent);
        cancel.connect_clicked(move |_| {
            if let Some(a) = weak.upgrade() {
                a.reply(false);
            }
        });
        let weak = Rc::downgrade(&agent);
        agent.ok.connect_clicked(move |_| {
            if let Some(a) = weak.upgrade() {
                a.reply(true);
            }
        });
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(&agent);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape {
                if let Some(a) = weak.upgrade() {
                    a.reply(false);
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        agent.window.add_controller(keys);
        // Administrative lockdown (#357 follow-up): live-reset open
        // secret entries when `disable-show-password` flips (GNOME 51).
        if let Some(lockdown) = crate::lockdown::settings() {
            let weak = Rc::downgrade(&agent);
            lockdown.connect_changed(None, move |_, _| {
                if let Some(a) = weak.upgrade() {
                    a.apply_lockdown(&crate::lockdown::read().entry_visibility());
                }
            });
            // Keep the settings object (and its signal) alive.
            std::mem::forget(lockdown);
        }
        agent
    }

    /// Apply the live `disable-show-password` policy to the open prompt
    /// (GNOME 51 live-reset): deny hides revealed answers and drops the
    /// toggle; lift restores the toggle with answers still hidden, so
    /// the prior state returns only through a fresh reveal. Harmless
    /// with no prompt open.
    pub fn apply_lockdown(&self, visibility: &crate::lockdown::EntryVisibility) {
        for (entry, password) in self.entries.borrow().iter() {
            entry.set_visibility(live_entry_visibility(
                *password,
                gtk::prelude::EntryExt::is_visible(entry),
                visibility.password_reveal,
            ));
            let icon = crate::lockdown::password_reveal_icon(*password, visibility);
            entry.set_icon_from_icon_name(gtk::EntryIconPosition::Secondary, icon);
        }
    }

    fn agent(&self) -> Option<Rc<NetworkAgent>> {
        self.agent.get().and_then(Weak::upgrade)
    }

    /// An entry for each field, then the dialog on screen.
    fn add_fields(self: &Rc<Self>, fields: &[ViewField], values: Vec<Secret>) {
        let mut entries = vec![];
        for (field, value) in fields.iter().zip(values) {
            let entry = gtk::Entry::new();
            entry.add_css_class("prompt-dialog-password-entry");
            entry.set_halign(gtk::Align::Center);
            entry.set_placeholder_text(Some(&field.label));
            entry.set_visibility(!field.password);
            if field.password {
                secret_buffer::guard(&entry);
            }
            entry.set_text(value.expose());
            entry.set_editable(field.editable);
            entry.set_can_focus(field.editable);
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
                if let Some(a) = weak.upgrade() {
                    a.validate();
                }
            });
            let weak = Rc::downgrade(self);
            entry.connect_activate(move |_| {
                if let Some(a) = weak.upgrade() {
                    a.reply(true);
                }
            });
            self.content.append(&entry);
            entries.push((entry, field.password));
        }
        *self.entries.borrow_mut() = entries;
        self.validate();
        self.fade.present();
        if let Some((entry, _)) = self.entries.borrow().iter().find(|(e, _)| e.is_editable()) {
            entry.grab_focus();
        }
    }
    /// The dialog on screen with no NetworkManager request behind it.
    #[cfg(test)]
    pub(crate) fn preview(app: &gtk::Application, message: &str, fields: &[ViewField]) -> Rc<Self> {
        let dialog = Self::new(app);
        dialog.message.set_text(message);
        dialog.add_fields(fields, fields.iter().map(|_| Secret::default()).collect());
        dialog
    }
    fn typed(&self) -> Vec<Secret> {
        self.entries
            .borrow()
            .iter()
            .map(|(entry, _)| Secret::new(secret_buffer::typed(entry).to_string()))
            .collect()
    }
    fn validate(&self) {
        let typed: Vec<_> = self
            .entries
            .borrow()
            .iter()
            .map(|(entry, _)| secret_buffer::typed(entry))
            .collect();
        let values: Vec<&str> = typed.iter().map(|text| text.as_str()).collect();
        self.ok.set_sensitive(
            self.agent()
                .is_some_and(|a| a.valid(self.request.get(), &values)),
        );
    }
    fn reply(&self, submit: bool) {
        let Some(agent) = self.agent() else {
            return;
        };
        if !submit {
            agent.cancel(self.request.get());
        } else if self.ok.is_sensitive() {
            agent.submit(self.request.get(), self.typed());
        }
    }
}

/// The dialog as the service's [`Surface`].
struct Shown(Rc<NetworkDialog>);

impl Surface for Shown {
    fn show(&self, view: &View) {
        let dialog = &self.0;
        dialog.request.set(view.request);
        dialog.title.set_text(&view.title);
        dialog.window.set_title(Some(&view.title));
        dialog.message.set_text(&view.message);
        for (entry, _) in dialog.entries.take() {
            dialog.content.remove(&entry);
        }
        let Some(agent) = dialog.agent() else {
            return;
        };
        let values = (0..view.fields.len())
            .map(|field| agent.take_value(view.request, field))
            .collect();
        dialog.add_fields(&view.fields, values);
    }

    fn close(&self) {
        self.0.fade.hide();
        for (entry, _) in self.0.entries.borrow().iter() {
            entry.set_text("");
        }
    }
}

/// Serve the agent on the system bus with the shell's dialog.
pub fn start(app: &gtk::Application) {
    let dialog = NetworkDialog::new(app);
    let agent = tuna_shell_agents::network_agent::start(Rc::new(Shown(dialog.clone())));
    // Set once, before the main loop can deliver a call.
    let _ = dialog.agent.set(Rc::downgrade(&agent));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_reset_hides_on_deny_and_needs_fresh_reveal_on_lift() {
        // Negative: a revealed answer hides when the policy engages.
        assert!(!live_entry_visibility(true, true, false));
        // Lift keeps it hidden: only a fresh reveal restores it.
        assert!(!live_entry_visibility(true, false, true));
        // Allowed and visible stays (no deny ever hid it).
        assert!(live_entry_visibility(true, true, true));
        assert!(!live_entry_visibility(true, false, false));
        // Non-password entries are untouched by the policy.
        assert!(live_entry_visibility(false, true, false));
        assert!(live_entry_visibility(false, true, true));
        assert!(!live_entry_visibility(false, false, false));
        assert!(!live_entry_visibility(false, false, true));
    }

    #[test]
    fn stale_reveal_press_denies_and_lift_needs_fresh_authorize() {
        // Revealed earlier, then the policy engages: the stale press
        // hides instead of toggling (denies).
        assert!(!reveal_toggle_visibility(true, false));
        // Hidden plus a denied press stays hidden.
        assert!(!reveal_toggle_visibility(false, false));
        // Lift alone restores nothing (the live-reset keeps it hidden);
        // only a fresh press while allowed reveals.
        assert!(!live_entry_visibility(true, false, true));
        assert!(reveal_toggle_visibility(false, true));
        // The normal toggle still hides while allowed.
        assert!(!reveal_toggle_visibility(true, true));
    }
}
