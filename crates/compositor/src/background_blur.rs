//! The blur behind ext-background-effect surfaces
//! ([`crate::background_effect`]), drawn the way Mutter 51 does:
//!
//! - `meta_background_effect_paint_blur_region` (meta-background-effect.c)
//!   paints, right before the surface's own content, the framebuffer as
//!   composited so far (everything beneath the surface) blurred, within
//!   the surface's blur region (clipped to the surface), at the surface's
//!   paint opacity. The sample reaches `ceil(2 × radius)` pixels past the
//!   region (`calculate_blur_sample_padding`), clamped to the output.
//! - The blur is clutter-blur.c's: a separable gaussian of sigma
//!   `radius / 2` (vertical pass, then horizontal), on a copy downscaled by
//!   powers of two while sigma exceeds 6 and both sides exceed 256 px
//!   (`clutter_blur_calculate_downscale_factor`), sampling with linear
//!   filtering at `1.5 × sigma` paired taps.
//! - The result goes through `add_blur_framebuffer_effect`
//!   (clutter-paint-nodes.c): saturation 1.25 and 0.015 grain, Mutter's
//!   `DEFAULT_BACKGROUND_BLUR_*` (compositor.c), radius 24 logical pixels
//!   times the surface's scale on the output.
//! - Damage follows `meta_background_blur_expand_redraw_clip`: a repaint
//!   touching a blur's sample area repaints all of it
//!   ([`expand_damage`]), so the blur only ever samples this frame's
//!   pixels, and the scene redraws beneath the surface inside it
//!   (`Occlusion::uncover`; Mutter likewise drops the sample area from the
//!   surface's opaque region).
//!
//! Nothing here runs unless a surface has a committed blur region.

use std::sync::{Arc, Mutex};

use smithay::backend::renderer::element::Id;
use smithay::backend::renderer::gles::{ffi, Capability, GlesError, GlesFrame};
use smithay::utils::{Logical, Physical, Rectangle};

pub(crate) type PhysicalRect = Rectangle<i32, Physical>;

/// `DEFAULT_BACKGROUND_BLUR_RADIUS` (compositor.c), logical pixels.
pub const BLUR_RADIUS: f64 = 24.0;
/// `DEFAULT_BACKGROUND_BLUR_SATURATION`.
pub const BLUR_SATURATION: f32 = 1.25;
/// `DEFAULT_BACKGROUND_BLUR_NOISE`.
pub const BLUR_NOISE: f32 = 0.015;
/// How many colour blend modes exist (Blur my Shell's dropdown order,
/// `src/effects/color/color.glsl`): 0 Normal, 1 Multiply, 2 Screen,
/// 3 Overlay, 4 Darken, 5 Lighten, 6 Plus darker, 7 Plus lighter,
/// 8 Color dodge, 9 Color burn, 10 Hard light, 11 Soft light,
/// 12 Difference, 13 Exclusion. Hue and the rest are not built.
pub const BLEND_MODES: u32 = 14;

/// What the composite does to the blurred backdrop beyond the blur
/// itself: saturation, grain, then a colour tint blended in.
/// [`Default`] is Mutter's look (saturation 1.25, 0.015 grain, no tint).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EffectParams {
    pub saturation: f32,
    pub noise: f32,
    /// Straight RGBA tint; alpha 0 draws nothing.
    pub color: [f32; 4],
    /// Index into the blend modes; unsupported ones draw as Normal.
    pub blend_mode: u32,
}

impl Default for EffectParams {
    fn default() -> Self {
        Self {
            saturation: BLUR_SATURATION,
            noise: BLUR_NOISE,
            color: [0.0; 4],
            blend_mode: 0,
        }
    }
}

impl EffectParams {
    /// From the shell's `SetBlurEffects`. The neutral message is
    /// [`EffectParams::default`], Mutter's look: `saturation_milli` scales
    /// Mutter's saturation (1000 keeps it), and a `noise_milli` of 0 keeps
    /// Mutter's grain. An unsupported blend mode draws as Normal.
    pub fn from_wire(effects: &tuna_shell_control::BlurEffects) -> Self {
        let unit = |milli: u32| milli.min(1000) as f32 / 1000.0;
        let [r, g, b, a] = effects.color_rgba_milli.map(unit);
        Self {
            saturation: BLUR_SATURATION * (effects.saturation_milli.min(4000) as f32 / 1000.0),
            noise: if effects.noise_milli == 0 {
                BLUR_NOISE
            } else {
                unit(effects.noise_milli)
            },
            color: [r, g, b, a],
            blend_mode: effects.blend_mode,
        }
    }
}

/// `mode` as drawn: an unsupported index is Normal, logged once.
pub(crate) fn resolve_blend_mode(mode: u32) -> u32 {
    use std::sync::atomic::{AtomicBool, Ordering};
    static LOGGED: AtomicBool = AtomicBool::new(false);
    if mode < BLEND_MODES {
        return mode;
    }
    if !LOGGED.swap(true, Ordering::Relaxed) {
        eprintln!("tuna-compositor: blur colour blend mode {mode} is not supported; using Normal");
    }
    0
}

/// One channel of blend `mode` with backdrop `b` and source `s`, both
/// in [0,1]; mirrors `blend_channel` in [`COMPOSITE`].
#[cfg(test)]
pub(crate) fn blend_channel(mode: u32, b: f32, s: f32) -> f32 {
    let overlay = |b: f32, s: f32| {
        if b < 0.5 {
            2.0 * b * s
        } else {
            1.0 - 2.0 * (1.0 - b) * (1.0 - s)
        }
    };
    let r = match mode {
        1 => b * s,
        2 => b + s - b * s,
        3 => overlay(b, s),
        4 => b.min(s),
        5 => b.max(s),
        6 => b + s - 1.0,
        7 => b + s,
        8 => {
            if b == 0.0 {
                0.0
            } else if s >= 1.0 {
                1.0
            } else {
                b / (1.0 - s)
            }
        }
        9 => {
            if b >= 1.0 {
                1.0
            } else if s <= 0.0 {
                0.0
            } else {
                1.0 - (1.0 - b) / s
            }
        }
        10 => overlay(s, b),
        11 => {
            if s <= 0.5 {
                b - (1.0 - 2.0 * s) * b * (1.0 - b)
            } else {
                let d = if b <= 0.25 {
                    ((16.0 * b - 12.0) * b + 4.0) * b
                } else {
                    b.sqrt()
                };
                b + (2.0 * s - 1.0) * (d - b)
            }
        }
        12 => (b - s).abs(),
        13 => b + s - 2.0 * b * s,
        _ => s,
    };
    r.clamp(0.0, 1.0)
}

/// The tint over a backdrop colour: the blend, mixed in by alpha.
#[cfg(test)]
pub(crate) fn apply_color(mode: u32, backdrop: [f32; 3], tint: [f32; 4]) -> [f32; 3] {
    let mode = if mode < BLEND_MODES { mode } else { 0 };
    let a = tint[3].clamp(0.0, 1.0);
    std::array::from_fn(|i| {
        let blended = blend_channel(mode, backdrop[i], tint[i].clamp(0.0, 1.0));
        backdrop[i] + (blended - backdrop[i]) * a
    })
}

/// The grain added before `noise` scaling, for `r` in [0,1]; in
/// [-0.5, 0.5]. Mirrors [`COMPOSITE`].
#[cfg(test)]
pub(crate) fn grain(r: f32) -> f32 {
    let u = 2.0 * r - 1.0;
    0.5 * u.signum() * (1.0 - (1.0 - u.abs()).max(0.0).sqrt())
}

/// clutter-blur.c's `MAX_SIGMA` and `MIN_DOWNSCALE_SIZE`.
const MAX_SIGMA: f32 = 6.0;
const MIN_DOWNSCALE_SIZE: f32 = 256.0;

/// One blurred surface of a frame's scene.
#[derive(Debug, Clone)]
pub(crate) struct Behind {
    /// The scene element (front to back) the blur is drawn under.
    pub index: usize,
    /// The blur region in frame pixels, within the surface.
    pub rects: Vec<PhysicalRect>,
    /// Blur radius in frame pixels.
    pub radius: f32,
    /// The surface's paint opacity.
    pub alpha: f32,
    /// What the blurred backdrop is multiplied by (Blur my Shell's
    /// `brightness`; 1 leaves Mutter's blur as it is).
    pub brightness: f32,
    /// Saturation, grain and the colour tint.
    pub effects: EffectParams,
}

