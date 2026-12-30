//! Scroll mode's floating layer hidden and recalled (#2012, PaperWM's scratch
//! layer): the shell sends the key the user pressed, and the compositor hides
//! or shows the floating windows of the active workspace.

use serde::{Deserialize, Serialize};

/// Shipped, so another action is another feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FloatingLayer {
    /// `toggle-floating-layer`: hide every floating window, or show them
    /// again.
    ToggleLayer,
    /// `toggle-recent-floating-window`: hide the focused floating window,
    /// else bring back and focus the one focused last.
    ToggleRecent,
}

impl crate::Feature for FloatingLayer {
    const NAME: &'static str = "floating_layer";

    fn is_valid(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::FloatingLayer as F;
    use crate::features::{decode, encode};

    #[test]
    fn both_toggles_round_trip() {
        for toggle in [F::ToggleLayer, F::ToggleRecent] {
            assert_eq!(decode::<F>(&encode(&toggle).unwrap()), Ok(toggle));
        }
    }
}
