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
//! - Beyond Mutter, a shell part's or application window's style may add
//!   Blur my Shell's effects ([`EffectParams`]): a colour, and a
//!   refraction, Tuna's own lens along the region's edge ([`Refraction`]).
//! - Damage follows `meta_background_blur_expand_redraw_clip`: a repaint
//!   touching a blur's sample area repaints all of it
//!   ([`expand_damage`]), so the blur only ever samples this frame's
//!   pixels, and the scene redraws beneath the surface inside it
//!   (`Occlusion::uncover`; Mutter likewise drops the sample area from the
//!   surface's opaque region).
//! - Beyond Mutter, a blur whose beneath did not change keeps its
//!   blurred result ([`Behind::retain`], [`crate::blur_beneath`]): damage
//!   of the blurred window alone repaints only itself.
//!
//! - Beyond Mutter too, Blur my Shell's static blur (`static-blur`): the
//!   top bar and the dock draw a copy of the wallpaper blurred once
//!   (`Wallpaper::still_element`) instead ([`Behind::still`]). It samples
//!   nothing, so it adds no damage.
//!
//! Window clones (overview previews, Alt+Tab thumbnails) blur too, as
//! Mutter's surface actor paints its blur inside every clone's paint:
//! region and radius scaled with the clone ([`quad_rects`]), sampling
//! what the frame holds beneath the clone. Blur my Shell's whole-window
//! blur is drawn on overview previews only with its `blur-on-overview`
//! ([`clone_targets`]), and never on Alt+Tab thumbnails.
//!
//! Nothing here runs unless a surface has a committed blur region.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};

use crate::background_effect::Blurred;
use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::element::{Id, Kind};
use smithay::backend::renderer::gles::{ffi, Capability, GlesError, GlesFrame};
use smithay::backend::renderer::Color32F;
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
    /// The lens along the shape's edge and its tint; none by default.
    pub refraction: Refraction,
}

/// Blur my Shell's refraction effect as Tuna draws it: the backdrop bends
/// inward along the inner edge of the blurred shape ([`Glass`]), as
/// through the rounded rim of a sheet of glass, magnified or shrunk about
/// its centre, and a tint covers the shape. The lens is Tuna's own, not a
/// copy of the extension's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Refraction {
    /// How far the lens bends, 0 to 1; 0 draws none.
    pub strength: f32,
    /// How far the lens reaches inward from the edge: logical pixels from
    /// the shell, frame pixels in [`Behind`] ([`EffectParams::scaled`]).
    pub edge_size: f32,
    /// Straight RGBA tint; alpha 0 draws nothing.
    pub tint: [f32; 4],
    /// The power by which the bend fades across the lens.
    pub falloff: f32,
    /// How far apart the lens bends red and blue, 0 to 1.
    pub fringing: f32,
    /// The magnification of the backdrop about the shape's centre; 1
    /// changes nothing. It needs no lens.
    pub zoom: f32,
    /// How much the bend gathers at the edge, 0 to 1.
    pub style: f32,
    /// The lens's width as a share of `edge_size` (`rim_width` over its
    /// default).
    pub rim: f32,
    /// The least width of the lens, in the units of `edge_size`; 0 keeps
    /// it at the rim.
    pub reach: f32,
    /// Whether lookups outside what was sampled are mirrored, not clamped.
    pub mirrored: bool,
    /// How the glass is lit, with or without a lens.
    pub lighting: Lighting,
    /// Pixels per logical pixel, for the lighting's widths
    /// ([`EffectParams::scaled`]).
    pub scale: f32,
}

/// The widths of the lighting's bands, logical pixels from the edge inward.
/// Light is only ever added within [`MAX_GLARE_WIDTH`] of the edge, clear
/// of the shell's text.
const GLARE_WIDTH: f32 = 1.0; // times `fresnel_width`, at most 6
pub(crate) const MAX_GLARE_WIDTH: f32 = 6.0;
const SPECULAR_WIDTH: f32 = 3.0;
const GLOW_WIDTH: f32 = 4.0;
const EDGE_SHADOW_WIDTH: f32 = 1.5;
/// The inner shadow only darkens, so it may reach further.
const SHADOW_WIDTH: f32 = 8.0;
/// How far inward the glow takes its colour from.
const GLOW_SOURCE: f32 = 8.0;

/// Blur my Shell's refraction lighting, as Tuna draws it on [`Glass`].
/// Every strength is 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lighting {
    pub gloss: f32,
    /// Where the light comes from, radians clockwise from the top.
    pub angle: f32,
    /// The glare ring's thickness multiplier, 0.5 to 6.
    pub width: f32,
    pub two_sided: bool,
    pub specular: f32,
    pub edge_shadow: f32,
    pub edge_glow: f32,
    pub shadow: f32,
}

impl Default for Lighting {
    /// Unlit.
    fn default() -> Self {
        Self {
            gloss: 0.0,
            angle: 0.0,
            width: 1.5,
            two_sided: true,
            specular: 0.0,
            edge_shadow: 0.0,
            edge_glow: 0.0,
            shadow: 0.0,
        }
    }
}

impl Lighting {
    fn draws(&self) -> bool {
        [
            self.gloss,
            self.specular,
            self.edge_shadow,
            self.edge_glow,
            self.shadow,
        ]
        .iter()
        .any(|strength| *strength > 0.0)
    }

    pub(crate) fn hash_into(&self, hasher: &mut impl Hasher) {
        [
            self.gloss,
            self.angle,
            self.width,
            self.specular,
            self.edge_shadow,
            self.edge_glow,
            self.shadow,
        ]
        .map(f32::to_bits)
        .hash(hasher);
        self.two_sided.hash(hasher);
    }

    /// The direction of the light, y down as the frame's.
    fn direction(&self) -> [f32; 2] {
        [self.angle.sin(), -self.angle.cos()]
    }
}

impl Default for Refraction {
    /// No lens, tint or zoom; a square falloff without fringing.
    fn default() -> Self {
        Self {
            strength: 0.0,
            edge_size: 0.0,
            tint: [0.0; 4],
            falloff: 2.0,
            fringing: 0.0,
            zoom: 1.0,
            style: 0.0,
            rim: 1.0,
            reach: 0.0,
            mirrored: false,
            lighting: Lighting::default(),
            scale: 1.0,
        }
    }
}

impl Refraction {
    /// Whether the lens moves anything.
    fn bends(&self) -> bool {
        self.strength > 0.0 && self.edge_size > 0.0
    }

    /// Whether any pixel is looked up elsewhere than where it is drawn,
    /// which takes the shape of the whole region.
    fn moves(&self) -> bool {
        self.bends() || self.zoom != 1.0
    }

    /// Whether anything is drawn by the shape of the whole region.
    fn shaped(&self) -> bool {
        self.moves() || self.lighting.draws()
    }

    /// The lens's width on a shape whose shorter half side is `half`: the
    /// rim, or `reach` where that is wider. A wider lens bends further.
    fn band(&self, half: f32) -> f32 {
        (self.edge_size * self.rim).max(self.reach).min(half)
    }

    /// Take the lighting of the `refraction_lighting` feature.
    pub(crate) fn set_lighting(
        &mut self,
        lighting: tuna_shell_control::features::refraction_lighting::GlassLighting,
    ) {
        let unit = |milli: u32| milli.min(1000) as f32 / 1000.0;
        self.lighting = Lighting {
            gloss: unit(lighting.gloss_milli),
            angle: (lighting.fresnel_angle_millideg.clamp(-180_000, 180_000) as f32 / 1000.0)
                .to_radians(),
            width: lighting.fresnel_width_milli.clamp(500, 6000) as f32 / 1000.0,
            two_sided: lighting.fresnel_two_sided,
            specular: unit(lighting.specular_strength_milli),
            edge_shadow: unit(lighting.edge_shadow_milli),
            edge_glow: unit(lighting.edge_glow_milli),
            shadow: unit(lighting.shadow_milli),
        };
    }

    /// Take the shape of the `refraction_shape` feature.
    pub(crate) fn set_shape(
        &mut self,
        shape: tuna_shell_control::features::refraction_shape::GlassShape,
    ) {
        self.style = shape.refraction_style_milli.min(1000) as f32 / 1000.0;
        // 4800 is the default `rim_width`, 4.8.
        self.rim = shape.rim_width_milli.clamp(1000, 6500) as f32 / 4800.0;
        self.reach = shape.reach_milli.min(500_000) as f32 / 1000.0;
        self.mirrored = shape.mirrored;
    }

    /// Take the sampling of the `refraction_sampling` feature.
    pub(crate) fn set_sampling(
        &mut self,
        sampling: tuna_shell_control::features::refraction_sampling::GlassSampling,
    ) {
        self.falloff = sampling.falloff_milli.clamp(250, 20_000) as f32 / 1000.0;
        self.fringing = sampling.rgb_fringing_milli.min(1000) as f32 / 1000.0;
        self.zoom = sampling.backdrop_zoom_milli.clamp(100, 4000) as f32 / 1000.0;
    }
}

impl Default for EffectParams {
    fn default() -> Self {
        Self {
            saturation: BLUR_SATURATION,
            noise: BLUR_NOISE,
            color: [0.0; 4],
            blend_mode: 0,
            refraction: Refraction::default(),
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
            refraction: Refraction {
                strength: unit(effects.refraction.strength_milli),
                edge_size: effects
                    .refraction
                    .edge_size
                    .min(tuna_shell_control::BlurRefraction::MAX_EDGE_SIZE)
                    as f32,
                tint: effects.refraction.tint_rgba_milli.map(unit),
                ..Refraction::default()
            },
        }
    }

    /// Whether these draw nothing beyond Mutter's look: no tint, lens,
    /// or grain and saturation of their own. Only the live composite
    /// shader draws more.
    pub(crate) fn is_neutral(&self) -> bool {
        let neutral = Self::default();
        self.saturation == neutral.saturation
            && self.noise == neutral.noise
            && self.color[3] <= 0.0
            && !self.refraction.shaped()
            && self.refraction.tint[3] <= 0.0
    }

    /// These effects on a surface drawn at `scale` frame pixels per
    /// logical pixel.
    pub(crate) fn scaled(mut self, scale: f32) -> Self {
        self.refraction.edge_size *= scale;
        self.refraction.reach *= scale;
        self.refraction.scale *= scale;
        self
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
    /// The look of the wallpaper copy to draw instead, where Blur my
    /// Shell's static blur is on.
    pub look: Option<crate::wallpaper::StillLook>,
    /// The serial number of that copy, once this frame draws it; `None`
    /// blurs live.
    pub still: Option<usize>,
    /// Damage-tracking id of the blur, and its region's and style's state.
    pub marker: Id,
    pub commit: usize,
    /// The identity of what lies beneath: while it stays, the blurred
    /// result is kept and drawn again instead of blurring anew.
    pub retain: Option<u64>,
    /// The rounded rectangles the region is made of, to draw it with
    /// smooth corners ([`rounded_shapes`]); empty draws `rects` as they are.
    pub round: Vec<Rounded>,
}

/// A rounded rectangle of a blur region, in frame pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Rounded {
    /// All of it, which the corners are measured on.
    pub shape: PhysicalRect,
    pub radius: f32,
    /// What of it shows.
    pub area: PhysicalRect,
}

/// The rounded rectangles a surface-local blur region is made of, each
/// with its corner radius. A client sends a rounded corner as whole logical
/// rows (`wl_region` has no curves), so drawn as sent the blur ends in
/// steps inside the curve the client draws. Empty when any part of the
/// region is something else, or none of it is rounded: the region is then
/// drawn as sent.
pub(crate) fn rounded_shapes(
    region: &[Rectangle<i32, Logical>],
) -> Vec<(Rectangle<i32, Logical>, i32)> {
    let mut rows = region.to_vec();
    rows.sort_by_key(|r| (r.loc.y, r.loc.x));
    let mut groups: Vec<Vec<Rectangle<i32, Logical>>> = Vec::new();
    for rect in rows {
        let above = groups.iter_mut().find(|group| {
            group.last().is_some_and(|last| {
                last.loc.y + last.size.h == rect.loc.y
                    && rect.loc.x < last.loc.x + last.size.w
                    && last.loc.x < rect.loc.x + rect.size.w
            })
        });
        match above {
            Some(group) => group.push(rect),
            None => groups.push(vec![rect]),
        }
    }
    let shapes: Option<Vec<_>> = groups.iter().map(|group| rounded(group)).collect();
    shapes
        .filter(|shapes| shapes.iter().any(|(_, radius)| *radius > 0))
        .unwrap_or_default()
}

