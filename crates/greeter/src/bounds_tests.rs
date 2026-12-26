//! Where the login screen's controls are reported to assistive technology
//! against where they are drawn (#3312). It starts GTK, so it runs alone,
//! in its own process, under `TUNA_REQUIRE_GREETER_BOUNDS`.

use super::*;
use std::time::Duration;

/// Where `widget` is in `top` as GTK 4.22 tells assistive technology: its
/// place in each parent, summed, which leaves out every parent's padding
/// and border.
fn reported(widget: &gtk::Widget, top: &gtk::Widget) -> (i32, i32) {
    let mut at = widget.clone();
    let (mut x, mut y) = (0, 0);
    while at != *top {
        let parent = at.parent().expect("inside the surface");
        let place = at.compute_bounds(&parent).expect("allocated");
        x += place.x().floor() as i32;
        y += place.y().floor() as i32;
        at = parent;
    }
    (x, y)
}

fn all(widget: &gtk::Widget) -> Vec<gtk::Widget> {
    let mut found = vec![widget.clone()];
    let mut child = widget.first_child();
    while let Some(next) = child {
        found.extend(all(&next));
        child = next.next_sibling();
    }
    found
}

fn with_class(root: &gtk::Widget, class: &str) -> Vec<gtk::Widget> {
    let mut found = all(root);
    found.retain(|w| w.has_css_class(class));
    found
}

