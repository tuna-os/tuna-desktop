//! Which windows are in scroll mode's floating layer (#2012), for a switcher
//! that lists that layer and the strip apart.
//!
//! The compositor holds it as state and sends it when it changes. It is empty
//! outside scroll mode, and a shell without the feature lists windows by
//! recency alone.

use serde::{Deserialize, Serialize};

/// Windows one payload lists at most.
pub const MAX_FLOATING_WINDOWS: usize = 256;

/// Shipped, so another property of a window is another feature.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FloatingWindows {
    /// The floating windows and their dialogs, by id. Scratch overlays are
    /// not listed.
    pub windows: Vec<u64>,
}

impl crate::Feature for FloatingWindows {
    const NAME: &'static str = "floating_windows";

    fn is_valid(&self) -> bool {
        self.windows.len() <= MAX_FLOATING_WINDOWS
    }
}

#[cfg(test)]
mod tests {
    use super::{FloatingWindows, MAX_FLOATING_WINDOWS};
    use crate::features::{decode, encode, FeatureBody};

    #[test]
    fn floating_windows_round_trip_and_their_count_is_bounded() {
        for windows in [vec![], vec![7], vec![u64::MAX, 1]] {
            let value = FloatingWindows { windows };
            let body = encode(&value).unwrap();
            assert_eq!(decode::<FloatingWindows>(&body), Ok(value));
        }
        let over = FloatingWindows {
            windows: vec![1; MAX_FLOATING_WINDOWS + 1],
        };
        assert!(encode(&over).is_err());
        for bad in [vec![], vec![1], vec![0, 0]] {
            assert!(decode::<FloatingWindows>(&FeatureBody::new(bad)).is_err());
        }
    }
}
