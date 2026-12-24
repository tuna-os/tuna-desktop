//! Runa Tuna: Tuna Desktop's shell drawn with Rune. See runa/README.md.
//!
//! `tuna-compositor` starts and supervises it like any shell. The session
//! thread ([`core`]) owns all state; the surfaces only draw a [`Session`] and
//! send [`Cmd`]s, so everything here can be tested without a compositor.

/// The GTK shell's own rules, which have no GTK in them: what networks, sound and power modes
/// look like and what a click on them does. One file for both, so they can't drift apart.
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/audio_state.rs"]
#[allow(dead_code, clippy::collapsible_if)]
mod audio_state;
mod a11y;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/app_favorites.rs"]
#[allow(dead_code, clippy::collapsible_if)] // An older edition.
mod app_favorites;
mod app_menu;
mod auth;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/app_integration.rs"]
#[allow(dead_code, clippy::collapsible_if)] // An older edition.
mod app_integration;
mod background;
mod banner;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/bus_names.rs"]
#[allow(dead_code)]
mod bus_names;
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
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/compass_windows.rs"]
#[allow(dead_code, clippy::collapsible_if)] // An older edition; Runa doesn't offer it yet.
mod compass_windows;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/consent.rs"]
#[allow(dead_code)]
mod consent;
mod core;
mod dash;
mod dates;
mod dialogs;
mod displays;
mod drag;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/events.rs"]
#[allow(dead_code, clippy::collapsible_if)]
mod events;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/folders.rs"]
#[allow(dead_code, clippy::collapsible_if)] // An older edition.
mod folders;
mod grid;
mod guard;
mod ibus;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/ibus_daemon.rs"]
#[allow(dead_code, clippy::collapsible_if)]
mod ibus_daemon;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/ibus_lookup.rs"]
#[allow(dead_code, clippy::collapsible_if)]
mod ibus_lookup;
mod input;
mod input_menu;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/input_source_policy.rs"]
#[allow(dead_code, clippy::collapsible_if)]
mod input_source_policy;
mod input_views;
mod keyboard;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/i18n.rs"]
mod i18n;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/introspect_forward.rs"]
mod introspect_forward;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/keybindings.rs"]
#[allow(dead_code)]
mod keybindings;
mod keyboard_shortcuts;
mod keynav;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/keyring_exchange.rs"]
#[allow(dead_code)]
mod keyring_exchange;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/keyring_prompter.rs"]
#[allow(dead_code)]
mod keyring_prompter;
mod keysyms;
mod labels;
mod launcher;
mod live_apps;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/location.rs"]
#[allow(dead_code)]
mod location;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/logic.rs"]
#[allow(dead_code)]
mod logic;
mod lock;
/// What `mpris` says of a player, for the GTK shell's `lock_notifications.rs`.
mod lock_notifications {
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct MediaEntry {
        pub bus_name: String,
        pub source: String,
        pub source_icon: Option<String>,
        pub title: String,
        pub body: String,
        pub cover_url: Option<String>,
        pub playing: bool,
        pub can_go_previous: bool,
        pub can_go_next: bool,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum MediaAction {
        Previous,
        PlayPause,
        Next,
    }
}
/// The one function `sound_feedback` needs from the GTK shell's `media_keys.rs`.
mod media_keys {
    pub fn sound_settings() -> Option<gio::Settings> {
        crate::settings("org.gnome.desktop.sound")
    }
}
mod messages;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/mpris.rs"]
#[allow(dead_code, clippy::collapsible_if)] // An older edition.
mod mpris;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/network_agent.rs"]
#[allow(dead_code, clippy::collapsible_if)] // An older edition.
mod network_agent;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/network_secrets.rs"]
#[allow(dead_code, clippy::collapsible_if)] // An older edition.
mod network_secrets;
mod notices;
/// The two functions `mpris` needs from the GTK shell's `notify.rs`.
mod notify {
    use gio::prelude::*;
    use tuna_shell_host::apps::{self, AppEntry};

    pub fn desktop_app(id: &str) -> Option<AppEntry> {
        let files = apps::default_app_dirs();
        let mut files = files.iter().map(|dir| dir.join(format!("{id}.desktop")));
        apps::entry_from_file(&files.find(|path| path.is_file())?)
    }

    pub fn source_icon(icon: &str) -> Option<gio::Icon> {
        match icon {
            "" => None,
            path if path.starts_with('/') => {
                Some(gio::FileIcon::new(&gio::File::for_path(path)).upcast())
            }
            name => Some(gio::ThemedIcon::new(name).upcast()),
        }
    }
}
mod overview;
mod panel;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/polkit.rs"]
#[allow(dead_code, clippy::collapsible_if)]
mod polkit;
mod pictures;
mod popups;
mod power;
/// The one type `audio_state` names from the GTK shell's `privacy.rs`, whose rest needs the
/// PipeWire library. Runa doesn't enforce the privacy switches (docs/spec/runa).
#[allow(dead_code)]
mod privacy {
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
mod programs;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/providers.rs"]
#[allow(dead_code)]
mod providers;
mod prompt;
mod prompts;
mod results;
mod services;
mod session;
/// `org.gnome.Shell`. What it asks of this shell is in `programs.rs`.
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/shell_callers.rs"]
mod shell_callers;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/shell_dbus.rs"]
#[allow(dead_code, clippy::collapsible_if)] // An older edition.
mod shell_dbus;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/shortcut_consent.rs"]
#[allow(dead_code)]
mod shortcut_consent;
mod sheet;
mod shortcuts;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/shortcuts_overlay.rs"]
#[allow(dead_code, clippy::collapsible_if)] // An older edition.
mod shortcuts_overlay;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/sound_feedback.rs"]
#[allow(dead_code, clippy::collapsible_if)] // An older edition; only notifications use it here.
mod sound_feedback;
mod surfaces;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/switcheroo.rs"]
#[allow(dead_code)]
mod switcheroo;
/// For the shared files' own tests.
#[cfg(test)]
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/test_settings.rs"]
#[allow(dead_code)]
mod test_settings;
#[cfg(test)]
mod a11y_tests;
#[cfg(test)]
mod input_tests;
#[cfg(test)]
mod tests;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/weather.rs"]
#[allow(dead_code, clippy::collapsible_if)]
mod weather;
mod words;
/// The one function `compass_windows` needs from the GTK shell's `workspace_names.rs`.
mod workspace_names {
    pub fn name_at(names: &[String], position: usize) -> Option<&str> {
        let name = names.get(position)?;
        (!name.trim().is_empty()).then_some(name.as_str())
    }
}

// Several of the GTK shell's files look for it here.
use tuna_shell_control::gsettings::settings;

/// Only one test at a time may use GLib's main context.
#[cfg(test)]
fn test_dispatch_guard() -> impl Drop {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    ONE.lock().unwrap_or_else(|e| e.into_inner())
}

fn main() {
    words::start();
    guard::start();
    adw::icon::add(include!(concat!(env!("OUT_DIR"), "/icons.rs")));
    surfaces::run();
}