impl Behind {
    /// Everything the blur samples (Mutter's paint volume and
    /// redraw-clip expansion).
    pub(crate) fn sample(&self) -> Option<PhysicalRect> {
        sample_area(&self.rects, self.radius)
    }
}

/// Where a window's blur is drawn: under the back-most of the `ids`
/// (front to back) that belong to its surface `tree`. GTK offloads a
/// maximized window's GL content to a subsurface below the toplevel; a
/// blur under the toplevel's own element would sit over that subsurface
/// and smear the window's own content. `None` when no element is in the
/// tree.
pub(crate) fn back_most<'a>(ids: impl IntoIterator<Item = &'a Id>, tree: &[Id]) -> Option<usize> {
    ids.into_iter()
        .enumerate()
        .filter(|(_, id)| tree.contains(id))
        .map(|(index, _)| index)
        .last()
}

/// The extents of `rects` grown by the sample padding.
fn sample_area(rects: &[PhysicalRect], radius: f32) -> Option<PhysicalRect> {
    let extents = rects.iter().copied().reduce(Rectangle::merge)?;
    let padding = sample_padding(radius);
    Some(Rectangle::new(
        (extents.loc.x - padding, extents.loc.y - padding).into(),
        (extents.size.w + 2 * padding, extents.size.h + 2 * padding).into(),
    ))
}

/// `calculate_blur_sample_padding`: how far past the region the blur reads.
pub(crate) fn sample_padding(radius: f32) -> i32 {
    (radius * 2.0).ceil() as i32
}

/// A blur region edge at frame position `v`, in whole pixels. Mutter
/// paints each region rectangle as a quad at its exact, possibly
/// fractional, framebuffer position (`add_blur_rectangle`), and GL fills
/// the pixels whose centres lie inside it: a centre on the leading edge
/// is in, one on the trailing edge out. Rounding instead would move every
/// edge that falls on a half pixel (every other logical pixel at 150%,
/// every fourth at 125%) one pixel on.
fn pixel_edge(v: f64) -> i32 {
    (v - 0.5).ceil() as i32
}

/// The surface-local blur region `rects` in frame pixels, for a surface
/// drawn at `geometry` with `sx` × `sy` frame pixels per logical pixel,
/// clipped to it: the pixels Mutter's quads cover ([`pixel_edge`]).
pub(crate) fn frame_rects(
    rects: &[Rectangle<i32, Logical>],
    geometry: PhysicalRect,
    sx: f64,
    sy: f64,
) -> Vec<PhysicalRect> {
    let x = |v: i32| pixel_edge(f64::from(geometry.loc.x) + f64::from(v) * sx);
    let y = |v: i32| pixel_edge(f64::from(geometry.loc.y) + f64::from(v) * sy);
    rects
        .iter()
        .filter_map(|r| {
            let (x0, y0) = (x(r.loc.x), y(r.loc.y));
            let (x1, y1) = (x(r.loc.x + r.size.w), y(r.loc.y + r.size.h));
            Rectangle::new((x0, y0).into(), (x1 - x0, y1 - y0).into()).intersection(geometry)
        })
        .collect()
}

/// `clutter_blur_calculate_downscale_factor`, Firefox's rule.
pub(crate) fn downscale_factor(width: f32, height: f32, radius: f32) -> f32 {
    let mut factor = 1.0f32;
    let (mut w, mut h, mut sigma) = (width, height, radius / 2.0);
    while sigma > MAX_SIGMA && w > MIN_DOWNSCALE_SIZE && h > MIN_DOWNSCALE_SIZE {
        factor *= 2.0;
        w = width / factor;
        h = height / factor;
        sigma = radius / (2.0 * factor);
    }
    factor
}

/// `meta_background_blur_expand_redraw_clip`: damage that touches a
/// blur's sample area takes all of it (within `output`), until no blur
/// adds more (one blur's area may reach another's).
pub(crate) fn expand_damage(
    mut damage: Vec<PhysicalRect>,
    blurs: &[Behind],
    output: PhysicalRect,
) -> Vec<PhysicalRect> {
    let samples: Vec<PhysicalRect> = blurs
        .iter()
        .filter_map(Behind::sample)
        .filter_map(|sample| sample.intersection(output))
        .collect();
    if samples.is_empty() {
        return damage;
    }
    let mut taken = vec![false; samples.len()];
    loop {
        let mut grew = false;
        for (sample, taken) in samples.iter().zip(taken.iter_mut()) {
            if !*taken && damage.iter().any(|d| d.overlaps(*sample)) {
                damage.push(*sample);
                *taken = true;
                grew = true;
            }
        }
        if !grew {
            return damage;
        }
    }
}

/// GL objects for the blur, per EGL context.
#[derive(Default)]
struct Cache {
    programs: Option<Option<Programs>>,
    /// Full-size copy, then the two downscaled passes.
    targets: [Target; 3],
    support: Option<GlSupport>,
    admitted: Option<(TargetFormat, bool)>,
}

#[derive(Default, Clone, Copy)]
struct Target {
    texture: ffi::types::GLuint,
    framebuffer: ffi::types::GLuint,
    size: (i32, i32),
    format: TargetFormat,
}

/// Include precision in the cache key: an SDR target must never be reused
/// after the renderer switches to the FP16 scene before its final HDR pass.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum TargetFormat {
    Rgb8,
    #[default]
    Rgba8,
    Rgba16F,
    Rgba16FOes,
}

impl TargetFormat {
    fn floating(self) -> bool {
        matches!(self, Self::Rgba16F | Self::Rgba16FOes)
    }
}

#[derive(Clone, Copy)]
struct GlSupport {
    es3: bool,
    component_query: bool,
    half_float_linear: bool,
}

impl GlSupport {
    /// The format intermediates need to keep the bound scene's precision.
    /// What the context supports is read once, into `cached`.
    unsafe fn scene_format(
        gl: &ffi::Gles2,
        cached: &mut Option<Self>,
        framebuffer: i32,
        rgb: bool,
    ) -> Result<TargetFormat, GlesError> {
        let support = match *cached {
            Some(support) => support,
            None => {
                let version = gl.GetString(ffi::VERSION);
                if version.is_null() {
                    return Err(GlesError::GLFunctionLoaderError);
                }
                let version = std::ffi::CStr::from_ptr(version.cast()).to_bytes();
                let es3 = version.starts_with(b"OpenGL ES 3.");
                // ES3 guarantees both the query and half-float linear
                // sampling. GetString(EXTENSIONS) is deliberately not used
                // on ES3.
                let support = if es3 {
                    Self {
                        es3,
                        component_query: true,
                        half_float_linear: true,
                    }
                } else {
                    let extensions = gl.GetString(ffi::EXTENSIONS);
                    if extensions.is_null() {
                        return Err(GlesError::GLFunctionLoaderError);
                    }
                    let extensions = std::ffi::CStr::from_ptr(extensions.cast()).to_bytes();
                    let has = |name: &[u8]| extensions.split(|c| *c == b' ').any(|ext| ext == name);
                    Self {
                        es3,
                        component_query: has(b"GL_EXT_color_buffer_half_float")
                            || has(b"GL_EXT_color_buffer_float"),
                        half_float_linear: has(b"GL_OES_texture_half_float")
                            && has(b"GL_OES_texture_half_float_linear"),
                    }
                };
                *cached = Some(support);
                support
            }
        };
        if gl.GetError() != ffi::NO_ERROR {
            return Err(GlesError::FramebufferBindingError);
        }
        let mut component = 0;
        if support.component_query {
            gl.GetFramebufferAttachmentParameteriv(
                ffi::FRAMEBUFFER,
                if framebuffer == 0 {
                    ffi::BACK
                } else {
                    ffi::COLOR_ATTACHMENT0
                },
                ffi::FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE,
                &mut component,
            );
            // A failed query is unknown, not evidence of an 8-bit target.
            if gl.GetError() != ffi::NO_ERROR {
                return Err(GlesError::FramebufferBindingError);
            }
        }
        if component == ffi::FLOAT as i32 {
            if !support.half_float_linear {
                return Err(GlesError::GLExtensionNotSupported(&[
                    "GL_OES_texture_half_float_linear",
                ]));
            }
            Ok(if support.es3 {
                TargetFormat::Rgba16F
            } else {
                TargetFormat::Rgba16FOes
            })
        } else {
            // Without either ES3 or a color-buffer-float extension, an
            // FP16 renderable attachment cannot exist in this context.
            Ok(if rgb {
                TargetFormat::Rgb8
            } else {
                TargetFormat::Rgba8
            })
        }
    }
}

