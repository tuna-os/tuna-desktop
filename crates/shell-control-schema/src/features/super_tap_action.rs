//! What a lone tap of the overlay key (Super) does, which the shell sends
//! the compositor from `org.tuna.shell.keyboard super-tap-action` whenever it
//! changes and on each new connection. Without it, as with a shell that lacks
//! this feature, a tap toggles the overview, as GNOME does.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SuperTapChoice {
    /// Toggle the overview.
    #[default]
    Overview,
    /// Ask the shell to start the Switchblade launcher, see `super_tap_launcher`.
    Switchblade,
}

/// Never change a shipped payload: a new shape is a new feature.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuperTapAction {
    pub action: SuperTapChoice,
}

impl crate::Feature for SuperTapAction {
    const NAME: &'static str = "super_tap_action";

    fn is_valid(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{SuperTapAction, SuperTapChoice};
    use crate::features::{decode, encode};

    #[test]
    fn each_choice_round_trips_and_overview_is_the_default() {
        assert_eq!(SuperTapAction::default().action, SuperTapChoice::Overview);
        for action in [SuperTapChoice::Overview, SuperTapChoice::Switchblade] {
            let value = SuperTapAction { action };
            let body = encode(&value).unwrap();
            assert_eq!(decode::<SuperTapAction>(&body), Ok(value));
        }
    }
}
