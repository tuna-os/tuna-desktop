//! Blur my Shell's `applications` `blur-on-overview`: whether the windows
//! blurred behind as a whole (`SetBlurWindows`) keep that blur in their
//! overview previews.
//!
//! The shell sends it on each connection and again when it changes. Until
//! then, and for a peer without this feature, previews have no such blur, as
//! by the extension's default.

use serde::{Deserialize, Serialize};

/// Shipped, so another setting is another feature.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverviewWindowBlur {
    /// The key is on and windows are blurred behind.
    pub on: bool,
}

impl crate::Feature for OverviewWindowBlur {
    const NAME: &'static str = "overview_window_blur";

    fn is_valid(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::OverviewWindowBlur;
    use crate::features::{decode, encode, FeatureBody};

    #[test]
    fn overview_window_blur_roundtrips_as_one_byte_off_by_default() {
        for (byte, on) in [(0, false), (1, true)] {
            let value = OverviewWindowBlur { on };
            let body = FeatureBody::new(vec![byte]);
            assert_eq!(encode(&value).unwrap(), body);
            assert_eq!(decode::<OverviewWindowBlur>(&body).unwrap(), value);
        }
        for bad in [vec![], vec![2], vec![1, 0]] {
            assert!(decode::<OverviewWindowBlur>(&FeatureBody::new(bad)).is_err());
        }
        assert!(!OverviewWindowBlur::default().on);
    }
}
