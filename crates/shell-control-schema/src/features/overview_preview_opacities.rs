//! The icon opacity of overview window previews that are not fully opaque:
//! GNOME fades a preview's app icon with the preview while it is held by a
//! drag, while a drag that changed nothing reverts (750 ms) and while a
//! preview dropped on nothing glides home (250 ms).
//!
//! The compositor holds it as state beside the preview geometry and sends it
//! when it changes. A preview not listed, and every preview for a peer
//! without this feature, is opaque.

use serde::{Deserialize, Serialize};

/// Entries one payload lists at most.
pub const MAX_PREVIEW_OPACITIES: usize = 256;

/// Shipped, so another property of a preview is another feature.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverviewPreviewOpacities {
    /// `(window id, opacity)`, 255 being opaque.
    pub previews: Vec<(u64, u8)>,
}

impl crate::Feature for OverviewPreviewOpacities {
    const NAME: &'static str = "overview_preview_opacities";

    fn is_valid(&self) -> bool {
        self.previews.len() <= MAX_PREVIEW_OPACITIES
    }
}

#[cfg(test)]
mod tests {
    use super::{OverviewPreviewOpacities, MAX_PREVIEW_OPACITIES};
    use crate::features::{decode, encode, FeatureBody};

    #[test]
    fn preview_opacities_round_trip_and_their_count_is_bounded() {
        for previews in [vec![], vec![(7, 0)], vec![(u64::MAX, 254), (1, 77)]] {
            let value = OverviewPreviewOpacities { previews };
            let body = encode(&value).unwrap();
            assert_eq!(decode::<OverviewPreviewOpacities>(&body), Ok(value));
        }
        let most = OverviewPreviewOpacities {
            previews: vec![(1, 1); MAX_PREVIEW_OPACITIES],
        };
        assert!(encode(&most).is_ok());
        let over = OverviewPreviewOpacities {
            previews: vec![(1, 1); MAX_PREVIEW_OPACITIES + 1],
        };
        assert!(encode(&over).is_err());
        for bad in [vec![], vec![1], vec![0, 0]] {
            assert!(decode::<OverviewPreviewOpacities>(&FeatureBody::new(bad)).is_err());
        }
    }
}
