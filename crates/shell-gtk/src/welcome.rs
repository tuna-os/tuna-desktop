//! GNOME Shell's welcome dialog ("Welcome to <OS>"):
//! gnome-shell `js/ui/welcomeDialog.js`, opened at startup by
//! `main.js` `_handleShowWelcomeScreen` (#1196).
//!
//! The session shows it once: when `org.gnome.shell
//! welcome-dialog-last-shown-version` predates `40.beta`, the key is set to
//! the shell's version and the dialog opens. A live medium is left alone:
//! the installer is what belongs on screen there. So is a session that is not
//! a person's own, and the dialog waits for GNOME Initial Setup or Tuna
//! Setup to exit.
//!
//! GNOME offers only its tour, and nothing without `org.gnome.Tour.desktop`.
//! Tuna offers its own hands-on tour in place of GNOME's (`layout_tour`),
//! with or without gnome-tour. Online accounts and AI agent setup are GNOME
//! Initial Setup's pages (#3057): the welcome handles no credentials and
//! chooses no agent. The tour takes the dialog off screen and it returns
//! afterwards.
//!
//! `welcome_rules.rs` says when the dialog is due and names the system, and
//! `welcome_offers.rs` what it offers.

use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::i18n::tr;
use crate::welcome_offers::{session_offers, Offer, DESCRIPTION};
use crate::welcome_rules::{
    after_initial_setup, allowed, logo, os_name, os_release, shown, title, wanted, IMAGE_SIZE,
};

/// The layer surface the dialog is, or `None` for an ordinary window.
fn placement(modal: bool) -> Option<(Layer, KeyboardMode)> {
    modal.then_some((Layer::Overlay, KeyboardMode::Exclusive))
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
/// `setup_window` and `close_for_setup` are [`after_initial_setup`]'s.
pub fn handle_startup(
    app: &gtk::Application,
    settings: Option<&gio::Settings>,
    shell_version: &str,
    hide_overview: Rc<dyn Fn()>,
    setup_window: impl FnMut() -> bool + 'static,
    close_for_setup: impl FnMut() -> bool + 'static,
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
    });
    if wanted(settings) {
        let (settings, version) = (settings.clone(), shell_version.to_owned());
        glib::spawn_future_local(async move {
            after_initial_setup(setup_window, close_for_setup).await;
            // Open first, as GNOME does: the key is written whether or not
            // the dialog could open.
            if !session_offers(dialog.actions.tour.is_some()).is_empty() {
                dialog.present(true);
            }
            shown(&settings, &version);
        });
    }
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
}

impl WelcomeDialog {
    /// Show the dialog: `modal` over everything, else set aside as an
    /// ordinary window. A layer surface cannot become one, so setting the
    /// dialog aside is a new window.
    fn present(self: Rc<Self>, modal: bool) {
        let offers = session_offers(self.actions.tour.is_some());
        self.show(modal, offers);
    }

    /// [`Self::present`] with what this session offers.
    fn show(self: Rc<Self>, modal: bool, offers: Vec<Offer>) {
        let window = gtk::Window::new();
        window.set_application(Some(&self.app));
        window.set_title(Some("Welcome"));
        if modal {
            window.set_widget_name(WINDOW_NAME);
        }
        window.add_css_class("tuna-end-session");
        window.add_css_class("tuna-welcome");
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
        for offer in offers {
            let offered = button(&tr(offer.label()));
            let (dialog, window) = (self.clone(), window.clone());
            offered.connect_clicked(move |_| {
                (dialog.actions.hide_overview)();
                // The tour practises on an empty workspace: the dialog
                // leaves it free and comes back after.
                window.destroy();
                if let Some(start) = &dialog.actions.tour {
                    let dialog = dialog.clone();
                    start(Box::new(move || dialog.present(false)));
                }
            });
            first.get_or_insert(offered);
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
    });
    dialog.show(true, vec![Offer::Tour]);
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