#[derive(Clone, Copy)]
struct Program {
    id: ffi::types::GLuint,
    dest: ffi::types::GLint,
    source: ffi::types::GLint,
    tex: ffi::types::GLint,
}

#[derive(Clone, Copy)]
struct Programs {
    blur: Program,
    sigma: ffi::types::GLint,
    pixel_step: ffi::types::GLint,
    direction: ffi::types::GLint,
    composite: Program,
    alpha: ffi::types::GLint,
    saturation: ffi::types::GLint,
    brightness: ffi::types::GLint,
    noise: ffi::types::GLint,
    noise_size: ffi::types::GLint,
    tint: ffi::types::GLint,
    blend_mode: ffi::types::GLint,
    extended_range: ffi::types::GLint,
}

struct CacheData(Arc<Mutex<Cache>>);

/// Attribute 0 carries the unit quad in every program.
const POSITION: ffi::types::GLuint = 0;

const VERTEX: &str = r#"
attribute vec2 position;
uniform vec4 dest;
uniform vec4 source;
varying vec2 v_uv;
void main() {
    v_uv = mix(source.xy, source.zw, position);
    gl_Position = vec4(mix(dest.xy, dest.zw, position), 0.0, 1.0);
}
"#;

const PRECISION: &str = r#"
#ifdef GL_FRAGMENT_PRECISION_HIGH
precision highp float;
#else
precision mediump float;
#endif
"#;

/// clutter-blur.c's `gaussian_blur_glsl`, with GLSL ES 1.00's constant
/// loop bound (enough for sigma 85: the kernel never truncates in use).
const BLUR: &str = r#"
uniform sampler2D tex;
uniform float sigma;
uniform float pixel_step;
uniform vec2 direction;
varying vec2 v_uv;
const int MAX_STEPS = 256;
void main() {
    vec3 gauss_coefficient;
    gauss_coefficient.x = 1.0 / (sqrt(2.0 * 3.14159265) * sigma);
    gauss_coefficient.y = exp(-0.5 / (sigma * sigma));
    gauss_coefficient.z = gauss_coefficient.y * gauss_coefficient.y;
    float gauss_coefficient_total = gauss_coefficient.x;
    vec4 ret = texture2D(tex, v_uv) * gauss_coefficient.x;
    gauss_coefficient.xy *= gauss_coefficient.yz;
    int n_steps = int(ceil(1.5 * sigma)) * 2;
    for (int i = 1; i <= MAX_STEPS; i += 2) {
        if (i > n_steps) {
            break;
        }
        float coefficient_subtotal = gauss_coefficient.x;
        gauss_coefficient.xy *= gauss_coefficient.yz;
        coefficient_subtotal += gauss_coefficient.x;
        float gauss_ratio = gauss_coefficient.x / coefficient_subtotal;
        float foffset = float(i) + gauss_ratio;
        vec2 offset = direction * foffset * pixel_step;
        ret += texture2D(tex, v_uv + offset) * coefficient_subtotal;
        ret += texture2D(tex, v_uv - offset) * coefficient_subtotal;
        gauss_coefficient_total += 2.0 * coefficient_subtotal;
        gauss_coefficient.xy *= gauss_coefficient.yz;
    }
    gl_FragColor = ret / gauss_coefficient_total;
}
"#;

/// The blur node's pipeline: opacity as a premultiplied colour, then
/// clutter-paint-nodes.c's `blur_framebuffer_effect` snippet.
const COMPOSITE: &str = r#"
uniform sampler2D tex;
uniform float alpha;
uniform float saturation;
uniform float brightness;
uniform float noise;
uniform vec2 noise_size;
uniform bool extended_range;
uniform vec4 tint;
uniform int blend_mode;
varying vec2 v_uv;
float overlay_channel(float b, float s) {
    return b < 0.5 ? 2.0 * b * s : 1.0 - 2.0 * (1.0 - b) * (1.0 - s);
}
float blend_channel(int mode, float b, float s) {
    float r = s;
    if (mode == 1) r = b * s;
    else if (mode == 2) r = b + s - b * s;
    else if (mode == 3) r = overlay_channel(b, s);
    else if (mode == 4) r = min(b, s);
    else if (mode == 5) r = max(b, s);
    else if (mode == 6) r = b + s - 1.0;
    else if (mode == 7) r = b + s;
    else if (mode == 8) r = b == 0.0 ? 0.0 : (s >= 1.0 ? 1.0 : b / (1.0 - s));
    else if (mode == 9) r = b >= 1.0 ? 1.0 : (s <= 0.0 ? 0.0 : 1.0 - (1.0 - b) / s);
    else if (mode == 10) r = overlay_channel(s, b);
    else if (mode == 11) {
        if (s <= 0.5) r = b - (1.0 - 2.0 * s) * b * (1.0 - b);
        else {
            float d = b <= 0.25 ? ((16.0 * b - 12.0) * b + 4.0) * b : sqrt(b);
            r = b + (2.0 * s - 1.0) * (d - b);
        }
    }
    else if (mode == 12) r = abs(b - s);
    else if (mode == 13) r = b + s - 2.0 * b * s;
    return clamp(r, 0.0, 1.0);
}
float random_noise(vec2 position) {
    return fract(52.9829189 * fract(dot(position, vec2(0.06711056, 0.00583715))));
}
void main() {
    vec4 color_out = texture2D(tex, v_uv) * alpha;
    if (color_out.a > 0.0) {
        vec3 color = color_out.rgb / color_out.a;
        float luma = dot(color, vec3(0.299, 0.587, 0.114));
        color = mix(vec3(luma), color, saturation) * brightness;
        if (noise > 0.0) {
            vec2 grain_coord = floor(v_uv * noise_size);
            float uniform_noise = 2.0 * random_noise(grain_coord) - 1.0;
            float grain = 0.5 * sign(uniform_noise) * (1.0 - sqrt(1.0 - abs(uniform_noise)));
            color += vec3(grain * noise);
        }
        if (tint.a > 0.0) {
            vec3 base = clamp(color, vec3(0.0), vec3(1.0));
            vec3 src = clamp(tint.rgb, vec3(0.0), vec3(1.0));
            vec3 blended = vec3(
                blend_channel(blend_mode, base.r, src.r),
                blend_channel(blend_mode, base.g, src.g),
                blend_channel(blend_mode, base.b, src.b));
            color = base + (blended - base) * tint.a;
        }
        // SDR retains Mutter's clamp. The FP16 scene carries extended
        // sRGB (including negative channels) until the final HDR pass.
        if (!extended_range) {
            color = clamp(color, vec3(0.0), vec3(1.0));
        }
        color_out.rgb = color * color_out.a;
    }
    gl_FragColor = color_out;
}
"#;

unsafe fn shader(gl: &ffi::Gles2, kind: ffi::types::GLenum, source: &[&str]) -> Option<u32> {
    let shader = gl.CreateShader(kind);
    let pointers: Vec<*const ffi::types::GLchar> =
        source.iter().map(|s| s.as_ptr().cast()).collect();
    let lengths: Vec<ffi::types::GLint> = source.iter().map(|s| s.len() as i32).collect();
    gl.ShaderSource(
        shader,
        source.len() as i32,
        pointers.as_ptr(),
        lengths.as_ptr(),
    );
    gl.CompileShader(shader);
    let mut ok = 0;
    gl.GetShaderiv(shader, ffi::COMPILE_STATUS, &mut ok);
    if ok == 0 {
        let mut log = vec![0u8; 4096];
        let mut len = 0;
        gl.GetShaderInfoLog(shader, log.len() as i32, &mut len, log.as_mut_ptr().cast());
        eprintln!(
            "tuna-compositor: background blur shader: {}",
            String::from_utf8_lossy(&log[..len.max(0) as usize])
        );
        gl.DeleteShader(shader);
        return None;
    }
    Some(shader)
}

