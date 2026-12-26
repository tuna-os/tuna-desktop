//! The polkit agent's "Authentication Required" dialog. The agent itself
//! (the D-Bus object, the queue, the helper and the rules while the session
//! is locked) is [`tuna_shell_agents::polkit`]; this draws what it asks for.
//! While the session is locked the lock windows host the same card
//! ([`LockDialog`]) that the overlay window shows otherwise. The lock
//! screen's parental shield asks timerd for the extension (`malcontent.rs`),
//! which has polkit ask here.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk4 as gtk;
#[cfg(test)]
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tuna_shell_agents::polkit::{Agent, Place, Surface, View};
use tuna_shell_agents::Secret;

/// The agent's dialog for the lock windows to host.
#[derive(Clone)]
pub struct LockDialog {
    pub card: gtk::Widget,
    /// The password entry, which holds the focus.
    pub entry: gtk::PasswordEntry,
    /// Escape.
    pub cancel: Rc<dyn Fn()>,
}

/// The lock screen's end of the dialog: `Some` shows it, or gives its
/// entry the focus again; `None` takes it away.
pub type LockDialogHost = Rc<dyn Fn(Option<LockDialog>)>;

/// Take the dialog's card out of the window it is in. Its entry leaves the
/// focus first: a GtkText unparented with it keeps blinking.
pub fn detach(card: &gtk::Widget) {
    if let Some(root) = card.root() {
        if root.focus().is_some_and(|focus| focus.is_ancestor(card)) {
            root.set_focus(gtk::Widget::NONE);
        }
    }
    let Some(parent) = card.parent() else { return };
    if let Some(window) = parent.downcast_ref::<gtk::Window>() {
        window.set_child(gtk::Widget::NONE);
    } else if let Some(shade) = parent.downcast_ref::<gtk::Box>() {
        shade.remove(card);
    }
}

/// The widgets: the agent's [`Surface`].
struct Dialog {
    window: gtk::Window,
    /// The modal fade in and out (`ModalDialog`, 100 ms).
    fade: crate::transient::ModalFade,
    /// The dialog itself, in `window` or in a lock window.
    card: gtk::Widget,
    message: gtk::Label,
    user_label: gtk::Label,
    entry: gtk::PasswordEntry,
    error: gtk::Label,
    info: gtk::Label,
    ok: gtk::Button,
    /// The request on show, which answers carry.
    request: Cell<u64>,
    agent: RefCell<Weak<Agent>>,
    /// The lock screen, once it registers.
    lock_host: RefCell<Option<LockDialogHost>>,
}

impl Dialog {
    /// The user's Authenticate.
    fn submit(&self) {
        let agent = self.agent.borrow().upgrade();
        if let Some(agent) = agent {
            let typed = tuna_auth_prompt::secret_buffer::typed(&self.entry);
            agent.answer(self.request.get(), Secret::new(typed.to_string()));
        }
    }

    /// The user's Cancel.
    fn cancel(&self) {
        let agent = self.agent.borrow().upgrade();
        if let Some(agent) = agent {
            agent.cancel(self.request.get());
        }
    }
}

fn set_line(label: &gtk::Label, text: Option<&str>) {
    if let Some(text) = text {
        label.set_label(text);
    }
    label.set_visible(text.is_some());
}

impl Surface for Dialog {
    fn show(&self, view: &View) {
        self.request.set(view.request);
        self.message.set_label(&view.message);
        self.user_label.set_label(&view.user);
        if view.root {
            self.user_label
                .add_css_class("polkit-dialog-user-root-label");
        } else {
            self.user_label
                .remove_css_class("polkit-dialog-user-root-label");
        }
        self.error.set_visible(false);
        self.info.set_visible(false);
        self.reopen();
    }

    fn present(&self, place: Place) {
        if place == Place::LockScreen {
            self.fade.hide_now();
            if self.card.parent().as_ref() == Some(self.window.upcast_ref()) {
                detach(&self.card);
            }
        } else {
            self.leave_lock_screen();
            if self.card.parent().is_none() {
                self.window.set_child(Some(&self.card));
            }
            self.fade.present();
        }
    }

