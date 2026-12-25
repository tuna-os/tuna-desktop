//! The parameters of Blur my Shell's refraction effect that light the glass
//! (#1946): `gloss`, the `fresnel_*` three, `specular_strength`,
//! `edge_shadow`, `edge_glow` and `shadow`, for each shell part, beside
//! `SetRefractedBlurPartStyle`, which carries the rest of the lens.
//!
//! The shell sends it on each connection and again when it changes. Until
//! then, and for a peer without this feature, the compositor lights
//! nothing: [`GlassLighting::NEUTRAL`].

use serde::{Deserialize, Serialize};

use crate::BlurPart;

/// One part's lighting. Shipped, so another parameter is another feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlassLighting {
    /// The directional glare on the rim, thousandths, at most 1000.
    pub gloss_milli: u32,
    /// Where the light comes from, thousandths of a degree, -180000 to
    /// 180000; 0 is the top, positive is clockwise.
    pub fresnel_angle_millideg: i32,
    /// The thickness multiplier of the glare ring, thousandths, 500 to 6000.
    pub fresnel_width_milli: u32,
    /// Whether the opposite edges are lit too.
    pub fresnel_two_sided: bool,
    /// The white glare on the same edges, thousandths, at most 1000.
    pub specular_strength_milli: u32,
    /// The dark line on the side edges, thousandths, at most 1000.
    pub edge_shadow_milli: u32,
    /// The content's colour lighting the edge, thousandths, at most 1000.
    pub edge_glow_milli: u32,
    /// The inner shadow, thousandths, at most 1000.
    pub shadow_milli: u32,
}

impl GlassLighting {
    /// Unlit glass, as peers without this feature draw it.
    pub const NEUTRAL: Self = Self {
        gloss_milli: 0,
        fresnel_angle_millideg: 0,
        fresnel_width_milli: 1500,
        fresnel_two_sided: true,
        specular_strength_milli: 0,
        edge_shadow_milli: 0,
        edge_glow_milli: 0,
        shadow_milli: 0,
    };

    fn is_valid(&self) -> bool {
        (-180_000..=180_000).contains(&self.fresnel_angle_millideg)
            && (500..=6000).contains(&self.fresnel_width_milli)
            && [
                self.gloss_milli,
                self.specular_strength_milli,
                self.edge_shadow_milli,
                self.edge_glow_milli,
                self.shadow_milli,
            ]
            .iter()
            .all(|strength| *strength <= 1000)
    }
}

impl Default for GlassLighting {
    fn default() -> Self {
        Self::NEUTRAL
    }
}

/// Every part's lighting, one field for each [`BlurPart`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefractionLighting {
    pub panel: GlassLighting,
    pub dash_to_dock: GlassLighting,
    pub popup: GlassLighting,
    pub appfolder: GlassLighting,
    pub applications: GlassLighting,
}

impl RefractionLighting {
    /// The lighting of `part`.
    pub fn of(&self, part: BlurPart) -> GlassLighting {
        match part {
            BlurPart::Panel => self.panel,
            BlurPart::DashToDock => self.dash_to_dock,
            BlurPart::Popup => self.popup,
            BlurPart::AppFolder => self.appfolder,
            BlurPart::Applications => self.applications,
        }
    }
}

impl crate::Feature for RefractionLighting {
    const NAME: &'static str = "refraction_lighting";

    fn is_valid(&self) -> bool {
        [
            self.panel,
            self.dash_to_dock,
            self.popup,
            self.appfolder,
            self.applications,
        ]
        .iter()
        .all(GlassLighting::is_valid)
    }
}

#[cfg(test)]
mod tests {
    use super::{GlassLighting, RefractionLighting};
    use crate::features::{decode, encode};
    use crate::BlurPart;

    #[test]
    fn refraction_lighting_roundtrips_and_is_bounded() {
        let lit = GlassLighting {
            gloss_milli: 1000,
            fresnel_angle_millideg: -180_000,
            fresnel_width_milli: 500,
            fresnel_two_sided: false,
            specular_strength_milli: 100,
            edge_shadow_milli: 700,
            edge_glow_milli: 500,
            shadow_milli: 300,
        };
        let value = RefractionLighting {
            panel: lit,
            popup: GlassLighting {
                fresnel_angle_millideg: 180_000,
                fresnel_width_milli: 6000,
                ..lit
            },
            ..RefractionLighting::default()
        };
        let body = encode(&value).unwrap();
        assert_eq!(decode::<RefractionLighting>(&body).unwrap(), value);
        for (part, want) in [
            (BlurPart::Panel, value.panel),
            (BlurPart::DashToDock, GlassLighting::NEUTRAL),
            (BlurPart::Popup, value.popup),
            (BlurPart::AppFolder, GlassLighting::NEUTRAL),
            (BlurPart::Applications, GlassLighting::NEUTRAL),
        ] {
            assert_eq!(value.of(part), want, "{part:?}");
        }
        for wild in [
            GlassLighting {
                gloss_milli: 1001,
                ..lit
            },
            GlassLighting {
                fresnel_angle_millideg: -180_001,
                ..lit
            },
            GlassLighting {
                fresnel_angle_millideg: 180_001,
                ..lit
            },
            GlassLighting {
                fresnel_width_milli: 499,
                ..lit
            },
            GlassLighting {
                fresnel_width_milli: 6001,
                ..lit
            },
            GlassLighting {
                specular_strength_milli: 1001,
                ..lit
            },
            GlassLighting {
                edge_shadow_milli: 1001,
                ..lit
            },
            GlassLighting {
                edge_glow_milli: 1001,
                ..lit
            },
            GlassLighting {
                shadow_milli: 1001,
                ..lit
            },
        ] {
            let wild = RefractionLighting {
                applications: wild,
                ..value
            };
            assert!(encode(&wild).is_err(), "{wild:?}");
        }
    }
}
