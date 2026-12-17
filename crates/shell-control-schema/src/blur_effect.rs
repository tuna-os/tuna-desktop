//! Blur my Shell's per-part looks: each part's blur and the effects other
//! than blur its pipeline holds (`CommandKind::SetBlurStyles`, 0.81).
//!
//! The shell reads a pipeline (`a{sa{sv}}` at the extension's root) and
//! sends each part's blur radius and brightness with its `color`, `noise`
//! and `luminosity` effects, in pipeline order; the compositor draws them
//! in its blur composite shader after the blur. The math here is a CPU
//! reference of upstream's shaders (aunetx/blur-my-shell
//! `src/effects/color/color.glsl`, `color/luminosity.glsl`,
//! `texture/noise.glsl`): the compositor's GLSL follows it line by line,
//! and the shell reads from it the brightest backdrop a part can show,
//! which its tints keep white text at 4.5:1 over.
//!
//! Values travel in thousandths so every message is exact and comparable;
//! [`BlurEffect::valid`] holds upstream's bounds and `decode_frame`
//! rejects an effect outside them.

use serde::{Deserialize, Serialize};

/// The most effects one part draws: Blur my Shell's stock pipelines hold
/// at most three.
pub const MAX_BLUR_EFFECTS: usize = 8;

/// A shell surface class with its own Blur my Shell pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BlurPart {
    /// The top bar (`panel`).
    Panel,
    /// The dash and the dock (`dash-to-dock`).
    DashToDock,
    /// Menus, quick settings, the date menu, banners, OSDs, the switcher
    /// and dialogs (`popup`).
    Popup,
    /// The app folder dialog (`appfolder`).
    AppFolder,
    /// Windows blurred behind as a whole (`applications`).
    Applications,
}

impl BlurPart {
    pub const ALL: [Self; 5] = [
        Self::Panel,
        Self::DashToDock,
        Self::Popup,
        Self::AppFolder,
        Self::Applications,
    ];

    /// Position in [`Self::ALL`].
    pub fn index(self) -> usize {
        self as usize
    }

    /// Blur my Shell's component name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Panel => "panel",
            Self::DashToDock => "dash-to-dock",
            Self::Popup => "popup",
            Self::AppFolder => "appfolder",
            Self::Applications => "applications",
        }
    }
}

/// One part's look.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PartBlurStyle {
    pub part: BlurPart,
    /// Gaussian sigma, logical pixels (the radius is twice it), at most
    /// 100; 0 draws the effects over the unblurred backdrop.
    pub sigma: u32,
    /// What the blurred backdrop is multiplied by, thousandths, at most
    /// 2000.
    pub brightness_milli: u32,
    /// At most [`MAX_BLUR_EFFECTS`], drawn in order after the blur.
    pub effects: Vec<BlurEffect>,
}

impl PartBlurStyle {
    /// Within the bounds `decode_frame` holds.
    pub fn valid(&self) -> bool {
        self.sigma <= 100
            && self.brightness_milli <= 2000
            && self.effects.len() <= MAX_BLUR_EFFECTS
            && self.effects.iter().all(BlurEffect::valid)
    }
}

/// Blur my Shell's blend modes, in its dropdown order (`color.glsl`).
pub const BLEND_MODES: [&str; 18] = [
    "normal",
    "multiply",
    "screen",
    "overlay",
    "darken",
    "lighten",
    "plus-darker",
    "plus-lighter",
    "color-dodge",
    "color-burn",
    "hard-light",
    "soft-light",
    "difference",
    "exclusion",
    "hue",
    "saturation",
    "color",
    "luminosity",
];

/// An effect of a pipeline other than blur, its params in thousandths.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BlurEffect {
    /// `color`: `rgba` (each 0 to 1000) blended over the backdrop with
    /// [`BLEND_MODES`]`[blend_mode]` at the colour's alpha.
    Color {
        rgba_milli: [u16; 4],
        blend_mode: u8,
    },
    /// `noise`: each pixel moves up to `noise` (0 to 1000) of the way to
    /// the grey `lightness` (0 to 2000).
    Noise {
        noise_milli: u16,
        lightness_milli: u16,
    },
    /// `luminosity`: HSV value and saturation. Shift -1000 to 1000,
    /// centre 0 to 1000, the others 0 to 2000.
    Luminosity {
        brightness_shift_milli: i16,
        brightness_multiplicator_milli: u16,
        contrast_milli: u16,
        contrast_center_milli: u16,
        saturation_multiplicator_milli: u16,
    },
}

