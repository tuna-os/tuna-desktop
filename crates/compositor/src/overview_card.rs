//! The overview's workspace card as drawn: its picture clipped to the
//! frame's corner radius by a texture shader, over GNOME's shadow drawn
//! nine-sliced at its own size, so neither scales with the card (#1111).

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::memory::{
    MemoryRenderBuffer, MemoryRenderBufferRenderElement,
};
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement};
use smithay::backend::renderer::gles::{
    GlesError, GlesFrame, GlesRenderer, GlesTexProgram, Uniform, UniformName, UniformType,
};
use smithay::backend::renderer::utils::{CommitCounter, DamageSet, OpaqueRegions};
use smithay::utils::{Buffer, Logical, Physical, Point, Rectangle, Scale, Size, Transform};
use tuna_wallpaper::{ShadowSlices, SHADOW_STRETCH};

/// Where a clip shader is built into another texture program: before it
/// writes its colour.
const OUTPUT: &str = "gl_FragColor";

/// The clip's declarations and body, spliced into a texture program.
/// The coverage is `tuna_wallpaper`'s anti-aliased rounded rectangle.
const CLIP_UNIFORMS: &str = "uniform vec2 clip_space;\nuniform vec2 clip_origin;\nuniform vec2 clip_size;\nuniform float clip_radius;\nvoid main() {";
const CLIP: &str =
    "vec2 q = abs(v_coords * clip_space - clip_origin - clip_size * 0.5) - (clip_size * 0.5 - vec2(clip_radius));
    float outside = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - clip_radius;
    color *= clamp(0.5 - outside, 0.0, 1.0);
    ";

/// A window's clip ([`window_clip_program`]), in place of the shader's
/// texture sample, so dim and tint apply to what it returns. Only the
/// wedges between the frame's square corners and their arcs change; what
/// lies outside the frame (the client's shadow) is kept.
///
/// A corner the client rounds itself is left as drawn: 3.5 px in from
/// each edge of a 15 px corner it has under half the alpha of its content
/// at the arc's centre, which a square corner, or one under about 12 px,
/// does not. Such a corner's wedge is capped at the alpha the arc's
/// coverage leaves over the shadow just past the corner, fading to that
/// shadow. A texture without alpha has neither: `window_cover` cuts it at
/// the end. What it samples around a corner is within
/// [`CORNER_SAMPLE_REACH`] of its [`corner_squares`].
const WINDOW_TEXEL: &str = r#"float window_cover = 1.0;
vec4 window_sample(vec2 at, vec4 outside) {
    vec2 uv = (at + clip_size * 0.5 + clip_origin) / clip_space;
    if (uv != clamp(uv, 0.0, 1.0)) {
        return outside;
    }
    return texture2D(tex, uv);
}
vec4 window_texel() {
    vec4 color = texture2D(tex, v_coords);
    vec2 extent = clip_size * 0.5;
    vec2 from = v_coords * clip_space - clip_origin - extent;
    vec2 q = abs(from) - (extent - vec2(clip_radius));
    if (q.x <= 0.0 || q.y <= 0.0 || abs(from.x) >= extent.x || abs(from.y) >= extent.y) {
        return color;
    }
    float cover = clamp(0.5 - (length(q) - clip_radius), 0.0, 1.0);
#if defined(NO_ALPHA)
    window_cover = cover;
    return color;
#else
    vec2 side = sign(from);
    float near = window_sample(side * (extent - vec2(clip_radius * 0.23)), vec4(1.0)).a;
    float content = window_sample(side * (extent - vec2(clip_radius)), vec4(0.0)).a;
    if (near < 0.5 * content) {
        return color;
    }
    vec4 under = window_sample(side * (extent + vec2(1.5)), vec4(0.0));
    float allowed = mix(under.a, 1.0, cover);
    if (color.a <= allowed) {
        return color;
    }
    return mix(under, color, (allowed - under.a) / (color.a - under.a));
#endif
}
"#;

