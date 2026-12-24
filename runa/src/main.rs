//! Runa Tuna: Tuna Desktop's shell drawn with Rune. See runa/README.md.
//!
//! `tuna-compositor` starts and supervises it like any shell. The session
//! thread ([`core`]) owns all state; the surfaces only draw a [`Session`] and
//! send [`Cmd`]s, so everything here can be tested without a compositor.

#[cfg(test)]
use shared::test_settings;
use shared::{
    app_favorites, audio_state, bus_names, compass_windows, consent, folders, ibus_daemon,
    ibus_lookup, input_source_policy, keybindings, keyring_exchange, keyring_prompter, location,
    logic, network_agent, network_secrets, polkit, privacy, providers, shell_dbus,
    shortcut_consent, shortcuts_overlay, switcheroo,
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
mod clock;
mod commands;
mod core;
mod dash;
mod dialogs;
mod drag;
mod grid;
mod guard;
mod ibus;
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
mod live_apps;
mod lock;
mod overview;
mod panel;
mod popups;
mod power;
mod programs;
mod prompt;
mod prompts;
mod results;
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
#[allow(dead_code, clippy::collapsible_if)]
mod shared;
mod sheet;
mod shortcuts;
mod surfaces;
#[cfg(test)]
mod tests;
/// The one function `compass_windows` needs from the GTK shell's `workspace_names.rs`.
mod workspace_names {
    pub fn name_at(names: &[String], position: usize) -> Option<&str> {
        let name = names.get(position)?;
        (!name.trim().is_empty()).then_some(name.as_str())
    }
}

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