/// The shader's effect kinds (`effect_b.w`).
pub const EFFECT_COLOR: f32 = 1.0;
pub const EFFECT_NOISE: f32 = 2.0;
pub const EFFECT_LUMINOSITY: f32 = 3.0;

fn milli(v: u16) -> f32 {
    f32::from(v) / 1000.0
}

impl BlurEffect {
    /// Within upstream's bounds (`utils.clamp` in each effect's setters).
    pub fn valid(&self) -> bool {
        match *self {
            Self::Color {
                rgba_milli,
                blend_mode,
            } => {
                rgba_milli.iter().all(|c| *c <= 1000) && usize::from(blend_mode) < BLEND_MODES.len()
            }
            Self::Noise {
                noise_milli,
                lightness_milli,
            } => noise_milli <= 1000 && lightness_milli <= 2000,
            Self::Luminosity {
                brightness_shift_milli,
                brightness_multiplicator_milli,
                contrast_milli,
                contrast_center_milli,
                saturation_multiplicator_milli,
            } => {
                (-1000..=1000).contains(&brightness_shift_milli)
                    && brightness_multiplicator_milli <= 2000
                    && contrast_milli <= 2000
                    && contrast_center_milli <= 1000
                    && saturation_multiplicator_milli <= 2000
            }
        }
    }

    /// Blur my Shell's name for the effect (`type` in a pipeline).
    pub fn name(&self) -> &'static str {
        match self {
            Self::Color { .. } => "color",
            Self::Noise { .. } => "noise",
            Self::Luminosity { .. } => "luminosity",
        }
    }

    /// The composite shader's two vec4s for this effect: colour (rgba;
    /// mode), noise (amount, lightness), luminosity (shift, brightness
    /// multiplier, contrast, centre; saturation multiplier), the kind in
    /// the second's `w`. Multipliers are mapped as upstream's setters map
    /// them ([`multiplicator`]).
    pub fn uniforms(&self) -> ([f32; 4], [f32; 4]) {
        match *self {
            Self::Color {
                rgba_milli,
                blend_mode,
            } => (
                rgba_milli.map(milli),
                [f32::from(blend_mode), 0.0, 0.0, EFFECT_COLOR],
            ),
            Self::Noise {
                noise_milli,
                lightness_milli,
            } => (
                [milli(noise_milli), milli(lightness_milli), 0.0, 0.0],
                [0.0, 0.0, 0.0, EFFECT_NOISE],
            ),
            Self::Luminosity {
                brightness_shift_milli,
                brightness_multiplicator_milli,
                contrast_milli,
                contrast_center_milli,
                saturation_multiplicator_milli,
            } => (
                [
                    f32::from(brightness_shift_milli) / 1000.0,
                    multiplicator(milli(brightness_multiplicator_milli)),
                    milli(contrast_milli),
                    milli(contrast_center_milli),
                ],
                [
                    multiplicator(milli(saturation_multiplicator_milli)),
                    0.0,
                    0.0,
                    EFFECT_LUMINOSITY,
                ],
            ),
        }
    }

    /// The effect on one straight (unpremultiplied) colour, as the
    /// compositor's shader draws it; `random` is the noise's value at the
    /// pixel ([`noise_at`], 0 to 1). Not clamped: the frame clamps once
    /// after every effect, as upstream's fused pass does.
    pub fn apply(&self, rgb: [f32; 3], random: f32) -> [f32; 3] {
        let (a, b) = self.uniforms();
        match *self {
            Self::Color { .. } => {
                let blended = blend([a[0], a[1], a[2]], rgb, b[0] as u8);
                mix3(rgb, blended, a[3])
            }
            Self::Noise { .. } => {
                let amount = a[0] * (1.0 - random);
                mix3(rgb, [a[1]; 3], amount)
            }
            Self::Luminosity { .. } => {
                let mut hsv = rgb_to_hsv(rgb);
                hsv[2] = (hsv[2] * a[1]).clamp(0.0, 1.0);
                hsv[2] = ((hsv[2] - a[3]) * a[2] + a[3] + a[0]).clamp(0.0, 1.0);
                hsv[1] = (hsv[1] * b[0]).clamp(0.0, 1.0);
                hsv_to_rgb(hsv)
            }
        }
    }
}