unsafe fn program(gl: &ffi::Gles2, fragment: &str) -> Option<Program> {
    let vertex = shader(gl, ffi::VERTEX_SHADER, &[VERTEX])?;
    let Some(fragment) = shader(gl, ffi::FRAGMENT_SHADER, &[PRECISION, fragment]) else {
        gl.DeleteShader(vertex);
        return None;
    };
    let id = gl.CreateProgram();
    gl.AttachShader(id, vertex);
    gl.AttachShader(id, fragment);
    gl.BindAttribLocation(id, POSITION, c"position".as_ptr());
    gl.LinkProgram(id);
    gl.DetachShader(id, vertex);
    gl.DetachShader(id, fragment);
    gl.DeleteShader(vertex);
    gl.DeleteShader(fragment);
    let mut ok = 0;
    gl.GetProgramiv(id, ffi::LINK_STATUS, &mut ok);
    if ok == 0 {
        eprintln!("tuna-compositor: background blur program failed to link");
        gl.DeleteProgram(id);
        return None;
    }
    Some(Program {
        id,
        dest: gl.GetUniformLocation(id, c"dest".as_ptr()),
        source: gl.GetUniformLocation(id, c"source".as_ptr()),
        tex: gl.GetUniformLocation(id, c"tex".as_ptr()),
    })
}

unsafe fn programs(gl: &ffi::Gles2) -> Option<Programs> {
    let blur = program(gl, BLUR)?;
    let Some(composite) = program(gl, COMPOSITE) else {
        gl.DeleteProgram(blur.id);
        return None;
    };
    let uniform =
        |program: &Program, name: &std::ffi::CStr| gl.GetUniformLocation(program.id, name.as_ptr());
    Some(Programs {
        sigma: uniform(&blur, c"sigma"),
        pixel_step: uniform(&blur, c"pixel_step"),
        direction: uniform(&blur, c"direction"),
        alpha: uniform(&composite, c"alpha"),
        saturation: uniform(&composite, c"saturation"),
        brightness: uniform(&composite, c"brightness"),
        noise: uniform(&composite, c"noise"),
        noise_size: uniform(&composite, c"noise_size"),
        tint: uniform(&composite, c"tint"),
        blend_mode: uniform(&composite, c"blend_mode"),
        extended_range: uniform(&composite, c"extended_range"),
        blur,
        composite,
    })
}

/// (Re)allocate an intermediate without reducing the scene's precision.
unsafe fn ensure(
    gl: &ffi::Gles2,
    target: &mut Target,
    size: (i32, i32),
    format: TargetFormat,
) -> bool {
    if target.texture != 0 && target.size == size && target.format == format {
        return true;
    }
    if target.texture == 0 {
        gl.GenTextures(1, &mut target.texture);
        gl.GenFramebuffers(1, &mut target.framebuffer);
    }
    let (internal, external, component) = match format {
        TargetFormat::Rgb8 => (ffi::RGB, ffi::RGB, ffi::UNSIGNED_BYTE),
        TargetFormat::Rgba8 => (ffi::RGBA, ffi::RGBA, ffi::UNSIGNED_BYTE),
        TargetFormat::Rgba16F => (ffi::RGBA16F, ffi::RGBA, ffi::HALF_FLOAT),
        // OES_texture_half_float uses an unsized format and its own token.
        TargetFormat::Rgba16FOes => (ffi::RGBA, ffi::RGBA, 0x8D61),
    };
    gl.BindTexture(ffi::TEXTURE_2D, target.texture);
    gl.TexImage2D(
        ffi::TEXTURE_2D,
        0,
        internal as i32,
        size.0,
        size.1,
        0,
        external,
        component,
        std::ptr::null(),
    );
    gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_MIN_FILTER, ffi::LINEAR as i32);
    gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_MAG_FILTER, ffi::LINEAR as i32);
    gl.TexParameteri(
        ffi::TEXTURE_2D,
        ffi::TEXTURE_WRAP_S,
        ffi::CLAMP_TO_EDGE as i32,
    );
    gl.TexParameteri(
        ffi::TEXTURE_2D,
        ffi::TEXTURE_WRAP_T,
        ffi::CLAMP_TO_EDGE as i32,
    );
    gl.BindFramebuffer(ffi::FRAMEBUFFER, target.framebuffer);
    gl.FramebufferTexture2D(
        ffi::FRAMEBUFFER,
        ffi::COLOR_ATTACHMENT0,
        ffi::TEXTURE_2D,
        target.texture,
        0,
    );
    let status = gl.CheckFramebufferStatus(ffi::FRAMEBUFFER);
    let error = gl.GetError();
    let complete = status == ffi::FRAMEBUFFER_COMPLETE && error == ffi::NO_ERROR;
    target.size = size;
    target.format = format;
    if !complete {
        gl.DeleteFramebuffers(1, &target.framebuffer);
        gl.DeleteTextures(1, &target.texture);
        *target = Target::default();
    }
    complete
}

/// A frame-space rectangle in window (viewport) pixels, through the
/// frame's own projection: rotated and flipped targets included.
fn to_window(projection: &[f32; 9], viewport: [i32; 4], rect: PhysicalRect) -> PhysicalRect {
    let map = |x: i32, y: i32| {
        let (x, y) = (x as f32, y as f32);
        let nx = projection[0] * x + projection[3] * y + projection[6];
        let ny = projection[1] * x + projection[4] * y + projection[7];
        (
            viewport[0] as f32 + (nx + 1.0) / 2.0 * viewport[2] as f32,
            viewport[1] as f32 + (ny + 1.0) / 2.0 * viewport[3] as f32,
        )
    };
    let (ax, ay) = map(rect.loc.x, rect.loc.y);
    let (bx, by) = map(rect.loc.x + rect.size.w, rect.loc.y + rect.size.h);
    let (x0, x1) = (ax.min(bx).round() as i32, ax.max(bx).round() as i32);
    let (y0, y1) = (ay.min(by).round() as i32, ay.max(by).round() as i32);
    Rectangle::new((x0, y0).into(), (x1 - x0, y1 - y0).into())
}

/// Draw one quad: `dest` in window pixels of `viewport`, `source` in
/// texture coordinates.
unsafe fn quad(
    gl: &ffi::Gles2,
    program: &Program,
    viewport: [i32; 4],
    dest: PhysicalRect,
    source: [f32; 4],
) {
    let ndc = |v: i32, origin: i32, extent: i32| (v - origin) as f32 / extent as f32 * 2.0 - 1.0;
    gl.Uniform4f(
        program.dest,
        ndc(dest.loc.x, viewport[0], viewport[2]),
        ndc(dest.loc.y, viewport[1], viewport[3]),
        ndc(dest.loc.x + dest.size.w, viewport[0], viewport[2]),
        ndc(dest.loc.y + dest.size.h, viewport[1], viewport[3]),
    );
    gl.Uniform4f(program.source, source[0], source[1], source[2], source[3]);
    gl.DrawArrays(ffi::TRIANGLE_STRIP, 0, 4);
}

/// Admit the capability only against a real, bound scene framebuffer.
/// Call after binding the SDR/FP16 scene, not before HDR target creation.
/// A false result is unsupported hardware; an error leaves precision unknown.
pub(crate) fn supported(frame: &mut GlesFrame<'_, '_>) -> Result<bool, GlesError> {
    let user_data = frame.egl_context().user_data();
    user_data.insert_if_missing_threadsafe(|| CacheData(Arc::new(Mutex::new(Cache::default()))));
    let cache = user_data
        .get::<CacheData>()
        .ok_or(GlesError::FramebufferBindingError)?
        .0
        .clone();
    let blit = frame.capabilities().contains(&Capability::Blit);
    frame.with_context(|gl| unsafe {
        let mut cache = cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut framebuffer = 0;
        gl.GetIntegerv(ffi::FRAMEBUFFER_BINDING, &mut framebuffer);
        let format = GlSupport::scene_format(gl, &mut cache.support, framebuffer, !blit)?;
        if let Some((previous, supported)) = cache.admitted {
            if previous == format {
                return Ok(supported);
            }
        }
        let mut texture = 0;
        gl.GetIntegerv(ffi::TEXTURE_BINDING_2D, &mut texture);
        if cache.programs.is_none() {
            cache.programs = Some(programs(gl));
        }
        let pass_format = if format.floating() {
            format
        } else {
            TargetFormat::Rgba8
        };
        let [copy, vertical, horizontal] = &mut cache.targets;
        let targets = ensure(gl, copy, (4, 4), format)
            && ensure(gl, vertical, (4, 4), pass_format)
            && ensure(gl, horizontal, (4, 4), pass_format);
        gl.BindFramebuffer(ffi::FRAMEBUFFER, framebuffer as u32);
        gl.BindTexture(ffi::TEXTURE_2D, texture as u32);
        let supported = targets && matches!(cache.programs, Some(Some(_)));
        cache.admitted = Some((format, supported));
        Ok(supported)
    })?
}

