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
    pub mod app_integration;
    pub mod audio_devices;
    pub mod audio_selection_service;
    pub mod audio_state;
    pub mod battery;
    #[allow(unused_imports)]
    pub mod brightness;
    pub mod brightness_service;
    pub mod bus_names;
    pub mod caffeine;
    /// Runa doesn't offer it yet.
    pub mod compass_windows;
    pub mod consent;
    pub mod events;
    pub mod folders;
    pub mod i18n;
    pub mod ibus_daemon;
    pub mod ibus_lookup;
    pub mod input_source_policy;
    pub mod introspect_forward;
    pub mod kbd_backlight;
    pub mod keybindings;
    pub mod keyring_exchange;
    pub mod keyring_prompter;
    pub mod launcher_entries;
    pub mod layout_mode;
    pub mod location;
    pub mod logic;
    pub mod monitor_switch_rules;
    pub mod mpris;
    pub mod network_agent;
    pub mod network_secrets;
    pub mod pad_diagram;
    pub mod pad_osd_dbus;
    pub mod polkit;
    pub mod printers;
    pub mod providers;
    pub mod remote_access_rules;
    pub mod rfkill;
    pub mod run_completion;
    pub mod screencast_recorder;
    pub mod screenshot_rules;
    pub mod screenshot_screens;
    pub mod screenshot_selection;
    /// `org.gnome.Shell`. What it asks of this shell is in `programs.rs`.
    pub mod shell_callers;
    pub mod shell_dbus;
    pub mod shortcut_consent;
    pub mod shortcuts_overlay;
    pub mod sound_feedback;
    pub mod store;
    pub mod strip_focus_mode;
    pub mod strip_position;
    pub mod switcheroo;
    pub mod thunderbolt;
    pub mod tray_switch;
    pub mod updates;
    pub mod weather;
    pub mod wwan;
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
    app_favorites, app_integration, audio_devices, audio_selection_service, audio_state, battery,
    brightness, brightness_service, bus_names, caffeine, compass_windows, consent, events, folders,
    i18n, ibus_daemon, ibus_lookup, input_source_policy, introspect_forward, kbd_backlight,
    keybindings, keyring_exchange, keyring_prompter, launcher_entries, layout_mode, location,
    logic, monitor_switch_rules, mpris, network_agent, network_secrets, pad_diagram, pad_osd_dbus,
    polkit, printers, privacy, providers, remote_access_rules, rfkill, run_completion,
    screencast_recorder, screenshot_rules, screenshot_screens, screenshot_selection, shell_callers,
    shell_dbus, shortcut_consent, shortcuts_overlay, sound_feedback, store, strip_focus_mode,
    strip_position, switcheroo, thunderbolt, tray_switch, updates, weather, wwan,
};
mod a11y;
mod app_menu;
mod auth;
mod background;
mod banner;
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
mod capture;
mod clock;
mod commands;
mod core;
mod dash;
mod dates;
mod device_dialog;
mod dialogs;
mod displays;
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
#[cfg(test)]
mod input_tests;
mod input_views;
mod keyboard;
mod keyboard_shortcuts;
mod keynav;
mod keysyms;
mod labels;
mod launcher;
mod light;
mod live_apps;
mod lock;
/// What `screencast_recorder` asks of the GTK shell's `lockdown.rs`.
mod lockdown {
    pub struct Policy(Entries);

    #[derive(Clone, Copy)]
    pub struct Entries {
        pub save_to_disk: bool,
    }

    impl Policy {
        pub fn entry_visibility(&self) -> Entries {
            self.0
        }
    }

    pub fn read() -> Policy {
        Policy(Entries {
            save_to_disk: crate::capture::saves_to_disk(),
        })
    }
}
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
mod messages;
mod mobile;
mod monitors;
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
mod pad_osd;
mod panel;
mod pictures;
mod popups;
mod power;
mod programs;
mod prompt;
mod prompts;
mod recording;
mod results;
mod screenshot;
mod secret;
mod services;
mod session;
mod sharing;
mod sheet;
mod shortcuts;
mod surfaces;
#[cfg(test)]
mod tests;
mod tray;
mod tray_view;
/// The one function `screencast_recorder` needs from the GTK shell's `wall_clock.rs`.
mod wall_clock {
    pub fn now() -> jiff::ZonedDateTime {
        jiff::ZonedDateTime::now()
    }
}
mod words;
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