/// Every effect in order, then the frame's clamp.
pub fn apply_all(effects: &[BlurEffect], rgb: [f32; 3], random: f32) -> [f32; 3] {
    effects
        .iter()
        .fold(rgb, |rgb, effect| effect.apply(rgb, random))
        .map(|c| c.clamp(0.0, 1.0))
}

/// The brightest channel any backdrop no brighter than `brightness` (the
/// blur's multiplier over a white wallpaper, the worst case) shows once
/// `effects` are drawn, at any noise: what the shell's tints must keep
/// white text readable over. Probes a grid of backdrop colours.
pub fn brightest(brightness: f32, effects: &[BlurEffect]) -> f32 {
    let top = brightness.clamp(0.0, 1.0);
    if effects.is_empty() {
        return top;
    }
    const STEPS: u16 = 8;
    let level = |i: u16| top * f32::from(i) / f32::from(STEPS);
    let mut brightest = 0.0f32;
    for r in 0..=STEPS {
        for g in 0..=STEPS {
            for b in 0..=STEPS {
                for random in [0.0, 1.0] {
                    let out = apply_all(effects, [level(r), level(g), level(b)], random);
                    brightest = out.iter().fold(brightest, |m, c| m.max(*c));
                }
            }
        }
    }
    brightest
}

/// Upstream's luminosity setters (`luminosity.js`): 0 stays 0, 1 stays
/// 1, 2 is 600.
pub fn multiplicator(m: f32) -> f32 {
    if m < 1.995 {
        3.0 * (1.0 / (1.0 - (m / 2.0).powi(2)) - 1.0)
    } else {
        600.0
    }
}

/// `noise.glsl`'s `noise_gen` at frame pixel `xy` (a pixel centre): 0 to
/// 1, NaN read as 0.
pub fn noise_at(xy: [f32; 2]) -> f32 {
    const PHI: f32 = std::f32::consts::GOLDEN_RATIO;
    const SEED: f32 = 24.0;
    let distance = ((xy[0] * PHI - xy[0]).powi(2) + (xy[1] * PHI - xy[1]).powi(2)).sqrt();
    let r = fract((distance * SEED).tan() * xy[0]);
    if r.is_nan() {
        0.0
    } else {
        r
    }
}

fn fract(x: f32) -> f32 {
    x - x.floor()
}

fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn mix3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [mix(a[0], b[0], t), mix(a[1], b[1], t), mix(a[2], b[2], t)]
}

fn step(edge: f32, x: f32) -> f32 {
    if x < edge {
        0.0
    } else {
        1.0
    }
}

/// `color.glsl`'s `rgb_to_hsl`, which is HSV: hue, saturation, value.
pub fn rgb_to_hsv(c: [f32; 3]) -> [f32; 3] {
    let [r, g, b] = c;
    let k = [0.0, -1.0 / 3.0, 2.0 / 3.0, -1.0];
    let s = step(b, g);
    let p = [
        mix(b, g, s),
        mix(g, b, s),
        mix(k[3], k[0], s),
        mix(k[2], k[1], s),
    ];
    let s = step(p[0], r);
    let q = [mix(p[0], r, s), p[1], mix(p[3], p[2], s), mix(r, p[0], s)];
    let d = q[0] - q[3].min(q[1]);
    let e = 1.0e-10;
    [
        (q[2] + (q[3] - q[1]) / (6.0 * d + e)).abs(),
        d / (q[0] + e),
        q[0],
    ]
}

/// `color.glsl`'s `hsl_to_rgb`, from HSV.
pub fn hsv_to_rgb(c: [f32; 3]) -> [f32; 3] {
    let k = [1.0, 2.0 / 3.0, 1.0 / 3.0];
    k.map(|k| {
        let p = (fract(c[0] + k) * 6.0 - 3.0).abs();
        c[2] * mix(1.0, (p - 1.0).clamp(0.0, 1.0), c[1])
    })
}

