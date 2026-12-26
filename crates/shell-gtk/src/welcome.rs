//! GNOME Shell's welcome dialog ("Welcome to <OS>"):
//! gnome-shell `js/ui/welcomeDialog.js`, opened at startup by
//! `main.js` `_handleShowWelcomeScreen` (#1196).
//!
//! The session shows it once: when `org.gnome.shell
//! welcome-dialog-last-shown-version` predates `40.beta`, the key is set to
//! the shell's version and the dialog opens. A live medium is left alone:
//! the installer is what belongs on screen there.
//!
//! GNOME offers only its tour, and nothing without `org.gnome.Tour.desktop`.
//! Tuna offers what is present (#3057): its own hands-on tour in place of
//! GNOME's (`layout_tour`), online accounts, and AI agent setup. Opening one
//! sets the dialog aside as an ordinary window, so what opens is usable over
//! it and the others stay reachable until it is closed (Skip, Escape). The
//! tour takes the dialog off screen and it returns afterwards. It
//! handles no credentials and chooses no agent, and drops the agent offer
//! once one is chosen.
//!
//! Ohio's first boot installs Agents over the network, maybe after the first
//! login (#3101). While Flatpak's preinstall lists it and it is absent, the
//! offer is pending, and made once when the app appears: in the dialog if it
//! is still open, else in an ordinary window. One the person removed never
//! appears, so is never offered.
//!
//! `welcome_rules.rs` says when the dialog is due and names the system, and
//! `welcome_offers.rs` what it offers.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gio::prelude::*;
use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::i18n::tr;
use crate::welcome_offers::{
    agent_settings, await_listed_agent, follow_default_agent, pending_settings, session_offers,
    set_pending, settle, with_presence, Late, Offer, DESCRIPTION, PENDING_KEY,
    PENDING_POLL_SECONDS,
};
use crate::welcome_rules::{allowed, logo, os_name, os_release, shown, title, wanted, IMAGE_SIZE};

/// The layer surface the dialog is, or `None` for an ordinary window.
fn placement(modal: bool) -> Option<(Layer, KeyboardMode)> {
    modal.then_some((Layer::Overlay, KeyboardMode::Exclusive))
}

/// Show `button` while no agent is chosen, for as long as `window` is.
fn offer_while_unchosen(window: &gtk::Window, button: &gtk::Button) {
    let Some(settings) = agent_settings() else {
        return;
    };
    let button = button.clone();
    follow_default_agent(&settings, move |show| button.set_visible(show));
    window.connect_destroy(move |_| {
        let _watched = &settings;
    });
}

/// Starts the tour, and calls its argument once the tour is over.
pub type Tour = Rc<dyn Fn(Box<dyn FnOnce()>)>;

/// What the dialog's buttons need from the shell.
struct Actions {
    /// `Main.overview.hide()`, before an offer opens.
    hide_overview: Rc<dyn Fn()>,
    /// The tour, where it can run.
    tour: Option<Tour>,
}

/// `main.js` `_handleShowWelcomeScreen`: on a due session, record the
/// shell's version and open the dialog with what there is to offer.
/// `hide_overview` is an offer button's `Main.overview.hide()`.
pub fn handle_startup(
    app: &gtk::Application,
    settings: Option<&gio::Settings>,
    shell_version: &str,
    hide_overview: Rc<dyn Fn()>,
    tour: Option<Tour>,
) {
    let Some(settings) = settings else { return };
    if !allowed(settings) {
        return;
    }
    let dialog = Rc::new(WelcomeDialog {
        app: app.clone(),
        title: title(&os_name(&os_release(), shell_version)),
        actions: Actions {
            hide_overview,
            tour,
        },
        late: Cell::new(false),
        touring: Cell::new(false),
        awaiting: RefCell::default(),
    });
    if wanted(settings) {
        let tour = dialog.actions.tour.is_some();
        await_listed_agent(tour);
        // Open first, as GNOME does: the key is written whether or not the
        // dialog could open.
        if !session_offers(tour).is_empty() {
            dialog.clone().present(true);
        }
        shown(settings, shell_version);
    }
    follow_pending(dialog);
}

