//! Runa Tuna: Tuna Desktop's shell drawn with Rune. See runa/README.md.
//!
//! `tuna-compositor` starts and supervises it like any shell. The session
//! thread ([`core`]) owns all state; the surfaces only draw a [`Session`] and
//! send [`Cmd`]s, so everything here can be tested without a compositor.

/// The GTK shell's own rules, which have no GTK in them: what networks, sound and power modes
/// look like and what a click on them does. One file for both, so they can't drift apart. Runa
/// doesn't use all of each, and their style is for the GTK shell's own checks.
#[rustfmt::skip]
#[path = "../../crates/shell-common/src"]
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
    pub mod dock_outputs;
    pub mod end_session;
    pub mod events;
    pub mod extension_restore;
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
    pub mod launcher_entries;
    pub mod layout_mode;
    pub mod layout_tour;
    pub mod live_settings;
    pub mod location;
    pub mod lock_curtain_rules;
    pub mod logic;
    pub mod magnifier_sync;
    #[cfg_attr(test, allow(unused_imports))]
    pub mod malcontent;
    pub mod malcontent_usage;
    pub mod monitor_switch_rules;
    pub mod mount_handler;
    pub mod mount_rules;
    pub mod mpris;
    pub mod pad_diagram;
    pub mod pad_osd_dbus;
    pub mod printers;
    pub mod privacy;
    pub mod privacy_enforcer;
    pub mod providers;
    pub mod quick_layout;
    pub mod remote_access_rules;
    pub mod removable_media;
    pub mod rfkill;
    pub mod run_completion;
    pub mod screencast_recorder;
    #[path = "screencast_sources/devices.rs"]
    pub mod screencast_sources;
    pub mod screensaver;
    pub mod screenshot_request;
    pub mod screenshot_rules;
    pub mod screenshot_screens;
    pub mod screenshot_selection;
    #[path = "share_prompter/service.rs"]
    pub mod share_service;
    /// `org.gnome.Shell`. What it asks of this shell is in `programs.rs`.
    pub mod shell_callers;
    pub mod shell_dbus;
    pub mod shortcut_consent;
    pub mod shortcuts_overlay;
    pub mod sound_feedback;
    pub mod store;
    pub mod strip_choices;
    pub mod strip_focus_mode;
    pub mod strip_minimap_layout;
    pub mod strip_position;
    pub mod strip_view;
    pub mod switcheroo;
    pub mod system_actions;
    pub mod thunderbolt;
    pub mod tray_identity;
    pub mod tray_switch;
    pub mod uninstall;
    pub mod updates;
    pub mod user_switch;
    pub mod weather;
    #[path = "webcam_bubble/camera.rs"]
    pub mod webcam_camera;
    pub mod welcome_offers;
    pub mod welcome_rules;
    pub mod wellbeing;
    pub mod window_attention;
    pub mod workspace_names;
    pub mod ws_grid;
    pub mod wwan;
    /// For the shared files' own tests.
    #[cfg(test)]
    pub mod test_settings;
}
#[cfg(test)]
use shared::test_settings;
use shared::{
    app_favorites, app_integration, audio_devices, audio_selection_service, audio_state, battery,
    battery_gauge_rules, blur_my_shell, blur_state, brightness, brightness_service, bus_names,
    caffeine, captive_portal, client_grants, clipboard_rules, cloud_state, compass_windows,
    consent, default_agent, dock_outputs, end_session, events, extension_restore, extensions,
    folders, gradia, hotplug_sniffer, i18n, ibus_lookup, idle_lock, input_aid_rules,
    introspect_forward, kbd_backlight, keybindings, launcher_entries, layout_mode, layout_tour,
    live_settings, location, lock_curtain_rules, logic, magnifier_sync, malcontent,
    malcontent_usage, monitor_switch_rules, mount_handler, mount_rules, mpris, pad_diagram,
    pad_osd_dbus, printers, privacy, privacy_enforcer, providers, quick_layout,
    remote_access_rules, removable_media, rfkill, run_completion, screencast_recorder,
    screencast_sources, screensaver, screenshot_request, screenshot_rules, screenshot_screens,
    screenshot_selection, share_service, shell_callers, shell_dbus, shortcut_consent,
    shortcuts_overlay, sound_feedback, store, strip_choices, strip_focus_mode,
    strip_minimap_layout, strip_position, strip_view, switcheroo, system_actions, thunderbolt,
    tray_identity, tray_switch, uninstall, updates, user_switch, weather, webcam_camera,
    welcome_offers, welcome_rules, wellbeing, window_attention, workspace_names, ws_grid, wwan,
};
mod a11y;
#[cfg(test)]
mod a11y_tests;
mod access;
mod app_filter;
mod app_icons;
mod app_menu;
mod attention;
mod audio_filter;
mod auth;
mod background;
mod banner;
mod blur;
mod capture;
mod click_type;
mod clipboard;
mod clipboard_menu;
mod clock;
mod cloud_drives;
mod color_picker;
mod commands;
mod compass;
mod core;
mod dash;
mod dash_name;
mod dash_places;
mod dates;
mod device_dialog;
mod dialogs;
mod direction;
mod displays;
mod dock;
mod dock_previews;
mod dots;
mod drag;
mod engine_menu;
mod ext;
mod ext_view;
mod extras;
mod font;
mod gauge;
mod grid;
mod ws_rows;
/// The one function `brightness_service` needs from the GTK shell's `fd_watch.rs`.
mod fd_watch {
    pub use glib_unix::unix_fd_add_local as add_local;
}
mod guard;
mod ibus;
#[allow(dead_code, clippy::collapsible_if)]
mod ibus_daemon;
mod icon_theme;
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
mod last_appearance;
mod launcher;
mod layout_guide;
mod light;
mod live_apps;
mod lock;
mod lock_bar;
mod lock_keys;
mod lock_notices;
mod lock_options;
mod lock_swipe;
#[cfg(test)]
mod lock_tests;
mod matrix_setup;
/// What `screenshot_request` opens for an app that asked for a picture.
mod screenshot_ui {
    use crate::screenshot_request::Done;

