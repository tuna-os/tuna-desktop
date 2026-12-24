//! The GTK shell's own rules, which have no GTK in them: what networks, sound and power modes
//! look like and what a click on them does. One file for both, so they can't drift apart.
//!
//! Runa doesn't use all of each, and some are of an older edition: `main.rs` allows both here, once.
//! The files name each other from the crate's root, so `main.rs` has them there too.

#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/app_favorites.rs"]
pub mod app_favorites;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/audio_devices.rs"]
pub mod audio_devices;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/audio_selection_service.rs"]
pub mod audio_selection_service;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/audio_state.rs"]
pub mod audio_state;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/battery.rs"]
pub mod battery;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/brightness.rs"]
pub mod brightness;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/brightness_service.rs"]
pub mod brightness_service;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/bus_names.rs"]
pub mod bus_names;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/caffeine.rs"]
pub mod caffeine;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/compass_windows.rs"]
pub mod compass_windows;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/consent.rs"]
pub mod consent;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/folders.rs"]
pub mod folders;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/i18n.rs"]
pub mod i18n;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/ibus_daemon.rs"]
pub mod ibus_daemon;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/ibus_lookup.rs"]
pub mod ibus_lookup;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/input_source_policy.rs"]
pub mod input_source_policy;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/kbd_backlight.rs"]
pub mod kbd_backlight;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/keybindings.rs"]
pub mod keybindings;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/keyring_exchange.rs"]
pub mod keyring_exchange;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/keyring_prompter.rs"]
pub mod keyring_prompter;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/layout_mode.rs"]
pub mod layout_mode;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/location.rs"]
pub mod location;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/logic.rs"]
pub mod logic;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/monitor_switch_rules.rs"]
pub mod monitor_switch_rules;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/network_agent.rs"]
pub mod network_agent;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/network_secrets.rs"]
pub mod network_secrets;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/polkit.rs"]
pub mod polkit;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/printers.rs"]
pub mod printers;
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
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/providers.rs"]
pub mod providers;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/remote_access_rules.rs"]
pub mod remote_access_rules;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/rfkill.rs"]
pub mod rfkill;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/run_completion.rs"]
pub mod run_completion;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/screenshot_rules.rs"]
pub mod screenshot_rules;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/screenshot_screens.rs"]
pub mod screenshot_screens;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/screenshot_selection.rs"]
pub mod screenshot_selection;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/shell_dbus.rs"]
pub mod shell_dbus;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/shortcut_consent.rs"]
pub mod shortcut_consent;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/shortcuts_overlay.rs"]
pub mod shortcuts_overlay;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/sound_feedback.rs"]
pub mod sound_feedback;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/store.rs"]
pub mod store;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/strip_focus_mode.rs"]
pub mod strip_focus_mode;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/strip_position.rs"]
pub mod strip_position;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/switcheroo.rs"]
pub mod switcheroo;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/tray_switch.rs"]
pub mod tray_switch;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/updates.rs"]
pub mod updates;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/wwan.rs"]
pub mod wwan;
/// For the shared files' own tests.
#[cfg(test)]
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/test_settings.rs"]
pub mod test_settings;