/// How far outside a corner's square, in drawn pixels, the window clip
/// samples: the shadow 1.5 px past it, and the texel filtered with that.
pub(crate) const CORNER_SAMPLE_REACH: i32 = 3;

/// `shader` with its texture sample clipped as a window's is.
fn window_clipped(shader: &str) -> Option<String> {
    const SAMPLE: &str = "vec4 color = texture2D(tex, v_coords);";
    let main = shader.find("void main() {")?;
    let (head, body) = shader.split_at(main);
    let output = body.rfind(OUTPUT)?;
    body.find(SAMPLE)?;
    let head = head.replace(
        "precision mediump float;",
        "#ifdef GL_FRAGMENT_PRECISION_HIGH\nprecision highp float;\n#else\nprecision mediump float;\n#endif",
    );
    let uniforms = CLIP_UNIFORMS.trim_end_matches("void main() {");
    Some(format!(
        "{head}{uniforms}{WINDOW_TEXEL}{}color *= window_cover;\n    {}",
        body[..output].replace(SAMPLE, "vec4 color = window_texel();"),
        &body[output..]
    ))
}

/// The plain clip program's base: Smithay's default texture shader.
const PLAIN: &str = r#"#version 100
//_DEFINES_
#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif
precision mediump float;
#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif
uniform float alpha;
varying vec2 v_coords;
#if defined(DEBUG_FLAGS)
uniform float tint;
#endif
void main() {
    vec4 color = texture2D(tex, v_coords);
#if defined(NO_ALPHA)
    color = vec4(color.rgb, 1.0) * alpha;
#else
    color = color * alpha;
#endif
#if defined(DEBUG_FLAGS)
    if (tint == 1.0) color = vec4(0.0,0.2,0.0,0.2) + color * 0.8;
#endif
    gl_FragColor = color;
}"#;

/// `shader` with the rounded clip applied to the colour it writes, at
/// high precision where the GPU has it (card pixel coordinates).
fn clipped(shader: &str) -> Option<String> {
    let main = shader.find("void main() {")?;
    let output = shader.rfind(OUTPUT)?;
    if output < main {
        return None;
    }
    let head = shader[..main].replace(
        "precision mediump float;",
        "#ifdef GL_FRAGMENT_PRECISION_HIGH\nprecision highp float;\n#else\nprecision mediump float;\n#endif",
    );
    let body = &shader[main + "void main() {".len()..output];
    Some(format!(
        "{head}{CLIP_UNIFORMS}{body}{CLIP}{}",
        &shader[output..]
    ))
}

/// Compile `shader` with the rounded clip; `uniforms` are its own.
pub fn clip_program(
    renderer: &mut GlesRenderer,
    shader: &str,
    uniforms: Vec<UniformName<'static>>,
) -> Option<GlesTexProgram> {
    compile_clip(renderer, &clipped(shader)?, uniforms)
}

/// [`clip_program`] for a window: see [`WINDOW_TEXEL`].
pub fn window_clip_program(
    renderer: &mut GlesRenderer,
    shader: &str,
    uniforms: Vec<UniformName<'static>>,
) -> Option<GlesTexProgram> {
    compile_clip(renderer, &window_clipped(shader)?, uniforms)
}

fn compile_clip(
    renderer: &mut GlesRenderer,
    source: &str,
    mut uniforms: Vec<UniformName<'static>>,
) -> Option<GlesTexProgram> {
    uniforms.push(UniformName::new("clip_space", UniformType::_2f));
    uniforms.push(UniformName::new("clip_origin", UniformType::_2f));
    uniforms.push(UniformName::new("clip_size", UniformType::_2f));
    uniforms.push(UniformName::new("clip_radius", UniformType::_1f));
    renderer
        .compile_custom_texture_shader(source, &uniforms)
        .map_err(|e| eprintln!("tuna-compositor: overview card clip shader unavailable: {e}"))
        .ok()
}

