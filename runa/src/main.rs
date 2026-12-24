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
    pub mod audio_state;
    pub mod bus_names;
    pub mod consent;
    pub mod keybindings;
    pub mod keyring_exchange;
    pub mod keyring_prompter;
    pub mod location;
    pub mod logic;
    pub mod network_agent;
    pub mod network_secrets;
    pub mod polkit;
    pub mod shortcut_consent;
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
    audio_state, bus_names, consent, keybindings, keyring_exchange, keyring_prompter, location,
    logic, network_agent, network_secrets, polkit, privacy, shortcut_consent,
};
mod auth;
mod background;
mod clock;
mod commands;
mod core;
mod dialogs;
mod guard;
mod lock;
mod overview;
mod panel;
mod popups;
mod power;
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
mod secret;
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
mod shortcuts;
mod surfaces;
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
