//! The top bar's position indicator used as a scrollbar for scroll mode's
//! strip: the shell sends what the pointer or keyboard did to it, and the
//! compositor moves the active workspace's view and settles it on a column.

use serde::{Deserialize, Serialize};

use crate::STRIP_VIEW_SCALE;

/// Positions are where the view's left edge is, in [`STRIP_VIEW_SCALE`]ths
/// of the strip. Shipped, so another action is another feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StripScroll {
    /// The thumb was pressed: hold the view where it is drawn.
    Grab,
    /// The thumb moved: the view follows with no animation.
    Drag { start: u32 },
    /// The thumb was let go: settle on the nearest column edge on the
    /// view-movement spring and focus a column shown there.
    Release,
    /// Escape during a drag: the view goes back to where `Grab` found it.
    Cancel,
    /// A click on the track: grab, move and release. At either end of the
    /// strip (Home and End) it focuses the first or last column.
    Jump { start: u32 },
}

impl crate::Feature for StripScroll {
    const NAME: &'static str = "strip_scroll";

    fn is_valid(&self) -> bool {
        match self {
            Self::Drag { start } | Self::Jump { start } => *start <= STRIP_VIEW_SCALE,
            _ => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::StripScroll as S;
    use crate::features::{decode, encode};
    use crate::{Feature, STRIP_VIEW_SCALE};

    #[test]
    fn a_scroll_round_trips_and_its_position_is_bounded() {
        for scroll in [
            S::Grab,
            S::Drag { start: 250 },
            S::Release,
            S::Cancel,
            S::Jump {
                start: STRIP_VIEW_SCALE,
            },
        ] {
            assert!(scroll.is_valid());
            assert_eq!(decode::<S>(&encode(&scroll).unwrap()), Ok(scroll));
        }
        assert!(!S::Drag {
            start: STRIP_VIEW_SCALE + 1
        }
        .is_valid());
        assert!(encode(&S::Jump { start: u32::MAX }).is_err());
    }
}