struct Cached(Option<GlesTexProgram>);

/// The untinted clip program, compiled once per renderer. `None` when it
/// does not compile: the card is then drawn as one baked picture.
pub fn program(renderer: &mut GlesRenderer) -> Option<GlesTexProgram> {
    if let Some(p) = renderer.egl_context().user_data().get::<Cached>() {
        return p.0.clone();
    }
    let p = clip_program(renderer, PLAIN, Vec::new());
    renderer
        .egl_context()
        .user_data()
        .insert_if_missing(|| Cached(p.clone()));
    p
}

struct CachedWindow(Option<GlesTexProgram>);

/// The untinted window clip program, compiled once per renderer.
pub fn window_program(renderer: &mut GlesRenderer) -> Option<GlesTexProgram> {
    if let Some(p) = renderer.egl_context().user_data().get::<CachedWindow>() {
        return p.0.clone();
    }
    let p = window_clip_program(renderer, PLAIN, Vec::new());
    renderer
        .egl_context()
        .user_data()
        .insert_if_missing(|| CachedWindow(p.clone()));
    p
}

/// Where a window's clip lies, in the pixels of the drawn quad: the size
/// the texture coordinates span, and the frame rectangle in it. A negative
/// height is a buffer stored upside down.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipArea {
    pub space: [f32; 2],
    pub origin: [f32; 2],
    pub size: [f32; 2],
}

impl ClipArea {
    /// The frame `part` of a picture of `space` pixels.
    pub fn part(space: Size<i32, Physical>, part: Rectangle<i32, Physical>) -> Self {
        Self {
            space: [space.w as f32, space.h as f32],
            origin: [part.loc.x as f32, part.loc.y as f32],
            size: [part.size.w as f32, part.size.h as f32],
        }
    }

    pub fn uniforms(&self, radius: f32) -> [Uniform<'static>; 4] {
        [
            Uniform::new("clip_space", self.space),
            Uniform::new("clip_origin", self.origin),
            Uniform::new("clip_size", self.size),
            Uniform::new("clip_radius", radius),
        ]
    }
}

/// The squares of `frame` that rounding it to `radius` leaves see-through:
/// its four corners, or all of it when it is too small to have others.
pub(crate) fn corner_squares(
    frame: Rectangle<i32, Physical>,
    radius: f32,
) -> Vec<Rectangle<i32, Physical>> {
    // A pixel past the radius: the anti-aliased rim.
    let r = radius.ceil() as i32 + 1;
    let (x, y, w, h) = (frame.loc.x, frame.loc.y, frame.size.w, frame.size.h);
    if 2 * r >= w || 2 * r >= h {
        return vec![frame];
    }
    [
        (x, y),
        (x + w - r, y),
        (x, y + h - r),
        (x + w - r, y + h - r),
    ]
    .into_iter()
    .map(|at| Rectangle::new(at.into(), (r, r).into()))
    .collect()
}

/// The clip uniforms of a card of `size` output pixels rounded to `radius`.
pub fn clip_uniforms(size: Size<i32, Physical>, radius: f32) -> [Uniform<'static>; 4] {
    part_clip_uniforms(size, Rectangle::from_size(size), radius)
}

/// The clip uniforms of a picture of `space` pixels clipped to the rounded
/// rectangle `part` of it.
pub fn part_clip_uniforms(
    space: Size<i32, Physical>,
    part: Rectangle<i32, Physical>,
    radius: f32,
) -> [Uniform<'static>; 4] {
    let size = part.size;
    [
        Uniform::new("clip_space", [space.w as f32, space.h as f32]),
        Uniform::new("clip_origin", [part.loc.x as f32, part.loc.y as f32]),
        Uniform::new("clip_size", [size.w as f32, size.h as f32]),
        Uniform::new("clip_radius", radius),
    ]
}