    pub struct ScreenshotUi(pub Box<dyn Fn(Done)>);

    impl ScreenshotUi {
        pub fn open_for_request(&self, done: Done) {
            (self.0)(done);
        }
    }
}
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
mod messages;
mod mic_tuning;
mod mobile;
mod monitors;
mod motion;
mod mount_operation;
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
mod portal_lockdown;
mod power;
mod practice;
mod programs;
mod prompt;
mod prompts;
mod read_aloud;
mod recording;
mod removal;
mod resize_popup;
mod restart;
mod results;
mod screen_time;
mod screenshot;
mod search_extras;
mod secret;
mod sensors;
mod services;
mod session;
mod share_prompt;
mod sharing;
mod sheet;
mod shield;
mod shortcuts;
mod speaker_tuning;
mod speech_search;
mod spot;
mod strip;
mod strip_menu;
mod suggestions;
mod super_tap;
mod surfaces;
mod switch_user;
mod switcher;
#[cfg(test)]
mod tests;
mod tile_drag;
mod tiles;
mod tokens;
mod tray;
mod tray_view;
mod turning;
mod webcam_bubble;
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

/// Only one test at a time may use GLib's main context. It is this thread's until the guard is
/// dropped; a test without a guard may still have it for a moment.
#[cfg(test)]
fn test_dispatch_guard() -> impl Drop {
    use std::sync::{Mutex, MutexGuard};

    /// Gives the context back before the next test may start.
    struct Guard(
        Option<glib::MainContextAcquireGuard<'static>>,
        #[expect(dead_code)] MutexGuard<'static, ()>,
    );
    impl Drop for Guard {
        fn drop(&mut self) {
            self.0 = None;
        }
    }

    static ONE: Mutex<()> = Mutex::new(());
    let one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let context: &'static glib::MainContext = Box::leak(Box::new(glib::MainContext::default()));
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match context.acquire() {
            Ok(owner) => return Guard(Some(owner), one),
            Err(e) => assert!(std::time::Instant::now() < end, "{e}"),
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// Keeps glibc's mmap threshold at 1 MiB, as the compositor does (`malloc.rs` there). Left alone,
/// glibc raises it to the size of each mapped block that is freed, and later pictures and pixel
/// buffers come from the threads' arenas, whose pages stay resident after they are freed: about
/// 20 MiB of the shell's private memory after start. Runs before any other thread does.
fn pin_mmap_threshold() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: mallopt takes two integers and only changes the allocator's parameters.
    unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, 1024 * 1024);
    }
}

fn main() {
    pin_mmap_threshold();
    guard::command_line();
    tuna_shell_agents::set_program(NAME);
    words::start();
    guard::start();
    last_appearance::start();
    motion::start();
    adw::icon::add(include!(concat!(env!("OUT_DIR"), "/icons.rs")));
    surfaces::run();
}