fn soft_light(base: f32, blend: f32) -> f32 {
    if blend < 0.5 {
        base - (1.0 - 2.0 * blend) * base * (1.0 - base)
    } else {
        let d = if base < 0.25 {
            ((16.0 * base - 12.0) * base + 4.0) * base
        } else {
            base.sqrt()
        };
        base + (2.0 * blend - 1.0) * (d - base)
    }
}

fn hard(base: f32, blend: f32, by: f32) -> f32 {
    if by < 0.5 {
        2.0 * base * blend
    } else {
        1.0 - 2.0 * (1.0 - base) * (1.0 - blend)
    }
}

/// `color.glsl`'s `get_blend`: `color` blended over `base` in `mode`
/// ([`BLEND_MODES`]; an unknown one is Normal, as upstream falls
/// through).
pub fn blend(color: [f32; 3], base: [f32; 3], mode: u8) -> [f32; 3] {
    let each = |f: &dyn Fn(f32, f32) -> f32| [0, 1, 2].map(|i| f(base[i], color[i]));
    let hsv = |pick: &dyn Fn([f32; 3], [f32; 3]) -> [f32; 3]| {
        hsv_to_rgb(pick(rgb_to_hsv(base), rgb_to_hsv(color)))
    };
    match mode {
        1 => each(&|b, c| b * c),
        2 => each(&|b, c| 1.0 - (1.0 - b) * (1.0 - c)),
        3 => each(&|b, c| hard(b, c, b)),
        4 => each(&|b, c| b.min(c)),
        5 => each(&|b, c| b.max(c)),
        6 => each(&|b, c| b + c - 1.0),
        7 => each(&|b, c| b + c),
        8 => each(&|b, c| b / (1.0 - c).max(1e-6)),
        9 => each(&|b, c| 1.0 - (1.0 - b) / c.max(1e-6)),
        10 => each(&|b, c| hard(b, c, c)),
        11 => each(&soft_light),
        12 => each(&|b, c| (b - c).abs()),
        13 => each(&|b, c| 0.5 - 2.0 * (b - 0.5) * (c - 0.5)),
        14 => hsv(&|b, c| [c[0], b[1], b[2]]),
        15 => hsv(&|b, c| [b[0], c[1], b[2]]),
        16 => hsv(&|b, c| [c[0], c[1], b[2]]),
        17 => hsv(&|b, c| [b[0], b[1], c[2]]),
        _ => color,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(&b).all(|(a, b)| (a - b).abs() < 1e-4)
    }

    /// Each mode of `color.glsl` against values worked by hand from its
    /// formulas, for backdrop (0.25, 0.5, 0.75) under colour (0.8, 0.4,
    /// 0.2).
    #[test]
    fn every_blend_mode_matches_blur_my_shells_formulas() {
        let base = [0.25, 0.5, 0.75];
        let color = [0.8, 0.4, 0.2];
        let expected: [[f32; 3]; 18] = [
            [0.8, 0.4, 0.2],
            [0.2, 0.2, 0.15],
            [0.85, 0.7, 0.8],
            [0.4, 0.4, 0.6],
            [0.25, 0.4, 0.2],
            [0.8, 0.5, 0.75],
            [0.05, -0.1, -0.05],
            [1.05, 0.9, 0.95],
            [1.25, 0.833_333, 0.9375],
            [0.0625, -0.25, -0.25],
            [0.7, 0.4, 0.3],
            [0.4, 0.45, 0.6375],
            [0.55, 0.1, 0.55],
            [0.65, 0.5, 0.65],
            [0.75, 0.416_667, 0.25],
            [0.1875, 0.468_75, 0.75],
            [0.75, 0.375, 0.1875],
            [0.266_667, 0.533_333, 0.8],
        ];
        for (mode, want) in expected.iter().enumerate() {
            let got = blend(color, base, mode as u8);
            assert!(
                close(got, *want),
                "{}: {got:?} != {want:?}",
                BLEND_MODES[mode]
            );
        }
        // Past the list: Normal.
        assert_eq!(blend(color, base, 18), color);
    }

    #[test]
    fn a_colour_mixes_by_its_alpha_and_alpha_zero_is_the_identity() {
        let base = [0.25, 0.5, 0.75];
        for mode in 0..BLEND_MODES.len() as u8 {
            let clear = BlurEffect::Color {
                rgba_milli: [800, 400, 200, 0],
                blend_mode: mode,
            };
            assert!(close(clear.apply(base, 0.5), base), "{mode}");
            let half = BlurEffect::Color {
                rgba_milli: [800, 400, 200, 500],
                blend_mode: mode,
            };
            let full = blend([0.8, 0.4, 0.2], base, mode);
            let want = [0, 1, 2].map(|i| (base[i] + full[i]) / 2.0);
            assert!(close(half.apply(base, 0.5), want), "{mode}");
        }
    }

    /// Every mode, every colour and alpha on a grid of backdrops: the
    /// frame's output stays within [0, 1] and never NaN.
    #[test]
    fn every_effect_stays_within_the_frame() {
        let steps = [0.0, 0.1, 0.25, 0.5, 0.75, 0.9, 1.0];
        for mode in 0..BLEND_MODES.len() as u8 {
            for &c in &steps {
                for &a in &[0.3f32, 1.0] {
                    let effect = BlurEffect::Color {
                        rgba_milli: [
                            (c * 1000.0) as u16,
                            ((1.0 - c) * 1000.0) as u16,
                            500,
                            (a * 1000.0) as u16,
                        ],
                        blend_mode: mode,
                    };
                    for &r in &steps {
                        for &g in &steps {
                            let out = apply_all(&[effect], [r, g, 1.0 - r], 0.5);
                            assert!(
                                out.iter().all(|v| (0.0..=1.0).contains(v)),
                                "{mode} {out:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    /// `noise.glsl`: a pixel moves toward the lightness by at most the
    /// amount, so it stays between its colour and the lightness; the
    /// generator stays in [0, 1].
    #[test]
    fn noise_is_bounded() {
        for x in 0..64 {
            for y in 0..64 {
                let r = noise_at([x as f32 + 0.5, y as f32 + 0.5]);
                assert!((0.0..=1.0).contains(&r), "{x},{y}: {r}");
            }
        }
        assert_eq!(noise_at([0.0, 0.0]), 0.0);
        let noise = BlurEffect::Noise {
            noise_milli: 400,
            lightness_milli: 400,
        };
        for &v in &[0.0f32, 0.2, 0.4, 0.7, 1.0] {
            for random in [0.0, 0.3, 0.99, 1.0] {
                let out = noise.apply([v; 3], random)[0];
                let (lo, hi) = (v.min(0.4), v.max(0.4));
                assert!(out >= lo - 1e-6 && out <= hi + 1e-6, "{v} {random}: {out}");
                // At most 40% of the way.
                assert!((out - v).abs() <= 0.4 * (0.4 - v).abs() + 1e-6);
            }
        }
        // Liquid Glass's 0.1 at the default lightness.
        let glass = BlurEffect::Noise {
            noise_milli: 100,
            lightness_milli: 400,
        };
        assert!((glass.apply([1.0; 3], 0.0)[0] - 0.94).abs() < 1e-6);
        assert_eq!(glass.apply([1.0; 3], 1.0), [1.0; 3]);
    }

    #[test]
    fn luminosity_follows_upstreams_multiplicators() {
        assert_eq!(multiplicator(0.0), 0.0);
        assert!((multiplicator(1.0) - 1.0).abs() < 1e-6);
        assert!((multiplicator(1.1) - 1.301_075).abs() < 1e-4);
        assert_eq!(multiplicator(2.0), 600.0);
        // Liquid Glass's saturation 1.1: a grey stays grey, a colour's
        // HSV saturation grows by 1.3.
        let glass = BlurEffect::Luminosity {
            brightness_shift_milli: 0,
            brightness_multiplicator_milli: 1000,
            contrast_milli: 1000,
            contrast_center_milli: 500,
            saturation_multiplicator_milli: 1100,
        };
        assert!(close(glass.apply([0.5; 3], 0.0), [0.5; 3]));
        let out = glass.apply([0.25, 0.5, 0.75], 0.0);
        let hsv = rgb_to_hsv(out);
        assert!((hsv[1] - 2.0 / 3.0 * 1.301_075).abs() < 1e-3, "{hsv:?}");
        assert!((hsv[2] - 0.75).abs() < 1e-4);
        // The defaults change nothing; a shift brightens.
        let none = BlurEffect::Luminosity {
            brightness_shift_milli: 0,
            brightness_multiplicator_milli: 1000,
            contrast_milli: 1000,
            contrast_center_milli: 500,
            saturation_multiplicator_milli: 1000,
        };
        assert!(close(none.apply([0.25, 0.5, 0.75], 0.0), [0.25, 0.5, 0.75]));
        let brighter = BlurEffect::Luminosity {
            brightness_shift_milli: 200,
            brightness_multiplicator_milli: 1000,
            contrast_milli: 1000,
            contrast_center_milli: 500,
            saturation_multiplicator_milli: 1000,
        };
        assert!(close(brighter.apply([0.5; 3], 0.0), [0.7; 3]));
    }

    #[test]
    fn the_brightest_backdrop_follows_the_effects() {
        assert_eq!(brightest(0.6, &[]), 0.6);
        // Default (Light mode): white overlaid at half on brightness 1
        // leaves white white.
        let light = BlurEffect::Color {
            rgba_milli: [1000, 1000, 1000, 500],
            blend_mode: 3,
        };
        assert_eq!(brightest(1.0, &[light]), 1.0);
        // Classic Dark Background: grey 0.4 luminosity at 0.35 over
        // brightness 0.6 takes the brightest to 0.6 + 0.35 x (0.4 - 0.6)
        // ... or lighter where the backdrop is darker, never over 0.6.
        let dark = BlurEffect::Color {
            rgba_milli: [400, 400, 400, 350],
            blend_mode: 17,
        };
        let b = brightest(0.6, &[dark]);
        assert!((0.5..=0.6 + 1e-4).contains(&b), "{b}");
        // A white Normal colour at full alpha is white over any backdrop.
        let white = BlurEffect::Color {
            rgba_milli: [1000; 4],
            blend_mode: 0,
        };
        assert_eq!(brightest(0.2, &[white]), 1.0);
        // Noise toward a lightness over the backdrop brightens.
        let noise = BlurEffect::Noise {
            noise_milli: 500,
            lightness_milli: 1000,
        };
        assert!((brightest(0.6, &[noise]) - 0.8).abs() < 1e-4);
    }

    #[test]
    fn effects_hold_upstreams_bounds() {
        assert!(BlurEffect::Color {
            rgba_milli: [1000; 4],
            blend_mode: 17
        }
        .valid());
        assert!(!BlurEffect::Color {
            rgba_milli: [1001, 0, 0, 0],
            blend_mode: 0
        }
        .valid());
        assert!(!BlurEffect::Color {
            rgba_milli: [0; 4],
            blend_mode: 18
        }
        .valid());
        assert!(!BlurEffect::Noise {
            noise_milli: 1001,
            lightness_milli: 0
        }
        .valid());
        assert!(!BlurEffect::Noise {
            noise_milli: 0,
            lightness_milli: 2001
        }
        .valid());
        assert!(!BlurEffect::Luminosity {
            brightness_shift_milli: -1001,
            brightness_multiplicator_milli: 1000,
            contrast_milli: 1000,
            contrast_center_milli: 500,
            saturation_multiplicator_milli: 1000,
        }
        .valid());
        let style = PartBlurStyle {
            part: BlurPart::Panel,
            sigma: 15,
            brightness_milli: 600,
            effects: vec![
                BlurEffect::Noise {
                    noise_milli: 0,
                    lightness_milli: 0
                };
                MAX_BLUR_EFFECTS
            ],
        };
        assert!(style.valid());
        let mut long = style.clone();
        long.effects.push(long.effects[0]);
        assert!(!long.valid());
        assert!(!PartBlurStyle {
            sigma: 101,
            ..style.clone()
        }
        .valid());
        assert!(!PartBlurStyle {
            brightness_milli: 2001,
            ..style
        }
        .valid());
        for (i, part) in BlurPart::ALL.iter().enumerate() {
            assert_eq!(part.index(), i);
        }
    }
}