/// The parts of a `w` x `h` card rounded to `radius` that stay opaque:
/// all of it square, else the cross between its corners.
pub(crate) fn opaque_cross(w: i32, h: i32, radius: f32) -> Vec<Rectangle<i32, Physical>> {
    let whole = Rectangle::from_size((w, h).into());
    if radius <= 0.0 {
        return vec![whole];
    }
    // A pixel past the radius: the anti-aliased rim.
    let r = radius.ceil() as i32 + 1;
    if 2 * r >= w || 2 * r >= h {
        return Vec::new();
    }
    vec![
        Rectangle::new((0, r).into(), (w, h - 2 * r).into()),
        Rectangle::new((r, 0).into(), (w - 2 * r, r).into()),
        Rectangle::new((r, h - r).into(), (w - 2 * r, r).into()),
    ]
}

/// The clip one element is drawn with.
#[derive(Debug)]
pub struct Clip {
    pub program: GlesTexProgram,
    pub radius: f32,
    pub alpha: f32,
}

/// One element under the windows: a wallpaper copy, a card's picture or
/// a piece of its shadow.
#[derive(Debug)]
pub struct BackdropElement {
    element: MemoryRenderBufferRenderElement<GlesRenderer>,
    clip: Option<Clip>,
    shadow: bool,
    /// Nothing is drawn above this output row.
    ceiling: Option<i32>,
}

impl From<MemoryRenderBufferRenderElement<GlesRenderer>> for BackdropElement {
    fn from(element: MemoryRenderBufferRenderElement<GlesRenderer>) -> Self {
        Self {
            element,
            clip: None,
            shadow: false,
            ceiling: None,
        }
    }
}

impl BackdropElement {
    /// A card's picture, drawn through `clip`. The picture is opaque.
    pub fn clipped(element: MemoryRenderBufferRenderElement<GlesRenderer>, clip: Clip) -> Self {
        Self {
            element,
            clip: Some(clip),
            shadow: false,
            ceiling: None,
        }
    }

    /// Whether this is a piece of a card's shadow.
    pub fn is_shadow(&self) -> bool {
        self.shadow
    }

    /// Draw nothing of it above the output row `ceiling`. The picture and
    /// its corners stay where they are.
    pub fn below(self, ceiling: Option<i32>) -> Self {
        Self { ceiling, ..self }
    }

    /// The clip it is drawn through.
    pub fn clip(&self) -> Option<&Clip> {
        self.clip.as_ref()
    }
}

impl Element for BackdropElement {
    fn id(&self) -> &Id {
        self.element.id()
    }
    fn current_commit(&self) -> CommitCounter {
        self.element.current_commit()
    }
    fn location(&self, scale: Scale<f64>) -> Point<i32, Physical> {
        self.element.location(scale)
    }
    fn src(&self) -> Rectangle<f64, Buffer> {
        self.element.src()
    }
    fn transform(&self) -> Transform {
        self.element.transform()
    }
    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.element.geometry(scale)
    }
    fn damage_since(
        &self,
        scale: Scale<f64>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        self.element.damage_since(scale, commit)
    }
    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        let geometry = self.geometry(scale);
        let regions: Vec<_> = match &self.clip {
            None => self.element.opaque_regions(scale).into_iter().collect(),
            Some(clip) if clip.alpha < 1.0 => Vec::new(),
            Some(clip) => opaque_cross(geometry.size.w, geometry.size.h, clip.radius),
        };
        // What the ceiling cuts off hides nothing beneath.
        under(&regions, self.ceiling, geometry.loc.y)
            .into_iter()
            .collect()
    }
    fn alpha(&self) -> f32 {
        self.element.alpha()
    }
    fn kind(&self) -> Kind {
        self.element.kind()
    }
}

