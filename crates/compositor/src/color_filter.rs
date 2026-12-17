//! Colour-vision filters (#1643): a Tuna extension beyond GNOME 51.
//!
//! `org.tuna.shell.color-filter` reaches the compositor as
//! [`ColorFilter`] in the shell's input settings. Each filter is one 3×3
//! matrix on linear-light RGB (BT.709/sRGB primaries, the primaries of
//! both the SDR scene and the HDR scene's extended sRGB). The scene is
//! blended in gamma 2.2 (`color_render`, `color_output`), so the shaders
//! unpremultiply, decode with a sign-preserving 2.2 power, apply the
//! matrix, encode and premultiply again, as Mutter's surface colour
//! pipeline does for a colour transform.
//!
//! - Simulation: Machado, Oliveira and Fernandes, "A Physiologically-based
//!   Model for Simulation of Color Vision Deficiency", IEEE TVCG 15(6),
//!   2009, the severity 1.0 matrices of their published table (the same
//!   values Chromium and colorspacious use). They act on linear RGB.
//! - Correction (daltonization): Fidaner, Lin and Ozguven, "Analysis of
//!   Color Blindness", 2005: the error between the picture and its
//!   simulation is shifted into channels the viewer can still tell apart,
//!   `out = in + E · (in − S · in)`, so the filter is the single matrix
//!   `I + E · (I − S)`. Their E (red error to green and blue) serves
//!   protanopia and deuteranopia; for tritanopia Tuna uses its mirror
//!   (blue error to red and green).
//! - Grayscale: BT.709 relative luminance in linear light. GNOME's
//!   wellbeing desaturation (`wellbeing_effects`) is separate and
//!   unchanged.
//!
//! Every matrix maps white to white (each row of S sums to 1, so the rows
//! of `I − S` sum to 0), so neutral greys and the white point are kept.
//!
//! The filter is applied per drawn source before blending, like the
//! wellbeing transforms. Opaque pixels come out exactly as a full-screen
//! post-pass would draw them; at translucent edges the result is the
//! blend of filtered sources, which differs from filtering the blend
//! because the gamma decode is not linear.

pub use tuna_shell_control::ColorFilter;

/// A row-major 3×3 matrix: `out[i] = Σ m[i][j] · in[j]`.
pub type Matrix = [[f32; 3]; 3];

pub const IDENTITY: Matrix = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// Machado et al. 2009, protanopia, severity 1.0.
pub const PROTANOPIA: Matrix = [
    [0.152286, 1.052583, -0.204868],
    [0.114503, 0.786281, 0.099216],
    [-0.003882, -0.048116, 1.051998],
];
/// Machado et al. 2009, deuteranopia, severity 1.0.
pub const DEUTERANOPIA: Matrix = [
    [0.367322, 0.860646, -0.227968],
    [0.280085, 0.672501, 0.047413],
    [-0.011820, 0.042940, 0.968881],
];
/// Machado et al. 2009, tritanopia, severity 1.0.
pub const TRITANOPIA: Matrix = [
    [1.255528, -0.076749, -0.178779],
    [-0.078411, 0.930809, 0.147602],
    [0.004733, 0.691367, 0.303900],
];

/// Fidaner et al. 2005's error shift: lost red-green contrast moves into
/// green and blue.
const SHIFT_RED_ERROR: Matrix = [[0.0, 0.0, 0.0], [0.7, 1.0, 0.0], [0.7, 0.0, 1.0]];
/// Its mirror for tritanopia: lost blue-yellow contrast moves into red
/// and green.
const SHIFT_BLUE_ERROR: Matrix = [[1.0, 0.0, 0.7], [0.0, 1.0, 0.7], [0.0, 0.0, 0.0]];

/// BT.709 relative luminance.
const LUMA: [f32; 3] = [0.2126, 0.7152, 0.0722];

fn mul(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
}

fn sub(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|i| std::array::from_fn(|j| a[i][j] - b[i][j]))
}

fn add(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|i| std::array::from_fn(|j| a[i][j] + b[i][j]))
}

/// Daltonization as one matrix: `I + E · (I − S)`.
fn correction(simulation: &Matrix, shift: &Matrix) -> Matrix {
    add(&IDENTITY, &mul(shift, &sub(&IDENTITY, simulation)))
}