/// Look for Agents for as long as its offer is pending, across logins.
fn follow_pending(dialog: Rc<WelcomeDialog>) {
    let Some(settings) = pending_settings().filter(|s| s.boolean(PENDING_KEY)) else {
        return;
    };
    glib::timeout_add_seconds_local(PENDING_POLL_SECONDS, move || {
        // The tour has the screen; the dialog returns after it.
        if dialog.touring.get() {
            return glib::ControlFlow::Continue;
        }
        let tour = dialog.actions.tour.is_some();
        match with_presence(tour, |present| settle(&settings, present)) {
            Late::Wait => return glib::ControlFlow::Continue,
            Late::Done => {}
            Late::Offer => dialog.clone().offer_late(),
        }
        glib::ControlFlow::Break
    });
}

/// The dialog's widget name, by which [`is_up`] finds it.
const WINDOW_NAME: &str = "tuna-welcome-dialog";

/// Whether the modal dialog is on screen.
pub fn is_up(app: &gtk::Application) -> bool {
    app.windows()
        .iter()
        .any(|window| window.widget_name() == WINDOW_NAME)
}

/// The dialog: GNOME's ModalDialog with the OS logo, a title and
/// description, a button for each offer and Skip (Escape).
struct WelcomeDialog {
    app: gtk::Application,
    title: String,
    actions: Actions,
    /// Only the late agent offer is left to make.
    late: Cell<bool>,
    /// The tour is running.
    touring: Cell<bool>,
    /// The open window and its hidden button for a pending agent offer.
    awaiting: RefCell<Option<(glib::WeakRef<gtk::Window>, gtk::Button)>>,
}

impl WelcomeDialog {
    /// Agents has arrived: reveal the offer in the open window, else open
    /// one for it alone.
    fn offer_late(self: Rc<Self>) {
        let awaiting = self.awaiting.take();
        let open = awaiting.and_then(|(window, button)| Some((window.upgrade()?, button)));
        match open.filter(|(window, _)| window.is_visible()) {
            Some((window, button)) => offer_while_unchosen(&window, &button),
            None => {
                self.late.set(true);
                self.present(false);
            }
        }
    }

    /// Show the dialog: `modal` over everything, else set aside as an
    /// ordinary window. A layer surface cannot become one, so setting the
    /// dialog aside is a new window.
    fn present(self: Rc<Self>, modal: bool) {
        // Read on each presentation: what is present, and whether an agent
        // is still to be chosen, can change while the dialog is away.
        let offers = session_offers(self.actions.tour.is_some());
        self.show(modal, offers);
    }