impl RenderElement<GlesRenderer> for BackdropElement {
    /// A clipped card replaces the frame's texture program for its draw
    /// and leaves none: a caller with its own override (a tinted frame)
    /// draws it through [`Tinted`].
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError> {
        let damage = &under(damage, self.ceiling, dst.loc.y);
        if damage.is_empty() {
            return Ok(());
        }
        let Some(clip) = self.clip.as_ref().filter(|c| c.radius > 0.0) else {
            return self.element.draw(frame, src, dst, damage, opaque_regions);
        };
        frame.override_default_tex_program(
            clip.program.clone(),
            clip_uniforms(dst.size, clip.radius).to_vec(),
        );
        let drawn = self.element.draw(frame, src, dst, damage, opaque_regions);
        frame.clear_tex_program_override();
        drawn
    }
}

/// A [`BackdropElement`] in a frame drawn through the wellbeing and
/// Night Light program: a clipped card takes that program's clipped
/// form, and the frame's override is put back after it.
pub struct Tinted<'a> {
    pub element: &'a BackdropElement,
    pub tint: Option<&'a crate::wellbeing_effects::FrameColor>,
}

impl Element for Tinted<'_> {
    fn id(&self) -> &Id {
        self.element.id()
    }
    fn current_commit(&self) -> CommitCounter {
        self.element.current_commit()
    }
    fn src(&self) -> Rectangle<f64, Buffer> {
        self.element.src()
    }
    fn transform(&self) -> Transform {
        self.element.transform()
    }
    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.element.geometry(scale)
    }
    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        self.element.opaque_regions(scale)
    }
    fn alpha(&self) -> f32 {
        self.element.alpha()
    }
}

impl RenderElement<GlesRenderer> for Tinted<'_> {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError> {
        let Some(tint) = self.tint else {
            return self.element.draw(frame, src, dst, damage, opaque_regions);
        };
        // The draws below bypass the element's own, which cuts at its
        // ceiling.
        let damage = &under(damage, self.element.ceiling, dst.loc.y);
        if damage.is_empty() {
            return Ok(());
        }
        let clip = self.element.clip().filter(|c| c.radius > 0.0);
        let Some((clip, program)) = clip.zip(tint.clip_program.as_ref()) else {
            return self
                .element
                .element
                .draw(frame, src, dst, damage, opaque_regions);
        };
        let mut uniforms = tint.uniforms(1.0);
        uniforms.extend(clip_uniforms(dst.size, clip.radius));
        frame.override_default_tex_program(program.clone(), uniforms);
        let drawn = self
            .element
            .element
            .draw(frame, src, dst, damage, opaque_regions);
        frame.override_default_tex_program(tint.program.clone(), tint.uniforms(1.0));
        drawn
    }
}

/// What of `rects`, relative to an element whose top is the output row
/// `top`, lies on or below the row `ceiling`.
fn under(
    rects: &[Rectangle<i32, Physical>],
    ceiling: Option<i32>,
    top: i32,
) -> Vec<Rectangle<i32, Physical>> {
    let cut_at = ceiling.map_or(0, |ceiling| (ceiling - top).max(0));
    rects
        .iter()
        .filter_map(|rect| {
            let mut rect = *rect;
            let cut = (cut_at - rect.loc.y).max(0);
            rect.loc.y += cut;
            rect.size.h -= cut;
            (rect.size.h > 0).then_some(rect)
        })
        .collect()
}

/// Most output scales whose shadow templates are kept at once.
const MAX_SHADOWS: usize = 8;

/// The shadow template of cards at one output scale.
#[derive(Debug)]
pub struct ShadowBuffer {
    scale_bits: u64,
    buffer: MemoryRenderBuffer,
    margin: i32,
    inner: i32,
}

/// One nine-slice piece: where it draws and what of the template.
type Piece = (Rectangle<i32, Physical>, Rectangle<f64, Logical>);

