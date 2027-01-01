//! Where an overview window preview that is off its slot is drawn, held by a
//! drag or gliding back after a drop on nothing (250 ms), so its app icon,
//! which GNOME draws as a child of the preview, travels and scales with it.
//!
//! The compositor holds it as state beside the preview geometry, which stays
//! that of the slot and leaves a held preview out, and sends it on each frame
//! that changes it. Without it, as with a peer that lacks this feature, the
//! icon is at its resting place and a held preview has none.

use serde::{Deserialize, Serialize};

/// One preview's place, in the same output coordinates as `PreviewInfo` but
/// not rounded to pixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PreviewGlide {
    pub window: u64,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// The preview's size over its size in the slot; its icon's too.
    pub scale: f64,
}

/// Shipped, so another property of a preview is another feature.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct OverviewPreviewGlide {
    /// `None` while every preview is in its slot.
    pub glide: Option<PreviewGlide>,
}

impl crate::Feature for OverviewPreviewGlide {
    const NAME: &'static str = "overview_preview_glide";

    fn is_valid(&self) -> bool {
        let place = |v: f64| v.abs() <= f64::from(i32::MAX);
        self.glide.is_none_or(|g| {
            [g.x, g.y, g.width, g.height].into_iter().all(place)
                && g.width > 0.0
                && g.height > 0.0
                && g.scale > 0.0
                && g.scale <= 100.0
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{OverviewPreviewGlide, PreviewGlide};
    use crate::features::{decode, encode};

    #[test]
    fn a_preview_glide_round_trips_and_its_geometry_is_bounded() {
        let glide = PreviewGlide {
            window: 7,
            x: -108.1484,
            y: 610.3867,
            width: 256.0,
            height: 179.1992,
            scale: 0.5974,
        };
        for glide in [None, Some(glide)] {
            let value = OverviewPreviewGlide { glide };
            let body = encode(&value).unwrap();
            assert_eq!(decode::<OverviewPreviewGlide>(&body), Ok(value));
        }
        for bad in [
            PreviewGlide {
                x: f64::NAN,
                ..glide
            },
            PreviewGlide {
                y: f64::INFINITY,
                ..glide
            },
            PreviewGlide {
                width: 0.0,
                ..glide
            },
            PreviewGlide {
                height: -1.0,
                ..glide
            },
            PreviewGlide {
                scale: 0.0,
                ..glide
            },
            PreviewGlide {
                scale: f64::NAN,
                ..glide
            },
            PreviewGlide {
                scale: 101.0,
                ..glide
            },
        ] {
            let bad = OverviewPreviewGlide { glide: Some(bad) };
            assert!(encode(&bad).is_err(), "{bad:?}");
        }
    }
}