/// The linear-light matrix of `filter`; `None` for no filter.
pub fn matrix(filter: ColorFilter) -> Option<Matrix> {
    Some(match filter {
        ColorFilter::None => return None,
        ColorFilter::ProtanopiaSimulation => PROTANOPIA,
        ColorFilter::DeuteranopiaSimulation => DEUTERANOPIA,
        ColorFilter::TritanopiaSimulation => TRITANOPIA,
        ColorFilter::ProtanopiaCorrection => correction(&PROTANOPIA, &SHIFT_RED_ERROR),
        ColorFilter::DeuteranopiaCorrection => correction(&DEUTERANOPIA, &SHIFT_RED_ERROR),
        ColorFilter::TritanopiaCorrection => correction(&TRITANOPIA, &SHIFT_BLUE_ERROR),
        ColorFilter::Grayscale => [LUMA; 3],
    })
}

/// `m` for GLSL's `mat3` (column-major, `transpose` false as GLES 2
/// requires).
pub fn columns(m: &Matrix) -> [f32; 9] {
    [
        m[0][0], m[1][0], m[2][0], m[0][1], m[1][1], m[2][1], m[0][2], m[1][2], m[2][2],
    ]
}

/// The blending space's decode: a sign-preserving 2.2 power (extended
/// sRGB keeps values outside 0..1 on HDR outputs).
fn decode(v: f32) -> f32 {
    v.signum() * v.abs().powf(2.2)
}

fn encode(v: f32) -> f32 {
    v.signum() * v.abs().powf(1.0 / 2.2)
}

/// `filter` on one premultiplied gamma-2.2 colour, as the shaders apply
/// it (`filter_glsl!`).
pub fn apply(filter: ColorFilter, rgba: [f32; 4]) -> [f32; 4] {
    let Some(m) = matrix(filter) else {
        return rgba;
    };
    let a = rgba[3];
    if a <= 0.0 {
        return rgba;
    }
    let linear = [0, 1, 2].map(|i| decode(rgba[i] / a));
    let out: [f32; 3] =
        std::array::from_fn(|i| encode((0..3).map(|j| m[i][j] * linear[j]).sum::<f32>()) * a);
    [out[0], out[1], out[2], a]
}

/// The shaders' filter step, on the premultiplied `color` after
/// `brightness`: `cvd` is 1 while a filter is on, `cvd_matrix` its
/// matrix. Must stay [`apply`]; both texture programs splice it in.
macro_rules! filter_glsl {
    () => {
        r#"
uniform float cvd;
uniform mat3 cvd_matrix;
vec4 tuna_color_filter(vec4 color) {
    if (cvd < 0.5 || color.a <= 0.0)
        return color;
    vec3 c = color.rgb / color.a;
    c = sign(c) * pow(abs(c), vec3(2.2));
    c = cvd_matrix * c;
    c = sign(c) * pow(abs(c), vec3(1.0 / 2.2));
    return vec4(c * color.a, color.a);
}
"#
    };
}
pub(crate) use filter_glsl;

/// The filter's uniforms for both texture programs.
pub fn uniforms(filter: ColorFilter) -> [smithay::backend::renderer::gles::Uniform<'static>; 2] {
    use smithay::backend::renderer::gles::{Uniform, UniformValue};
    let m = matrix(filter);
    [
        Uniform::new("cvd", if m.is_some() { 1.0f32 } else { 0.0 }),
        Uniform::new(
            "cvd_matrix",
            UniformValue::Matrix3x3 {
                matrices: vec![columns(&m.unwrap_or(IDENTITY))],
                transpose: false,
            },
        ),
    ]
}

