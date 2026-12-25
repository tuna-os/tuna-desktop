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
    pub mod battery_gauge_rules;
    pub mod blur_my_shell;
    pub mod blur_state;
    #[allow(unused_imports)]
    pub mod brightness;
    pub mod brightness_service;
    pub mod bus_names;
    pub mod caffeine;
    pub mod captive_portal;
    pub mod client_grants;
    pub mod clipboard_rules;
    pub mod cloud_state;
    pub mod compass_windows;
    pub mod consent;
    pub mod default_agent;
    pub mod end_session;
    pub mod events;
    /// The host of extensions, whose checks are in here and in `crates/extension`.
    pub mod extensions {
        pub mod crash_guard;
        pub mod dev;
        pub mod host;
        pub mod registry;
        pub mod remote;
        pub mod watch;
    }
    pub mod folders;
    pub mod gradia;
    pub mod hotplug_sniffer;
    pub mod i18n;
    pub mod ibus_lookup;
    pub mod idle_lock;
    pub mod input_aid_rules;
    pub mod introspect_forward;
    pub mod kbd_backlight;
    pub mod keybindings;
    pub mod keyring_exchange;
    pub mod launcher_entries;
    pub mod layout_mode;
    pub mod layout_tour;
    pub mod location;
    pub mod logic;
    pub mod magnifier_sync;
    pub mod monitor_switch_rules;
    pub mod mpris;
    pub mod network_secrets;
    pub mod pad_diagram;
    pub mod pad_osd_dbus;
    pub mod printers;
    pub mod providers;
    pub mod quick_layout;
    pub mod remote_access_rules;
    pub mod removable_media;
    pub mod rfkill;
    pub mod run_completion;
    pub mod screencast_recorder;
    pub mod screensaver;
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
    pub mod strip_minimap_layout;
    pub mod strip_position;
    pub mod strip_view;
    pub mod switcheroo;
    pub mod thunderbolt;
    pub mod tray_identity;
    pub mod tray_switch;
    pub mod uninstall;
    pub mod updates;
    pub mod user_switch;
    pub mod weather;
    pub mod welcome_rules;
    pub mod wellbeing;
    pub mod window_attention;
    pub mod workspace_names;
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
    battery_gauge_rules, blur_my_shell, blur_state, brightness, brightness_service, bus_names,
    caffeine, captive_portal, client_grants, clipboard_rules, cloud_state, compass_windows,
    consent, default_agent, end_session, events, extensions, folders, gradia, hotplug_sniffer,
    i18n, ibus_lookup, idle_lock, input_aid_rules, introspect_forward, kbd_backlight, keybindings,
    keyring_exchange, launcher_entries, layout_mode, layout_tour, location, logic, magnifier_sync,
    monitor_switch_rules, mpris, network_secrets, pad_diagram, pad_osd_dbus, printers, privacy,
    providers, quick_layout, remote_access_rules, removable_media, rfkill, run_completion,
    screencast_recorder, screensaver, screenshot_rules, screenshot_screens, screenshot_selection,
    shell_callers, shell_dbus, shortcut_consent, shortcuts_overlay, sound_feedback, store,
    strip_focus_mode, strip_minimap_layout, strip_position, strip_view, switcheroo, thunderbolt,
    tray_identity, tray_switch, uninstall, updates, user_switch, weather, welcome_rules, wellbeing,
    window_attention, workspace_names, wwan,
};
mod a11y;
#[cfg(test)]
mod a11y_tests;
mod app_menu;
mod attention;
mod auth;
mod background;
mod banner;
mod blur;
mod capture;
mod click_type;
mod clipboard;
mod clipboard_menu;
mod clock;
mod commands;
mod compass;
mod core;
mod dash;
mod dash_name;
mod dates;
mod device_dialog;
mod dialogs;
mod direction;
mod displays;
mod dock;
mod dots;
mod drag;
mod engine_menu;
mod ext;
mod ext_view;
mod extras;
mod font;
mod gauge;
mod grid;
/// The agents that ask for passwords. They began as the GTK shell's, which has gone on with its own.
#[path = "agents/keyring_prompter.rs"]
#[allow(dead_code, clippy::collapsible_if)]
mod keyring_prompter;
#[path = "agents/network_agent.rs"]
#[allow(dead_code, clippy::collapsible_if)]
mod network_agent;
#[path = "agents/polkit.rs"]
#[allow(dead_code, clippy::collapsible_if)]
mod polkit;
/// The one function `brightness_service` needs from the GTK shell's `fd_watch.rs`.
mod fd_watch {
    pub use glib_unix::unix_fd_add_local as add_local;
}
mod guard;
mod ibus;
#[allow(dead_code, clippy::collapsible_if)]
mod ibus_daemon;
/// What counts as a picture for `hotplug_sniffer`: gdk-pixbuf says it in the GTK shell.
mod image_types {
    pub fn image_types() -> std::collections::HashSet<String> {
        let all = gio::content_types_get_registered().into_iter();
        all.map(String::from)
            .filter(|kind| kind.starts_with("image/"))
            .collect()
    }
}
mod ibus_properties;
mod indicators;
mod input;
mod input_menu;
mod input_settings;
#[allow(dead_code, clippy::collapsible_if)]
mod input_source_policy;
#[cfg(test)]
mod input_tests;
mod input_views;
mod keyboard;
mod keyboard_aids;
mod keyboard_shortcuts;
mod keynav;
mod keysyms;
mod labels;
mod launcher;
mod layout_guide;
mod light;
mod live_apps;
mod lock;
/// What `screencast_recorder`, and the tests of `user_switch`, ask of the GTK
/// shell's `lockdown.rs`.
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

    #[cfg(test)]
    #[derive(Default)]
    #[allow(dead_code)]
    pub struct LockdownPolicy {
        pub disable_user_switching: bool,
        pub disable_log_out: bool,
    }

    #[cfg(test)]
    pub struct EntryVisibility {
        pub user_switch: bool,
    }

    #[cfg(test)]
    impl LockdownPolicy {
        pub fn entry_visibility(&self) -> EntryVisibility {
            EntryVisibility {
                user_switch: !self.disable_user_switching,
            }
        }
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
/// What a parent allows, for `wellbeing`: nothing is known of it. The limit of a parent locks the
/// session until they allow more, which the lock screen has to say.
#[cfg(not(test))]
mod malcontent {
    use std::rc::Rc;

    use crate::wellbeing::{ClockSample, MalcontentTimerSnapshot};

    pub struct MalcontentFeed;

    impl MalcontentFeed {
        pub fn start(_: impl Fn(MalcontentTimerSnapshot) + 'static) -> Rc<Self> {
            Rc::new(Self)
        }

        pub fn session_limits_enabled(&self) -> bool {
            false
        }

        pub fn next_wakeup_secs(&self) -> Option<i64> {
            None
        }

        pub fn usage_polled(&self, _: ClockSample, _: bool) {}
        pub fn clock_switched(&self, _: ClockSample) {}
        pub fn clock_reached(&self, _: i64) {}
        pub fn limit_released(&self) {}
        pub fn request_extension(&self) {}
        pub fn shutdown(&self, _: ClockSample) {}
    }
}
mod messages;
mod mobile;
mod monitors;
mod motion;
/// What `removable_media` mounts a drive with. The GTK shell's asks for the password of an encrypted
/// one; this answers no question, so that such a drive stays locked.
mod mount_operation {
    use std::rc::Rc;

    pub struct PasswordDialog;

    pub struct ShellMountOperation(gio::MountOperation);

    impl ShellMountOperation {
        pub fn new() -> Rc<Self> {
            Rc::new(Self(gio::MountOperation::new()))
        }

        pub fn mount_op(&self) -> &gio::MountOperation {
            &self.0
        }

        pub fn borrow_dialog(&self) -> Option<Rc<PasswordDialog>> {
            None
        }

        pub fn close(&self) {}
    }
}
mod notices;
mod notify;
mod overview;
mod pad_osd;
mod panel;
mod parts;
mod permits;
mod picking;
mod pictures;
mod pie;
mod popups;
mod power;
mod programs;
mod prompt;
mod prompts;
mod recording;
mod removal;
mod restart;
mod results;
mod screen_time;
mod screenshot;
mod secret;
mod sensors;
mod services;
mod session;
mod sharing;
mod sheet;
mod shortcuts;
mod strip;
mod surfaces;
mod switch_user;
mod switcher;
#[cfg(test)]
mod tests;
mod tiles;
mod tokens;
mod tray;
mod tray_view;
mod turning;
mod welcome;
/// The one function `screencast_recorder` needs from the GTK shell's `wall_clock.rs`.
mod wall_clock {
    pub fn now() -> jiff::ZonedDateTime {
        jiff::ZonedDateTime::now()
    }
}
mod words;
mod zoom;
/// The one function `workspace_names` needs from the GTK shell's `background_settings.rs`.
mod background_settings {
    pub use crate::background::local_picture_uri;
}

/// The one function `sound_feedback` needs from the GTK shell's `media_keys.rs`.
mod media_keys {
    pub fn sound_settings() -> Option<gio::Settings> {
        crate::settings("org.gnome.desktop.sound")
    }
}

// Several of the GTK shell's files look for it here.
use tuna_shell_control::gsettings::settings;

/// What the shell calls itself in the journal, and what draws it.
const NAME: &str = "runa-tuna";
const TOOLKIT: &str = "Rune";

/// Only one test at a time may use GLib's main context.
#[cfg(test)]
fn test_dispatch_guard() -> impl Drop {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    ONE.lock().unwrap_or_else(|e| e.into_inner())
}

fn main() {
    words::start();
    guard::start();
    motion::start();
    adw::icon::add(include!(concat!(env!("OUT_DIR"), "/icons.rs")));
    surfaces::run();
}