/// `rows`, top to bottom and each starting where the last ends, as one
/// rounded rectangle.
fn rounded(rows: &[Rectangle<i32, Logical>]) -> Option<(Rectangle<i32, Logical>, i32)> {
    let all = rows.iter().copied().reduce(Rectangle::merge)?;
    let radius = rows.iter().find(|r| r.size.w == all.size.w)?.loc.y - all.loc.y;
    if fits(rows, all, radius) {
        return Some((all, radius));
    }
    // A pill, rounded all the way down its ends: no row is as wide as it
    // is, the widest stopping a pixel short on each side.
    let mut pill = all;
    pill.loc.x -= 1;
    pill.size.w += 2;
    let radius = pill.size.h / 2;
    fits(rows, pill, radius).then_some((pill, radius))
}

/// Whether `rows` are `all` rounded at `radius`: the same at the top as at
/// the bottom and at the left as at the right, their ends on the arc.
fn fits(rows: &[Rectangle<i32, Logical>], all: Rectangle<i32, Logical>, radius: i32) -> bool {
    if radius > all.size.w / 2 || radius > all.size.h / 2 {
        return false;
    }
    let r = f64::from(radius);
    // How far in the arc is, `down` rows from the top or bottom.
    let arc = |down: i32| {
        let dy = (r - f64::from(down)).max(0.0);
        r - (r * r - dy * dy).max(0.0).sqrt()
    };
    rows.iter().all(|row| {
        let inset = row.loc.x - all.loc.x;
        let top = row.loc.y - all.loc.y;
        let bottom = all.size.h - top - row.size.h;
        // The row's own ends of the corner it is nearest.
        let near = top.min(bottom);
        let far = near + row.size.h;
        let on_arc = if near >= radius {
            inset == 0
        } else {
            // Rows are one rectangle only where the arc is steep enough to
            // the side to give them one end.
            (row.size.h == 1 || arc(near) - arc(far) < 2.0)
                && (arc(far) - 1.0..=arc(near) + 1.0).contains(&f64::from(inset))
        };
        let mirror = rows.iter().any(|other| {
            (other.loc.x, other.size) == (row.loc.x, row.size) && other.loc.y - all.loc.y == bottom
        });
        on_arc && 2 * inset + row.size.w == all.size.w && (mirror || near >= radius)
    })
}

impl Behind {
    /// What is drawn: the region, or with smooth corners all of each of its
    /// rounded rectangles, whose rim the shader fades out.
    pub(crate) fn drawn(&self) -> Vec<PhysicalRect> {
        match self.round.is_empty() {
            true => self.rects.clone(),
            false => self.round.iter().map(|round| round.area).collect(),
        }
    }

    /// Everything the blur samples (Mutter's paint volume and
    /// redraw-clip expansion); a static blur samples nothing.
    pub(crate) fn sample(&self) -> Option<PhysicalRect> {
        match self.still {
            Some(_) => None,
            None => sample_area(&self.rects, self.radius),
        }
    }

    /// What this blur is to damage tracking, never drawn: its sample area,
    /// or a static blur's region. A region that moves or changes, another
    /// copy and a turn from live to static or back repaint old and new.
    pub(crate) fn mark(&self) -> Option<SolidColorRenderElement> {
        let area = match self.still {
            Some(_) => self.rects.iter().copied().reduce(Rectangle::merge),
            None => self.sample(),
        }?;
        let mut hasher = DefaultHasher::new();
        (self.commit, self.still).hash(&mut hasher);
        Some(SolidColorRenderElement::new(
            self.marker.clone(),
            area,
            hasher.finish() as usize,
            Color32F::TRANSPARENT,
            Kind::Unspecified,
        ))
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

/// The blurs of window clones: for each clone of a blurred surface, its
/// index in `clones`, the index the blur is drawn under, and the surface.
/// `clones` are element ids front to back, each with the placement of the
/// clone it belongs to (a window can have several). Regions clients
/// committed always count. With `whole`, so do the windows blurred behind
/// as a whole (Blur my Shell's `blur-on-overview`), beneath the lowest
/// subsurface of the same clone ([`back_most`]).
pub(crate) fn clone_targets<'a, K: PartialEq>(
    blurred: &'a [Blurred],
    clones: &[(&Id, K)],
    whole: bool,
) -> Vec<(usize, usize, &'a Blurred)> {
    clones
        .iter()
        .enumerate()
        .filter_map(|(index, (id, placement))| {
            let surface = blurred.iter().find(|b| {
                b.id == **id
                    && (!b.styled || (whole && !b.tree.is_empty()))
                    && b.size.w > 0
                    && b.size.h > 0
            })?;
            let under = clones
                .iter()
                .rposition(|(id, of)| of == placement && surface.tree.contains(id))
                .unwrap_or(index);
            Some((index, under, surface))
        })
        .collect()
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

/// The shape the lens follows: a rectangle with one radius for all of its
/// corners.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Glass {
    pub rect: PhysicalRect,
    pub corner: i32,
}

/// The glass of a whole blur region: its extents, with the corner radius
/// read off its rows. A rounded region has a rectangle per corner row
/// (GTK's, and `background_effect::frame_region`), so the rounding ends at
/// the first rectangle as wide as the extents; a region without one counts
/// as square. `None` for an empty region.
pub(crate) fn glass(region: &[PhysicalRect]) -> Option<Glass> {
    let rect = region.iter().copied().reduce(Rectangle::merge)?;
    let top = region
        .iter()
        .filter(|r| r.loc.x == rect.loc.x && r.size.w == rect.size.w)
        .map(|r| r.loc.y - rect.loc.y)
        .min()
        .unwrap_or(0);
    Some(Glass {
        rect,
        corner: top.min(rect.size.w.min(rect.size.h) / 2),
    })
}

/// What a `refraction_style` of 1 multiplies the falloff by, which gathers
/// the bend at the edge.
const SHARPNESS: f32 = 4.0;

/// How far the lens moves the lookup of a pixel at `p` from the centre of
/// a shape of half size `half` with `corner` rounding; mirrors `lens` in
/// [`COMPOSITE`]. Always inward, most at the edge, and nothing from
/// `band` (`edge_size`, at most half the shorter side) inward.
#[cfg(test)]
pub(crate) fn lens(
    p: [f32; 2],
    half: [f32; 2],
    corner: f32,
    edge_size: f32,
    strength: f32,
    falloff: f32,
    style: f32,
) -> [f32; 2] {
    let band = edge_size.min(half[0].min(half[1]));
    let q = [p[0].abs() - half[0] + corner, p[1].abs() - half[1] + corner];
    let outside = [q[0].max(0.0), q[1].max(0.0)];
    let reach = outside[0].hypot(outside[1]);
    let depth = corner - q[0].max(q[1]).min(0.0) - reach;
    if band <= 0.0 || depth >= band {
        return [0.0; 2];
    }
    let normal = if q[0] > 0.0 && q[1] > 0.0 {
        [outside[0] / reach, outside[1] / reach]
    } else if q[0] > q[1] {
        [1.0, 0.0]
    } else {
        [0.0, 1.0]
    };
    let slope = 1.0 - (depth / band).clamp(0.0, 1.0);
    let soft = slope.powf(falloff);
    let sharp = slope.powf(falloff * SHARPNESS);
    let bend = strength * band * (soft + (sharp - soft) * style);
    [
        -normal[0] * p[0].signum() * bend,
        -normal[1] * p[1].signum() * bend,
    ]
}

/// What the lighting does to the colour of a pixel: multiplied by `keep`,
/// then `white` and `glow` times the content's colour further in added.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Lit {
    pub keep: f32,
    pub white: f32,
    pub glow: f32,
}