    /// On the lock screen the focus is the host's to give: an end-session
    /// confirmation may be over the dialog.
    fn focus(&self, lock_screen: bool) {
        if !lock_screen {
            self.entry.grab_focus();
            return;
        }
        let host = self.lock_host.borrow().clone();
        if let Some(host) = host {
            let agent = self.agent.borrow().clone();
            let request = self.request.get();
            host(Some(LockDialog {
                card: self.card.clone(),
                entry: self.entry.clone(),
                cancel: Rc::new(move || {
                    if let Some(agent) = agent.upgrade() {
                        agent.cancel(request);
                    }
                }),
            }));
        }
    }

    fn hide_overlay(&self) {
        self.fade.hide_now();
    }

    fn leave_lock_screen(&self) {
        let host = self.lock_host.borrow().clone();
        if let Some(host) = host {
            host(None);
        }
    }

    fn close(&self) {
        self.leave_lock_screen();
        self.fade.hide();
    }

    fn clear(&self) {
        self.entry.set_text("");
    }

    fn reopen(&self) {
        self.entry.set_text("");
        self.entry.set_sensitive(true);
    }

    fn set_hint(&self, hint: &str) {
        self.entry.set_property("placeholder-text", hint);
    }

    fn ready(&self) {
        self.ok.set_sensitive(!self.entry.text().is_empty());
    }

    fn retry(&self) {
        self.ok.set_sensitive(true);
    }

    fn checking(&self) {
        // Let GtkText leave focus before making its entry insensitive.
        if let Some(root) = self.entry.root() {
            root.set_focus(gtk::Widget::NONE);
        }
        self.entry.set_sensitive(false);
        self.ok.set_sensitive(false);
    }

    fn set_error(&self, error: Option<&str>) {
        set_line(&self.error, error);
    }

    fn set_info(&self, info: Option<&str>) {
        set_line(&self.info, info);
    }
}

/// The agent and its dialog.
pub struct PolkitAgent {
    dialog: Rc<Dialog>,
    agent: Rc<Agent>,
}

