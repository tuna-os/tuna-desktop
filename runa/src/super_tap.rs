//! What a lone Super tap does (`org.tuna.shell.keyboard super-tap-action`, #4136): the compositor
//! hears the choice, and when it is the launcher, asks this shell to start it.

use gio::prelude::*;
use tuna_shell_control::features::super_tap_action::{SuperTapAction, SuperTapChoice};
use tuna_shell_control::gsettings;
use tuna_shell_host::control::ControlClient;

/// The program the Switchblade choice starts.
const LAUNCHER: &str = "switchblade";

pub struct SuperTap {
    settings: Option<gio::Settings>,
    /// What the compositor was told, with the connection it was told over.
    told: Option<(u64, SuperTapChoice)>,
}

impl SuperTap {
    /// `changed` runs when the choice has changed.
    pub fn start(changed: impl Fn() + 'static) -> Self {
        let settings = gsettings::settings(gsettings::KEYBOARD_SCHEMA);
        if let Some(s) = &settings {
            s.connect_changed(Some("super-tap-action"), move |_, _| changed());
        }
        Self {
            settings,
            told: None,
        }
    }

    /// Tells the compositor the choice, unless this connection has it. A compositor without the
    /// feature keeps the overview.
    pub fn send(&mut self, control: &mut ControlClient) {
        let to = control.connection_generation();
        let action = gsettings::super_tap_action(self.settings.as_ref());
        if self.told != Some((to, action))
            && control.send_feature(&SuperTapAction { action }).is_ok()
        {
            self.told = Some((to, action));
        }
    }
}

/// Starts the launcher the compositor asked for.
pub fn launch() {
    if let Err(e) = crate::commands::spawn(LAUNCHER) {
        eprintln!("runa-tuna: {LAUNCHER} did not start: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_settings::SettingsFixture;

    #[test]
    fn the_choice_is_the_overview_until_the_key_says_switchblade() {
        assert_eq!(gsettings::super_tap_action(None), SuperTapChoice::Overview);
        let tuna = SettingsFixture::new(include_str!(
            "../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let s = tuna.settings(gsettings::KEYBOARD_SCHEMA);
        assert_eq!(
            gsettings::super_tap_action(Some(&s)),
            SuperTapChoice::Overview
        );
        s.set_string("super-tap-action", "switchblade").unwrap();
        assert_eq!(
            gsettings::super_tap_action(Some(&s)),
            SuperTapChoice::Switchblade
        );
    }
}
