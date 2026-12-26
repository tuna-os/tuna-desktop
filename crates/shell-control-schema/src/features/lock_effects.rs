//! Blur my Shell's lockscreen pipeline's colour, noise and luminosity
//! effects (#1946), beside `SetLockBlur`, which carries its blur.
//!
//! The shell sends it on each connection and again when it changes: neutral
//! whenever `SetLockBlur` is off. The compositor draws it only while
//! `SetLockBlur` is on. A peer without this feature draws none.

use serde::{Deserialize, Serialize};

/// The effects, as [`BlurEffects`](crate::BlurEffects) counts them, without
/// refraction. Shipped, so another effect is another feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockEffects {
    /// The colour, RGBA thousandths, each at most 1000; alpha 0 draws none.
    pub color_rgba_milli: [u32; 4],
    /// Index into Blur my Shell's blend modes; unsupported ones are Normal.
    pub blend_mode: u32,
    /// Grain in thousandths, at most 1000; 0 draws none.
    pub noise_milli: u32,
    /// Saturation in thousandths, at most 4000; 1000 changes nothing.
    pub saturation_milli: u32,
}

impl LockEffects {
    /// Draws nothing.
    pub const NEUTRAL: Self = Self {
        color_rgba_milli: [0; 4],
        blend_mode: 0,
        noise_milli: 0,
        saturation_milli: 1000,
    };

    /// Whether these change no pixel.
    pub fn is_neutral(&self) -> bool {
        self.color_rgba_milli[3] == 0 && self.noise_milli == 0 && self.saturation_milli == 1000
    }
}

impl Default for LockEffects {
    fn default() -> Self {
        Self::NEUTRAL
    }
}

impl crate::Feature for LockEffects {
    const NAME: &'static str = "lock_effects";

    fn is_valid(&self) -> bool {
        self.color_rgba_milli.iter().all(|c| *c <= 1000)
            && self.noise_milli <= 1000
            && self.saturation_milli <= 4000
    }
}

#[cfg(test)]
mod tests {
    use super::LockEffects;
    use crate::features::{decode, encode, FeatureBody};

    #[test]
    fn lock_effects_roundtrip_and_are_bounded() {
        let value = LockEffects {
            color_rgba_milli: [1000, 0, 500, 800],
            blend_mode: 2,
            noise_milli: 100,
            saturation_milli: 1100,
        };
        let body = encode(&value).unwrap();
        assert_eq!(decode::<LockEffects>(&body).unwrap(), value);
        let neutral = LockEffects::default();
        // Seven one-byte numbers and a two-byte 1000.
        assert_eq!(
            encode(&neutral).unwrap(),
            FeatureBody::new(vec![0, 0, 0, 0, 0, 0, 0xe8, 7])
        );
        assert!(neutral.is_neutral() && !value.is_neutral());
        for wild in [
            LockEffects {
                color_rgba_milli: [0, 0, 0, 1001],
                ..neutral
            },
            LockEffects {
                noise_milli: 1001,
                ..neutral
            },
            LockEffects {
                saturation_milli: 4001,
                ..neutral
            },
        ] {
            assert!(encode(&wild).is_err(), "{wild:?}");
        }
    }
}