const UNIT_QUAD: [f32; 8] = [0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0];

/// Paint, under the surface about to be drawn, what the frame holds so
/// far blurred, within `rects` (frame pixels: the blur region, less what
/// is not repainted). `output` bounds the sample.
pub(crate) fn draw_behind(
    frame: &mut GlesFrame<'_, '_>,
    rects: &[PhysicalRect],
    radius: f32,
    alpha: f32,
    brightness: f32,
    effects: &EffectParams,
    output: PhysicalRect,
) -> Result<(), GlesError> {
    if alpha <= 0.0 || rects.is_empty() {
        return Ok(());
    }
    let Some(sample) = sample_area(rects, radius).and_then(|sample| sample.intersection(output))
    else {
        return Ok(());
    };
    let user_data = frame.egl_context().user_data();
    user_data.insert_if_missing_threadsafe(|| CacheData(Arc::new(Mutex::new(Cache::default()))));
    let Some(cache) = user_data.get::<CacheData>().map(|data| data.0.clone()) else {
        return Err(GlesError::FramebufferBindingError);
    };
    let blit = frame.capabilities().contains(&Capability::Blit);
    let instancing = frame.capabilities().contains(&Capability::Instancing);
    let projection = *frame.projection();
    frame.with_context(|gl| unsafe {
        let mut cache = cache.lock().unwrap();
        if cache.programs.is_none() {
            cache.programs = Some(programs(gl));
        }
        let Some(Some(programs)) = cache.programs else {
            return Err(GlesError::ShaderCompileError);
        };
        let mut framebuffer = 0;
        gl.GetIntegerv(ffi::FRAMEBUFFER_BINDING, &mut framebuffer);
        let format = GlSupport::scene_format(gl, &mut cache.support, framebuffer, !blit)?;
        let mut viewport = [0i32; 4];
        gl.GetIntegerv(ffi::VIEWPORT, viewport.as_mut_ptr());
        let mut scissor = [0i32; 4];
        gl.GetIntegerv(ffi::SCISSOR_BOX, scissor.as_mut_ptr());
        let scissor_test = gl.IsEnabled(ffi::SCISSOR_TEST) == ffi::TRUE;
        let blend = gl.IsEnabled(ffi::BLEND) == ffi::TRUE;

        let source = to_window(&projection, viewport, sample);
        if source.size.w <= 0 || source.size.h <= 0 {
            return Ok(());
        }
        let factor = downscale_factor(source.size.w as f32, source.size.h as f32, radius);
        let scaled = (
            ((source.size.w as f32 / factor).floor() as i32).max(1),
            ((source.size.h as f32 / factor).floor() as i32).max(1),
        );
        let [copy, vertical, horizontal] = &mut cache.targets;
        let pass_format = if format.floating() {
            format
        } else {
            TargetFormat::Rgba8
        };
        if !ensure(gl, copy, (source.size.w, source.size.h), format)
            || !ensure(gl, vertical, scaled, pass_format)
            || !ensure(gl, horizontal, scaled, pass_format)
        {
            gl.BindFramebuffer(ffi::FRAMEBUFFER, framebuffer as u32);
            gl.BindTexture(ffi::TEXTURE_2D, 0);
            return Err(GlesError::FramebufferBindingError);
        }
        let (copy, vertical, horizontal) = (*copy, *vertical, *horizontal);

        gl.Disable(ffi::SCISSOR_TEST);
        gl.Disable(ffi::BLEND);
        gl.ActiveTexture(ffi::TEXTURE0);
        // What the frame holds beneath the surface.
        if blit {
            gl.BindFramebuffer(ffi::READ_FRAMEBUFFER, framebuffer as u32);
            gl.BindFramebuffer(ffi::DRAW_FRAMEBUFFER, copy.framebuffer);
            gl.BlitFramebuffer(
                source.loc.x,
                source.loc.y,
                source.loc.x + source.size.w,
                source.loc.y + source.size.h,
                0,
                0,
                source.size.w,
                source.size.h,
                ffi::COLOR_BUFFER_BIT,
                ffi::NEAREST,
            );
        } else {
            gl.BindFramebuffer(ffi::FRAMEBUFFER, framebuffer as u32);
            gl.BindTexture(ffi::TEXTURE_2D, copy.texture);
            gl.CopyTexSubImage2D(
                ffi::TEXTURE_2D,
                0,
                0,
                0,
                source.loc.x,
                source.loc.y,
                source.size.w,
                source.size.h,
            );
        }

        gl.BindBuffer(ffi::ARRAY_BUFFER, 0);
        gl.EnableVertexAttribArray(POSITION);
        if instancing {
            gl.VertexAttribDivisor(POSITION, 0);
        }
        gl.VertexAttribPointer(
            POSITION,
            2,
            ffi::FLOAT,
            ffi::FALSE,
            0,
            UNIT_QUAD.as_ptr().cast(),
        );

        // Vertical, then horizontal, as clutter-blur.c.
        let sigma = radius / 2.0 / factor;
        gl.UseProgram(programs.blur.id);
        gl.Uniform1i(programs.blur.tex, 0);
        gl.Uniform1f(programs.sigma, sigma);
        let full = [0.0, 0.0, 1.0, 1.0];
        let target_viewport = [0, 0, scaled.0, scaled.1];
        for (from, to, direction, step) in [
            (copy, vertical, (0.0, 1.0), 1.0 / scaled.1 as f32),
            (vertical, horizontal, (1.0, 0.0), 1.0 / scaled.0 as f32),
        ] {
            gl.BindFramebuffer(ffi::FRAMEBUFFER, to.framebuffer);
            gl.Viewport(0, 0, scaled.0, scaled.1);
            gl.BindTexture(ffi::TEXTURE_2D, from.texture);
            gl.Uniform1f(programs.pixel_step, step);
            gl.Uniform2f(programs.direction, direction.0, direction.1);
            quad(
                gl,
                &programs.blur,
                target_viewport,
                Rectangle::from_size(scaled.into()),
                full,
            );
        }

        // Back into the frame under the surface, premultiplied over.
        gl.BindFramebuffer(ffi::FRAMEBUFFER, framebuffer as u32);
        gl.Viewport(viewport[0], viewport[1], viewport[2], viewport[3]);
        gl.Enable(ffi::BLEND);
        gl.BlendFunc(ffi::ONE, ffi::ONE_MINUS_SRC_ALPHA);
        gl.UseProgram(programs.composite.id);
        gl.Uniform1i(programs.composite.tex, 0);
        gl.Uniform1f(programs.alpha, alpha.min(1.0));
        gl.Uniform1f(programs.saturation, effects.saturation.clamp(0.0, 4.0));
        gl.Uniform1f(programs.brightness, brightness.clamp(0.0, 2.0));
        gl.Uniform1f(programs.noise, effects.noise.clamp(0.0, 1.0));
        let [r, g, b, a] = effects.color;
        gl.Uniform4f(programs.tint, r, g, b, a.clamp(0.0, 1.0));
        gl.Uniform1i(
            programs.blend_mode,
            resolve_blend_mode(effects.blend_mode) as i32,
        );
        gl.Uniform1i(programs.extended_range, i32::from(format.floating()));
        gl.Uniform2f(
            programs.noise_size,
            source.size.w as f32,
            source.size.h as f32,
        );
        gl.BindTexture(ffi::TEXTURE_2D, horizontal.texture);
        for rect in rects {
            let Some(rect) = rect.intersection(sample) else {
                continue;
            };
            let dest = to_window(&projection, viewport, rect);
            let u = |x: i32| (x - source.loc.x) as f32 / source.size.w as f32;
            let v = |y: i32| (y - source.loc.y) as f32 / source.size.h as f32;
            quad(
                gl,
                &programs.composite,
                viewport,
                dest,
                [
                    u(dest.loc.x),
                    v(dest.loc.y),
                    u(dest.loc.x + dest.size.w),
                    v(dest.loc.y + dest.size.h),
                ],
            );
        }

        // Smithay's frame state as it was.
        gl.DisableVertexAttribArray(POSITION);
        gl.BindTexture(ffi::TEXTURE_2D, 0);
        gl.UseProgram(0);
        gl.Scissor(scissor[0], scissor[1], scissor[2], scissor[3]);
        if scissor_test {
            gl.Enable(ffi::SCISSOR_TEST);
        }
        if !blend {
            gl.Disable(ffi::BLEND);
        }
        if gl.GetError() != ffi::NO_ERROR {
            return Err(GlesError::BlitError);
        }
        Ok(())
    })?
}

