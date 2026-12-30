//! `tuna-greeter` in GNOME Initial Setup's session (#1442): only the
//! panel of GNOME Shell's `initial-setup` session mode.
//!
//! gnome-initial-setup 51.1 installs that mode as
//! `/usr/share/gnome-shell/modes/initial-setup.json`
//! (`data/initial-setup.json`), which gnome-shell 51.1 loads over its
//! `restrictive` defaults (`js/ui/sessionMode.js` `_loadMode`):
//!
//! ```json
//! { "hasWindows": true, "components": ["networkAgent"],
//!   "panel": { "left": [], "center": [], "right": ["a11y", "keyboard", "quickSettings"] } }
//! ```
//!
//! So the panel has nothing at the left or centre (no Activities, no
//! clock) and at the right the accessibility indicator, the keyboard
//! (input source) indicator and quick settings, in that order. Every
//! other `restrictive` default stays: no overview, run dialog, workspaces,
//! notifications, window menus, settings (`allowSettings: false`, so
//! neither the accessibility menu's "Accessibility Settings" nor quick
//! settings' Settings button) and no lock. gnome-initial-setup's dconf
//! defaults (`data/dconf/defaults/00-upstream-settings`) set
//! `always-show-universal-access-status`, `disable-lock-screen`,
//! `disable-log-out` and `disable-user-switching`.
//!
//! The session's user, `gnome-initial-setup`, may create accounts through
//! polkit (`20-gnome-initial-setup.rules`). This panel therefore holds
//! nothing that starts a program: the accessibility toggles write keys
//! and talk to the compositor, the keyboard indicator switches layouts,
//! and quick settings show the battery, the network and logind's power
//! actions (`quick.rs`, `power.rs`), as at the login screen.
//!
//! The compositor (`tuna-compositor --initial-setup`) supervises this
//! process with `TUNA_GREETER_MODE=initial-setup`. The panel is a
//! top-anchored layer surface as tall as the shell's panel
//! (`PANEL_HEIGHT`, the strip the compositor keeps out of maximized
//! windows), taking the keyboard only when clicked, so gnome-initial-setup
//! keeps the focus. The end-session dialog (Restart…, Power Off…) gets a
//! full-screen layer of its own while it is open.

use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use gtk4 as gtk;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use libadwaita as adw;

use crate::chrome::{Chrome, Host};

/// The variable the compositor sets for the session the greeter serves.
pub const MODE_ENV: &str = "TUNA_GREETER_MODE";
/// [`MODE_ENV`]'s value in GNOME Initial Setup's session.
pub const INITIAL_SETUP: &str = "initial-setup";
/// The panel's layer-shell namespace.
pub const PANEL_NAMESPACE: &str = tuna_shell_control::INITIAL_SETUP_PANEL_NAMESPACE;
/// The end-session dialog's layer-shell namespace.
pub const DIALOG_NAMESPACE: &str = "tuna-initial-setup-dialog";

/// gnome-initial-setup 51.1 `data/initial-setup.json`'s `panel.right`, as
/// gnome-shell's `PANEL_ITEM_IMPLEMENTATIONS` names its items; `left` and
/// `center` are empty, so the panel has no start or centre widget.
pub const PANEL_RIGHT: [&str; 3] = ["a11y", "keyboard", "quickSettings"];

/// The screen the greeter draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// GDM's login screen (`tuna-compositor --greeter`).
    LoginScreen,
    /// GNOME Initial Setup's panel (`tuna-compositor --initial-setup`).
    InitialSetup,
}

impl Mode {
    /// The mode [`MODE_ENV`] names; the login screen for anything else.
    pub fn from_env(value: Option<&str>) -> Self {
        match value {
            Some(INITIAL_SETUP) => Self::InitialSetup,
            _ => Self::LoginScreen,
        }
    }
}

/// The initial-setup panel, alive for the process.
pub struct SetupPanel {
    pub window: gtk::Window,
    _dialog: gtk::Window,
    _chrome: Chrome,
}

impl SetupPanel {
    pub fn new(app: &adw::Application) -> Rc<Self> {
        let window = gtk::Window::new();
        window.set_application(Some(app));
        window.set_title(Some("Initial Setup Panel"));
        window.add_css_class("tuna-greeter");
        window.add_css_class("initial-setup-panel");
        let height = i32::try_from(tuna_shell_control::PANEL_HEIGHT).unwrap_or(32);
        window.set_default_size(-1, height);
        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_layer(Layer::Top);
            window.set_namespace(Some(PANEL_NAMESPACE));
            for edge in [Edge::Top, Edge::Left, Edge::Right] {
                window.set_anchor(edge, true);
            }
            window.set_exclusive_zone(height);
            window.set_keyboard_mode(KeyboardMode::OnDemand);
        }

