//! The surface of the welcome dialog; `welcome_rules.rs` says when it is due.

use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tuna_shell_host::apps::AppEntry;

use crate::i18n::tr;
use crate::welcome_rules::{
    logo, os_name, os_release, shown, title, tour_entry, wanted, DESCRIPTION, IMAGE_SIZE,
};

/// `main.js` `_handleShowWelcomeScreen`: on a due session, record the
/// shell's version and open the dialog when the tour is installed.
/// `hide_overview` is the Take Tour button's `Main.overview.hide()`.
pub fn handle_startup(
    app: &gtk::Application,
    settings: Option<&gio::Settings>,
    shell_version: &str,
    hide_overview: Rc<dyn Fn()>,
) {
    let Some(settings) = settings else { return };
    if !wanted(settings) {
        return;
    }
    // Open first, as GNOME does.
    if let Some(tour) = tour_entry() {
        WelcomeDialog::open(
            app,
            &tour,
            &title(&os_name(&os_release(), shell_version)),
            hide_overview,
        );
    }
    shown(settings, shell_version);
}

/// The dialog's widget name, by which [`is_up`] finds it.
const WINDOW_NAME: &str = "tuna-welcome-dialog";

/// Whether the dialog is on screen.
pub fn is_up(app: &gtk::Application) -> bool {
    app.windows()
        .iter()
        .any(|window| window.widget_name() == WINDOW_NAME)
}

/// The dialog: GNOME's ModalDialog with the OS logo, a title and
/// description, and Skip (Escape) and Take Tour buttons.
struct WelcomeDialog;

impl WelcomeDialog {
    fn open(app: &gtk::Application, tour: &AppEntry, title: &str, hide_overview: Rc<dyn Fn()>) {
        let window = gtk::Window::new();
        window.set_application(Some(app));
        window.set_title(Some("Welcome"));
        window.set_widget_name(WINDOW_NAME);
        window.add_css_class("tuna-end-session");
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some(tuna_shell_control::WELCOME_NAMESPACE));
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        let card = gtk::Box::new(gtk::Orientation::Vertical, 18);
        card.add_css_class("modal-dialog");
        card.set_halign(gtk::Align::Center);
        card.set_valign(gtk::Align::Center);
        card.set_size_request(400, -1);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 18);
        content.add_css_class("modal-dialog-content-box");
        // `.welcome-dialog-image` leads the content.
        if let Some(icon) = logo_icon() {
            let image = gtk::Image::from_icon_name(&icon);
            image.add_css_class("welcome-dialog-image");
            image.set_pixel_size(IMAGE_SIZE);
            image.set_accessible_role(gtk::AccessibleRole::Presentation);
            content.append(&image);
        }
        let heading = gtk::Label::new(Some(title));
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
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        buttons.add_css_class("modal-dialog-button-box");
        buttons.set_homogeneous(true);
        let skip = gtk::Button::with_label(&tr("Skip"));
        let take_tour = gtk::Button::with_label(&tr("Take Tour"));
        for button in [&skip, &take_tour] {
            button.add_css_class("modal-dialog-button");
            buttons.append(button);
        }
        card.append(&content);
        card.append(&buttons);
        window.set_child(Some(&card));
        {
            let window = window.clone();
            skip.connect_clicked(move |_| window.destroy());
        }
        {
            let (window, tour) = (window.clone(), tour.clone());
            take_tour.connect_clicked(move |_| {
                if let Err(error) = tuna_shell_host::apps::launch(&tour) {
                    eprintln!("tuna-shell-gtk: could not launch the tour: {error}");
                }
                hide_overview();
                window.destroy();
            });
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
        // The last button added is the default one: it holds the focus.
        take_tour.grab_focus();
    }
}

/// The OS logo `os-release` names, when the icon theme has it.
fn logo_icon() -> Option<String> {
    let icon = logo(&os_release())?;
    let display = gtk::gdk::Display::default()?;
    gtk::IconTheme::for_display(&display)
        .has_icon(&icon)
        .then_some(icon)
}