#[cfg(test)]
mod tests {
    const B: f32 = 0.6;
    const S: f32 = 0.3;

    #[test]
    fn blend_modes_match_color_glsl_reference_values() {
        let expected = [
            0.3,                    // Normal
            0.18,                   // Multiply
            0.72,                   // Screen
            1.0 - 2.0 * 0.4 * 0.7,  // Overlay (backdrop >= 0.5)
            0.3,                    // Darken
            0.6,                    // Lighten
            0.0,                    // Plus darker
            0.9,                    // Plus lighter
            0.6 / 0.7,              // Color dodge
            1.0 - 0.4 / 0.3,        // Color burn (clamped below)
            2.0 * 0.3 * 0.6,        // Hard light (source < 0.5)
            0.0,                    // Soft light (replaced below)
            0.3,                    // Difference
            0.6 + 0.3 - 2.0 * 0.18, // Exclusion
        ];
        for (mode, want) in expected.iter().enumerate() {
            let want = match mode {
                9 => 0.0,
                11 => B - (1.0 - 2.0 * S) * B * (1.0 - B),
                _ => *want,
            };
            let got = blend_channel(mode as u32, B, S);
            assert!((got - want).abs() < 1e-5, "mode {mode}: {got} vs {want}");
        }
    }

    #[test]
    fn colour_effect_is_identity_at_alpha_zero_and_stays_in_range() {
        let values = [0.0, 0.1, 0.25, 0.5, 0.75, 1.0];
        for mode in 0..BLEND_MODES + 3 {
            for &r in &values {
                for &g in &values {
                    let backdrop = [r, g, 0.5];
                    assert_eq!(apply_color(mode, backdrop, [g, r, 1.0, 0.0]), backdrop);
                    for c in apply_color(mode, backdrop, [g, r, 0.2, 1.0]) {
                        assert!((0.0..=1.0).contains(&c), "mode {mode}: {c}");
                    }
                }
            }
        }
    }

    #[test]
    fn unsupported_blend_modes_draw_as_normal() {
        assert_eq!(
            apply_color(99, [0.6; 3], [0.3, 0.3, 0.3, 1.0]),
            apply_color(0, [0.6; 3], [0.3, 0.3, 0.3, 1.0])
        );
        assert_eq!(resolve_blend_mode(14), 0);
        assert_eq!(resolve_blend_mode(13), 13);
    }

    #[test]
    fn the_neutral_wire_effects_are_the_default_and_a_colour_reaches_the_params() {
        use tuna_shell_control::BlurEffects;
        assert_eq!(
            EffectParams::from_wire(&BlurEffects::NEUTRAL),
            EffectParams::default()
        );
        let p = EffectParams::from_wire(&BlurEffects {
            color_rgba_milli: [1000, 500, 0, 350],
            blend_mode: 3,
            noise_milli: 100,
            saturation_milli: 2000,
        });
        assert_eq!(p.color, [1.0, 0.5, 0.0, 0.35]);
        assert_eq!(p.blend_mode, 3);
        assert_eq!(p.noise, 0.1);
        assert_eq!(p.saturation, BLUR_SATURATION * 2.0);
        // Over-range values are clamped even if validation was skipped.
        let p = EffectParams::from_wire(&BlurEffects {
            color_rgba_milli: [u32::MAX; 4],
            blend_mode: 99,
            noise_milli: u32::MAX,
            saturation_milli: u32::MAX,
        });
        assert_eq!(p.color, [1.0; 4]);
        assert_eq!(p.noise, 1.0);
        assert_eq!(p.saturation, BLUR_SATURATION * 4.0);
    }

    #[test]
    fn default_effects_are_mutters_look() {
        let d = EffectParams::default();
        assert_eq!(
            (d.saturation, d.noise, d.color[3]),
            (BLUR_SATURATION, BLUR_NOISE, 0.0)
        );
    }

    #[test]
    fn a_windows_blur_goes_beneath_its_lowest_subsurface() {
        use smithay::backend::renderer::element::Id;
        // Front to back: a popup, the toplevel, its offloaded subsurface
        // (GTK places it below the toplevel), another window.
        let (popup, toplevel, offload, other) = (Id::new(), Id::new(), Id::new(), Id::new());
        let ids = [popup.clone(), toplevel.clone(), offload.clone(), other];
        let tree = [toplevel.clone(), offload];
        assert_eq!(back_most(&ids, &tree), Some(2), "beneath the subsurface");
        // Without a subsurface it stays under the toplevel's own element.
        assert_eq!(back_most(&ids, &[toplevel]), Some(1));
        // A client's own region has no tree: per-surface placement.
        assert_eq!(back_most(&ids, &[]), None);
    }

    #[test]
    fn grain_stays_within_half_a_step() {
        for i in 0..=1000 {
            let g = grain(i as f32 / 1000.0);
            assert!((-0.5..=0.5).contains(&g), "{g}");
        }
    }