        // The end-session dialog's own full-screen layer, mapped only
        // while the dialog shows.
        let dialog = gtk::Window::new();
        dialog.set_application(Some(app));
        dialog.set_title(Some("Initial Setup Dialog"));
        dialog.add_css_class("tuna-greeter");
        dialog.add_css_class("initial-setup-dialog");
        if gtk4_layer_shell::is_supported() {
            dialog.init_layer_shell();
            dialog.set_layer(Layer::Overlay);
            dialog.set_namespace(Some(DIALOG_NAMESPACE));
            for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
                dialog.set_anchor(edge, true);
            }
            dialog.set_exclusive_zone(-1);
            dialog.set_keyboard_mode(KeyboardMode::Exclusive);
        }
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&gtk::Box::new(gtk::Orientation::Vertical, 0)));
        dialog.set_child(Some(&overlay));

        let panel = gtk::CenterBox::new();
        panel.add_css_class("login-screen-panel");
        panel.set_height_request(height);
        let chrome = Chrome::new(Host::InitialSetup, &window, &overlay, panel.upcast_ref());
        let end = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        for item in PANEL_RIGHT {
            match item {
                "a11y" => end.append(&chrome.a11y),
                "keyboard" => end.append(&chrome.input.button),
                "quickSettings" => end.append(&chrome.quick.button),
                _ => {}
            }
        }
        panel.set_end_widget(Some(&end));
        window.set_child(Some(&panel));

        // Map the dialog's layer while anything over its overlay shows.
        let mut child = overlay.first_child();
        while let Some(widget) = child {
            if Some(&widget) != overlay.child().as_ref() {
                let host = dialog.downgrade();
                let over = overlay.downgrade();
                widget.connect_visible_notify(move |_| {
                    if let (Some(host), Some(over)) = (host.upgrade(), over.upgrade()) {
                        let showing = overlays_showing(&over);
                        crate::trace(&format!("initial-setup dialog shown={showing}"));
                        host.set_visible(showing);
                    }
                });
            }
            child = widget.next_sibling();
        }

        // Without it GDM 51 fails the display when it reaps it after the
        // new user's login ("Session never registered") and starts a login
        // screen over their session. gnome-initial-setup itself does the
        // login, so the panel opens no GDM channel.
        window.connect_map(|_| register_once());

        crate::trace("initial-setup panel");
        Rc::new(Self {
            window,
            _dialog: dialog,
            _chrome: chrome,
        })
    }
}

/// GNOME Shell registers its session and display in every mode
/// (`js/ui/main.js`); the panel does so the first time it maps.
fn register_once() {
    static REGISTERED: AtomicBool = AtomicBool::new(false);
    if REGISTERED.swap(true, Ordering::Relaxed) {
        return;
    }
    glib::spawn_future_local(async {
        match gio::bus_get_future(gio::BusType::System).await {
            Ok(system) => {
                crate::gdm::register(&system).await;
                crate::trace("initial-setup registered");
            }
            Err(error) => eprintln!("tuna-greeter: system bus: {}", error.message()),
        }
    });
}

/// Whether any widget over `overlay`'s child shows.
fn overlays_showing(overlay: &gtk::Overlay) -> bool {
    let main = overlay.child();
    let mut child = overlay.first_child();
    while let Some(widget) = child {
        if Some(&widget) != main.as_ref() && widget.is_visible() {
            return true;
        }
        child = widget.next_sibling();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_compositors_initial_setup_value_selects_the_panel() {
        assert_eq!(Mode::from_env(Some("initial-setup")), Mode::InitialSetup);
        for other in [
            None,
            Some(""),
            Some("gdm"),
            Some("Initial-Setup"),
            Some("user"),
        ] {
            assert_eq!(Mode::from_env(other), Mode::LoginScreen, "{other:?}");
        }
        // The compositor and the greeter agree on the variable.
        assert_eq!(MODE_ENV, "TUNA_GREETER_MODE");
    }

    #[test]
    fn nothing_in_the_greeter_starts_a_program() {
        // #1442: the initial-setup panel runs as an account-creating user;
        // the greeter must hold no way to launch an app, a terminal or a
        // run dialog. The patterns are split so this test does not match
        // itself.
        let banned = [
            ["process", "::Command"].concat(),
            ["Command", "::new"].concat(),
            ["App", "Info"].concat(),
            ["Sub", "process"].concat(),
            ["spawn", "_async"].concat(),
            ["spawn", "_command_line"].concat(),
            ["spawn", "_sync"].concat(),
            ["launch", "_uris"].concat(),
            ["launch", "_default_for"].concat(),
            ["File", "Launcher"].concat(),
            ["Uri", "Launcher"].concat(),
            ["show", "_uri"].concat(),
            ["exec", "v"].concat(),
        ];
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut read = 0;
        for entry in std::fs::read_dir(&src).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            read += 1;
            for pattern in &banned {
                assert!(
                    !text.contains(pattern.as_str()),
                    "{} uses {pattern}",
                    path.display()
                );
            }
        }
        assert!(read >= 20, "read only {read} sources");
    }

    #[test]
    fn the_panel_is_gnome_initial_setups() {
        // gnome-initial-setup 51.1 data/initial-setup.json: no Activities
        // or clock, and nothing at the right but these three.
        assert_eq!(PANEL_RIGHT, ["a11y", "keyboard", "quickSettings"]);
        assert!(!PANEL_RIGHT.contains(&"activities"));
        assert!(!PANEL_RIGHT.contains(&"dateMenu"));
    }
}