/// The uniform declarations [`uniforms`] fills.
pub fn uniform_names() -> [smithay::backend::renderer::gles::UniformName<'static>; 2] {
    use smithay::backend::renderer::gles::{UniformName, UniformType};
    [
        UniformName::new("cvd", UniformType::_1f),
        UniformName::new("cvd_matrix", UniformType::Matrix3x3),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32, eps: f32) -> bool {
        (a - b).abs() <= eps
    }

    #[test]
    fn machado_simulations_match_the_published_table() {
        // Machado et al. 2009, Table 1, severity 1.0, spot checks.
        assert_eq!(PROTANOPIA[0], [0.152286, 1.052583, -0.204868]);
        assert_eq!(DEUTERANOPIA[1], [0.280085, 0.672501, 0.047413]);
        assert_eq!(TRITANOPIA[2], [0.004733, 0.691367, 0.303900]);
        // Protanopes and deuteranopes confuse red and green: pure red and
        // a matching green land on (nearly) the same simulated hue.
        let sim = |m: &Matrix, c: [f32; 3]| -> [f32; 3] {
            std::array::from_fn(|i| (0..3).map(|j| m[i][j] * c[j]).sum())
        };
        let red = sim(&DEUTERANOPIA, [1.0, 0.0, 0.0]);
        assert!(close(red[0] / red[1], 0.367322 / 0.280085, 1e-5));
        let blue = sim(&TRITANOPIA, [0.0, 0.0, 1.0]);
        // Tritanopes lose blue: it turns into a dark cyan-grey.
        assert!(blue[2] < 0.31 && blue[1] > blue[0]);
    }

    #[test]
    fn every_filter_keeps_white_and_greys() {
        for filter in ColorFilter::ALL {
            let Some(m) = matrix(filter) else {
                assert_eq!(filter, ColorFilter::None);
                continue;
            };
            for (i, row) in m.iter().enumerate() {
                let sum: f32 = row.iter().sum();
                assert!(close(sum, 1.0, 2e-4), "{filter:?} row {i} sums to {sum}");
            }
            for grey in [0.0, 0.18, 0.5, 1.0] {
                let out = apply(filter, [grey, grey, grey, 1.0]);
                for v in &out[..3] {
                    assert!(
                        close(*v, grey, 2e-4),
                        "{filter:?} moved grey {grey}: {out:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn correction_is_identity_plus_shifted_error() {
        let m = matrix(ColorFilter::DeuteranopiaCorrection).unwrap();
        // Red loses nothing to the shift's own row 0.
        assert_eq!(m[0], [1.0, 0.0, 0.0]);
        // Row 1 = e1 + 0.7·(I−S)row0 + 1·(I−S)row1.
        let expect = |j: usize| {
            let i_s = |r: usize, c: usize| f32::from(u8::from(r == c)) - DEUTERANOPIA[r][c];
            f32::from(u8::from(j == 1)) + 0.7 * i_s(0, j) + i_s(1, j)
        };
        for (j, value) in m[1].iter().enumerate() {
            assert!(close(*value, expect(j), 1e-6));
        }
        // The point of the correction: red and green that a deuteranope
        // confuses are pulled apart in what they still see.
        let seen = |filter: ColorFilter, c: [f32; 3]| {
            let lin = apply(filter, [c[0], c[1], c[2], 1.0]);
            let s = apply(ColorFilter::DeuteranopiaSimulation, lin);
            [s[0], s[1], s[2]]
        };
        let dist = |a: [f32; 3], b: [f32; 3]| {
            a.iter()
                .zip(b)
                .map(|(x, y)| (x - y).powi(2))
                .sum::<f32>()
                .sqrt()
        };
        let (red, green) = ([0.8, 0.3, 0.2], [0.5, 0.5, 0.2]);
        let before = dist(seen(ColorFilter::None, red), seen(ColorFilter::None, green));
        let after = dist(
            seen(ColorFilter::DeuteranopiaCorrection, red),
            seen(ColorFilter::DeuteranopiaCorrection, green),
        );
        assert!(after > before * 1.5, "{before} -> {after}");
    }

    #[test]
    fn apply_works_in_linear_light_and_keeps_premultiplied_alpha() {
        // Grayscale of pure green is its linear luminance, encoded.
        let g = apply(ColorFilter::Grayscale, [0.0, 1.0, 0.0, 1.0]);
        let expect = 0.7152f32.powf(1.0 / 2.2);
        assert!(close(g[0], expect, 1e-5) && close(g[1], expect, 1e-5));
        // Premultiplied: half-covered green filters to half the opaque one.
        let half = apply(ColorFilter::Grayscale, [0.0, 0.5, 0.0, 0.5]);
        assert!(close(half[0], expect * 0.5, 1e-5) && half[3] == 0.5);
        // Transparent pixels and no filter pass through.
        assert_eq!(apply(ColorFilter::Grayscale, [0.0; 4]), [0.0; 4]);
        let c = [0.3, 0.2, 0.1, 0.9];
        assert_eq!(apply(ColorFilter::None, c), c);
        // Extended (HDR) values keep their sign through decode/encode.
        let neg = apply(ColorFilter::ProtanopiaSimulation, [-0.1, 1.2, 0.5, 1.0]);
        assert!(neg.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn columns_are_glsl_column_major() {
        let m = [[1.0, 2.0, 3.0], [4.0, 5.0, 6.0], [7.0, 8.0, 9.0]];
        assert_eq!(columns(&m), [1.0, 4.0, 7.0, 2.0, 5.0, 8.0, 3.0, 6.0, 9.0]);
    }
}