/// The eight pieces around `card` of a shadow whose template has
/// `margin` and `inner` pixels, drawn `k` times its size. The middle is
/// left out, and the edges end at the card's: the picture covers them.
fn shadow_pieces(card: Rectangle<i32, Physical>, margin: i32, inner: i32, k: f64) -> Vec<Piece> {
    let out = (f64::from(margin) * k).round() as i32;
    let in_x = ((f64::from(inner) * k).round() as i32).min(card.size.w / 2);
    let in_y = ((f64::from(inner) * k).round() as i32).min(card.size.h / 2);
    if out <= 0 || k <= 0.0 {
        return Vec::new();
    }
    let size = 2 * (margin + inner) + SHADOW_STRETCH as i32;
    // Three spans along an axis: destination, template position, length.
    let spans = |start: i32, length: i32, within: i32| {
        let source = f64::from(within) / k;
        let corner = f64::from(margin) + source;
        [
            (start - out, out + within, 0.0, corner),
            (
                start + within,
                length - 2 * within,
                f64::from(margin + inner),
                f64::from(SHADOW_STRETCH),
            ),
            (
                start + length - within,
                within + out,
                f64::from(size) - corner,
                corner,
            ),
        ]
    };
    let columns = spans(card.loc.x, card.size.w, in_x);
    let rows = spans(card.loc.y, card.size.h, in_y);
    let mut pieces = Vec::with_capacity(8);
    for (row, &(mut y, mut h, mut sy, mut sh)) in rows.iter().enumerate() {
        for (column, &(mut x, mut w, mut sx, mut sw)) in columns.iter().enumerate() {
            if row == 1 && column == 1 {
                continue;
            }
            // The straight edges stop at the card.
            if column == 1 {
                let margin = f64::from(margin);
                (h, sh) = (out, margin);
                if row == 2 {
                    (y, sy) = (card.loc.y + card.size.h, f64::from(size) - margin);
                }
            }
            if row == 1 {
                let margin = f64::from(margin);
                (w, sw) = (out, margin);
                if column == 2 {
                    (x, sx) = (card.loc.x + card.size.w, f64::from(size) - margin);
                }
            }
            if w > 0 && h > 0 {
                pieces.push((
                    Rectangle::new((x, y).into(), (w, h).into()),
                    Rectangle::new((sx, sy).into(), (sw, sh).into()),
                ));
            }
        }
    }
    pieces
}

impl ShadowBuffer {
    /// The template for the cards' shadow at output scale `scale`. Every
    /// output shares `cache`, so it keeps one per scale: rebuilding would
    /// blur again each frame and give the shadow a new element id, which
    /// damages an idle overview. Full, it gives up the one unused longest.
    pub fn at(cache: &mut Vec<Self>, scale: f64) -> &Self {
        let kept = cache.iter().position(|c| c.scale_bits == scale.to_bits());
        let shadow = match kept {
            Some(index) => cache.remove(index),
            None => {
                if cache.len() >= MAX_SHADOWS {
                    cache.remove(0);
                }
                Self::new(scale)
            }
        };
        cache.push(shadow);
        &cache[cache.len() - 1]
    }

    /// Blurs the template; `factor` at draw time only stretches it.
    fn new(scale: f64) -> Self {
        let ShadowSlices {
            pixels,
            size,
            margin,
            inner,
        } = crate::overview::card_shadow_template(scale);
        Self {
            scale_bits: scale.to_bits(),
            buffer: MemoryRenderBuffer::from_slice(
                &pixels,
                Fourcc::Argb8888,
                (size as i32, size as i32),
                1,
                Transform::Normal,
                None,
            ),
            margin: margin as i32,
            inner: inner as i32,
        }
    }

