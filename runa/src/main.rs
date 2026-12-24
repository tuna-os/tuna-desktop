//! Runa Tuna: Tuna Desktop's shell drawn with Rune. See runa/README.md.
//!
//! `tuna-compositor` starts and supervises it like any shell. The session
//! thread ([`core`]) owns all state; the surfaces only draw a [`Session`] and
//! send [`Cmd`]s, so everything here can be tested without a compositor.

/// The GTK shell's own rules, which have no GTK in them: what networks, sound and power modes
/// look like and what a click on them does. One file for both, so they can't drift apart. Runa
/// doesn't use all of each, and their style is for the GTK shell's own checks.
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src"]
#[allow(dead_code, clippy::collapsible_if)]
mod shared {
    pub mod app_favorites;
    pub mod audio_state;
    pub mod bus_names;
    /// Runa doesn't offer it yet.
    pub mod compass_windows;
    pub mod consent;
    pub mod folders;
    pub mod ibus_daemon;
    pub mod ibus_lookup;
    pub mod input_source_policy;
    pub mod introspect_forward;
    pub mod keybindings;
    pub mod keyring_exchange;
    pub mod keyring_prompter;
    pub mod location;
    pub mod logic;
    pub mod network_agent;
    pub mod network_secrets;
    pub mod polkit;
    pub mod providers;
    /// `org.gnome.Shell`. What it asks of this shell is in `programs.rs`.
    pub mod shell_callers;
    pub mod shell_dbus;
    pub mod shortcut_consent;
    pub mod shortcuts_overlay;
    pub mod switcheroo;
    /// For the shared files' own tests.
    #[cfg(test)]
    pub mod test_settings;
    /// The one type `audio_state` names from the GTK shell's `privacy.rs`, whose rest needs the
    /// PipeWire library. Runa doesn't enforce the privacy switches (docs/spec/runa).
    pub mod privacy {
        use std::collections::{BTreeMap, BTreeSet};

        #[derive(Default)]
        pub struct PrivacyScan {
            /// A complete initial dump has established this monitor's graph baseline.
            /// False during disconnect/restart and while that dump is partially read.
            pub authoritative: bool,
            /// Server instance identity: serials are unique only within this Core.
            pub cookie: Option<u32>,
            /// PipeWire object.serial identifies the lifetime behind a reusable id.
            pub serials: BTreeMap<u64, u64>,
            /// Audio nodes still present, even when their mute snapshot is stale.
            pub audio_present: BTreeSet<u64>,
            /// Nodes that must read muted right now.
            pub mute_required: BTreeSet<u64>,
            /// Camera nodes/streams that must not exist right now.
            pub destroy: Vec<u64>,
            /// Camera policy cannot classify these sources; leave them intact.
            pub unclassified_video_sources: Vec<u64>,
            /// Nodes currently muted.
            pub muted_now: BTreeSet<u64>,
        }
    }
}
#[cfg(test)]
use shared::test_settings;
use shared::{
    app_favorites, audio_state, bus_names, compass_windows, consent, folders, ibus_daemon,
    ibus_lookup, input_source_policy, introspect_forward, keybindings, keyring_exchange,
    keyring_prompter, location, logic, network_agent, network_secrets, polkit, privacy, providers,
    shell_callers, shell_dbus, shortcut_consent, shortcuts_overlay, switcheroo,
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
#[cfg(test)]
mod a11y_tests;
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
#[cfg(test)]
mod input_tests;
mod input_views;
mod keyboard;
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
mod secret;
mod services;
mod session;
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
