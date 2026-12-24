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
mod auth;
mod background;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/bus_names.rs"]
#[allow(dead_code)]
mod bus_names;
mod clock;
mod commands;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/consent.rs"]
#[allow(dead_code)]
mod consent;
mod core;
mod dialogs;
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
#[path = "../../crates/shell-gtk/src/keybindings.rs"]
#[allow(dead_code)]
mod keybindings;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/keyring_exchange.rs"]
#[allow(dead_code)]
mod keyring_exchange;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/keyring_prompter.rs"]
#[allow(dead_code)]
mod keyring_prompter;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/location.rs"]
#[allow(dead_code)]
mod location;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/logic.rs"]
#[allow(dead_code)]
mod logic;
mod lock;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/network_agent.rs"]
#[allow(dead_code, clippy::collapsible_if)] // An older edition.
mod network_agent;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/network_secrets.rs"]
#[allow(dead_code, clippy::collapsible_if)] // An older edition.
mod network_secrets;
mod overview;
mod panel;
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/polkit.rs"]
#[allow(dead_code, clippy::collapsible_if)]
mod polkit;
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
/// The one function `keybindings` needs from the GTK shell's `providers.rs`.
mod providers {
    use tuna_shell_host::apps::{AppEntry, AppProvider};

    pub fn provider_app<'a>(apps: &'a AppProvider, id: &str) -> Option<&'a AppEntry> {
        apps.entry(id.trim_end_matches(".desktop"))
            .or_else(|| apps.entry(id))
    }
}
mod prompt;
mod prompts;
mod services;
mod session;
/// The one function `keybindings` needs from the GTK shell's `shell_dbus.rs`, which uses GDK.
mod shell_dbus {
    use tuna_shell_control::{MOD_ALT, MOD_CTRL, MOD_LOGO, MOD_SHIFT};
    use xkbcommon::xkb::{KEYSYM_NO_FLAGS, keysym_from_name};

    /// `<Super>a` as a keysym and modifiers.
    pub fn parse_accelerator(accelerator: &str) -> Option<(u32, u32)> {
        let mut rest = accelerator.trim();
        let mut mods = 0;
        while let Some(after) = rest.strip_prefix('<') {
            let (name, tail) = after.split_once('>')?;
            mods |= match name.to_ascii_lowercase().as_str() {
                "shift" => MOD_SHIFT,
                "control" | "ctrl" | "primary" => MOD_CTRL,
                "alt" | "mod1" | "meta" => MOD_ALT,
                "super" | "mod4" | "hyper" => MOD_LOGO,
                _ => return None,
            };
            rest = tail;
        }
        // Letters are grabbed in lower case.
        let key = match rest.len() {
            1 => keysym_from_name(&rest.to_ascii_lowercase(), KEYSYM_NO_FLAGS),
            _ => keysym_from_name(rest, KEYSYM_NO_FLAGS),
        };
        (key.raw() != 0).then_some((key.raw(), mods))
    }
}
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/shortcut_consent.rs"]
#[allow(dead_code)]
mod shortcut_consent;
mod shortcuts;
mod surfaces;
/// For the shared files' own tests.
#[cfg(test)]
#[rustfmt::skip]
#[path = "../../crates/shell-gtk/src/test_settings.rs"]
#[allow(dead_code)]
mod test_settings;
#[cfg(test)]
mod input_tests;
#[cfg(test)]
mod tests;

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
