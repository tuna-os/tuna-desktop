//! A lone tap of the overlay key (Super) while `super_tap_action` chose the
//! Switchblade launcher: the compositor sends it once to the shell, which
//! starts the launcher. The compositor never starts programs itself.

use serde::{Deserialize, Serialize};

/// Never change a shipped payload: a new shape is a new feature.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuperTapLauncher {}

impl crate::Feature for SuperTapLauncher {
    const NAME: &'static str = "super_tap_launcher";

    fn is_valid(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::SuperTapLauncher;
    use crate::features::{decode, encode};

    #[test]
    fn the_tap_round_trips() {
        let body = encode(&SuperTapLauncher {}).unwrap();
        assert_eq!(decode::<SuperTapLauncher>(&body), Ok(SuperTapLauncher {}));
    }
}