    use super::*;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> PhysicalRect {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    fn behind(rects: Vec<PhysicalRect>, radius: f32) -> Behind {
        Behind {
            brightness: 1.0,
            effects: EffectParams::default(),
            index: 0,
            rects,
            radius,
            alpha: 1.0,
        }
    }

    #[test]
    fn samples_reach_twice_the_radius_past_the_region() {
        assert_eq!(sample_padding(24.0), 48);
        assert_eq!(sample_padding(24.0 * 1.25), 60);
        let blur = behind(vec![rect(100, 100, 50, 20), rect(100, 200, 10, 10)], 24.0);
        assert_eq!(blur.sample(), Some(rect(52, 52, 146, 206)));
        assert_eq!(behind(Vec::new(), 24.0).sample(), None);
    }

    #[test]
    fn region_edges_cover_the_pixels_whose_centres_mutters_quads_hold() {
        let logical = |x, y, w, h| Rectangle::<i32, Logical>::new((x, y).into(), (w, h).into());
        // GTK 4.24's rounded region is a rectangle per corner row. At
        // 125% row 42 starts at 52.5, on the centre of pixel 52, so the
        // pixel is row 42's (rounding gave it to the narrower row 41),
        // and x 38 at 47.5 starts at pixel 47.
        let window = rect(0, 0, 600, 400);
        assert_eq!(
            frame_rects(
                &[logical(43, 41, 394, 1), logical(38, 42, 404, 1)],
                window,
                1.25,
                1.25
            ),
            vec![rect(54, 51, 492, 1), rect(47, 52, 505, 2)],
        );
        // At 150% every odd edge is a half pixel.
        assert_eq!(
            frame_rects(
                &[logical(43, 16, 394, 1)],
                rect(600, 384, 720, 480),
                1.5,
                1.5
            ),
            vec![rect(664, 408, 591, 1)],
        );
        // Integer scales are unchanged, and the window clips.
        assert_eq!(
            frame_rects(
                &[logical(-10, 16, 500, 288)],
                rect(720, 456, 480, 320),
                1.0,
                1.0
            ),
            vec![rect(720, 472, 480, 288)],
        );
    }

    #[test]
    fn downscaling_follows_clutter_blur() {
        // sigma 12 > 6: halve while both sides stay over 256.
        assert_eq!(downscale_factor(1000.0, 800.0, 24.0), 2.0);
        assert_eq!(downscale_factor(200.0, 800.0, 24.0), 1.0);
        assert_eq!(downscale_factor(4000.0, 4000.0, 96.0), 8.0);
        assert_eq!(downscale_factor(4000.0, 4000.0, 12.0), 1.0);
    }

    #[test]
    fn damage_touching_a_sample_repaints_all_of_it() {
        let output = rect(0, 0, 1280, 800);
        // Region 200x100 at (300, 300): samples (252, 252) 296x196.
        let blurs = [behind(vec![rect(300, 300, 200, 100)], 24.0)];
        // Damage away from the sample: untouched, nothing to redo.
        let far = vec![rect(0, 0, 10, 10)];
        assert_eq!(expand_damage(far.clone(), &blurs, output), far);
        // A clock ticking under the padding repaints the whole sample.
        let near = vec![rect(260, 260, 4, 4)];
        let expanded = expand_damage(near, &blurs, output);
        assert!(expanded.contains(&rect(252, 252, 296, 196)), "{expanded:?}");
        // Clamped to the output.
        let edge = [behind(vec![rect(0, 0, 20, 20)], 24.0)];
        let expanded = expand_damage(vec![rect(0, 0, 1, 1)], &edge, output);
        assert!(expanded.contains(&rect(0, 0, 68, 68)), "{expanded:?}");
        // One blur's sample reaching another's takes both.
        let chained = [
            behind(vec![rect(100, 100, 10, 10)], 24.0),
            behind(vec![rect(200, 100, 10, 10)], 24.0),
        ];
        let expanded = expand_damage(vec![rect(55, 105, 1, 1)], &chained, output);
        assert!(expanded.contains(&rect(52, 52, 106, 106)), "{expanded:?}");
        assert!(expanded.contains(&rect(152, 52, 106, 106)), "{expanded:?}");
        // No blur: the damage as it was.
        assert_eq!(expand_damage(far.clone(), &[], output), far);
    }

    /// Headless GL: surfaceless EGL, or `None` when this machine has
    /// none (the test skips instead of failing), like Night Light's.
    #[cfg(feature = "drm")]
    fn headless_renderer() -> Option<smithay::backend::renderer::gles::GlesRenderer> {
        use smithay::backend::egl::native::EGLSurfacelessDisplay;
        use smithay::backend::egl::{EGLContext, EGLDisplay};
        let display = unsafe { EGLDisplay::new(EGLSurfacelessDisplay) }.ok()?;
        let context = EGLContext::new(&display).ok()?;
        unsafe { smithay::backend::renderer::gles::GlesRenderer::new(context) }.ok()
    }

    /// What a frame of `size` (buffer pixels) under `transform` reads
    /// back: 4 px black and white stripes (sharp edges everywhere), then
    /// the blur over `blur` (frame pixels) at `radius` and `alpha`, then
    /// `mark` filled red. RGBA per buffer pixel.
    #[cfg(feature = "drm")]
    #[allow(clippy::too_many_arguments)]
    fn draw(
        renderer: &mut smithay::backend::renderer::gles::GlesRenderer,
        size: (i32, i32),
        transform: smithay::utils::Transform,
        blur: &[PhysicalRect],
        radius: f32,
        alpha: f32,
        mark: Option<PhysicalRect>,
    ) -> Vec<u8> {
        use smithay::backend::allocator::Fourcc;
        use smithay::backend::renderer::{Bind, Color32F, ExportMem, Frame, Offscreen, Renderer};
        use smithay::utils::{Buffer, Size};
        let buffer: Size<i32, Buffer> = size.into();
        let mut target: smithay::backend::renderer::gles::GlesTexture =
            renderer.create_buffer(Fourcc::Abgr8888, buffer).unwrap();
        let mut bound = renderer.bind(&mut target).unwrap();
        {
            let mut frame = renderer.render(&mut bound, size.into(), transform).unwrap();
            let frame_size = transform.transform_size(Size::<i32, Physical>::from(size));
            let full = Rectangle::from_size(frame_size);
            frame.clear(Color32F::BLACK, &[full]).unwrap();
            let stripes: Vec<PhysicalRect> = (0..frame_size.w)
                .step_by(8)
                .map(|x| rect(x, 0, 4, frame_size.h))
                .collect();
            frame
                .clear(Color32F::new(1.0, 1.0, 1.0, 1.0), &stripes)
                .unwrap();
            draw_behind(
                &mut frame,
                blur,
                radius,
                alpha,
                1.0,
                &EffectParams::default(),
                full,
            )
            .unwrap();
            if let Some(mark) = mark {
                Frame::draw_solid(&mut frame, full, &[mark], Color32F::new(1.0, 0.0, 0.0, 1.0))
                    .unwrap();
            }
            let _ = frame.finish().unwrap();
        }
        let mapping = renderer
            .copy_framebuffer(&bound, Rectangle::from_size(buffer), Fourcc::Abgr8888)
            .unwrap();
        renderer.map_texture(&mapping).unwrap().to_vec()
    }

    /// Buffer pixels where `a` and `b` differ.
    #[cfg(feature = "drm")]
    fn changed(a: &[u8], b: &[u8]) -> Vec<usize> {
        a.chunks(4)
            .zip(b.chunks(4))
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .map(|(i, _)| i)
            .collect()
    }

    /// The blur pass on the GPU: under the region, what was drawn before
    /// (sharp stripes) comes out smoothed to an even grey; every pixel
    /// outside the region is bit-identical, and without a region (or at
    /// opacity 0) the frame is identical. Rotated targets put the blur
    /// exactly where Smithay draws the same frame rectangle; a large
    /// sample takes clutter-blur's downscaled path.
    #[cfg(feature = "drm")]
    #[test]
    fn blur_smooths_what_is_behind_the_region_and_nothing_else() {
        use smithay::utils::Transform;
        let Some(mut renderer) = headless_renderer() else {
            eprintln!("background blur GL test skipped: no surfaceless EGL");
            return;
        };
        let cases = [
            ((160, 120), Transform::Normal, rect(40, 30, 64, 48), 8.0),
            ((160, 120), Transform::_90, rect(30, 40, 48, 64), 8.0),
            ((160, 120), Transform::Flipped180, rect(40, 30, 64, 48), 8.0),
            // Sample 496x396 at sigma 12: downscaled by 2.
            ((640, 480), Transform::Normal, rect(120, 90, 400, 300), 24.0),
        ];
        for (size, transform, region, radius) in cases {
            let label = format!("{size:?} {transform:?}");
            let sharp = draw(&mut renderer, size, transform, &[], radius, 1.0, None);
            // Control: no region, or an invisible surface, draws nothing.
            assert_eq!(
                draw(&mut renderer, size, transform, &[], radius, 1.0, None),
                sharp,
                "{label}"
            );
            assert_eq!(
                draw(&mut renderer, size, transform, &[region], radius, 0.0, None),
                sharp,
                "{label}"
            );
            // Where the frame rectangle lands in the buffer.
            let marked = draw(
                &mut renderer,
                size,
                transform,
                &[],
                radius,
                1.0,
                Some(region),
            );
            let inside = changed(&sharp, &marked);
            let area = (region.size.w * region.size.h) as usize;
            assert_eq!(inside.len(), area, "{label}");
            let blurred = draw(&mut renderer, size, transform, &[region], radius, 1.0, None);
            assert_eq!(
                changed(&sharp, &blurred),
                inside,
                "{label}: only the region changes"
            );
            // Sharp black and white become an even grey.
            for &i in &inside {
                let before = &sharp[i * 4..i * 4 + 4];
                assert!(
                    before[..3] == [0, 0, 0] || before[..3] == [255, 255, 255],
                    "{label}: {before:?}"
                );
                let pixel = &blurred[i * 4..i * 4 + 4];
                for channel in &pixel[..3] {
                    assert!(
                        (i32::from(*channel) - 128).abs() <= 16,
                        "{label}: pixel {i} = {pixel:?}"
                    );
                }
                assert_eq!(pixel[3], 255, "{label}");
            }
        }
        // Release the GL context before the surfaceless display drops.
        drop(renderer);
    }

    /// A grey 64x64 frame through `draw_behind` with `effects`: the centre
    /// pixel (RGBA in memory).
    #[cfg(feature = "drm")]
    fn draw_tinted(
        renderer: &mut smithay::backend::renderer::gles::GlesRenderer,
        grey: f32,
        effects: &EffectParams,
    ) -> [u8; 4] {
        use smithay::backend::allocator::Fourcc;
        use smithay::backend::renderer::{Bind, Color32F, ExportMem, Frame, Offscreen, Renderer};
        use smithay::utils::{Buffer, Size, Transform};
        let buffer: Size<i32, Buffer> = (64, 64).into();
        let mut target: smithay::backend::renderer::gles::GlesTexture =
            renderer.create_buffer(Fourcc::Abgr8888, buffer).unwrap();
        let mut bound = renderer.bind(&mut target).unwrap();
        {
            let mut frame = renderer
                .render(&mut bound, (64, 64).into(), Transform::Normal)
                .unwrap();
            let full = rect(0, 0, 64, 64);
            frame
                .clear(Color32F::new(grey, grey, grey, 1.0), &[full])
                .unwrap();
            draw_behind(&mut frame, &[full], 8.0, 1.0, 1.0, effects, full).unwrap();
            let _ = frame.finish().unwrap();
        }
        let mapping = renderer
            .copy_framebuffer(&bound, Rectangle::from_size(buffer), Fourcc::Abgr8888)
            .unwrap();
        let bytes = renderer.map_texture(&mapping).unwrap().to_vec();
        let offset = (32 * 64 + 32) * 4;
        [
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]
    }

    /// The composite's colour tint on the GPU: the default leaves grey
    /// grey, Normal red paints red, Multiply black paints black.
    #[cfg(feature = "drm")]
    #[test]
    fn a_colour_tint_draws_through_the_composite() {
        let Some(mut renderer) = headless_renderer() else {
            eprintln!("background blur GL test skipped: no surfaceless EGL");
            return;
        };
        let grey = draw_tinted(&mut renderer, 0.5, &EffectParams::default());
        let spread = grey[..3].iter().max().unwrap() - grey[..3].iter().min().unwrap();
        assert!(spread <= 3, "default tinted the grey: {grey:?}");
        let red = draw_tinted(
            &mut renderer,
            0.5,
            &EffectParams {
                color: [1.0, 0.0, 0.0, 1.0],
                blend_mode: 0,
                ..EffectParams::default()
            },
        );
        assert!(
            red[0] >= 250 && red[1] <= 5 && red[2] <= 5,
            "Normal red drew {red:?}"
        );
        let black = draw_tinted(
            &mut renderer,
            0.5,
            &EffectParams {
                color: [0.0, 0.0, 0.0, 1.0],
                blend_mode: 1,
                ..EffectParams::default()
            },
        );
        assert!(
            black[0] <= 5 && black[1] <= 5 && black[2] <= 5,
            "Multiply black drew {black:?}"
        );
        // Release the GL context before the surfaceless display drops.
        drop(renderer);
    }

    /// Every blend mode through the shader, against [`apply_color`]: a
    /// wrong GLSL formula for any mode fails here, not only in the Rust
    /// mirror. The backdrop is 102/255 grey (exact in 8 bits) with no
    /// grain, and the tint has three different channels so each mode
    /// gives a distinct colour.
    #[cfg(feature = "drm")]
    #[test]
    fn every_blend_mode_matches_the_reference_on_the_gpu() {
        let Some(mut renderer) = headless_renderer() else {
            eprintln!("background blur GL test skipped: no surfaceless EGL");
            return;
        };
        let backdrop = 102.0 / 255.0;
        let tint = [0.75, 0.25, 0.55];
        let mut cases: Vec<(u32, u32, f32)> = (0..BLEND_MODES).map(|m| (m, m, 1.0)).collect();
        // Partial alpha exercises the mix; an unsupported index draws as Normal.
        cases.extend([(0, 0, 0.5), (1, 1, 0.5), (11, 11, 0.3), (99, 0, 1.0)]);
        for (mode, reference_mode, alpha) in cases {
            let drawn = draw_tinted(
                &mut renderer,
                backdrop,
                &EffectParams {
                    noise: 0.0,
                    color: [tint[0], tint[1], tint[2], alpha],
                    blend_mode: mode,
                    ..EffectParams::default()
                },
            );
            let expected = apply_color(
                reference_mode,
                [backdrop; 3],
                [tint[0], tint[1], tint[2], alpha],
            );
            for channel in 0..3 {
                let want = expected[channel] * 255.0;
                assert!(
                    (f32::from(drawn[channel]) - want).abs() <= 2.0,
                    "mode {mode} alpha {alpha}: channel {channel} drew {drawn:?}, \
                     reference {expected:?}"
                );
            }
        }
        // Release the GL context before the surfaceless display drops.
        drop(renderer);
    }

    #[cfg(feature = "drm")]
    #[test]
    fn fp16_blur_preserves_negative_and_above_one_channels_after_sdr_cache_use() {
        use smithay::backend::allocator::Fourcc;
        use smithay::backend::renderer::{Bind, Color32F, Frame, Offscreen, Renderer};
        use smithay::utils::Transform;
        let Some(mut renderer) = headless_renderer() else {
            eprintln!("UNSUPPORTED: FP16 blur test requires surfaceless EGL");
            return;
        };
        // Populate all three intermediates as 8-bit first. Their precision
        // must be replaced, even if the HDR sample has exactly the same size.
        let _ = draw(
            &mut renderer,
            (64, 64),
            Transform::Normal,
            &[rect(0, 0, 64, 64)],
            8.0,
            1.0,
            None,
        );
        let target: Result<smithay::backend::renderer::gles::GlesTexture, _> =
            renderer.create_buffer(Fourcc::Abgr16161616f, (64, 64).into());
        let Ok(mut target) = target else {
            eprintln!("UNSUPPORTED: device cannot allocate an FP16 scene framebuffer");
            return;
        };
        let mut bound = renderer.bind(&mut target).unwrap();
        let mut frame = renderer
            .render(&mut bound, (64, 64).into(), Transform::Normal)
            .unwrap();
        // Do not run the 4x4 admission probe between the SDR warmup and
        // this draw: equal-size target reuse must be tested by precision,
        // not accidentally forced by a different intermediate size.
        let full = rect(0, 0, 64, 64);
        let source = [-0.25f32, 1.5, 2.0];
        frame.clear(Color32F::BLACK, &[full]).unwrap();
        frame
            .draw_solid(
                full,
                &[full],
                Color32F::new(source[0], source[1], source[2], 1.0),
            )
            .unwrap();
        draw_behind(
            &mut frame,
            &[full],
            8.0,
            1.0,
            1.0,
            &EffectParams::default(),
            full,
        )
        .unwrap();
        let mut pixel = [0.0f32; 4];
        frame
            .with_context(|gl| unsafe {
                gl.ReadPixels(
                    32,
                    32,
                    1,
                    1,
                    ffi::RGBA,
                    ffi::FLOAT,
                    pixel.as_mut_ptr().cast(),
                );
                assert_eq!(gl.GetError(), ffi::NO_ERROR, "FP16 readback failed");
            })
            .unwrap();
        let luma = source[0] * 0.299 + source[1] * 0.587 + source[2] * 0.114;
        for channel in 0..3 {
            let expected = luma + (source[channel] - luma) * BLUR_SATURATION;
            assert!(
                (pixel[channel] - expected).abs() < 0.03,
                "HDR channel clipped/quantized: {pixel:?}, expected {expected}"
            );
        }
        assert!(
            pixel[0] < 0.0 && pixel[1] > 1.0 && pixel[2] > 1.0,
            "{pixel:?}"
        );
        frame.finish().unwrap().wait().unwrap();
        drop(bound);
        // Feed the actual blurred FP16 scene to the production final
        // BT.2020/PQ pass, not a second copy of the unblurred source.
        let mut hdr = crate::color_output::HdrBuffer::new(&mut renderer, (64, 64).into()).unwrap();
        std::mem::swap(&mut hdr.texture, &mut target);
        let mut encoded: smithay::backend::renderer::gles::GlesTexture = renderer
            .create_buffer(Fourcc::Abgr2101010, (64, 64).into())
            .unwrap();
        let mut bound = renderer.bind(&mut encoded).unwrap();
        let mut frame = renderer
            .render(&mut bound, (64, 64).into(), Transform::Normal)
            .unwrap();
        hdr.present(&mut frame).unwrap();
        frame.finish().unwrap().wait().unwrap();
        use smithay::backend::renderer::ExportMem;
        let mapping = renderer
            .copy_framebuffer(
                &bound,
                Rectangle::from_size((64, 64).into()),
                Fourcc::Abgr2101010,
            )
            .unwrap();
        let bytes = renderer.map_texture(&mapping).unwrap();
        let offset = (32 * 64 + 32) * 4;
        let packed = u32::from_ne_bytes(bytes[offset..offset + 4].try_into().unwrap());
        let actual = [packed & 1023, (packed >> 10) & 1023, (packed >> 20) & 1023];
        let output =
            crate::color_state::ColorState::params(crate::color_state::hdr_output_params());
        let encode = crate::color_state::transform(&hdr.blending, &output).unwrap();
        let expected = encode.apply(pixel);
        for channel in 0..3 {
            assert!(
                (actual[channel] as f32 / 1023.0 - expected[channel]).abs() <= 3.0 / 1023.0,
                "blurred FP16 scene was not encoded once into PQ: {actual:?} != {expected:?}"
            );
        }
        eprintln!("HDR_BLUR_FP16_PQ scene={pixel:?} ten_bit={actual:?}");
        drop(bound);
        // And restore the original SDR path and clamp after the FP16 frame.
        let _ = draw(
            &mut renderer,
            (64, 64),
            Transform::Normal,
            &[full],
            8.0,
            1.0,
            None,
        );
    }
}
