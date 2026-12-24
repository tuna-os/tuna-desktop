//! The parameters of Blur my Shell's refraction effect that change where
//! the lens looks up the backdrop (#1946): `falloff`, `rgb_fringing` and
//! `backdrop_zoom`, for each shell part, beside
//! `SetRefractedBlurPartStyle`, which carries the rest of the lens.
//!
//! The shell sends it on each connection and again when it changes. Until
//! then, and for a peer without this feature, the compositor draws the
//! 0.91 lens: [`GlassSampling::NEUTRAL`].

use serde::{Deserialize, Serialize};

use crate::BlurPart;

/// One part's sampling. Shipped, so another parameter is another feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlassSampling {
    /// The power by which the lens's bend fades across it, thousandths,
    /// 250 to 20000.
    pub falloff_milli: u32,
    /// How far apart the lens bends red and blue, thousandths, at most
    /// 1000; 0 keeps them together.
    pub rgb_fringing_milli: u32,
    /// The magnification of the backdrop about the glass's centre,
    /// thousandths, 100 to 4000; 1000 changes nothing.
    pub backdrop_zoom_milli: u32,
}

impl GlassSampling {
    /// The lens as 0.91 peers draw it: a square falloff, no fringing and
    /// no zoom.
    pub const NEUTRAL: Self = Self {
        falloff_milli: 2000,
        rgb_fringing_milli: 0,
        backdrop_zoom_milli: 1000,
    };

    fn is_valid(&self) -> bool {
        (250..=20_000).contains(&self.falloff_milli)
            && self.rgb_fringing_milli <= 1000
            && (100..=4000).contains(&self.backdrop_zoom_milli)
    }
}

impl Default for GlassSampling {
    fn default() -> Self {
        Self::NEUTRAL
    }
}

/// Every part's sampling, one field for each [`BlurPart`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefractionSampling {
    pub panel: GlassSampling,
    pub dash_to_dock: GlassSampling,
    pub popup: GlassSampling,
    pub appfolder: GlassSampling,
    pub applications: GlassSampling,
}

impl RefractionSampling {
    /// The sampling of `part`.
    pub fn of(&self, part: BlurPart) -> GlassSampling {
        match part {
            BlurPart::Panel => self.panel,
            BlurPart::DashToDock => self.dash_to_dock,
            BlurPart::Popup => self.popup,
            BlurPart::AppFolder => self.appfolder,
            BlurPart::Applications => self.applications,
        }
    }
}

impl crate::Feature for RefractionSampling {
    const NAME: &'static str = "refraction_sampling";

    fn is_valid(&self) -> bool {
        [
            self.panel,
            self.dash_to_dock,
            self.popup,
            self.appfolder,
            self.applications,
        ]
        .iter()
        .all(GlassSampling::is_valid)
    }
}

#[cfg(test)]
mod tests {
    use super::{GlassSampling, RefractionSampling};
    use crate::features::{decode, encode};
    use crate::BlurPart;

    #[test]
    fn refraction_sampling_roundtrips_and_is_bounded() {
        let sampled = |falloff_milli, rgb_fringing_milli, backdrop_zoom_milli| GlassSampling {
            falloff_milli,
            rgb_fringing_milli,
            backdrop_zoom_milli,
        };
        let value = RefractionSampling {
            panel: sampled(250, 0, 100),
            dash_to_dock: sampled(20_000, 1000, 4000),
            popup: sampled(1250, 130, 1000),
            ..RefractionSampling::default()
        };
        let body = encode(&value).unwrap();
        assert_eq!(decode::<RefractionSampling>(&body).unwrap(), value);
        for (part, want) in [
            (BlurPart::Panel, value.panel),
            (BlurPart::DashToDock, value.dash_to_dock),
            (BlurPart::Popup, value.popup),
            (BlurPart::AppFolder, GlassSampling::NEUTRAL),
            (BlurPart::Applications, GlassSampling::NEUTRAL),
        ] {
            assert_eq!(value.of(part), want, "{part:?}");
        }
        for wild in [
            sampled(249, 0, 1000),
            sampled(20_001, 0, 1000),
            sampled(2000, 1001, 1000),
            sampled(2000, 0, 99),
            sampled(2000, 0, 4001),
        ] {
            let wild = RefractionSampling {
                applications: wild,
                ..value
            };
            assert!(encode(&wild).is_err(), "{wild:?}");
        }
    }
}