impl PolkitAgent {
    pub fn new(app: &gtk::Application) -> Rc<Self> {
        let window = gtk::Window::new();
        window.set_application(Some(app));
        window.add_css_class("tuna-end-session");
        window.add_css_class("tuna-polkit");
        window.set_title(Some("Authentication Required"));
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some(tuna_shell_control::POLKIT_NAMESPACE));
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::Exclusive);

        // GNOME's prompt-dialog: a 28em modal card.
        let card = gtk::Box::new(gtk::Orientation::Vertical, 18);
        card.add_css_class("modal-dialog");
        card.add_css_class("prompt-dialog");
        card.set_halign(gtk::Align::Center);
        card.set_valign(gtk::Align::Center);
        // Centred in the lock windows' shade too, which is a box.
        card.set_vexpand(true);
        card.set_size_request(411, -1);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 18);
        content.add_css_class("modal-dialog-content-box");
        let header = gtk::Box::new(gtk::Orientation::Vertical, 18);
        let title = gtk::Label::new(Some("Authentication Required"));
        title.add_css_class("message-dialog-title");
        let message = gtk::Label::new(None);
        message.add_css_class("message-dialog-description");
        message.set_wrap(true);
        message.set_max_width_chars(1);
        message.set_hexpand(true);
        message.set_justify(gtk::Justification::Center);
        header.append(&title);
        header.append(&message);
        content.append(&header);
        // The user (avatar and name) and the password.
        let user_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
        user_box.add_css_class("polkit-dialog-user-layout");
        let avatar = gtk::Image::from_icon_name("avatar-default-symbolic");
        avatar.add_css_class("polkit-user-icon");
        avatar.set_halign(gtk::Align::Center);
        let user_label = gtk::Label::new(None);
        user_label.add_css_class("polkit-dialog-user-label");
        user_box.append(&avatar);
        user_box.append(&user_label);
        content.append(&user_box);
        let entry = gtk::PasswordEntry::new();
        entry.add_css_class("prompt-dialog-password-entry");
        entry.set_halign(gtk::Align::Center);
        entry.set_property("placeholder-text", "Password");
        // GNOME's polkit dialog is an StPasswordEntry: peek icon shown
        // unless `disable-show-password` denies, live (#357).
        crate::lockdown::bind_password_entry(&entry);
        entry.update_property(&[gtk::accessible::Property::Label("Password")]);
        content.append(&entry);
        let error = gtk::Label::new(None);
        error.add_css_class("prompt-dialog-error-label");
        error.set_wrap(true);
        error.set_visible(false);
        let info = gtk::Label::new(None);
        info.add_css_class("prompt-dialog-info-label");
        info.set_wrap(true);
        info.set_visible(false);
        content.append(&error);
        content.append(&info);
        card.append(&content);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        buttons.add_css_class("modal-dialog-button-box");
        buttons.set_homogeneous(true);
        let cancel = gtk::Button::with_label("Cancel");
        cancel.add_css_class("modal-dialog-button");
        let ok = gtk::Button::with_label("Authenticate");
        ok.add_css_class("modal-dialog-button");
        ok.set_sensitive(false);
        buttons.append(&cancel);
        buttons.append(&ok);
        card.append(&buttons);
        window.set_child(Some(&card));

        let dialog = Rc::new(Dialog {
            fade: crate::transient::ModalFade::new(&window),
            window,
            card: card.upcast(),
            message,
            user_label,
            entry,
            error,
            info,
            ok,
            request: Cell::new(0),
            agent: RefCell::new(Weak::new()),
            lock_host: RefCell::new(None),
        });
        let agent = Agent::new(dialog.clone());
        *dialog.agent.borrow_mut() = Rc::downgrade(&agent);
        {
            let weak = Rc::downgrade(&dialog);
            cancel.connect_clicked(move |_| {
                if let Some(a) = weak.upgrade() {
                    a.cancel();
                }
            });
        }
        {
            let weak = Rc::downgrade(&dialog);
            dialog.ok.connect_clicked(move |_| {
                if let Some(a) = weak.upgrade() {
                    a.submit();
                }
            });
        }
        {
            let weak = Rc::downgrade(&dialog);
            dialog.entry.connect_activate(move |_| {
                if let Some(a) = weak.upgrade() {
                    a.submit();
                }
            });
        }
        {
            let ok = dialog.ok.clone();
            dialog
                .entry
                .connect_changed(move |e| ok.set_sensitive(!e.text().is_empty()));
        }
        let keys = gtk::EventControllerKey::new();
        {
            let weak = Rc::downgrade(&dialog);
            keys.connect_key_pressed(move |_, key, _, _| {
                if key == gtk::gdk::Key::Escape {
                    if let Some(a) = weak.upgrade() {
                        a.cancel();
                    }
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
        }
        dialog.window.add_controller(keys);
        Rc::new(Self { dialog, agent })
    }

    /// The dialog on screen with no polkit request or helper behind it.
    #[cfg(test)]
    pub(crate) fn preview(&self, message: &str, user: &str, error: &str) {
        let dialog = &self.dialog;
        dialog.message.set_label(message);
        dialog.user_label.set_label(user);
        dialog.error.set_label(error);
        dialog.error.set_visible(true);
        dialog.fade.present();
    }

    /// The lock screen registers where the dialog goes while the session
    /// is locked.
    pub fn set_lock_dialog_host(&self, host: LockDialogHost) {
        *self.dialog.lock_host.borrow_mut() = Some(host);
    }

    /// Whether the time a parent allows is up.
    pub fn set_limited(&self, limited: bool) {
        self.agent.set_limited(limited);
    }

    /// Follow the compositor's lock flag.
    pub fn set_locked(&self, locked: bool) {
        self.agent.set_locked(locked);
    }

    /// Answer polkit on `conn`.
    #[cfg(test)]
    pub fn serve(&self, conn: &gio::DBusConnection) -> Result<(), glib::Error> {
        self.agent.serve(conn)
    }
}

/// Serve the agent and register it with polkit for this session.
pub fn start(app: &gtk::Application) -> Rc<PolkitAgent> {
    let ui = PolkitAgent::new(app);
    ui.agent.start();
    ui
}
