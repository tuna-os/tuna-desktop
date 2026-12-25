//! The parameters of Blur my Shell's refraction effect that shape the glass
//! (#1946): `refraction_style`, `rim_width`, `reach` and `texture_repeat`,
//! for each shell part, beside `SetRefractedBlurPartStyle`, which carries
//! the rest of the lens.
//!
//! The shell sends it on each connection and again when it changes. Until
//! then, and for a peer without this feature, the compositor draws the
//! lens's own shape: [`GlassShape::NEUTRAL`].

use serde::{Deserialize, Serialize};

use crate::BlurPart;

/// One part's shape. Shipped, so another parameter is another feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlassShape {
    /// How much the bend gathers at the edge, thousandths, at most 1000.
    pub refraction_style_milli: u32,
    /// How far the bend eases inward, thousandths, 1000 to 6500; 4800 is
    /// the lens's `edge_size`.
    pub rim_width_milli: u32,
    /// The least width of the bend, thousandths of a logical pixel, at
    /// most 500000; 0 keeps it at the rim.
    pub reach_milli: u32,
    /// Whether lookups outside what was sampled are mirrored, not clamped.
    pub mirrored: bool,
}

impl GlassShape {
    /// The lens as peers without this feature draw it.
    pub const NEUTRAL: Self = Self {
        refraction_style_milli: 0,
        rim_width_milli: 4800,
        reach_milli: 0,
        mirrored: false,
    };

    fn is_valid(&self) -> bool {
        self.refraction_style_milli <= 1000
            && (1000..=6500).contains(&self.rim_width_milli)
            && self.reach_milli <= 500_000
    }
}

impl Default for GlassShape {
    fn default() -> Self {
        Self::NEUTRAL
    }
}

/// Every part's shape, one field for each [`BlurPart`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefractionShape {
    pub panel: GlassShape,
    pub dash_to_dock: GlassShape,
    pub popup: GlassShape,
    pub appfolder: GlassShape,
    pub applications: GlassShape,
}

impl RefractionShape {
    /// The shape of `part`.
    pub fn of(&self, part: BlurPart) -> GlassShape {
        match part {
            BlurPart::Panel => self.panel,
            BlurPart::DashToDock => self.dash_to_dock,
            BlurPart::Popup => self.popup,
            BlurPart::AppFolder => self.appfolder,
            BlurPart::Applications => self.applications,
        }
    }
}

impl crate::Feature for RefractionShape {
    const NAME: &'static str = "refraction_shape";

    fn is_valid(&self) -> bool {
        [
            self.panel,
            self.dash_to_dock,
            self.popup,
            self.appfolder,
            self.applications,
        ]
        .iter()
        .all(GlassShape::is_valid)
    }
}

#[cfg(test)]
mod tests {
    use super::{GlassShape, RefractionShape};
    use crate::features::{decode, encode};
    use crate::BlurPart;

    #[test]
    fn refraction_shape_roundtrips_and_is_bounded() {
        let shaped = |refraction_style_milli, rim_width_milli, reach_milli| GlassShape {
            refraction_style_milli,
            rim_width_milli,
            reach_milli,
            mirrored: true,
        };
        let value = RefractionShape {
            panel: shaped(0, 1000, 0),
            popup: shaped(1000, 6500, 500_000),
            ..RefractionShape::default()
        };
        let body = encode(&value).unwrap();
        assert_eq!(decode::<RefractionShape>(&body).unwrap(), value);
        for (part, want) in [
            (BlurPart::Panel, value.panel),
            (BlurPart::DashToDock, GlassShape::NEUTRAL),
            (BlurPart::Popup, value.popup),
            (BlurPart::AppFolder, GlassShape::NEUTRAL),
            (BlurPart::Applications, GlassShape::NEUTRAL),
        ] {
            assert_eq!(value.of(part), want, "{part:?}");
        }
        for wild in [
            shaped(1001, 4800, 0),
            shaped(0, 999, 0),
            shaped(0, 6501, 0),
            shaped(0, 4800, 500_001),
        ] {
            let wild = RefractionShape {
                applications: wild,
                ..value
            };
            assert!(encode(&wild).is_err(), "{wild:?}");
        }
    }
}