    /// [`Self::present`] with what this session offers.
    fn show(self: Rc<Self>, modal: bool, mut offers: Vec<Offer>) {
        let window = gtk::Window::new();
        window.set_application(Some(&self.app));
        window.set_title(Some("Welcome"));
        if modal {
            window.set_widget_name(WINDOW_NAME);
        }
        window.add_css_class("tuna-end-session");
        if let Some((layer, keyboard)) = placement(modal) {
            window.init_layer_shell();
            window.set_layer(layer);
            window.set_namespace(Some(tuna_shell_control::WELCOME_NAMESPACE));
            for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
                window.set_anchor(edge, true);
            }
            window.set_exclusive_zone(-1);
            window.set_keyboard_mode(keyboard);
        } else {
            // No vignette: it covers its own window only.
            window.add_css_class("tuna-welcome-aside");
        }
        let card = gtk::Box::new(gtk::Orientation::Vertical, 18);
        card.add_css_class("modal-dialog");
        card.set_halign(gtk::Align::Center);
        card.set_valign(gtk::Align::Center);
        card.set_size_request(400, -1);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 18);
        content.add_css_class("modal-dialog-content-box");
        // `.welcome-dialog-image` leads the content; left out of the window,
        // which has to fit beside what was opened.
        if let Some(icon) = logo_icon().filter(|_| modal) {
            let image = gtk::Image::from_icon_name(&icon);
            image.add_css_class("welcome-dialog-image");
            image.set_pixel_size(IMAGE_SIZE);
            image.set_accessible_role(gtk::AccessibleRole::Presentation);
            content.append(&image);
        }
        let heading = gtk::Label::new(Some(&self.title));
        heading.add_css_class("message-dialog-title");
        heading.set_wrap(true);
        let body = gtk::Label::new(Some(&tr(DESCRIPTION)));
        body.add_css_class("message-dialog-description");
        body.set_wrap(true);
        body.set_max_width_chars(1);
        body.set_hexpand(true);
        body.set_justify(gtk::Justification::Center);
        content.append(&heading);
        content.append(&body);
        let buttons = gtk::Box::new(gtk::Orientation::Vertical, 12);
        buttons.add_css_class("modal-dialog-button-box");
        let button = |label: &str| {
            let button = gtk::Button::with_label(label);
            button.add_css_class("modal-dialog-button");
            buttons.append(&button);
            button
        };
        let mut first = None;
        offers.retain(|offer| !self.late.get() || *offer == Offer::Agent);
        // A pending offer has its button from the start, hidden until then.
        let pending = pending_settings().filter(|s| s.boolean(PENDING_KEY));
        if let Some(settings) = &pending {
            if offers.contains(&Offer::Agent) {
                set_pending(settings, false);
            } else {
                offers.push(Offer::Agent);
            }
        }
        for offer in offers {
            let offered = button(&tr(offer.label()));
            if offer == Offer::Agent {
                if pending.as_ref().is_some_and(|s| s.boolean(PENDING_KEY)) {
                    offered.set_visible(false);
                    self.awaiting
                        .replace(Some((window.downgrade(), offered.clone())));
                } else {
                    offer_while_unchosen(&window, &offered);
                }
            }
            let (dialog, window) = (self.clone(), window.clone());
            offered.connect_clicked(move |_| {
                (dialog.actions.hide_overview)();
                if offer == Offer::Tour {
                    // The tour practises on an empty workspace: the dialog
                    // leaves it free and comes back after.
                    window.destroy();
                    if let Some(start) = &dialog.actions.tour {
                        let dialog = dialog.clone();
                        dialog.touring.set(true);
                        start(Box::new(move || {
                            dialog.touring.set(false);
                            dialog.present(false);
                        }));
                    }
                    return;
                }
                // Aside first, so that what opens comes up over it.
                if modal {
                    dialog.clone().present(false);
                    window.destroy();
                }
                offer.open();
            });
            if offered.is_visible() {
                first.get_or_insert(offered);
            }
        }
        let skip = button(&tr("Skip"));
        card.append(&content);
        card.append(&buttons);
        window.set_child(Some(&card));
        {
            let window = window.clone();
            skip.connect_clicked(move |_| window.destroy());
        }
        let keys = gtk::EventControllerKey::new();
        {
            let window = window.clone();
            keys.connect_key_pressed(move |_, key, _, _| {
                if key != gtk::gdk::Key::Escape {
                    return glib::Propagation::Proceed;
                }
                window.destroy();
                glib::Propagation::Stop
            });
        }
        window.add_controller(keys);
        window.present();
        // The first offer holds the focus, as GNOME's Take Tour does.
        if let Some(first) = first {
            first.grab_focus();
        }
    }
}

/// The modal dialog with every offer, whatever this session has.
#[cfg(test)]
pub fn preview(app: &gtk::Application, os_name: &str) {
    let dialog = Rc::new(WelcomeDialog {
        app: app.clone(),
        title: title(os_name),
        actions: Actions {
            hide_overview: Rc::new(|| {}),
            tour: None,
        },
        late: Cell::new(false),
        touring: Cell::new(false),
        awaiting: RefCell::default(),
    });
    dialog.show(true, vec![Offer::Tour, Offer::Accounts, Offer::Agent]);
}

/// The OS logo `os-release` names, when the icon theme has it.
fn logo_icon() -> Option<String> {
    let icon = logo(&os_release())?;
    let display = gtk::gdk::Display::default()?;
    gtk::IconTheme::for_display(&display)
        .has_icon(&icon)
        .then_some(icon)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_welcome_dialog_set_aside_is_an_ordinary_window() {
        // tuna-compositor draws every layer surface, `Bottom` included,
        // above windows and gives it the pointer first.
        assert_eq!(placement(false), None);
        assert_eq!(
            placement(true),
            Some((Layer::Overlay, KeyboardMode::Exclusive))
        );
    }
}