    /// The shadow around `card`, `factor` output pixels to the logical
    /// pixel.
    pub fn elements(
        &self,
        renderer: &mut GlesRenderer,
        card: Rectangle<i32, Physical>,
        factor: f64,
        alpha: f32,
    ) -> Vec<BackdropElement> {
        let k = factor / f64::from_bits(self.scale_bits);
        shadow_pieces(card, self.margin, self.inner, k)
            .into_iter()
            .filter_map(|(dst, src)| {
                let element = MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    dst.loc.to_f64(),
                    &self.buffer,
                    Some(alpha),
                    Some(src),
                    Some((dst.size.w, dst.size.h).into()),
                    Kind::Unspecified,
                )
                .ok()?;
                Some(BackdropElement {
                    element,
                    clip: None,
                    shadow: true,
                    ceiling: None,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_above_the_ceiling_is_drawn() {
        let rect = |y, h| Rectangle::<i32, Physical>::new((3, y).into(), (10, h).into());
        let rects = [rect(0, 20), rect(30, 20), rect(0, 5)];
        assert_eq!(under(&rects, None, -10), rects);
        // The element starts 10 rows above the output, the ceiling 40 below
        // its top: rows from 40 of the element on are left.
        assert_eq!(under(&rects, Some(30), -10), [rect(40, 10)]);
        // An element below the ceiling loses nothing.
        assert_eq!(under(&rects, Some(30), 100), rects);
    }

    #[test]
    fn the_clip_splices_into_texture_programs_before_their_output() {
        for shader in [PLAIN, crate::wellbeing_effects::SHADER] {
            let clipped = clipped(shader).unwrap();
            let main = clipped.find("void main() {").unwrap();
            assert!(clipped.find("uniform float clip_radius;").unwrap() < main);
            assert!(clipped.find("color *= clamp").unwrap() > main);
            assert!(clipped.find("color *= clamp").unwrap() < clipped.rfind(OUTPUT).unwrap());
        }
        assert!(clipped("void main() {}").is_none());
    }

    #[test]
    fn rounded_cards_hide_only_what_is_between_their_corners() {
        assert_eq!(
            opaque_cross(100, 80, 0.0),
            [Rectangle::from_size((100, 80).into())]
        );
        for rect in opaque_cross(100, 80, 30.0) {
            let corner = |x: i32, y: i32| !(31..69).contains(&x) && !(31..49).contains(&y);
            assert!(!corner(rect.loc.x, rect.loc.y), "{rect:?}");
        }
        assert!(opaque_cross(60, 40, 30.0).is_empty());
    }

    /// The shadow's margin and corners keep their size whatever the
    /// card's, and only its straight edges stretch.
    #[test]
    fn shadow_geometry_does_not_change_with_the_cards_size() {
        let card = |w, h| Rectangle::new((200, 100).into(), (w, h).into());
        let small = shadow_pieces(card(300, 200), 25, 59, 1.0);
        let large = shadow_pieces(card(1280, 768), 25, 59, 1.0);
        for (pieces, (w, h)) in [(&small, (300, 200)), (&large, (1280, 768))] {
            assert_eq!(pieces.len(), 8);
            // Top-left corner, top edge, left edge.
            assert_eq!(
                pieces[0].0,
                Rectangle::new((175, 75).into(), (84, 84).into())
            );
            assert_eq!(
                pieces[1].0,
                Rectangle::new((259, 75).into(), (w - 118, 25).into())
            );
            assert_eq!(
                pieces[3].0,
                Rectangle::new((175, 159).into(), (25, h - 118).into())
            );
            // The bottom-right corner ends the margin past the card.
            let last = pieces[7].0;
            assert_eq!(last.loc + last.size.to_point(), (225 + w, 125 + h).into());
        }
        // The same template pixels.
        for (a, b) in small.iter().zip(&large) {
            assert_eq!(a.1, b.1);
        }
        // A card too small for two corners still has its margin.
        let tiny = shadow_pieces(card(40, 30), 25, 59, 1.0);
        assert_eq!(tiny[0].0, Rectangle::new((175, 75).into(), (45, 40).into()));
    }
}
