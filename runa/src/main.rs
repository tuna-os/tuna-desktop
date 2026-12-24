//! Runa Tuna: Tuna Desktop's shell drawn with Rune. See runa/README.md.
//!
//! `tuna-compositor` starts and supervises it like any shell. The session
//! thread ([`core`]) owns all state; the surfaces only draw a [`Session`] and
//! send [`Cmd`]s, so everything here can be tested without a compositor.

#[cfg(test)]
use shared::test_settings;
use shared::{
    app_favorites, audio_devices, audio_selection_service, audio_state, battery, brightness,
    brightness_service, bus_names, caffeine, compass_windows, consent, folders, i18n, ibus_daemon,
    ibus_lookup, input_source_policy, kbd_backlight, keybindings, keyring_exchange,
    keyring_prompter, layout_mode, location, logic, monitor_switch_rules, network_agent,
    network_secrets, polkit, printers, privacy, providers, remote_access_rules, rfkill,
    run_completion, screenshot_rules, screenshot_screens, screenshot_selection, shell_dbus,
    shortcut_consent, shortcuts_overlay, sound_feedback, store, strip_focus_mode, strip_position,
    switcheroo, tray_switch, updates, wwan,
};

mod a11y;
mod app_menu;
mod auth;
mod background;
/// The GTK shell's clipboard history, which Runa doesn't have: it has no shortcuts.
mod clipboard {
    pub fn settings() -> Option<gio::Settings> {
        None
    }

    pub fn accelerators(_: Option<&gio::Settings>) -> Vec<String> {
        Vec::new()
    }
}
mod capture;
mod clock;
mod commands;
mod core;
mod dash;
mod device_dialog;
mod dialogs;
mod drag;
mod extras;
mod grid;
/// The one function `brightness_service` needs from the GTK shell's `fd_watch.rs`.
mod fd_watch {
    pub use glib_unix::unix_fd_add_local as add_local;
}
mod guard;
mod ibus;
mod indicators;
mod input;
mod input_menu;
mod input_views;
mod keyboard;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/introspect_forward.rs"]
mod introspect_forward;
mod keyboard_shortcuts;
mod keynav;
mod keysyms;
mod labels;
mod launcher;
mod light;
mod live_apps;
mod lock;
mod mobile;
mod monitors;
mod overview;
mod panel;
mod popups;
mod power;
mod programs;
mod prompt;
mod prompts;
mod results;
mod screenshot;
mod services;
mod session;
/// `org.gnome.Shell`. What it asks of this shell is in `programs.rs`.
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/shell_callers.rs"]
mod shell_callers;
#[cfg(test)]
mod a11y_tests;
#[cfg(test)]
mod input_tests;
#[allow(dead_code, unused_imports, clippy::collapsible_if)]
mod shared;
mod sharing;
mod sheet;
mod shortcuts;
mod surfaces;
#[cfg(test)]
mod tests;
mod tray;
mod tray_view;
/// The one function `compass_windows` needs from the GTK shell's `workspace_names.rs`.
mod workspace_names {
    pub fn name_at(names: &[String], position: usize) -> Option<&str> {
        let name = names.get(position)?;
        (!name.trim().is_empty()).then_some(name.as_str())
    }
}

/// The one function `sound_feedback` needs from the GTK shell's `media_keys.rs`.
mod media_keys {
    pub fn sound_settings() -> Option<gio::Settings> {
        crate::settings("org.gnome.desktop.sound")
    }
}

/// Where the shared files look for it.
use tuna_shell_control::gsettings::settings;

/// Only one test at a time may use GLib's main context.
#[cfg(test)]
fn test_dispatch_guard() -> impl Drop {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    ONE.lock().unwrap_or_else(|e| e.into_inner())
}

fn main() {
    guard::start();
    adw::icon::add(include!(concat!(env!("OUT_DIR"), "/icons.rs")));
    surfaces::run();
}
