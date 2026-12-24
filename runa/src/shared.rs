//! The GTK shell's own rules, which have no GTK in them: what networks, sound and power modes
//! look like and what a click on them does. One file for both, so they can't drift apart.
//!
//! Runa doesn't use all of each, and some are of an older edition: `main.rs` allows both here, once.
//! The files name each other from the crate's root, so `main.rs` has them there too.

#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/app_favorites.rs"]
pub mod app_favorites;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/audio_state.rs"]
pub mod audio_state;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/bus_names.rs"]
pub mod bus_names;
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
#[path = "../../crates/shell-gtk/src/ibus_daemon.rs"]
pub mod ibus_daemon;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/ibus_lookup.rs"]
pub mod ibus_lookup;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/input_source_policy.rs"]
pub mod input_source_policy;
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
#[path = "../../crates/shell-gtk/src/location.rs"]
pub mod location;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/logic.rs"]
pub mod logic;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/network_agent.rs"]
pub mod network_agent;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/network_secrets.rs"]
pub mod network_secrets;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/polkit.rs"]
pub mod polkit;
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
#[path = "../../crates/shell-gtk/src/shell_dbus.rs"]
pub mod shell_dbus;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/shortcut_consent.rs"]
pub mod shortcut_consent;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/shortcuts_overlay.rs"]
pub mod shortcuts_overlay;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/switcheroo.rs"]
pub mod switcheroo;
/// For the shared files' own tests.
#[cfg(test)]
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/test_settings.rs"]
pub mod test_settings;