fn settle() {
    let context = glib::MainContext::default();
    let until = std::time::Instant::now() + Duration::from_millis(500);
    while std::time::Instant::now() < until {
        if !context.iteration(false) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[derive(Default)]
struct Measured {
    controls: usize,
    off: Vec<String>,
}

impl Measured {
    /// Every mapped control under `root`, in `top`'s coordinates.
    fn measure(&mut self, surface: &str, root: &gtk::Widget, top: &gtk::Widget) {
        let before = self.controls;
        for widget in all(root) {
            let control = widget.is::<gtk::Button>()
                || widget.is::<gtk::MenuButton>()
                || widget.is::<gtk::Entry>()
                || widget.is::<gtk::PasswordEntry>()
                || widget.is::<gtk::CheckButton>()
                || widget.is::<gtk::ListBoxRow>()
                // An entry's text and the password entry's peek icon.
                || widget.is::<gtk::Text>()
                || (widget.is::<gtk::Image>()
                    && widget
                        .parent()
                        .is_some_and(|p| p.is::<gtk::PasswordEntry>()));
            if !control || !widget.is_mapped() {
                continue;
            }
            self.controls += 1;
            let drawn = widget.compute_bounds(top).expect("allocated");
            let drawn_at = (drawn.x().floor() as i32, drawn.y().floor() as i32);
            let told = reported(&widget, top);
            let line = format!(
                "{surface}: {} {:?}: drawn {drawn_at:?} {}x{}",
                widget.type_(),
                widget.css_classes(),
                drawn.width(),
                drawn.height()
            );
            eprintln!("{line}");
            if told != drawn_at {
                self.off.push(format!(
                    "{line}: offset ({}, {})",
                    told.0 - drawn_at.0,
                    told.1 - drawn_at.1
                ));
            }
        }
        assert!(self.controls > before, "{surface}: no controls");
    }
}

#[test]
fn actual_gtk_login_screen_controls_are_reported_where_they_are_drawn() {
    if std::env::var_os("TUNA_REQUIRE_GREETER_BOUNDS").is_none() {
        return;
    }
    let app = adw::Application::builder()
        .application_id("org.tuna.GreeterBoundsProof")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gio::Cancellable::NONE).expect("registers");
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
    let display = gtk::gdk::Display::default().expect("a display");
    load_style(&display);
    gio::resources_register_include!("icons.gresource").expect("icons");
    gtk::IconTheme::for_display(&display).add_resource_path("/org/tuna/Greeter/icons");

    tuna_osk::register_layouts();
    let greeter = Greeter::new(&app);
    let window: gtk::Widget = greeter.window.clone().upcast();
    greeter.window.set_default_size(1280, 800);
    greeter.window.present();
    greeter.set_users(
        ["ada", "grace"]
            .map(|name| accounts::User {
                path: format!("/org/freedesktop/Accounts/{name}"),
                name: name.to_owned(),
                real_name: String::new(),
                icon_file: String::new(),
                system_account: false,
                locked: false,
            })
            .to_vec(),
    );
    // Login Options' two sections, as `fill_sessions` and
    // `mechanisms_changed` fill them.
    greeter
        .session_box
        .append(&gtk::CheckButton::with_label("Tuna"));
    let mechanism = gtk::ToggleButton::with_label("Password");
    mechanism.add_css_class("flat");
    mechanism.add_css_class("login-dialog-auth-menu-item");
    greeter.mechanism_box.append(&mechanism);
    greeter.mechanism_box.set_visible(true);

    let mut measured = Measured::default();
    for high_contrast in [false, true] {
        set_class(&greeter.window, "high-contrast", high_contrast);
        let context = |surface: &str| {
            if high_contrast {
                format!("high contrast {surface}")
            } else {
                surface.to_owned()
            }
        };
        greeter.stack.set_transition_duration(0);
        greeter.show_users();
        // The keyboard indicator and Login Options show only with a choice.
        let menus: Vec<gtk::MenuButton> = all(&window)
            .into_iter()
            .filter_map(|w| w.downcast().ok())
            .collect();
        assert_eq!(menus.len(), 4, "keyboard, System, Login Options, a11y");
        for menu in &menus {
            menu.set_visible(true);
        }
        settle();
        measured.measure(&context("panel, user list, bottom group"), &window, &window);

        for menu in &menus {
            let popover: gtk::Widget = menu.popover().expect("a menu").upcast();
            let name = format!("popover {:?}", popover.css_classes());
            menu.popup();
            settle();
            // The power menu, as logind's answers would fill it.
            let power = with_class(&popover, "icon-button");
            for button in &power {
                button.set_visible(true);
                button
                    .downcast_ref::<gtk::ToggleButton>()
                    .expect("the power button")
                    .set_active(true);
            }
            for item in with_class(&popover, "popup-menu-item") {
                item.set_visible(true);
            }
            settle();
            measured.measure(&context(&name), &popover, &popover);
            menu.popdown();
            settle();
        }

        // Restart… opens the end-session dialog.
        let items = with_class(&window, "popup-menu-item");
        items[1]
            .downcast_ref::<gtk::Button>()
            .expect("a menu item")
            .emit_clicked();
        settle();
        let dialog = with_class(&window, "end-session-dialog").remove(0);
        measured.measure(&context("end-session dialog"), &dialog, &window);
        with_class(&dialog, "modal-dialog-button")[0]
            .downcast_ref::<gtk::Button>()
            .expect("Cancel")
            .emit_clicked();

        let conflict = with_class(&window, "conflicting-session-dialog").remove(0);
        conflict.set_visible(true);
        settle();
        measured.measure(&context("conflicting-session dialog"), &conflict, &window);
        conflict.set_visible(false);

        greeter.ask_username();
        settle();
        let prompt = with_class(&window, "login-dialog-prompt-layout").remove(0);
        measured.measure(&context("username prompt"), &prompt, &window);
        // A typed password shows the peek icon.
        greeter.entry.set_secret(true);
        greeter.entry.password.set_text("secret");
        settle();
        measured.measure(&context("password prompt"), &prompt, &window);
        greeter.entry.password.set_text("");
    }
    greeter.window.destroy();
    assert!(measured.controls > 0);
    assert!(
        measured.off.is_empty(),
        "{} of {} controls are off:\n{}",
        measured.off.len(),
        measured.controls,
        measured.off.join("\n")
    );
    println!("GREETER-BOUNDS pass every button, entry, check button and user row of the login screen's panel, user list, prompt, bottom button group, keyboard, quick-settings, Login Options and accessibility menus, end-session and conflicting-session dialogs is reported, as GTK 4.22 sums accessible bounds, where it is drawn");
}