/// The lighting of a pixel at `p` from the centre of a shape of half size
/// `half` with `corner` rounding, `scale` pixels per logical pixel; mirrors
/// `light` in [`COMPOSITE`].
#[cfg(test)]
pub(crate) fn light(
    p: [f32; 2],
    half: [f32; 2],
    corner: f32,
    scale: f32,
    lighting: &Lighting,
) -> Lit {
    let q = [p[0].abs() - half[0] + corner, p[1].abs() - half[1] + corner];
    let outside = [q[0].max(0.0), q[1].max(0.0)];
    let reach = outside[0].hypot(outside[1]);
    let depth = corner - q[0].max(q[1]).min(0.0) - reach;
    let normal = if q[0] > 0.0 && q[1] > 0.0 {
        [outside[0] / reach, outside[1] / reach]
    } else if q[0] > q[1] {
        [1.0, 0.0]
    } else {
        [0.0, 1.0]
    };
    let normal = [normal[0] * p[0].signum(), normal[1] * p[1].signum()];
    let band = |width: f32| {
        let width = (width * scale).min(half[0].min(half[1]));
        let near = 1.0 - (depth / width).clamp(0.0, 1.0);
        near * near
    };
    let towards = lighting.direction();
    let facing = normal[0] * towards[0] + normal[1] * towards[1];
    let lit = if lighting.two_sided {
        facing.abs()
    } else {
        facing.max(0.0)
    };
    let back = if lighting.two_sided {
        0.5 * (-facing).max(0.0).powi(8)
    } else {
        0.0
    };
    let glare = band((GLARE_WIDTH * lighting.width).min(MAX_GLARE_WIDTH));
    let white = 0.4 * lighting.gloss * glare * lit * lit
        + lighting.specular * band(SPECULAR_WIDTH) * (facing.max(0.0).powi(8) + back);
    let side = 1.0 - facing.abs().min(1.0);
    let line = 0.5 * lighting.edge_shadow * band(EDGE_SHADOW_WIDTH) * side;
    let lower = 0.5 + 0.5 * normal[1].max(0.0);
    let shade = 0.35 * lighting.shadow * band(SHADOW_WIDTH) * lower;
    Lit {
        keep: (1.0 - line) * (1.0 - shade),
        white,
        glow: 0.35 * lighting.edge_glow * band(GLOW_WIDTH),
    }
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
#[cfg(test)]
pub(crate) fn frame_rects(
    rects: &[Rectangle<i32, Logical>],
    geometry: PhysicalRect,
    sx: f64,
    sy: f64,
) -> Vec<PhysicalRect> {
    quad_rects(rects, geometry.to_f64(), geometry, sx, sy)
}

/// The surface-local blur region `rects` in frame pixels, for a surface
/// drawn on `quad` (fractional, as a window clone's is) with `sx` × `sy`
/// frame pixels per logical pixel, clipped to the pixels `drawn` of it.
pub(crate) fn quad_rects(
    rects: &[Rectangle<i32, Logical>],
    quad: Rectangle<f64, Physical>,
    drawn: PhysicalRect,
    sx: f64,
    sy: f64,
) -> Vec<PhysicalRect> {
    let x = |v: i32| pixel_edge(quad.loc.x + f64::from(v) * sx);
    let y = |v: i32| pixel_edge(quad.loc.y + f64::from(v) * sy);
    rects
        .iter()
        .filter_map(|r| {
            let (x0, y0) = (x(r.loc.x), y(r.loc.y));
            let (x1, y1) = (x(r.loc.x + r.size.w), y(r.loc.y + r.size.h));
            Rectangle::new((x0, y0).into(), (x1 - x0, y1 - y0).into()).intersection(drawn)
        })
        .filter(|rect| !rect.is_empty())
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

#[cfg(test)]
thread_local! {
    /// The GL tests' reference: passes over their whole targets.
    static FULL_PASSES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The texels the vertical and horizontal passes must compute, in their
/// `scaled` targets, so that the composite can draw `drawn` (window
/// pixels) out of the copy of `source`.
fn pass_areas(
    source: PhysicalRect,
    scaled: (i32, i32),
    drawn: PhysicalRect,
    sigma: f32,
) -> (PhysicalRect, PhysicalRect) {
    let whole = Rectangle::from_size(scaled.into());
    // The texels along one axis that bilinear lookups from `from` to
    // `to` (window pixels) read, and one more for rounding.
    let span = |from: i32, to: i32, origin: i32, size: i32, texels: i32| {
        let texel = |v: i32| (v - origin) as f32 / size as f32 * texels as f32;
        (
            (texel(from) - 0.5).floor() as i32 - 1,
            (texel(to) + 0.5).ceil() as i32 + 1,
        )
    };
    let (left, right) = span(
        drawn.loc.x,
        drawn.loc.x + drawn.size.w,
        source.loc.x,
        source.size.w,
        scaled.0,
    );
    let (bottom, top) = span(
        drawn.loc.y,
        drawn.loc.y + drawn.size.h,
        source.loc.y,
        source.size.h,
        scaled.1,
    );
    let area = |reach: i32| {
        Rectangle::new(
            (left - reach, bottom).into(),
            (right - left + 2 * reach, top - bottom).into(),
        )
        .intersection(whole)
        .unwrap_or_default()
    };
    // The horizontal pass reads the vertical one this far to each side:
    // the shader's `n_steps`, and its linear filtering.
    let reach = (1.5 * sigma).ceil() as i32 * 2 + 1;
    (area(reach), area(0))
}

/// `meta_background_blur_expand_redraw_clip`: damage that touches a
/// blur's sample area takes all of it (within `output`), until no blur
/// adds more (one blur's area may reach another's).
pub(crate) fn expand_damage<'a>(
    mut damage: Vec<PhysicalRect>,
    blurs: impl IntoIterator<Item = &'a Behind>,
    output: PhysicalRect,
) -> Vec<PhysicalRect> {
    let samples: Vec<PhysicalRect> = blurs
        .into_iter()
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
    retained: Vec<Retained>,
}

const MAX_RETAINED: usize = 4;

/// The blurred result of one blur, for as long as what lies beneath it
/// keeps its `epoch`.
struct Retained {
    marker: Id,
    epoch: u64,
    target: Target,
    source: PhysicalRect,
    scaled: (i32, i32),
}

/// Whether the blur `marker` still holds its result for `epoch`.
pub(crate) fn holds(context: &smithay::backend::egl::EGLContext, marker: &Id, epoch: u64) -> bool {
    context.user_data().get::<CacheData>().is_some_and(|data| {
        let cache = data
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache
            .retained
            .iter()
            .any(|kept| kept.marker == *marker && kept.epoch == epoch)
    })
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
    glass_center: ffi::types::GLint,
    glass_half: ffi::types::GLint,
    glass_corner: ffi::types::GLint,
    glass_band: ffi::types::GLint,
    glass_strength: ffi::types::GLint,
    glass_falloff: ffi::types::GLint,
    glass_fringing: ffi::types::GLint,
    glass_style: ffi::types::GLint,
    glass_mirrored: ffi::types::GLint,
    glass_zoom: ffi::types::GLint,
    glass_tint: ffi::types::GLint,
    light_scale: ffi::types::GLint,
    light_towards: ffi::types::GLint,
    light_down: ffi::types::GLint,
    light_gloss: ffi::types::GLint,
    light_width: ffi::types::GLint,
    light_two_sided: ffi::types::GLint,
    light_edges: ffi::types::GLint,
    round_center: ffi::types::GLint,
    round_half: ffi::types::GLint,
    round_radius: ffi::types::GLint,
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
/// Sigma 0, a pipeline without blur, copies: the kernel divides by it.
const BLUR: &str = r#"
uniform sampler2D tex;
uniform float sigma;
uniform float pixel_step;
uniform vec2 direction;
varying vec2 v_uv;
const int MAX_STEPS = 256;
void main() {
    if (sigma <= 0.0) {
        gl_FragColor = texture2D(tex, v_uv);
        return;
    }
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
/// clutter-paint-nodes.c's `blur_framebuffer_effect` snippet, looked up
/// through the lens of [`Refraction`]. The `glass_*` lengths are in pixels
/// of the sampled area, whose size is `noise_size`.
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
uniform vec2 glass_center;
uniform vec2 glass_half;
uniform float glass_corner;
uniform float glass_band;
uniform float glass_strength;
uniform float glass_falloff;
uniform float glass_fringing;
uniform float glass_style;
uniform bool glass_mirrored;
uniform float glass_zoom;
uniform vec4 glass_tint;
uniform float light_scale;
uniform vec2 light_towards;
uniform vec2 light_down;
uniform float light_gloss;
uniform float light_width;
uniform float light_two_sided;
uniform vec4 light_edges;
uniform vec2 round_center;
uniform vec2 round_half;
uniform float round_radius;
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
// How far inside the rounded glass the pixel at p (from its centre) is,
// and the direction out of the nearest edge.
float inside(vec2 p, out vec2 out_normal) {
    vec2 q = abs(p) - glass_half + glass_corner;
    vec2 outside = max(q, 0.0);
    float reach = length(outside);
    float depth = glass_corner - min(max(q.x, q.y), 0.0) - reach;
    vec2 normal = q.x > q.y ? vec2(1.0, 0.0) : vec2(0.0, 1.0);
    if (q.x > 0.0 && q.y > 0.0) {
        normal = outside / reach;
    }
    out_normal = normal * sign(p);
    return depth;
}
// How far inward, in pixels of the sampled area, the lens moves the lookup
// of the pixel at v_uv: nothing further in than glass_band from the edge of
// the rounded glass.
vec2 lens() {
    vec2 normal;
    float depth = inside(v_uv * noise_size - glass_center, normal);
    if (depth >= glass_band) {
        return vec2(0.0);
    }
    float slope = 1.0 - clamp(depth / glass_band, 0.0, 1.0);
    float profile = pow(slope, glass_falloff);
    if (glass_style > 0.0) {
        profile = mix(profile, pow(slope, glass_falloff * %SHARPNESS%), glass_style);
    }
    return normal * glass_strength * glass_band * profile;
}
// A lookup outside what was sampled, mirrored back in or stopped at its edge.
vec2 within(vec2 at) {
    if (glass_mirrored) {
        return 1.0 - abs(mod(at, 2.0) - 1.0);
    }
    return clamp(at, 0.0, 1.0);
}
// The strength, 1 at the edge to 0 `width` logical px inward, of one of
// the lighting's bands.
float rim(float depth, float width) {
    float pixels = min(width * light_scale, min(glass_half.x, glass_half.y));
    float near = 1.0 - clamp(depth / pixels, 0.0, 1.0);
    return near * near;
}
// The lighting of the glass: a dark line and an inner shadow, then white
// glare and the glow of the content further in. Mirrors `light`.
vec3 light(vec3 color) {
    vec2 normal;
    float depth = inside(v_uv * noise_size - glass_center, normal);
    if (depth >= %SHADOW_WIDTH% * light_scale) {
        return color;
    }
    float facing = dot(normal, light_towards);
    float lit = mix(max(facing, 0.0), abs(facing), light_two_sided);
    float back = 0.5 * light_two_sided * pow(max(-facing, 0.0), 8.0);
    float white = 0.4 * light_gloss * rim(depth, light_width) * lit * lit
        + light_edges.x * rim(depth, %SPECULAR_WIDTH%) * (pow(max(facing, 0.0), 8.0) + back);
    float side = 1.0 - min(abs(facing), 1.0);
    float line = 0.5 * light_edges.y * rim(depth, %EDGE_SHADOW_WIDTH%) * side;
    float lower = 0.5 + 0.5 * max(dot(normal, light_down), 0.0);
    float shade = 0.35 * light_edges.w * rim(depth, %SHADOW_WIDTH%) * lower;
    color *= (1.0 - line) * (1.0 - shade);
    float glow = 0.35 * light_edges.z * rim(depth, %GLOW_WIDTH%);
    if (glow > 0.0) {
        vec2 from = v_uv - normal * %GLOW_SOURCE% * light_scale / noise_size;
        vec4 content = texture2D(tex, clamp(from, 0.0, 1.0));
        if (content.a > 0.0) {
            color += glow * brightness * content.rgb / content.a;
        }
    }
    return color + vec3(white);
}
void main() {
    // The backdrop magnified about the glass's centre, then bent.
    vec2 uv = v_uv;
    if (glass_zoom != 1.0) {
        vec2 centre = glass_center / noise_size;
        uv = centre + (v_uv - centre) / glass_zoom;
    }
    vec2 bend = vec2(0.0);
    if (glass_strength > 0.0 && glass_band > 0.0) {
        bend = lens() / noise_size;
    }
    vec2 fringe = bend * 0.25 * glass_fringing;
    uv -= bend;
    // Mirrored, red and blue spread about the lookup before it is mirrored.
    vec2 spread_from = uv;
    if (glass_zoom != 1.0 || bend != vec2(0.0)) {
        uv = within(uv);
    }
    if (!glass_mirrored) {
        spread_from = uv;
    }
    vec4 sampled = texture2D(tex, uv);
    if (fringe != vec2(0.0)) {
        // Red bends a little further than green, blue a little less.
        sampled.r = texture2D(tex, within(spread_from - fringe)).r;
        sampled.b = texture2D(tex, within(spread_from + fringe)).b;
    }
    vec4 color_out = sampled * alpha;
    if (color_out.a > 0.0) {
        vec3 color = color_out.rgb / color_out.a;
        float luma = dot(color, vec3(0.299, 0.587, 0.114));
        color = mix(vec3(luma), color, saturation) * brightness;
        if (glass_tint.a > 0.0) {
            color = mix(color, glass_tint.rgb, glass_tint.a);
        }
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
        if (light_scale > 0.0) {
            color = light(color);
        }
        // SDR retains Mutter's clamp. The FP16 scene carries extended
        // sRGB (including negative channels) until the final HDR pass.
        if (!extended_range) {
            color = clamp(color, vec3(0.0), vec3(1.0));
        }
        color_out.rgb = color * color_out.a;
    }
    if (round_radius > 0.0) {
        // The rounded corners, anti-aliased over one pixel.
        vec2 q = abs(v_uv * noise_size - round_center) - round_half + round_radius;
        float outside = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - round_radius;
        color_out *= clamp(0.5 - outside, 0.0, 1.0);
    }
    gl_FragColor = color_out;
}
"#;

/// [`COMPOSITE`] with its constants filled in.
fn composite_source() -> String {
    [
        ("%SHARPNESS%", SHARPNESS),
        ("%SPECULAR_WIDTH%", SPECULAR_WIDTH),
        ("%EDGE_SHADOW_WIDTH%", EDGE_SHADOW_WIDTH),
        ("%SHADOW_WIDTH%", SHADOW_WIDTH),
        ("%GLOW_WIDTH%", GLOW_WIDTH),
        ("%GLOW_SOURCE%", GLOW_SOURCE),
    ]
    .iter()
    .fold(COMPOSITE.to_owned(), |source, (name, width)| {
        source.replace(name, &format!("{width:?}"))
    })
}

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
    let Some(composite) = program(gl, &composite_source()) else {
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
        glass_center: uniform(&composite, c"glass_center"),
        glass_half: uniform(&composite, c"glass_half"),
        glass_corner: uniform(&composite, c"glass_corner"),
        glass_band: uniform(&composite, c"glass_band"),
        glass_strength: uniform(&composite, c"glass_strength"),
        glass_falloff: uniform(&composite, c"glass_falloff"),
        glass_fringing: uniform(&composite, c"glass_fringing"),
        glass_style: uniform(&composite, c"glass_style"),
        glass_mirrored: uniform(&composite, c"glass_mirrored"),
        glass_zoom: uniform(&composite, c"glass_zoom"),
        glass_tint: uniform(&composite, c"glass_tint"),
        light_scale: uniform(&composite, c"light_scale"),
        light_towards: uniform(&composite, c"light_towards"),
        light_down: uniform(&composite, c"light_down"),
        light_gloss: uniform(&composite, c"light_gloss"),
        light_width: uniform(&composite, c"light_width"),
        light_two_sided: uniform(&composite, c"light_two_sided"),
        light_edges: uniform(&composite, c"light_edges"),
        round_center: uniform(&composite, c"round_center"),
        round_half: uniform(&composite, c"round_half"),
        round_radius: uniform(&composite, c"round_radius"),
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
/// far blurred as `blur` says, within `visible` (frame pixels: its blur
/// region, less what is not repainted). `output` bounds the sample.
pub(crate) fn draw_behind(
    frame: &mut GlesFrame<'_, '_>,
    blur: &Behind,
    visible: &[PhysicalRect],
    output: PhysicalRect,
) -> Result<(), GlesError> {
    let Behind {
        radius,
        alpha,
        brightness,
        ref effects,
        ..
    } = *blur;
    if alpha <= 0.0 || visible.is_empty() {
        return Ok(());
    }
    // The lens and the zoom look up other pixels than those they draw, so
    // they need all of the region in the copy; so does the lighting, whose
    // glow reads the content further in.
    let glass = glass(&blur.rects).filter(|_| effects.refraction.shaped());
    let retain = blur.retain.filter(|_| glass.is_none());
    let sampled = if glass.is_some() || retain.is_some() {
        &blur.rects
    } else {
        visible
    };
    let Some(sample) = sample_area(sampled, radius).and_then(|sample| sample.intersection(output))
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
        let kept = retain.and_then(|epoch| {
            cache.retained.iter().position(|kept| {
                kept.marker == blur.marker
                    && kept.epoch == epoch
                    && kept.source == source
                    && kept.scaled == scaled
            })
        });

        gl.Disable(ffi::SCISSOR_TEST);
        gl.Disable(ffi::BLEND);
        gl.ActiveTexture(ffi::TEXTURE0);
        // What the frame holds beneath the surface.
        if kept.is_none() && blit {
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
        } else if kept.is_none() {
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
        // Only what the composite reads, unless the glass looks elsewhere.
        let whole = Rectangle::from_size(scaled.into());
        let drawn = visible
            .iter()
            .filter_map(|rect| rect.intersection(sample))
            .map(|rect| to_window(&projection, viewport, rect))
            .reduce(Rectangle::merge);
        let areas = drawn
            .filter(|_| glass.is_none() && retain.is_none())
            .map(|drawn| pass_areas(source, scaled, drawn, sigma));
        #[cfg(test)]
        let areas = areas.filter(|_| !FULL_PASSES.get());
        let areas = areas.map_or([whole; 2], <[PhysicalRect; 2]>::from);
        gl.UseProgram(programs.blur.id);
        gl.Uniform1i(programs.blur.tex, 0);
        gl.Uniform1f(programs.sigma, sigma);
        let full = [0.0, 0.0, 1.0, 1.0];
        let target_viewport = [0, 0, scaled.0, scaled.1];
        gl.Enable(ffi::SCISSOR_TEST);
        for ((from, to, direction, step), area) in [
            (copy, vertical, (0.0, 1.0), 1.0 / scaled.1 as f32),
            (vertical, horizontal, (1.0, 0.0), 1.0 / scaled.0 as f32),
        ]
        .into_iter()
        .zip(areas)
        .filter(|_| kept.is_none())
        {
            // A scissor, not a smaller quad: each pixel computes as before.
            gl.Scissor(area.loc.x, area.loc.y, area.size.w, area.size.h);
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
        gl.Disable(ffi::SCISSOR_TEST);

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
        let [r, g, b, a] = effects.refraction.tint;
        gl.Uniform4f(programs.glass_tint, r, g, b, a.clamp(0.0, 1.0));
        let lens = glass.filter(|_| effects.refraction.bends());
        let strength = lens.map_or(0.0, |_| effects.refraction.strength.min(1.0));
        gl.Uniform1f(programs.glass_strength, strength);
        gl.Uniform1f(programs.glass_falloff, effects.refraction.falloff);
        gl.Uniform1f(programs.glass_fringing, effects.refraction.fringing);
        gl.Uniform1f(programs.glass_style, effects.refraction.style);
        gl.Uniform1i(
            programs.glass_mirrored,
            i32::from(effects.refraction.mirrored),
        );
        gl.Uniform1f(
            programs.glass_zoom,
            glass.map_or(1.0, |_| effects.refraction.zoom),
        );
        let lighting = effects.refraction.lighting;
        let lit = glass.filter(|_| lighting.draws());
        gl.Uniform1f(
            programs.light_scale,
            lit.map_or(0.0, |_| effects.refraction.scale),
        );
        // Frame directions in window pixels, rotated and flipped targets
        // included.
        let in_window = |[x, y]: [f32; 2]| {
            let wx = (projection[0] * x + projection[3] * y) * viewport[2] as f32;
            let wy = (projection[1] * x + projection[4] * y) * viewport[3] as f32;
            let length = wx.hypot(wy).max(f32::MIN_POSITIVE);
            (wx / length, wy / length)
        };
        let towards = in_window(lighting.direction());
        gl.Uniform2f(programs.light_towards, towards.0, towards.1);
        let down = in_window([0.0, 1.0]);
        gl.Uniform2f(programs.light_down, down.0, down.1);
        gl.Uniform1f(programs.light_gloss, lighting.gloss);
        gl.Uniform1f(
            programs.light_width,
            (GLARE_WIDTH * lighting.width).min(MAX_GLARE_WIDTH),
        );
        gl.Uniform1f(
            programs.light_two_sided,
            f32::from(u8::from(lighting.two_sided)),
        );
        gl.Uniform4f(
            programs.light_edges,
            lighting.specular,
            lighting.edge_shadow,
            lighting.edge_glow,
            lighting.shadow,
        );
        if let Some(glass) = glass {
            // In window pixels, as the quads' texture coordinates are.
            let shape = to_window(&projection, viewport, glass.rect);
            let half = (shape.size.w as f32 / 2.0, shape.size.h as f32 / 2.0);
            gl.Uniform2f(
                programs.glass_center,
                (shape.loc.x - source.loc.x) as f32 + half.0,
                (shape.loc.y - source.loc.y) as f32 + half.1,
            );
            gl.Uniform2f(programs.glass_half, half.0, half.1);
            gl.Uniform1f(programs.glass_corner, glass.corner as f32);
            gl.Uniform1f(
                programs.glass_band,
                effects.refraction.band(half.0.min(half.1)),
            );
        }
        let blurred = kept.map_or(horizontal, |at| cache.retained[at].target);
        gl.BindTexture(ffi::TEXTURE_2D, blurred.texture);
        let draw = |rect: PhysicalRect| {
            let Some(rect) = rect.intersection(sample) else {
                return;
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
        };
        if blur.round.is_empty() {
            gl.Uniform1f(programs.round_radius, 0.0);
            visible.iter().copied().for_each(draw);
        }
        for round in &blur.round {
            // In window pixels, from the sampled area's corner.
            let shape = to_window(&projection, viewport, round.shape);
            let half = (shape.size.w as f32 / 2.0, shape.size.h as f32 / 2.0);
            gl.Uniform2f(
                programs.round_center,
                (shape.loc.x - source.loc.x) as f32 + half.0,
                (shape.loc.y - source.loc.y) as f32 + half.1,
            );
            gl.Uniform2f(programs.round_half, half.0, half.1);
            gl.Uniform1f(programs.round_radius, round.radius);
            visible
                .iter()
                .filter_map(|rect| rect.intersection(round.area))
                .for_each(draw);
        }

        if let (Some(epoch), None) = (retain, kept) {
            let result = Retained {
                marker: blur.marker.clone(),
                epoch,
                target: horizontal,
                source,
                scaled,
            };
            let replaced = cache
                .retained
                .iter()
                .position(|kept| kept.marker == blur.marker);
            cache.targets[2] = match replaced {
                Some(at) => std::mem::replace(&mut cache.retained[at], result).target,
                None => {
                    cache.retained.push(result);
                    Target::default()
                }
            };
            if cache.retained.len() > MAX_RETAINED {
                let evicted = cache.retained.remove(0).target;
                gl.DeleteFramebuffers(1, &evicted.framebuffer);
                gl.DeleteTextures(1, &evicted.texture);
            }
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

    /// A surface as the renderer reads it: `tree` non-empty for a window
    /// blurred behind as a whole.
    fn blurred(id: &Id, styled: bool, tree: &[&Id]) -> crate::background_effect::Blurred {
        crate::background_effect::Blurred {
            id: id.clone(),
            marker: Id::new(),
            commit: 0,
            still: false,
            bar: false,
            style: None,
            rects: vec![Rectangle::from_size((10, 10).into())],
            size: (10, 10).into(),
            styled,
            tree: tree.iter().map(|&id| id.clone()).collect(),
        }
    }

    /// The bar isn't blurred anew for the frame before the shell takes its
    /// blur away; the dash is blurred over the overview's own backdrop.
    #[test]
    fn only_the_bar_keeps_its_static_blur_in_the_overview() {
        let part = |still, bar| crate::background_effect::Blurred {
            still,
            bar,
            ..blurred(&Id::new(), true, &[])
        };
        for (still, bar, desktop, overview) in [
            (true, true, true, true),
            (true, false, true, false),
            (false, true, false, false),
            (false, false, false, false),
        ] {
            let part = part(still, bar);
            let takes = (part.takes_still(false), part.takes_still(true));
            assert_eq!(takes, (desktop, overview), "still {still}, bar {bar}");
        }
    }

    /// #3144: a clone clipped to nothing blurs nothing, wherever its
    /// empty rectangle lies.
    #[test]
    fn a_fully_clipped_clone_blurs_nothing() {
        let region = [Rectangle::<i32, Logical>::from_size((100, 100).into())];
        let quad = Rectangle::new((0.0, 0.0).into(), (100.0, 100.0).into());
        let drawn = Rectangle::new((50, 50).into(), (0, 0).into());
        assert!(quad_rects(&region, quad, drawn, 1.0, 1.0).is_empty());
    }

    fn targets(
        blurred: &[crate::background_effect::Blurred],
        clones: &[(&Id, u8)],
        whole: bool,
    ) -> Vec<(usize, usize)> {
        clone_targets(blurred, clones, whole)
            .iter()
            .map(|&(index, under, _)| (index, under))
            .collect()
    }

    #[test]
    fn whole_window_blur_reaches_clones_only_when_asked() {
        let (window, client, other) = (Id::new(), Id::new(), Id::new());
        let surfaces = [
            blurred(&window, true, &[&window]),
            blurred(&client, false, &[]),
        ];
        let clones = [(&window, 0), (&client, 1), (&other, 2)];
        // Off (the default): the client's own region alone.
        assert_eq!(targets(&surfaces, &clones, false), [(1, 1)]);
        // On: the listed window too, once; an unlisted one stays sharp,
        // and the client's region is not blurred a second time.
        assert_eq!(targets(&surfaces, &clones, true), [(0, 0), (1, 1)]);
        // Off again, live.
        assert_eq!(targets(&surfaces, &clones, false), [(1, 1)]);
        // The shell's own surfaces are styled but no whole window.
        let shell = [blurred(&window, true, &[])];
        assert_eq!(targets(&shell, &clones, true), []);
    }

    #[test]
    fn whole_window_clone_blur_goes_beneath_its_own_clones_subsurfaces() {
        let (above, top, below) = (Id::new(), Id::new(), Id::new());
        let surfaces = [blurred(&top, true, &[&above, &top, &below])];
        // Two clones of one window, as a preview and a thumbnail are.
        let clones = [
            (&above, 0),
            (&top, 0),
            (&below, 0),
            (&above, 1),
            (&top, 1),
            (&below, 1),
        ];
        assert_eq!(targets(&surfaces, &clones, true), [(1, 2), (4, 5)]);
    }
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
        use tuna_shell_control::{BlurEffects, BlurRefraction};
        assert_eq!(
            EffectParams::from_wire(&BlurEffects::NEUTRAL),
            EffectParams::default()
        );
        let p = EffectParams::from_wire(&BlurEffects {
            color_rgba_milli: [1000, 500, 0, 350],
            blend_mode: 3,
            noise_milli: 100,
            saturation_milli: 2000,
            refraction: BlurRefraction {
                strength_milli: 500,
                edge_size: 32,
                tint_rgba_milli: [0, 1000, 500, 100],
            },
        });
        let glass = p.refraction;
        assert_eq!((glass.strength, glass.edge_size), (0.5, 32.0));
        assert_eq!(glass.tint, [0.0, 1.0, 0.5, 0.1]);
        assert_eq!(p.scaled(1.5).refraction.edge_size, 48.0);
        assert_eq!(p.scaled(1.0), p);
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
            refraction: BlurRefraction {
                strength_milli: u32::MAX,
                edge_size: u32::MAX,
                tint_rgba_milli: [u32::MAX; 4],
            },
        });
        let glass = p.refraction;
        assert_eq!((glass.strength, glass.edge_size), (1.0, 500.0));
        assert_eq!(glass.tint, [1.0; 4]);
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
            look: None,
            still: None,
            marker: Id::new(),
            commit: 1,
            retain: None,
            round: Vec::new(),
        }
    }

    #[test]
    fn a_static_blur_does_not_enlarge_damage_while_a_live_one_does() {
        let output = rect(0, 0, 1280, 800);
        let live = behind(vec![rect(0, 0, 1280, 32)], 24.0);
        let still = Behind {
            still: Some(1),
            ..live.clone()
        };
        assert_eq!(live.sample(), Some(rect(-48, -48, 1376, 128)));
        assert_eq!(still.sample(), None);
        // A window repaints a corner just under the bar.
        let damage = vec![rect(600, 40, 8, 8)];
        let expanded = expand_damage(damage.clone(), std::slice::from_ref(&live), output);
        assert!(expanded.contains(&rect(0, 0, 1280, 80)), "{expanded:?}");
        let kept = expand_damage(damage.clone(), std::slice::from_ref(&still), output);
        assert_eq!(kept, damage);
    }

    #[test]
    fn a_static_blurs_marker_repaints_its_region_when_what_it_draws_changes() {
        use smithay::backend::renderer::damage::OutputDamageTracker;
        use smithay::utils::Transform;
        let mut tracker = OutputDamageTracker::new((1280, 800), 1.0, Transform::Normal);
        let live = behind(vec![rect(0, 0, 1280, 32)], 24.0);
        let still = |serial, y| Behind {
            still: Some(serial),
            rects: vec![rect(0, y, 1280, 32)],
            ..live.clone()
        };
        let mut damage = |blur: &Behind| {
            let mark = [blur.mark().unwrap()];
            let (damage, _) = tracker.damage_output(1, &mark).unwrap();
            damage.cloned().unwrap_or_default()
        };
        let covers = |damage: &[PhysicalRect], area: PhysicalRect| {
            Rectangle::subtract_rects_many([area], damage.iter().copied()).is_empty()
        };
        damage(&live);
        assert_eq!(damage(&live), []);
        // Its copy is ready: the bar repaints, and is quiet after.
        let bar = rect(0, 0, 1280, 32);
        assert!(covers(&damage(&still(1, 0)), bar));
        assert_eq!(damage(&still(1, 0)), []);
        // Another copy repaints it alone, not what a live blur samples.
        let changed = damage(&still(2, 0));
        assert!(covers(&changed, bar));
        assert!(!changed.iter().any(|d| d.overlaps(rect(0, 32, 1280, 768))));
        // Moved: the old place and the new one.
        let moved = damage(&still(2, 100));
        assert!(covers(&moved, bar) && covers(&moved, rect(0, 100, 1280, 32)));
        // Live again.
        assert!(covers(&damage(&live), rect(0, 0, 1280, 80)));
    }

    /// The rows Rune sends for a rounded element: each starts where the arc
    /// crosses its outer edge, rounded inward.
    fn rune_region(w: i32, h: i32, r: i32) -> Vec<Rectangle<i32, Logical>> {
        let inset = |down: i32| {
            let (r, dy) = (f64::from(r), f64::from(r - down));
            (r - (r * r - dy * dy).sqrt()).ceil() as i32
        };
        let row = |y, x: i32, h| Rectangle::new((x, y).into(), (w - 2 * x, h).into());
        let mut region: Vec<_> = (0..r).map(|y| row(y, inset(y), 1)).collect();
        region.push(row(r, 0, h - 2 * r));
        region.extend((0..r).rev().map(|y| row(h - 1 - y, inset(y), 1)));
        region
    }

    #[test]
    fn rounded_regions_are_recognised() {
        let frame = Rectangle::new((10, 20).into(), (400, 100).into());
        // The dock's region as Rune sends it, and GTK's kind of rows.
        assert_eq!(
            rounded_shapes(&rune_region(400, 100, 28)),
            vec![(Rectangle::new((0, 0).into(), (400, 100).into()), 28)]
        );
        for radius in [8, 15, 28, 50] {
            assert_eq!(
                rounded_shapes(&crate::background_effect::frame_region(frame, radius)),
                vec![(frame, radius)],
                "radius {radius}"
            );
        }
        // Two cards, one above the other.
        let below = Rectangle::new((10, 200).into(), (400, 100).into());
        let mut two = crate::background_effect::frame_region(frame, 15);
        two.extend(crate::background_effect::frame_region(below, 15));
        assert_eq!(rounded_shapes(&two), vec![(frame, 15), (below, 15)]);
        // Drawn as sent: square, a step that is no curve, and a corner cut
        // on one side only.
        assert!(rounded_shapes(&[frame]).is_empty());
        let row = |x, y, w, h| Rectangle::new((x, y).into(), (w, h).into());
        assert!(rounded_shapes(&[row(20, 0, 60, 30), row(0, 30, 100, 30)]).is_empty());
        assert!(rounded_shapes(&[row(10, 0, 90, 1), row(0, 1, 100, 30)]).is_empty());
    }

    /// The blur fades out along the corner's curve instead of ending in the
    /// region's steps.
    #[cfg(feature = "drm")]
    #[test]
    fn a_rounded_region_has_smooth_corners() {
        let Some(mut renderer) = headless_renderer() else {
            return;
        };
        let size = (128, 96);
        let shape = rect(16, 16, 96, 64);
        let region: Vec<_> = rune_region(96, 64, 24)
            .into_iter()
            .map(|r| rect(16 + r.loc.x, 16 + r.loc.y, r.size.w, r.size.h))
            .collect();
        let effects = EffectParams::default();
        let normal = smithay::utils::Transform::Normal;
        let mut drawn = |alpha, round| {
            draw_rounded(&mut renderer, size, normal, &region, round, alpha, effects)
        };
        let plain = drawn(0.0, Vec::new());
        let stepped = drawn(1.0, Vec::new());
        let smooth = drawn(
            1.0,
            vec![Rounded {
                shape,
                radius: 24.0,
                area: shape,
            }],
        );
        let at = |pixels: &[u8], x: usize, y: usize| pixels[(y * 128 + x) * 4];
        // Inside the curve both blur alike, and outside it nothing does.
        assert_eq!(at(&smooth, 64, 48), at(&stepped, 64, 48));
        assert_eq!(at(&smooth, 17, 17), at(&plain, 17, 17));
        // The top row's first pixels lie inside the curve but short of the
        // region's first row, which starts a whole radius in.
        assert_eq!(at(&stepped, 36, 16), at(&plain, 36, 16));
        assert_ne!(at(&smooth, 36, 16), at(&plain, 36, 16));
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
    fn the_glass_is_the_regions_extents_with_the_corners_its_rows_round() {
        let shape = |rect, corner| Some(Glass { rect, corner });
        assert_eq!(glass(&[]), None);
        assert_eq!(
            glass(&[rect(10, 20, 100, 60)]),
            shape(rect(10, 20, 100, 60), 0)
        );
        // Rows that widen to the full width at row 6, in any order.
        let rows = [
            rect(14, 20, 92, 2),
            rect(12, 22, 96, 4),
            rect(10, 26, 100, 48),
            rect(12, 74, 96, 4),
            rect(14, 78, 92, 2),
        ];
        assert_eq!(glass(&rows), shape(rect(10, 20, 100, 60), 6));
        let mut backwards = rows;
        backwards.reverse();
        assert_eq!(glass(&backwards), glass(&rows));
        // No row spans the extents: square.
        assert_eq!(
            glass(&[rect(0, 0, 50, 50), rect(60, 60, 50, 50)]),
            shape(rect(0, 0, 110, 110), 0)
        );
        // Never more than half the shorter side.
        assert_eq!(
            glass(&[rect(5, 0, 90, 30), rect(0, 30, 100, 10)]),
            shape(rect(0, 0, 100, 40), 20)
        );
        // A window blurred as a whole: its corner radius.
        let radius = crate::background_effect::WINDOW_CORNER_RADIUS;
        let frame = Rectangle::<i32, Logical>::from_size((480, 320).into());
        let region = frame_rects(
            &crate::background_effect::frame_region(frame, radius),
            rect(0, 0, 480, 320),
            1.0,
            1.0,
        );
        assert_eq!(glass(&region), shape(rect(0, 0, 480, 320), radius));
    }

    #[test]
    fn the_lens_bends_inward_most_at_the_edge_and_nothing_past_its_band() {
        let (half, corner, edge) = ([100.0, 60.0], 15.0, 32.0);
        let at = |x: f32, y: f32| lens([x, y], half, corner, edge, 1.0, 2.0, 0.0);
        // The whole band at the very edge, on every side; a quarter of it
        // halfway in; nothing from the band inward.
        assert_eq!(at(100.0, 0.0), [-32.0, 0.0]);
        assert_eq!(at(-100.0, 0.0), [32.0, 0.0]);
        assert_eq!(at(0.0, 60.0)[1], -32.0);
        assert_eq!(at(0.0, -60.0)[1], 32.0);
        assert_eq!(at(84.0, 0.0), [-8.0, 0.0]);
        assert_eq!(
            lens([84.0, 0.0], half, corner, edge, 0.5, 2.0, 0.0),
            [-4.0, 0.0]
        );
        for p in [[68.0, 0.0], [0.0, 28.0], [0.0, 0.0], [60.0, -20.0]] {
            assert_eq!(at(p[0], p[1]), [0.0; 2], "{p:?}");
        }
        assert_eq!(
            lens([100.0, 0.0], half, corner, edge, 0.0, 2.0, 0.0),
            [0.0; 2]
        );
        // On a corner's arc it points at the arc's centre.
        let diagonal = 15.0 * std::f32::consts::FRAC_1_SQRT_2;
        let [dx, dy] = at(85.0 + diagonal, 45.0 + diagonal);
        assert!((dx - dy).abs() < 1e-3 && (dx.hypot(dy) - 32.0).abs() < 1e-3);
        // A lens wider than the shape stops at its middle.
        assert_eq!(
            lens([0.0, 60.0], half, corner, 500.0, 1.0, 2.0, 0.0)[1],
            -60.0
        );
        // Everywhere: toward the middle, and never across it.
        for x in -100..=100 {
            for y in -60..=60 {
                let (x, y) = (x as f32, y as f32);
                for edge in [1.0, 32.0, 500.0] {
                    let [dx, dy] = lens([x, y], half, corner, edge, 1.0, 2.0, 0.0);
                    assert!(dx * x <= 0.0 && dy * y <= 0.0, "{x},{y}: {dx},{dy}");
                    assert!(
                        dx.abs() <= x.abs() + 0.01 && dy.abs() <= y.abs() + 0.01,
                        "{x},{y} edge {edge}: {dx},{dy}"
                    );
                }
            }
        }
    }

    #[test]
    fn falloff_shapes_how_the_bend_fades_across_the_lens() {
        let (half, edge) = ([100.0, 60.0], 32.0);
        // Halfway in: half the band times a half to the power of `falloff`.
        let halfway = |falloff| lens([84.0, 0.0], half, 0.0, edge, 1.0, falloff, 0.0)[0];
        assert_eq!(halfway(1.0), -16.0);
        assert_eq!(halfway(2.0), -8.0);
        assert_eq!(halfway(4.0), -2.0);
        // Whatever the falloff: all of the band at the edge, none past it.
        for falloff in [0.25, 1.25, 20.0] {
            assert_eq!(
                lens([100.0, 0.0], half, 0.0, edge, 1.0, falloff, 0.0),
                [-32.0, 0.0]
            );
            assert_eq!(
                lens([68.0, 0.0], half, 0.0, edge, 1.0, falloff, 0.0),
                [0.0; 2]
            );
        }
    }

    #[test]
    fn rim_width_and_reach_widen_the_lens_and_style_gathers_it_at_the_edge() {
        use tuna_shell_control::features::refraction_shape::GlassShape;
        let shaped = |rim_width_milli, reach_milli, scale| {
            let mut effects = EffectParams::default();
            effects.refraction.strength = 1.0;
            effects.refraction.edge_size = 24.0;
            effects.refraction.set_shape(GlassShape {
                rim_width_milli,
                reach_milli,
                ..GlassShape::NEUTRAL
            });
            effects.scaled(scale).refraction
        };
        // The default rim is `edge_size`, exactly; others scale it.
        assert_eq!(shaped(4800, 0, 1.0).band(100.0), 24.0);
        assert_eq!(shaped(2400, 0, 1.0).band(100.0), 12.0);
        assert_eq!(shaped(6000, 0, 2.0).band(100.0), 60.0);
        // `reach` only widens, in logical px, to half the shorter side.
        assert_eq!(shaped(4800, 10_000, 1.0).band(100.0), 24.0);
        assert_eq!(shaped(4800, 40_000, 2.0).band(100.0), 80.0);
        assert_eq!(shaped(6500, 500_000, 1.0).band(100.0), 100.0);
        assert_eq!(shaped(6500, 0, 1.0).band(20.0), 20.0);

        // Style keeps the edge's bend and the band's end, and takes from
        // between them.
        let (half, edge) = ([100.0, 60.0], 32.0);
        let at = |x, style| lens([x, 0.0], half, 0.0, edge, 1.0, 1.0, style)[0];
        for style in [0.0, 0.5, 1.0] {
            assert_eq!(at(100.0, style), -32.0);
            assert_eq!(at(68.0, style), 0.0);
        }
        assert_eq!(at(84.0, 0.0), -16.0);
        assert_eq!(at(84.0, 0.5), -9.0);
        assert_eq!(at(84.0, 1.0), -2.0);
    }

    #[test]
    fn the_shape_alone_draws_nothing() {
        use tuna_shell_control::features::refraction_shape::GlassShape;
        let mut effects = EffectParams::default();
        effects.refraction.set_shape(GlassShape::NEUTRAL);
        assert_eq!(effects, EffectParams::default());
        effects.refraction.set_shape(GlassShape {
            refraction_style_milli: 1000,
            rim_width_milli: 6500,
            reach_milli: 100_000,
            mirrored: true,
        });
        assert!(effects.is_neutral() && !effects.refraction.shaped());
        // Over-range values are clamped even if validation was skipped.
        effects.refraction.set_shape(GlassShape {
            refraction_style_milli: u32::MAX,
            rim_width_milli: 0,
            reach_milli: u32::MAX,
            mirrored: false,
        });
        let glass = effects.refraction;
        assert_eq!(
            (glass.style, glass.rim, glass.reach),
            (1.0, 1000.0 / 4800.0, 500.0)
        );
    }

    #[test]
    fn a_zoom_needs_no_lens_and_the_sampling_alone_draws_nothing() {
        use tuna_shell_control::features::refraction_sampling::GlassSampling;
        let sampled = |falloff_milli, rgb_fringing_milli, backdrop_zoom_milli| {
            let mut effects = EffectParams::default();
            effects.refraction.set_sampling(GlassSampling {
                falloff_milli,
                rgb_fringing_milli,
                backdrop_zoom_milli,
            });
            effects
        };
        assert_eq!(sampled(2000, 0, 1000), EffectParams::default());
        // Without a lens, neither falloff nor fringing moves a pixel.
        assert!(sampled(1250, 1000, 1000).is_neutral());
        for zoom in [500, 2000] {
            let effects = sampled(2000, 0, zoom);
            assert!(!effects.is_neutral(), "{zoom}");
            assert!(effects.refraction.moves() && !effects.refraction.bends());
        }
        // Over-range values are clamped even if validation was skipped.
        let glass = sampled(u32::MAX, u32::MAX, 0).refraction;
        assert_eq!(
            (glass.falloff, glass.fringing, glass.zoom),
            (20.0, 1.0, 0.1)
        );
    }

    #[test]
    fn the_lighting_stays_in_a_band_along_the_edge() {
        let (half, corner) = ([100.0, 60.0], 15.0);
        let lighting = Lighting {
            gloss: 1.0,
            width: 6.0,
            specular: 0.1,
            edge_shadow: 0.7,
            edge_glow: 0.5,
            shadow: 0.3,
            ..Lighting::default()
        };
        let at = |x: f32, y: f32| light([x, y], half, corner, 1.0, &lighting);
        let unlit = Lit {
            keep: 1.0,
            white: 0.0,
            glow: 0.0,
        };
        // Light is added within 6 px of the edge alone, and nothing changes
        // past the inner shadow's 8.
        for x in -100..=100 {
            for y in -60..=60 {
                let (x, y) = (x as f32, y as f32);
                let got = at(x, y);
                // How far inside the rounded shape.
                let depth = match (x.abs() - 85.0, y.abs() - 45.0) {
                    (dx, dy) if dx > 0.0 && dy > 0.0 => 15.0 - dx.hypot(dy),
                    _ => (100.0 - x.abs()).min(60.0 - y.abs()),
                };
                if depth >= MAX_GLARE_WIDTH {
                    assert_eq!((got.white, got.glow), (0.0, 0.0), "{x},{y}");
                }
                if depth >= SHADOW_WIDTH {
                    assert_eq!(got, unlit, "{x},{y}");
                }
            }
        }
        // From the top: both the top and the bottom edge glare, the top
        // more; the sides carry the dark line, the bottom the shadow.
        let (top, bottom, side) = (at(0.0, -60.0), at(0.0, 60.0), at(100.0, 0.0));
        assert!(top.white > bottom.white && bottom.white > 0.0);
        assert_eq!(side.white, 0.0);
        assert!(side.keep < top.keep && bottom.keep < top.keep);
        // One-sided: the edge facing the light alone.
        let one = Lighting {
            two_sided: false,
            angle: std::f32::consts::FRAC_PI_2,
            ..lighting
        };
        let white = |x: f32| light([x, 0.0], half, corner, 1.0, &one).white;
        assert!(white(100.0) > 0.4, "positive angles are clockwise");
        assert_eq!(white(-100.0), 0.0);
        // Widths are logical pixels.
        assert_eq!(light([0.0, -54.0], half, corner, 1.0, &lighting).white, 0.0);
        assert!(light([0.0, -54.0], half, corner, 2.0, &lighting).white > 0.0);
    }

    #[test]
    fn lighting_needs_no_lens_and_unlit_glass_is_neutral() {
        use tuna_shell_control::features::refraction_lighting::GlassLighting;
        let lit = |lighting| {
            let mut effects = EffectParams::default();
            effects.refraction.set_lighting(lighting);
            effects
        };
        assert!(lit(GlassLighting::NEUTRAL).is_neutral());
        let effects = lit(GlassLighting {
            edge_glow_milli: 500,
            ..GlassLighting::NEUTRAL
        });
        assert!(!effects.is_neutral());
        assert!(effects.refraction.shaped() && !effects.refraction.bends());
        assert_eq!(effects.scaled(1.5).refraction.scale, 1.5);
        // Over-range values are clamped even if validation was skipped.
        let got = lit(GlassLighting {
            gloss_milli: u32::MAX,
            fresnel_angle_millideg: i32::MAX,
            fresnel_width_milli: u32::MAX,
            ..GlassLighting::NEUTRAL
        })
        .refraction
        .lighting;
        assert_eq!((got.gloss, got.width), (1.0, 6.0));
        assert_eq!(got.angle, std::f32::consts::PI);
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
        let effects = EffectParams::default();
        draw_effects(
            renderer, size, transform, blur, None, radius, alpha, effects, mark,
        )
    }

    /// [`draw`] with `effects`, repainting only `visible` of the region
    /// (`None`: all of it).
    #[cfg(feature = "drm")]
    #[allow(clippy::too_many_arguments)]
    fn draw_effects(
        renderer: &mut smithay::backend::renderer::gles::GlesRenderer,
        size: (i32, i32),
        transform: smithay::utils::Transform,
        blur: &[PhysicalRect],
        visible: Option<&[PhysicalRect]>,
        radius: f32,
        alpha: f32,
        effects: EffectParams,
        mark: Option<PhysicalRect>,
    ) -> Vec<u8> {
        let behind = Behind {
            alpha,
            effects,
            ..behind(blur.to_vec(), radius)
        };
        draw_behind_of(renderer, size, transform, behind, visible, mark)
    }

    /// [`draw_effects`] of the blur `behind`.
    #[cfg(feature = "drm")]
    fn draw_behind_of(
        renderer: &mut smithay::backend::renderer::gles::GlesRenderer,
        size: (i32, i32),
        transform: smithay::utils::Transform,
        behind: Behind,
        visible: Option<&[PhysicalRect]>,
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
            let drawn = behind.drawn();
            draw_behind(&mut frame, &behind, visible.unwrap_or(&drawn), full).unwrap();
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

    /// [`draw_effects`] of `blur` at radius 8, with `round`ed corners.
    #[cfg(feature = "drm")]
    #[allow(clippy::too_many_arguments)]
    fn draw_rounded(
        renderer: &mut smithay::backend::renderer::gles::GlesRenderer,
        size: (i32, i32),
        transform: smithay::utils::Transform,
        blur: &[PhysicalRect],
        round: Vec<Rounded>,
        alpha: f32,
        effects: EffectParams,
    ) -> Vec<u8> {
        draw_behind_of(
            renderer,
            size,
            transform,
            Behind {
                alpha,
                effects,
                round,
                ..behind(blur.to_vec(), 8.0)
            },
            None,
            None,
        )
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

    /// A frame of 4 px stripes (or black) with `blur` drawn over `visible`.
    #[cfg(feature = "drm")]
    fn draw_kept(
        renderer: &mut smithay::backend::renderer::gles::GlesRenderer,
        striped: bool,
        blur: &Behind,
        visible: PhysicalRect,
    ) -> Vec<u8> {
        use smithay::backend::allocator::Fourcc;
        use smithay::backend::renderer::{Bind, Color32F, ExportMem, Frame, Offscreen, Renderer};
        use smithay::utils::{Buffer, Size, Transform};
        let size = (320, 200);
        let buffer: Size<i32, Buffer> = size.into();
        let mut target: smithay::backend::renderer::gles::GlesTexture =
            renderer.create_buffer(Fourcc::Abgr8888, buffer).unwrap();
        let mut bound = renderer.bind(&mut target).unwrap();
        {
            let mut frame = renderer
                .render(&mut bound, size.into(), Transform::Normal)
                .unwrap();
            let full = Rectangle::from_size(Size::from(size));
            frame.clear(Color32F::BLACK, &[full]).unwrap();
            if striped {
                let stripes: Vec<PhysicalRect> = (0..size.0)
                    .step_by(8)
                    .map(|x| rect(x, 0, 4, size.1))
                    .collect();
                frame
                    .clear(Color32F::new(1.0, 1.0, 1.0, 1.0), &stripes)
                    .unwrap();
            }
            draw_behind(&mut frame, blur, &[visible], full).unwrap();
            let _ = frame.finish().unwrap();
        }
        let mapping = renderer
            .copy_framebuffer(&bound, Rectangle::from_size(buffer), Fourcc::Abgr8888)
            .unwrap();
        renderer.map_texture(&mapping).unwrap().to_vec()
    }

    /// A kept blur draws the pixels it drew, though the frame beneath it
    /// is stale; a new epoch blurs what the frame holds then.
    #[cfg(feature = "drm")]
    #[test]
    fn a_kept_blur_draws_its_result_until_what_lies_beneath_changes() {
        let Some(mut renderer) = headless_renderer() else {
            eprintln!("background blur GL test skipped: no surfaceless EGL");
            return;
        };
        let region = rect(60, 40, 200, 120);
        let label = rect(80, 60, 40, 12);
        let blur = Behind {
            retain: Some(1),
            ..behind(vec![region], 8.0)
        };
        let at = |pixels: &[u8], area: PhysicalRect| -> Vec<u8> {
            (area.loc.y..area.loc.y + area.size.h)
                .flat_map(|y| {
                    let row = (y * 320 + area.loc.x) as usize * 4;
                    pixels[row..row + area.size.w as usize * 4].to_vec()
                })
                .collect()
        };
        let unkept = Behind {
            retain: None,
            ..blur.clone()
        };
        let fresh = draw_kept(&mut renderer, true, &blur, region);
        let black = draw_kept(&mut renderer, false, &unkept, label);
        let stale = draw_kept(&mut renderer, false, &blur, label);
        assert_eq!(at(&stale, label), at(&fresh, label));
        assert_ne!(at(&stale, label), at(&black, label));
        let new_beneath = draw_kept(
            &mut renderer,
            false,
            &Behind {
                retain: Some(2),
                ..blur.clone()
            },
            label,
        );
        let grain = 3;
        let close = |a: &[u8], b: &[u8]| a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= grain);
        assert!(close(&at(&new_beneath, label), &at(&black, label)));
        let blurred_anew = draw_kept(&mut renderer, true, &unkept, label);
        assert!(close(&at(&blurred_anew, label), &at(&fresh, label)));
    }

    /// #1542: the passes compute only what the composite reads. A 32 px
    /// bar at radius 60 samples 152 rows, never downscaled, and Ohio's
    /// dash 210; blurring all of both cost most of an overview frame.
    #[test]
    fn the_blur_passes_cover_only_what_the_composite_reads() {
        let texels = |r: PhysicalRect| i64::from(r.size.w) * i64::from(r.size.h);
        // The bar: 1920x32 out of a 1920x152 sample, sigma 30.
        let (vertical, horizontal) = pass_areas(
            rect(0, 0, 1920, 152),
            (1920, 152),
            rect(0, 0, 1920, 32),
            30.0,
        );
        for area in [vertical, horizontal] {
            assert!(area.contains_rect(rect(0, 0, 1920, 32)), "{area:?}");
            assert!(area.size.h <= 36, "{area:?}");
        }
        // The dash: the vertical pass also covers the columns the
        // horizontal one reaches, 90 to each side.
        let source = rect(730, 870, 460, 210);
        let (vertical, horizontal) = pass_areas(source, (460, 210), rect(850, 990, 220, 84), 30.0);
        assert!(horizontal.contains_rect(rect(120, 120, 220, 84)));
        assert!(vertical.contains_rect(rect(30, 120, 400, 84)));
        assert!(texels(vertical) + texels(horizontal) < 460 * 210 * 2 / 3);
        // A downscaled copy: the same in the target's own texels, and
        // never past its edges.
        let (vertical, horizontal) =
            pass_areas(rect(0, 0, 800, 600), (400, 300), rect(0, 0, 800, 600), 12.0);
        assert_eq!(vertical, rect(0, 0, 400, 300));
        assert_eq!(horizontal, rect(0, 0, 400, 300));
    }

    /// Restricting the passes changes no pixel: each frame is compared
    /// with one whose passes cover their whole targets, after a frame of
    /// another colour left the targets stale.
    #[cfg(feature = "drm")]
    #[test]
    fn restricted_blur_passes_draw_the_same_pixels() {
        use smithay::backend::allocator::Fourcc;
        use smithay::backend::renderer::{Bind, Color32F, ExportMem, Frame, Offscreen, Renderer};
        use smithay::utils::{Buffer, Size, Transform};
        let Some(mut renderer) = headless_renderer() else {
            eprintln!("background blur GL test skipped: no surfaceless EGL");
            return;
        };
        let mut draw = |size: (i32, i32), transform: Transform, region, radius, poison| {
            let buffer: Size<i32, Buffer> = size.into();
            let mut target: smithay::backend::renderer::gles::GlesTexture =
                renderer.create_buffer(Fourcc::Abgr8888, buffer).unwrap();
            let mut bound = renderer.bind(&mut target).unwrap();
            let mut frame = renderer.render(&mut bound, size.into(), transform).unwrap();
            let full = Rectangle::from_size(transform.transform_size(Size::from(size)));
            let base = if poison { [1.0, 0.0, 0.0] } else { [0.0; 3] };
            frame
                .clear(Color32F::new(base[0], base[1], base[2], 1.0), &[full])
                .unwrap();
            if !poison {
                // Blocks, so that both passes have edges to smooth.
                let blocks: Vec<PhysicalRect> = (0..full.size.w / 14 + 1)
                    .flat_map(|x| (0..full.size.h / 10 + 1).map(move |y| (x, y)))
                    .filter(|(x, y)| (x * 7 + y * 3) % 5 < 2)
                    .map(|(x, y)| rect(x * 14, y * 10, 14, 10))
                    .collect();
                frame
                    .clear(Color32F::new(1.0, 1.0, 1.0, 1.0), &blocks)
                    .unwrap();
            }
            let blur = behind(vec![region], radius);
            draw_behind(&mut frame, &blur, &[region], full).unwrap();
            let _ = frame.finish().unwrap();
            let mapping = renderer
                .copy_framebuffer(&bound, Rectangle::from_size(buffer), Fourcc::Abgr8888)
                .unwrap();
            renderer.map_texture(&mapping).unwrap().to_vec()
        };
        let cases = [
            // A bar at the top and a dash near the bottom, unscaled.
            ((640, 360), Transform::Normal, rect(0, 0, 640, 32), 60.0),
            ((640, 360), Transform::Normal, rect(250, 260, 140, 70), 60.0),
            ((360, 640), Transform::_90, rect(250, 260, 140, 70), 60.0),
            ((640, 360), Transform::Flipped180, rect(0, 0, 640, 32), 60.0),
            // Downscaled.
            (
                (960, 720),
                Transform::Normal,
                rect(200, 200, 400, 300),
                24.0,
            ),
        ];
        for (size, transform, region, radius) in cases {
            let mut frames = [true, false].map(|whole| {
                FULL_PASSES.set(true);
                draw(size, transform, region, radius, true);
                FULL_PASSES.set(whole);
                draw(size, transform, region, radius, false)
            });
            FULL_PASSES.set(false);
            let restricted = std::mem::take(&mut frames[1]);
            assert_eq!(
                changed(&frames[0], &restricted),
                Vec::<usize>::new(),
                "{size:?} {transform:?} {region:?}"
            );
        }
        // Release the GL context before the surfaceless display drops.
        drop(renderer);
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

    /// Radius 0 (a pipeline with no blur) is a plain copy: the gaussian
    /// divides by sigma. The stripes stay sharp, but for the grain.
    #[cfg(feature = "drm")]
    #[test]
    fn a_radius_of_zero_copies_what_is_behind_unblurred() {
        use smithay::utils::Transform;
        let Some(mut renderer) = headless_renderer() else {
            eprintln!("background blur GL test skipped: no surfaceless EGL");
            return;
        };
        let size = (160, 120);
        let region = rect(40, 30, 64, 48);
        let mut frame = |blur: &[PhysicalRect]| {
            draw(&mut renderer, size, Transform::Normal, blur, 0.0, 1.0, None)
        };
        let (sharp, copied) = (frame(&[]), frame(&[region]));
        for (i, (a, b)) in sharp.iter().zip(&copied).enumerate() {
            assert!(a.abs_diff(*b) <= 3, "byte {i}: {a} became {b}");
        }
        // Release the GL context before the surfaceless display drops.
        drop(renderer);
    }

    /// The lens on the GPU over sharp stripes: it changes the edge band as
    /// [`lens`] says, leaves the middle and everything outside the region
    /// bit-identical, draws the same when only a part is repainted, and
    /// follows the frame on rotated and flipped targets.
    #[cfg(feature = "drm")]
    #[test]
    fn refraction_bends_the_edge_band_and_nothing_else() {
        use smithay::utils::Transform;
        let Some(mut renderer) = headless_renderer() else {
            eprintln!("background blur GL test skipped: no surfaceless EGL");
            return;
        };
        let region = rect(40, 30, 81, 60);
        let (edge, middle) = (16, rect(56, 46, 49, 28));
        let effects = |strength, tint| EffectParams {
            noise: 0.0,
            refraction: Refraction {
                strength,
                edge_size: edge as f32,
                tint,
                ..Refraction::default()
            },
            ..EffectParams::default()
        };
        for transform in [
            Transform::Normal,
            Transform::_90,
            Transform::Flipped180,
            Transform::Flipped270,
        ] {
            let label = format!("{transform:?}");
            let frame_size = (160, 120);
            let size =
                transform.transform_size(smithay::utils::Size::<i32, Physical>::from(frame_size));
            let mut frame = |visible: Option<&[PhysicalRect]>, effects, mark| {
                draw_effects(
                    &mut renderer,
                    (size.w, size.h),
                    transform,
                    &[region],
                    visible,
                    0.0,
                    1.0,
                    effects,
                    mark,
                )
            };
            let none = EffectParams {
                noise: 0.0,
                ..EffectParams::default()
            };
            let plain = frame(None, none, None);
            // Strength 0 without a tint draws as no refraction does.
            assert_eq!(frame(None, effects(0.0, [1.0, 0.0, 0.0, 0.0]), None), plain);
            let bent = frame(None, effects(1.0, [0.0; 4]), None);
            // Where a frame rectangle lands in the buffer: the pixels a
            // mark of a colour the stripes lack changes.
            let mut pixels = |area| changed(&plain, &frame(None, none, Some(area)));
            let (inside, middle) = (pixels(region), pixels(middle));
            // The pixels at mid-height from the left edge inward.
            let row: Vec<usize> = (0..edge)
                .map(|x| pixels(rect(region.loc.x + x, 60, 1, 1))[0])
                .collect();
            let moved = changed(&plain, &bent);
            assert!(moved.iter().all(|i| inside.contains(i)), "{label}: outside");
            assert!(!moved.iter().any(|i| middle.contains(i)), "{label}: middle");
            assert!(moved.len() > inside.len() / 5, "{label}: {}", moved.len());
            // Each pixel shows the stripes (4 px white, 4 px black) where
            // the Rust mirror looks, interpolated.
            let half = [region.size.w as f32 / 2.0, region.size.h as f32 / 2.0];
            for (x, i) in row.iter().enumerate() {
                let p = [x as f32 + 0.5 - half[0], 60.5 - 30.0 - half[1]];
                let [dx, _] = lens(p, half, 0.0, edge as f32, 1.0, 2.0, 0.0);
                let at = region.loc.x as f32 + x as f32 + dx;
                let stripe = |x: f32| if x.rem_euclid(8.0) < 4.0 { 255.0 } else { 0.0 };
                let (low, part) = (at.floor(), at.fract());
                let want = stripe(low) * (1.0 - part) + stripe(low + 1.0) * part;
                let got = f32::from(bent[i * 4]);
                assert!((got - want).abs() <= 6.0, "{label} x {x}: {got} for {want}");
            }
            // A repaint of a corner alone draws what the whole did.
            let corner = rect(40, 30, 10, 60);
            let part = frame(Some(&[corner]), effects(1.0, [0.0; 4]), None);
            let mut pixels = |area| changed(&plain, &frame(None, none, Some(area)));
            for i in pixels(corner) {
                assert_eq!(part[i * 4..i * 4 + 4], bent[i * 4..i * 4 + 4], "{label}");
            }
            // The tint covers the shape, lens or not.
            let tinted = frame(None, effects(0.0, [0.0, 1.0, 0.0, 1.0]), None);
            for &i in &inside {
                assert_eq!(tinted[i * 4..i * 4 + 4], [0, 255, 0, 255], "{label}");
            }
            assert_eq!(changed(&plain, &tinted).len(), inside.len(), "{label}");
        }
        // Release the GL context before the surfaceless display drops.
        drop(renderer);
    }

    /// `falloff`, `rgb_fringing` and `backdrop_zoom` on the GPU over sharp
    /// stripes: each channel is looked up where [`lens`], spread by a
    /// quarter of the fringing for red and blue, and the zoom about the
    /// glass's centre say.
    #[cfg(feature = "drm")]
    #[test]
    fn refraction_samples_follow_falloff_fringing_and_zoom() {
        use smithay::utils::Transform;
        let Some(mut renderer) = headless_renderer() else {
            eprintln!("background blur GL test skipped: no surfaceless EGL");
            return;
        };
        let region = rect(40, 30, 81, 60);
        let edge = 16;
        let sample = sample_area(&[region], 0.0).unwrap();
        let effects = |strength, falloff, fringing, zoom| EffectParams {
            noise: 0.0,
            saturation: 1.0,
            refraction: Refraction {
                strength,
                edge_size: edge as f32,
                tint: [0.0; 4],
                falloff,
                fringing,
                zoom,
                ..Refraction::default()
            },
            ..EffectParams::default()
        };
        for transform in [Transform::Normal, Transform::_90, Transform::Flipped180] {
            let size =
                transform.transform_size(smithay::utils::Size::<i32, Physical>::from((160, 120)));
            let mut frame = |effects, mark| {
                draw_effects(
                    &mut renderer,
                    (size.w, size.h),
                    transform,
                    &[region],
                    None,
                    0.0,
                    1.0,
                    effects,
                    mark,
                )
            };
            let none = effects(0.0, 2.0, 0.0, 1.0);
            let plain = frame(none, None);
            // Without a lens or a zoom the sampling changes nothing.
            assert_eq!(frame(effects(0.0, 1.25, 1.0, 1.0), None), plain);
            let inside = changed(&plain, &frame(none, Some(region)));
            // The pixels at mid-height from the left edge to the middle.
            let row: Vec<usize> = (0..region.size.w / 2)
                .map(|x| {
                    let mark = rect(region.loc.x + x, 60, 1, 1);
                    changed(&plain, &frame(none, Some(mark)))[0]
                })
                .collect();
            for (strength, falloff, fringing, zoom) in [
                (1.0, 1.0, 0.0, 1.0),
                (1.0, 6.0, 0.0, 1.0),
                (1.0, 2.0, 1.0, 1.0),
                (0.0, 2.0, 0.0, 2.0),
                (0.0, 2.0, 0.0, 0.5),
                (1.0, 1.25, 0.5, 1.5),
            ] {
                let label = format!("{transform:?} {strength} {falloff} {fringing} {zoom}");
                let drawn = frame(effects(strength, falloff, fringing, zoom), None);
                assert!(
                    changed(&plain, &drawn).iter().all(|i| inside.contains(i)),
                    "{label}: outside"
                );
                let half = [region.size.w as f32 / 2.0, region.size.h as f32 / 2.0];
                for (x, i) in row.iter().enumerate() {
                    let p = [x as f32 + 0.5 - half[0], 60.5 - 30.0 - half[1]];
                    let [dx, _] = lens(p, half, 0.0, edge as f32, strength, falloff, 0.0);
                    for (channel, spread) in [1.0, 0.0, -1.0].into_iter().enumerate() {
                        let at = (region.loc.x as f32 + half[0] + p[0] / zoom - 0.5
                            + dx * (1.0 + 0.25 * fringing * spread))
                            .clamp(
                                sample.loc.x as f32,
                                (sample.loc.x + sample.size.w - 1) as f32,
                            );
                        let stripe = |x: f32| if x.rem_euclid(8.0) < 4.0 { 255.0 } else { 0.0 };
                        let (low, part) = (at.floor(), at.fract());
                        let want = stripe(low) * (1.0 - part) + stripe(low + 1.0) * part;
                        let got = f32::from(drawn[i * 4 + channel]);
                        assert!(
                            (got - want).abs() <= 8.0,
                            "{label} x {x} channel {channel}: {got} for {want}"
                        );
                    }
                }
            }
        }
        // Release the GL context before the surfaceless display drops.
        drop(renderer);
    }

    /// `refraction_style`, `rim_width`, `reach` and `texture_repeat` on the
    /// GPU over sharp stripes: the neutral shape draws the lens as before,
    /// and each parameter moves the lookups where [`lens`] and the mirror
    /// say.
    #[cfg(feature = "drm")]
    #[test]
    fn refraction_shape_changes_the_lens_and_the_neutral_shape_does_not() {
        use smithay::utils::Transform;
        use tuna_shell_control::features::refraction_shape::GlassShape;
        let Some(mut renderer) = headless_renderer() else {
            eprintln!("background blur GL test skipped: no surfaceless EGL");
            return;
        };
        let region = rect(40, 30, 81, 60);
        let sample = sample_area(&[region], 0.0).unwrap();
        let lensed = |strength, zoom, shape: Option<GlassShape>| {
            let mut effects = EffectParams {
                noise: 0.0,
                saturation: 1.0,
                refraction: Refraction {
                    strength,
                    edge_size: 16.0,
                    zoom,
                    ..Refraction::default()
                },
                ..EffectParams::default()
            };
            if let Some(shape) = shape {
                effects.refraction.set_shape(shape);
            }
            effects
        };
        let neutral = GlassShape::NEUTRAL;
        let mut frame = |effects, mark| {
            draw_effects(
                &mut renderer,
                (160, 120),
                Transform::Normal,
                &[region],
                None,
                0.0,
                1.0,
                effects,
                mark,
            )
        };
        let plain = frame(lensed(0.0, 1.0, None), None);
        let row: Vec<usize> = (0..region.size.w)
            .map(|x| {
                let mark = rect(region.loc.x + x, 60, 1, 1);
                changed(&plain, &frame(lensed(0.0, 1.0, None), Some(mark)))[0]
            })
            .collect();
        for (strength, zoom) in [(1.0, 1.0), (0.0, 0.5), (1.0, 0.5)] {
            assert_eq!(
                frame(lensed(strength, zoom, Some(neutral)), None),
                frame(lensed(strength, zoom, None), None),
                "{strength} {zoom}: neutral"
            );
        }
        for (strength, zoom, shape) in [
            (
                1.0,
                1.0,
                GlassShape {
                    refraction_style_milli: 1000,
                    ..neutral
                },
            ),
            (
                1.0,
                1.0,
                GlassShape {
                    rim_width_milli: 6500,
                    ..neutral
                },
            ),
            (
                1.0,
                1.0,
                GlassShape {
                    rim_width_milli: 1000,
                    ..neutral
                },
            ),
            (
                1.0,
                1.0,
                GlassShape {
                    reach_milli: 28_000,
                    ..neutral
                },
            ),
            (
                0.0,
                0.5,
                GlassShape {
                    mirrored: true,
                    ..neutral
                },
            ),
            (
                1.0,
                0.5,
                GlassShape {
                    mirrored: true,
                    ..neutral
                },
            ),
        ] {
            let label = format!("{strength} {zoom} {shape:?}");
            let effects = lensed(strength, zoom, Some(shape));
            let drawn = frame(effects, None);
            assert_ne!(
                drawn,
                frame(lensed(strength, zoom, None), None),
                "{label}: unchanged"
            );
            let glass = effects.refraction;
            let half = [region.size.w as f32 / 2.0, region.size.h as f32 / 2.0];
            for (x, i) in row.iter().enumerate() {
                let p = [x as f32 + 0.5 - half[0], 60.5 - 30.0 - half[1]];
                let band = glass.band(half[0].min(half[1]));
                let [dx, _] = lens(p, half, 0.0, band, strength, glass.falloff, glass.style);
                // In sample pixels, from the sample's left edge.
                let mut at = region.loc.x as f32 + half[0] + p[0] / zoom + dx - sample.loc.x as f32;
                let width = sample.size.w as f32;
                if glass.mirrored {
                    at = width - (at.rem_euclid(2.0 * width) - width).abs();
                }
                let at = sample.loc.x as f32 + (at - 0.5).clamp(0.0, width - 1.0);
                let stripe = |x: f32| if x.rem_euclid(8.0) < 4.0 { 255.0 } else { 0.0 };
                let (low, part) = (at.floor(), at.fract());
                let want = stripe(low) * (1.0 - part) + stripe(low + 1.0) * part;
                let got = f32::from(drawn[i * 4 + 1]);
                assert!((got - want).abs() <= 8.0, "{label} x {x}: {got} for {want}");
            }
        }
        // Release the GL context before the surfaceless display drops.
        drop(renderer);
    }

    /// The lighting on the GPU, over sharp stripes and without a lens: it
    /// changes the rim as [`light`] says, on rotated and flipped targets
    /// too, and leaves the centre bit-identical; with every strength 0 the
    /// frame is the one drawn without it.
    #[cfg(feature = "drm")]
    #[test]
    fn refraction_lighting_lights_the_rim_and_leaves_the_centre() {
        use smithay::utils::Transform;
        let Some(mut renderer) = headless_renderer() else {
            eprintln!("background blur GL test skipped: no surfaceless EGL");
            return;
        };
        let region = rect(40, 30, 80, 60);
        let centre = rect(48, 38, 64, 44);
        let effects = |lighting| EffectParams {
            noise: 0.0,
            refraction: Refraction {
                lighting,
                ..Refraction::default()
            },
            ..EffectParams::default()
        };
        let lit = Lighting {
            gloss: 1.0,
            specular: 0.5,
            edge_shadow: 1.0,
            edge_glow: 1.0,
            shadow: 1.0,
            width: 6.0,
            ..Lighting::default()
        };
        let dark = Lighting {
            angle: 1.0,
            width: 6.0,
            two_sided: false,
            ..Lighting::default()
        };
        for (size, transform) in [
            ((160, 120), Transform::Normal),
            ((120, 160), Transform::_90),
            ((160, 120), Transform::Flipped180),
        ] {
            let mut frame = |effects: EffectParams| {
                draw_effects(
                    &mut renderer,
                    size,
                    transform,
                    &[region],
                    None,
                    0.0,
                    1.0,
                    effects,
                    None,
                )
            };
            let plain = frame(effects(Lighting::default()));
            assert_eq!(frame(effects(dark)), plain, "{transform:?}: unlit");
            let drawn = frame(effects(lit));
            // Where a frame rectangle lands in the buffer.
            let mut lands = |area: PhysicalRect| {
                let draw =
                    |renderer: &mut _, mark| draw(renderer, size, transform, &[], 0.0, 1.0, mark);
                let sharp = draw(&mut renderer, None);
                let marked = draw(&mut renderer, Some(area));
                changed(&sharp, &marked)
            };
            let (region, centre) = (lands(region), lands(centre));
            let differs = changed(&plain, &drawn);
            assert!(differs.len() > 400, "{transform:?}: {}", differs.len());
            for i in differs {
                assert!(region.contains(&i), "{transform:?}: pixel {i} outside");
                assert!(
                    !centre.contains(&i),
                    "{transform:?}: pixel {i} in the centre"
                );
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
            let behind = Behind {
                effects: *effects,
                ..behind(vec![full], 8.0)
            };
            draw_behind(&mut frame, &behind, &[full], full).unwrap();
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
        draw_behind(&mut frame, &behind(vec![full], 8.0), &[full], full).unwrap();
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
