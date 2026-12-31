//! Blur my Shell's own settings, read where the extension keeps them
//! (`/org/gnome/shell/extensions/blur-my-shell/`), so a GNOME user's
//! setup carries over to Tuna's built-in blur (blur.rs):
//!
//! - Each part's `blur` switch (panel, dash-to-dock, popup and its
//!   `blur-*` switches, appfolder, overview, lockscreen). A part is blurred when
//!   `org.tuna.shell.blur` and Blur my Shell both say so; both default
//!   to on, so either can turn a part off.
//! - Its effect pipelines (settings 2 and later): each part names one,
//!   or with `pipeline-auto-mode` (the default) one for the light and one
//!   for the dark style (`conveniences/style.js` `get_pipeline_id`). The
//!   look Tuna can draw is the pipeline's blur: its radius and brightness
//!   (`effects/blur/dual_kawase_params.js`), then its colour (`color`
//!   and `blend_mode`), noise and luminosity (`saturation_multiplicator`)
//!   effects, sent for each part (`SetBlurPartStyle`), and its
//!   `refraction`: a lens along the edge (`strength`, `edge_size`), a tint
//!   (`tint`, `tint_color`) and a blur of its own (`blur_radius`), how the
//!   lens fades (`falloff`), splits colours (`rgb_fringing`) and magnifies
//!   the backdrop (`backdrop_zoom`), those three sent as the
//!   `refraction_sampling` feature, how its glass is shaped
//!   (`refraction_style`, `rim_width`, `reach`, `texture_repeat`), sent as
//!   the `refraction_shape` feature, and how
//!   its glass is lit (`gloss`, `fresnel_*`, `specular_strength`,
//!   `edge_shadow`, `edge_glow`, `shadow`), sent as the
//!   `refraction_lighting` feature, all with
//!   the extension's defaults. Its other parameters are ignored, and wave
//!   is not drawn, as its animation would repaint continuously
//!   (docs/dock-and-blur.md). A pipeline the part names that does not exist is
//!   `pipeline_default`, as the extension's settings updater repairs it
//!   (`queue_missing_pipeline_references`).
//!   The root `sigma` and `brightness` are read only without pipelines,
//!   as Blur my Shell 1 kept them; its migration made a radius of twice
//!   sigma (`migrate_dynamic_blur_pipelines`).

use gio::prelude::*;
use tuna_shell_control::features::refraction_lighting::GlassLighting;
use tuna_shell_control::features::refraction_sampling::GlassSampling;
use tuna_shell_control::features::refraction_shape::GlassShape;
use tuna_shell_control::{BlurEffects, BlurRefraction};

/// Blur my Shell's blur effects: the current dual Kawase blur and the
/// gaussian blurs of earlier pipelines.
const BLUR_EFFECTS: [&str; 4] = [
    "dual_kawase_blur",
    "gaussian_blur",
    "native_static_gaussian_blur",
    "native_dynamic_gaussian_blur",
];

/// The blur a pipeline draws, in Blur my Shell's terms.
#[derive(Clone, Debug, PartialEq)]
pub struct PipelineBlur {
    /// Blur radius, logical pixels (`unscaled_radius`), 0 to 100.
    pub radius: f64,
    /// What the blurred backdrop is multiplied by, 0 to 1.
    pub brightness: f64,
    /// The pipeline's colour, noise, luminosity and refraction effects, for
    /// `SetBlurPartStyle` (the bar's also for `SetBlurEffects`); neutral
    /// when it has none.
    pub effects: BlurEffects,
    /// Where the refraction looks up the backdrop, for the
    /// `refraction_sampling` feature; neutral without one.
    pub sampling: GlassSampling,
    /// How the refraction's glass is shaped, for the `refraction_shape`
    /// feature; neutral without one.
    pub shape: GlassShape,
    /// How the refraction lights the glass, for the `refraction_lighting`
    /// feature; unlit without one.
    pub lighting: GlassLighting,
    /// The pipeline's other effects, which Tuna does not draw.
    pub undrawn: Vec<String>,
}

impl PipelineBlur {
    /// `SetBlurStyle`'s sigma (half the radius, as clutter-blur.c's
    /// sigma is) and brightness in thousandths.
    pub fn wire(&self) -> (u32, u32) {
        (
            (self.radius / 2.0).round() as u32,
            (self.brightness * 1000.0).round() as u32,
        )
    }
}

/// A number in an effect's params: Blur my Shell writes doubles, and
/// whole numbers (`unscaled_radius: <30>`) as int32.
fn number(value: &glib::Variant) -> Option<f64> {
    value
        .get::<f64>()
        .or_else(|| value.get::<i32>().map(f64::from))
        .or_else(|| value.get::<u32>().map(f64::from))
        .or_else(|| value.get::<i64>().map(|v| v as f64))
        .filter(|v| v.is_finite())
}

/// A colour effect's `color`, an RGBA tuple of doubles, in thousandths.
fn color_milli(value: &glib::Variant) -> Option<[u32; 4]> {
    // `n_children` panics on anything but a container.
    if !value.is_container() || value.n_children() != 4 {
        return None;
    }
    let mut out = [0; 4];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = milli(number(&value.child_value(i))?, 1.0);
    }
    Some(out)
}

/// `value` in thousandths, bounded to `0..=max` first.
fn milli(value: f64, max: f64) -> u32 {
    (value.clamp(0.0, max) * 1000.0).round() as u32
}

/// Blur my Shell's default refraction `tint_color`.
const REFRACTION_TINT: [u32; 4] = [714, 714, 714, 1000];

/// The blur of pipeline `id` in `pipelines` (Blur my Shell's
/// `a{sa{sv}}`): its first blur effect's `unscaled_radius` (or `radius`)
/// and `brightness`, with the extension's defaults (30, 0.6) for one it
/// leaves out. A pipeline with no blur effect draws none: radius 0,
/// brightness 1. A refraction effect's `blur_radius` adds to the radius
/// as gaussians do, by the root of the squares. `None` when there is no such pipeline.
pub fn pipeline_blur(pipelines: &glib::Variant, id: &str) -> Option<PipelineBlur> {
    if !pipelines.is_container() {
        return None;
    }
    let pipeline = pipelines
        .iter()
        .filter(|entry| entry.n_children() == 2)
        .find(|entry| entry.child_value(0).str() == Some(id))
        .map(|entry| entry.child_value(1))
        .filter(|pipeline| pipeline.is_type(glib::VariantTy::VARDICT))?;
    let pipeline = glib::VariantDict::new(Some(&pipeline));
    let effects = pipeline
        .lookup_value("effects", None)
        .filter(|effects| effects.is_container());
    let mut blur = None;
    let mut undrawn = Vec::new();
    let mut effects_out = BlurEffects::NEUTRAL;
    let mut sampling = GlassSampling::NEUTRAL;
    let mut shape = GlassShape::NEUTRAL;
    let mut lighting = GlassLighting::NEUTRAL;
    let (mut has_color, mut has_noise, mut has_luminosity) = (false, false, false);
    // The first refraction effect's `blur_radius`.
    let mut glass_blur = None;
    for effect in effects.iter().flat_map(|effects| effects.iter()) {
        let effect = effect.as_variant().unwrap_or(effect);
        if !effect.is_type(glib::VariantTy::VARDICT) {
            continue;
        }
        let effect = glib::VariantDict::new(Some(&effect));
        let Some(kind) = effect
            .lookup_value("type", Some(glib::VariantTy::STRING))
            .and_then(|v| v.str().map(str::to_owned))
        else {
            continue;
        };
        let params = effect
            .lookup_value("params", Some(glib::VariantTy::VARDICT))
            .map(|p| glib::VariantDict::new(Some(&p)));
        let param = |name: &str| {
            params
                .as_ref()
                .and_then(|p| p.lookup_value(name, None))
                .and_then(|v| number(&v))
        };
        // The first of each of these effects is drawn.
        match kind.as_str() {
            "color" if !has_color => {
                has_color = true;
                if let Some(color) = params
                    .as_ref()
                    .and_then(|p| p.lookup_value("color", None))
                    .and_then(|v| color_milli(&v))
                {
                    effects_out.color_rgba_milli = color;
                }
                if let Some(mode) = param("blend_mode") {
                    effects_out.blend_mode = mode.max(0.0) as u32;
                }
                continue;
            }
            "noise" if !has_noise => {
                has_noise = true;
                if let Some(noise) = param("noise") {
                    effects_out.noise_milli = milli(noise, 1.0);
                }
                continue;
            }
            "luminosity" if !has_luminosity => {
                has_luminosity = true;
                if let Some(saturation) = param("saturation_multiplicator") {
                    effects_out.saturation_milli = milli(saturation, 4.0);
                }
                continue;
            }
            "refraction" if glass_blur.is_none() => {
                let or = |name: &str, default: f64| param(name).unwrap_or(default);
                glass_blur = Some(or("blur_radius", 3.0).clamp(0.0, 48.0));
                let [r, g, b, a] = params
                    .as_ref()
                    .and_then(|p| p.lookup_value("tint_color", None))
                    .and_then(|v| color_milli(&v))
                    .unwrap_or(REFRACTION_TINT);
                let tint = or("tint", 0.1).clamp(0.0, 1.0);
                effects_out.refraction = BlurRefraction {
                    strength_milli: milli(or("strength", 1.0), 1.0),
                    edge_size: or("edge_size", 32.0)
                        .clamp(1.0, f64::from(BlurRefraction::MAX_EDGE_SIZE))
                        .round() as u32,
                    tint_rgba_milli: [r, g, b, (f64::from(a) * tint).round() as u32],
                };
                sampling = GlassSampling {
                    falloff_milli: milli(or("falloff", 1.25).max(0.25), 20.0),
                    rgb_fringing_milli: milli(or("rgb_fringing", 0.13), 1.0),
                    backdrop_zoom_milli: milli(or("backdrop_zoom", 1.0).max(0.1), 4.0),
                };
                shape = GlassShape {
                    refraction_style_milli: milli(or("refraction_style", 0.0), 1.0),
                    rim_width_milli: milli(or("rim_width", 4.8).max(1.0), 6.5),
                    reach_milli: milli(or("reach", 0.0), 500.0),
                    // An integer: 0 clamps, 1 mirrors.
                    mirrored: or("texture_repeat", 0.0).round() >= 1.0,
                };
                lighting = GlassLighting {
                    gloss_milli: milli(or("gloss", 1.0), 1.0),
                    fresnel_angle_millideg: (or("fresnel_angle", 0.0).clamp(-180.0, 180.0) * 1000.0)
                        .round() as i32,
                    fresnel_width_milli: milli(or("fresnel_width", 1.5).max(0.5), 6.0),
                    fresnel_two_sided: params
                        .as_ref()
                        .and_then(|p| p.lookup_value("fresnel_two_sided", None))
                        .and_then(|v| v.get::<bool>())
                        .unwrap_or(true),
                    specular_strength_milli: milli(or("specular_strength", 0.1), 1.0),
                    edge_shadow_milli: milli(or("edge_shadow", 0.7), 1.0),
                    edge_glow_milli: milli(or("edge_glow", 0.5), 1.0),
                    shadow_milli: milli(or("shadow", 0.3), 1.0),
                };
                continue;
            }
            _ => {}
        }
        if !BLUR_EFFECTS.contains(&kind.as_str()) || blur.is_some() {
            if !BLUR_EFFECTS.contains(&kind.as_str()) {
                undrawn.push(kind);
            }
            continue;
        }
        let radius = param("unscaled_radius").or_else(|| param("radius"));
        blur = Some((
            radius.unwrap_or(30.0).clamp(0.0, 100.0),
            param("brightness").unwrap_or(0.6).clamp(0.0, 1.0),
        ));
    }
    let (radius, brightness) = blur.unwrap_or((0.0, 1.0));
    Some(PipelineBlur {
        radius: radius.hypot(glass_blur.unwrap_or(0.0)).min(100.0),
        brightness,
        effects: effects_out,
        sampling,
        shape,
        lighting,
        undrawn,
    })
}

fn has_key(settings: &gio::Settings, key: &str) -> bool {
    settings
        .settings_schema()
        .is_some_and(|schema| schema.has_key(key))
}

/// The pipeline a part uses in the `dark` or light style: `pipeline`,
/// or with `pipeline-auto-mode` `pipeline-dark` or `pipeline-light`.
pub fn component_pipeline(part: Option<&gio::Settings>, dark: bool) -> String {
    let Some(part) = part else {
        return "pipeline_default".into();
    };
    let string = |key: &str, default: &str| {
        if has_key(part, key) {
            part.string(key).to_string()
        } else {
            default.to_owned()
        }
    };
    let auto = has_key(part, "pipeline-auto-mode") && part.boolean("pipeline-auto-mode");
    if auto && dark {
        string("pipeline-dark", "pipeline_default")
    } else if auto {
        string("pipeline-light", "pipeline_default_light")
    } else {
        string("pipeline", "pipeline_default")
    }
}

/// Whether the shell is in the dark style, as GNOME Shell 51's
/// `Main.getStyleVariant()` decides for the user session (whose mode
/// prefers dark): dark unless `color-scheme` is `prefer-light`.
pub fn dark_style(interface: Option<&gio::Settings>) -> bool {
    !interface
        .is_some_and(|i| has_key(i, "color-scheme") && i.string("color-scheme") == "prefer-light")
}

/// The blur `part` draws from `root`'s pipelines in the `dark` or light
/// style, or `None` when `root` has no pipelines (Blur my Shell 1, or no
/// Blur my Shell at all: the root `sigma` and `brightness` apply).
pub fn part_blur(
    root: Option<&gio::Settings>,
    part: Option<&gio::Settings>,
    dark: bool,
) -> Option<PipelineBlur> {
    let root = root.filter(|root| has_key(root, "pipelines"))?;
    let pipelines = root.value("pipelines");
    if pipelines.n_children() == 0 {
        return None;
    }
    let id = component_pipeline(part, dark);
    pipeline_blur(&pipelines, &id).or_else(|| pipeline_blur(&pipelines, "pipeline_default"))
}

/// A Blur my Shell switch: `key` in `part`, on when the schema or key is
/// missing (every switch Tuna reads defaults to on in the extension).
pub fn switch(part: Option<&gio::Settings>, key: &str) -> bool {
    match part {
        Some(part) if has_key(part, key) => part.boolean(key),
        _ => true,
    }
}

/// Blur my Shell's overview `style-components`, or its default (3,
/// automatic) without the key.
pub fn style_components(overview: Option<&gio::Settings>) -> i32 {
    match overview {
        Some(overview) if has_key(overview, "style-components") => overview.int("style-components"),
        _ => 3,
    }
}

/// Blur my Shell's dash style: `style-dash-to-dock` 0 is transparent.
pub fn dash_transparent(dash: Option<&gio::Settings>) -> bool {
    dash.is_some_and(|d| has_key(d, "style-dash-to-dock") && d.int("style-dash-to-dock") == 0)
}

/// Blur my Shell's `screenshot-corner-radius`, the screenshot UI panel's,
/// or its default without the key.
pub fn screenshot_radius(popup: Option<&gio::Settings>) -> i32 {
    match popup {
        Some(popup) if has_key(popup, "screenshot-corner-radius") => {
            popup.int("screenshot-corner-radius")
        }
        _ => 32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_settings::SettingsFixture;

    /// The pipelines himachal's owner's GNOME session holds (Blur my
    /// Shell 2, settings-version 10), as `dconf dump` printed them.
    const OWNER_PIPELINES: &str = "{'pipeline_default': {'name': <'Default'>, 'effects': <[<{'type': <'dual_kawase_blur'>, 'id': <'effect_000000000000'>, 'params': <{'unscaled_radius': <30>, 'brightness': <0.59999999999999998>}>}>]>}, 'pipeline_migrated_dynamic_blur': {'name': <'Migrated dynamic blur'>, 'effects': <[<{'type': <'dual_kawase_blur'>, 'id': <'effect_migrated_dynamic_blur'>, 'params': <{'unscaled_radius': <60>, 'brightness': <0.59999999999999998>}>}>]>}, 'pipeline_liquid_glass': {'name': <'Liquid Glass'>, 'effects': <[<{'type': <'luminosity'>, 'id': <'effect_liquid_glass_luminosity'>, 'params': <{'saturation_multiplicator': <1.1000000000000001>}>}>, <{'type': <'refraction'>, 'id': <'effect_liquid_glass_refraction'>, 'params': <{'tint': <0>}>}>, <{'type': <'noise'>, 'id': <'effect_liquid_glass_noise'>, 'params': <{'noise': <0.10000000000000001>}>}>]>}, 'pipeline_classic_dark_background': {'name': <'Classic Dark Background'>, 'effects': <[<{'type': <'dual_kawase_blur'>, 'id': <'effect_classic_dark_blur'>, 'params': <{'unscaled_radius': <30>, 'brightness': <0.59999999999999998>}>}>, <{'type': <'color'>, 'id': <'effect_classic_dark_color'>, 'params': <{'color': <(0.40000000000000002, 0.40000000000000002, 0.40000000000000002, 0.34999999999999998)>, 'blend_mode': <17>}>}>]>}, 'pipeline_default_light': {'name': <'Default (Light mode)'>, 'effects': <[<{'type': <'dual_kawase_blur'>, 'id': <'effect_default_light_blur'>, 'params': <{'unscaled_radius': <30>, 'brightness': <1>}>}>, <{'type': <'color'>, 'id': <'effect_default_light_color'>, 'params': <{'color': <(1.0, 1.0, 1.0, 0.5)>, 'blend_mode': <3>}>}>]>}}";

    fn owner_pipelines() -> glib::Variant {
        glib::Variant::parse(
            Some(glib::VariantTy::new("a{sa{sv}}").unwrap()),
            OWNER_PIPELINES,
        )
        .expect("the owner's pipelines parse")
    }

    fn fixture() -> SettingsFixture {
        SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ))
    }

    #[test]
    fn a_refractions_lighting_takes_the_extensions_defaults_and_bounds() {
        let lighting = |params: &str| {
            pipeline_blur(&pipeline_of(&[("refraction", params)]), "p")
                .unwrap()
                .lighting
        };
        let defaults = GlassLighting {
            gloss_milli: 1000,
            fresnel_angle_millideg: 0,
            fresnel_width_milli: 1500,
            fresnel_two_sided: true,
            specular_strength_milli: 100,
            edge_shadow_milli: 700,
            edge_glow_milli: 500,
            shadow_milli: 300,
        };
        assert_eq!(lighting("{'tint': <0>}"), defaults);
        assert_eq!(
            lighting("{'gloss': <0.25>, 'fresnel_angle': <-90>, 'fresnel_width': <3.0>, 'fresnel_two_sided': <false>, 'specular_strength': <0.5>, 'edge_shadow': <0>, 'edge_glow': <1>, 'shadow': <0.2>}"),
            GlassLighting {
                gloss_milli: 250,
                fresnel_angle_millideg: -90_000,
                fresnel_width_milli: 3000,
                fresnel_two_sided: false,
                specular_strength_milli: 500,
                edge_shadow_milli: 0,
                edge_glow_milli: 1000,
                shadow_milli: 200,
            }
        );
        let low = lighting("{'gloss': <-1>, 'fresnel_angle': <-500>, 'fresnel_width': <0.0>}");
        assert_eq!(
            (
                low.gloss_milli,
                low.fresnel_angle_millideg,
                low.fresnel_width_milli
            ),
            (0, -180_000, 500)
        );
        let high = lighting("{'shadow': <9>, 'fresnel_angle': <500>, 'fresnel_width': <60>}");
        assert_eq!(
            (
                high.shadow_milli,
                high.fresnel_angle_millideg,
                high.fresnel_width_milli
            ),
            (1000, 180_000, 6000)
        );
        // Without a refraction, nothing is lit.
        let none = pipeline_blur(&pipeline_of(&[("noise", "{'noise': <0.1>}")]), "p").unwrap();
        assert_eq!(none.lighting, GlassLighting::NEUTRAL);
    }

    #[test]
    fn a_pipelines_blur_is_its_first_blur_effect() {
        let pipelines = owner_pipelines();
        let default = pipeline_blur(&pipelines, "pipeline_default").unwrap();
        assert_eq!((default.radius, default.brightness), (30.0, 0.6));
        assert!(default.undrawn.is_empty());
        assert_eq!(default.wire(), (15, 600));
        let migrated = pipeline_blur(&pipelines, "pipeline_migrated_dynamic_blur").unwrap();
        assert_eq!(migrated.wire(), (30, 600));
        assert_eq!(default.effects, BlurEffects::NEUTRAL);
        // An int32 brightness, and a white colour at 0.5 in Overlay.
        let light = pipeline_blur(&pipelines, "pipeline_default_light").unwrap();
        assert_eq!((light.radius, light.brightness), (30.0, 1.0));
        assert!(light.undrawn.is_empty());
        assert_eq!(
            light.effects,
            BlurEffects {
                color_rgba_milli: [1000, 1000, 1000, 500],
                blend_mode: 3,
                ..BlurEffects::NEUTRAL
            }
        );
        // Grey 0.4 at alpha 0.35, mode 17 (the compositor draws it as Normal).
        let dark = pipeline_blur(&pipelines, "pipeline_classic_dark_background").unwrap();
        assert_eq!(
            dark.effects,
            BlurEffects {
                color_rgba_milli: [400, 400, 400, 350],
                blend_mode: 17,
                ..BlurEffects::NEUTRAL
            }
        );
        assert!(dark.effects.is_valid());
        // No blur effect: only the refraction's own blur, at its default
        // radius 3; saturation, noise and the lens are drawn.
        let glass = pipeline_blur(&pipelines, "pipeline_liquid_glass").unwrap();
        assert_eq!((glass.radius, glass.brightness), (3.0, 1.0));
        assert!(glass.undrawn.is_empty(), "{:?}", glass.undrawn);
        assert_eq!(
            glass.effects,
            BlurEffects {
                noise_milli: 100,
                saturation_milli: 1100,
                refraction: BlurRefraction {
                    strength_milli: 1000,
                    edge_size: 32,
                    tint_rgba_milli: [714, 714, 714, 0],
                },
                ..BlurEffects::NEUTRAL
            }
        );
        assert!(pipeline_blur(&pipelines, "pipeline_missing").is_none());
    }

    /// A pipeline `p` of `effects`, each a type and its params.
    fn pipeline_of(effects: &[(&str, &str)]) -> glib::Variant {
        let effects: Vec<String> = effects
            .iter()
            .map(|(kind, params)| format!("<{{'type': <'{kind}'>, 'params': <{params}>}}>"))
            .collect();
        glib::Variant::parse(
            Some(glib::VariantTy::new("a{sa{sv}}").unwrap()),
            &format!("{{'p': {{'effects': <[{}]>}}}}", effects.join(", ")),
        )
        .expect("the pipeline parses")
    }

    #[test]
    fn a_refraction_effect_has_the_extensions_defaults_and_bounds() {
        let glass = |params: &str| {
            let blur = pipeline_blur(&pipeline_of(&[("refraction", params)]), "p").unwrap();
            assert!(blur.undrawn.is_empty());
            assert!(blur.effects.is_valid(), "{params}: {blur:?}");
            assert_eq!(blur.brightness, 1.0);
            (blur.radius, blur.effects.refraction)
        };
        let refraction = |strength_milli, edge_size, tint_rgba_milli| BlurRefraction {
            strength_milli,
            edge_size,
            tint_rgba_milli,
        };
        let default = (3.0, refraction(1000, 32, [714, 714, 714, 100]));
        assert_eq!(glass("@a{sv} {}"), default);
        // Parameters Tuna does not draw change nothing, nor do those
        // carried beside the lens (below).
        assert_eq!(
            glass("{'falloff': <2.0>, 'rgb_fringing': <1.0>, 'gloss': <1.0>}"),
            default
        );
        // The tint colour's own alpha counts too.
        assert_eq!(
            glass(
                "{'strength': <0.5>, 'edge_size': <20>, 'blur_radius': <0>, \
                 'tint': <0.5>, 'tint_color': <(1.0, 0.0, 0.25, 0.4)>}"
            ),
            (0.0, refraction(500, 20, [1000, 0, 250, 200]))
        );
        assert_eq!(
            glass(
                "{'strength': <7.0>, 'edge_size': <9000>, 'blur_radius': <900.0>, \
                 'tint': <3>, 'tint_color': <(2.0, -1.0, 0.0, 5.0)>}"
            ),
            (48.0, refraction(1000, 500, [1000, 0, 0, 1000]))
        );
        assert_eq!(
            glass("{'strength': <-1.0>, 'edge_size': <-4>, 'blur_radius': <-1>, 'tint': <-1>}"),
            (0.0, refraction(0, 1, [714, 714, 714, 0]))
        );
        // Values of another type, or not finite, are the defaults.
        assert_eq!(
            glass(
                "{'strength': <'much'>, 'edge_size': <true>, 'blur_radius': <[1.0]>, \
                 'tint': <nan>, 'tint_color': <'grey'>}"
            ),
            default
        );
    }

    #[test]
    fn a_refractions_sampling_has_the_extensions_defaults_and_bounds() {
        let sampling = |effect: &str, params: &str| {
            let blur = pipeline_blur(&pipeline_of(&[(effect, params)]), "p").unwrap();
            (
                blur.sampling.falloff_milli,
                blur.sampling.rgb_fringing_milli,
                blur.sampling.backdrop_zoom_milli,
            )
        };
        let glass = |params| sampling("refraction", params);
        assert_eq!(glass("@a{sv} {}"), (1250, 130, 1000));
        assert_eq!(
            glass("{'falloff': <3>, 'rgb_fringing': <0.5>, 'backdrop_zoom': <1.5>}"),
            (3000, 500, 1500)
        );
        assert_eq!(
            glass("{'falloff': <99.0>, 'rgb_fringing': <7.0>, 'backdrop_zoom': <9.0>}"),
            (20_000, 1000, 4000)
        );
        assert_eq!(
            glass("{'falloff': <0.0>, 'rgb_fringing': <-1.0>, 'backdrop_zoom': <-1.0>}"),
            (250, 0, 100)
        );
        assert_eq!(
            glass("{'falloff': <'soft'>, 'rgb_fringing': <nan>, 'backdrop_zoom': <true>}"),
            (1250, 130, 1000)
        );
        // Without a refraction effect there is no sampling to change.
        assert_eq!(
            sampling("noise", "{'falloff': <3>, 'backdrop_zoom': <2.0>}"),
            (2000, 0, 1000)
        );
    }

    #[test]
    fn a_refractions_shape_has_the_extensions_defaults_and_bounds() {
        let shape = |effect: &str, params: &str| {
            pipeline_blur(&pipeline_of(&[(effect, params)]), "p")
                .unwrap()
                .shape
        };
        let glass = |params| shape("refraction", params);
        let shaped = |refraction_style_milli, rim_width_milli, reach_milli, mirrored| GlassShape {
            refraction_style_milli,
            rim_width_milli,
            reach_milli,
            mirrored,
        };
        assert_eq!(glass("@a{sv} {}"), shaped(0, 4800, 0, false));
        assert_eq!(
            glass("{'refraction_style': <0.5>, 'rim_width': <2.5>, 'reach': <120>, 'texture_repeat': <1>}"),
            shaped(500, 2500, 120_000, true)
        );
        assert_eq!(
            glass("{'refraction_style': <9.0>, 'rim_width': <90>, 'reach': <9000.0>, 'texture_repeat': <7>}"),
            shaped(1000, 6500, 500_000, true)
        );
        assert_eq!(
            glass("{'refraction_style': <-1.0>, 'rim_width': <0.0>, 'reach': <-5>, 'texture_repeat': <-1>}"),
            shaped(0, 1000, 0, false)
        );
        assert_eq!(
            glass("{'refraction_style': <'hard'>, 'rim_width': <nan>, 'reach': <true>, 'texture_repeat': <'mirror'>}"),
            GlassShape::NEUTRAL
        );
        // Without a refraction effect there is no shape to change.
        assert_eq!(
            shape("noise", "{'reach': <100>, 'texture_repeat': <1>}"),
            GlassShape::NEUTRAL
        );
    }

    #[test]
    fn a_refractions_blur_adds_to_the_pipelines_and_the_first_one_is_drawn() {
        let blur = |effects: &[(&str, &str)]| pipeline_blur(&pipeline_of(effects), "p").unwrap();
        let both = blur(&[
            (
                "dual_kawase_blur",
                "{'unscaled_radius': <30>, 'brightness': <0.6>}",
            ),
            ("refraction", "{'blur_radius': <40>, 'strength': <0.25>}"),
            ("refraction", "{'blur_radius': <10>, 'strength': <1.0>}"),
            ("wave", "@a{sv} {}"),
        ]);
        assert_eq!((both.radius, both.brightness), (50.0, 0.6));
        assert_eq!(both.effects.refraction.strength_milli, 250);
        assert_eq!(both.undrawn, ["refraction", "wave"]);
        let capped = blur(&[
            ("refraction", "{'blur_radius': <48>}"),
            ("gaussian_blur", "{'radius': <100>}"),
        ]);
        assert_eq!((capped.radius, capped.wire().0), (100.0, 50));
    }

    /// Wave is not drawn, by decision (docs/dock-and-blur.md, Effects).
    #[test]
    fn a_wave_effect_changes_nothing_else_in_its_pipeline() {
        let mut effects = vec![
            (
                "dual_kawase_blur",
                "{'unscaled_radius': <30>, 'brightness': <0.6>}",
            ),
            ("noise", "{'noise': <0.1>}"),
            ("refraction", "{'strength': <0.5>}"),
        ];
        let without = pipeline_blur(&pipeline_of(&effects), "p").unwrap();
        effects.push((
            "wave",
            "{'flow_animation_enabled': <true>, 'amplitude': <100.0>, \
             'brightness': <0.1>, 'saturation': <0.0>}",
        ));
        let with = pipeline_blur(&pipeline_of(&effects), "p").unwrap();
        assert_eq!(with.radius, without.radius);
        assert_eq!(with.brightness, without.brightness);
        assert_eq!(with.effects, without.effects);
        assert!(without.undrawn.is_empty(), "{:?}", without.undrawn);
        assert_eq!(with.undrawn, ["wave"]);
    }

    #[test]
    fn a_malformed_colour_draws_none_instead_of_panicking() {
        for color in ["'red'", "1.0", "(1.0, 0.0, 0.0)", "('a', 'b', 'c', 'd')"] {
            let params = format!("{{'color': <{color}>}}");
            let blur = pipeline_blur(&pipeline_of(&[("color", &params)]), "p").unwrap();
            assert_eq!(blur.effects, BlurEffects::NEUTRAL, "{color}");
        }
    }

    #[test]
    fn the_owners_settings_resolve_to_the_default_pipeline_in_the_dark_style() {
        let fixture = fixture();
        let root = fixture.settings("org.tuna.shell.blur-my-shell");
        let panel = fixture.settings("org.tuna.shell.blur-my-shell.panel");
        let appfolder = fixture.settings("org.tuna.shell.blur-my-shell.appfolder");
        // Without pipelines (Tuna's default, or Blur my Shell 1) the root
        // sigma and brightness apply.
        assert_eq!(part_blur(Some(&root), Some(&panel), true), None);
        root.set_int("sigma", 30).unwrap();
        root.set_double("brightness", 0.6).unwrap();
        root.set_value("pipelines", &owner_pipelines()).unwrap();
        // The panel's dark pipeline: radius 30, not the legacy sigma 30's 60.
        let panel_blur = part_blur(Some(&root), Some(&panel), true).unwrap();
        assert_eq!(panel_blur.wire(), (15, 600));
        // The owner set appfolder's pipeline, but auto mode (the default)
        // picks the dark one, as Blur my Shell does.
        appfolder
            .set_string("pipeline", "pipeline_migrated_dynamic_blur")
            .unwrap();
        assert_eq!(
            part_blur(Some(&root), Some(&appfolder), true)
                .unwrap()
                .wire(),
            (15, 600)
        );
        appfolder.set_boolean("pipeline-auto-mode", false).unwrap();
        assert_eq!(
            part_blur(Some(&root), Some(&appfolder), true)
                .unwrap()
                .wire(),
            (30, 600)
        );
        // The light style's pipeline.
        assert_eq!(
            part_blur(Some(&root), Some(&panel), false).unwrap().wire(),
            (15, 1000)
        );
        // A pipeline that is gone is the default one.
        panel
            .set_string("pipeline-dark", "pipeline_deleted")
            .unwrap();
        assert_eq!(
            part_blur(Some(&root), Some(&panel), true).unwrap().wire(),
            (15, 600)
        );
    }

    /// Upstream's `applications` schema has the same four pipeline keys
    /// as the other parts, with the same defaults.
    #[test]
    fn the_applications_part_uses_its_own_pipeline_or_the_default_one() {
        let fixture = fixture();
        let root = fixture.settings("org.tuna.shell.blur-my-shell");
        let apps = fixture.settings("org.tuna.shell.blur-my-shell.applications");
        root.set_value("pipelines", &owner_pipelines()).unwrap();
        let wire = |dark| part_blur(Some(&root), Some(&apps), dark).unwrap().wire();
        // Auto mode, the default, picks by the style.
        assert!(apps.boolean("pipeline-auto-mode"));
        assert_eq!(apps.string("pipeline"), "pipeline_default");
        assert_eq!(component_pipeline(Some(&apps), true), "pipeline_default");
        assert_eq!(
            component_pipeline(Some(&apps), false),
            "pipeline_default_light"
        );
        assert_eq!((wire(true), wire(false)), ((15, 600), (15, 1000)));
        apps.set_string("pipeline-dark", "pipeline_migrated_dynamic_blur")
            .unwrap();
        assert_eq!((wire(true), wire(false)), ((30, 600), (15, 1000)));
        // Without it `pipeline` alone, in both styles.
        apps.set_boolean("pipeline-auto-mode", false).unwrap();
        assert_eq!((wire(true), wire(false)), ((15, 600), (15, 600)));
        apps.set_string("pipeline", "pipeline_migrated_dynamic_blur")
            .unwrap();
        assert_eq!((wire(true), wire(false)), ((30, 600), (30, 600)));
        // A pipeline that is gone is the default one.
        apps.set_string("pipeline", "pipeline_deleted").unwrap();
        assert_eq!((wire(true), wire(false)), ((15, 600), (15, 600)));
    }

    #[test]
    fn switches_and_styles_keep_blur_my_shells_keys_and_defaults() {
        let fixture = fixture();
        let paths = [
            ("org.tuna.shell.blur-my-shell.panel", "panel"),
            ("org.tuna.shell.blur-my-shell.dash-to-dock", "dash-to-dock"),
            ("org.tuna.shell.blur-my-shell.popup", "popup"),
            ("org.tuna.shell.blur-my-shell.appfolder", "appfolder"),
            ("org.tuna.shell.blur-my-shell.overview", "overview"),
            ("org.tuna.shell.blur-my-shell.lockscreen", "lockscreen"),
        ];
        for (id, part) in paths {
            let settings = fixture.settings(id);
            assert_eq!(
                settings.path().unwrap().as_str(),
                format!("/org/gnome/shell/extensions/blur-my-shell/{part}/")
            );
            assert!(switch(Some(&settings), "blur"), "{id} blur defaults on");
            assert_eq!(
                component_pipeline(Some(&settings), true),
                "pipeline_default"
            );
            assert_eq!(
                component_pipeline(Some(&settings), false),
                "pipeline_default_light"
            );
        }
        let popup = fixture.settings("org.tuna.shell.blur-my-shell.popup");
        for key in [
            "blur-menus",
            "blur-quick-settings",
            "blur-calendar",
            "blur-notifications",
            "blur-osds",
            "blur-switchers",
            "blur-dialogs",
        ] {
            assert!(switch(Some(&popup), key), "{key}");
            assert_eq!(
                popup
                    .settings_schema()
                    .unwrap()
                    .key(key)
                    .value_type()
                    .as_str(),
                "b"
            );
        }
        popup.set_boolean("blur-osds", false).unwrap();
        assert!(!switch(Some(&popup), "blur-osds"));
        assert!(switch(None, "blur"));
        let dash = fixture.settings("org.tuna.shell.blur-my-shell.dash-to-dock");
        assert!(!dash_transparent(Some(&dash)), "automatic by default");
        dash.set_int("style-dash-to-dock", 0).unwrap();
        assert!(dash_transparent(Some(&dash)));
        let root = fixture.settings("org.tuna.shell.blur-my-shell");
        assert_eq!(
            root.settings_schema()
                .unwrap()
                .key("pipelines")
                .value_type()
                .as_str(),
            "a{sa{sv}}"
        );
    }

    #[test]
    fn candidate_and_keyboard_popup_switches_match_the_extension() {
        let fixture = fixture();
        let popup = fixture.settings("org.tuna.shell.blur-my-shell.popup");
        assert_eq!(
            popup.path().unwrap().as_str(),
            "/org/gnome/shell/extensions/blur-my-shell/popup/"
        );
        for key in ["blur-candidates", "blur-keyboard"] {
            assert_eq!(
                popup
                    .settings_schema()
                    .unwrap()
                    .key(key)
                    .value_type()
                    .as_str(),
                "b"
            );
            assert!(switch(Some(&popup), key), "{key} defaults on");
            popup.set_boolean(key, false).unwrap();
            assert!(!switch(Some(&popup), key), "{key} can turn off");
            popup.set_boolean(key, true).unwrap();
        }
    }

    #[test]
    fn the_dialog_backdrop_switch_matches_the_extension() {
        let fixture = fixture();
        let popup = fixture.settings("org.tuna.shell.blur-my-shell.popup");
        let schema = popup.settings_schema().unwrap();
        assert!(schema.has_key("blur-behind-dialogs"));
        let key = schema.key("blur-behind-dialogs");
        assert_eq!(key.value_type().as_str(), "b");
        assert_eq!(key.default_value().get::<bool>(), Some(true));
        assert!(switch(Some(&popup), "blur-behind-dialogs"));
        popup.set_boolean("blur-behind-dialogs", false).unwrap();
        assert!(!switch(Some(&popup), "blur-behind-dialogs"));
    }

    #[test]
    fn the_resize_popup_switch_matches_the_extension() {
        let fixture = fixture();
        let popup = fixture.settings("org.tuna.shell.blur-my-shell.popup");
        let schema = popup.settings_schema().unwrap();
        assert!(schema.has_key("blur-resize-popups"));
        let key = schema.key("blur-resize-popups");
        assert_eq!(key.value_type().as_str(), "b");
        assert_eq!(key.default_value().get::<bool>(), Some(true));
        assert!(switch(Some(&popup), "blur-resize-popups"));
        popup.set_boolean("blur-resize-popups", false).unwrap();
        assert!(!switch(Some(&popup), "blur-resize-popups"));
    }

    #[test]
    fn the_screenshot_keys_match_the_extension() {
        let fixture = fixture();
        let popup = fixture.settings("org.tuna.shell.blur-my-shell.popup");
        let schema = popup.settings_schema().unwrap();
        assert!(schema.has_key("blur-screenshot"));
        let key = schema.key("blur-screenshot");
        assert_eq!(key.value_type().as_str(), "b");
        assert_eq!(key.default_value().get::<bool>(), Some(true));
        assert!(schema.has_key("screenshot-corner-radius"));
        let key = schema.key("screenshot-corner-radius");
        assert_eq!(key.value_type().as_str(), "i");
        assert_eq!(key.default_value().get::<i32>(), Some(32));
        assert_eq!(screenshot_radius(Some(&popup)), 32);
        assert_eq!(screenshot_radius(None), 32);
        popup.set_int("screenshot-corner-radius", 12).unwrap();
        assert_eq!(screenshot_radius(Some(&popup)), 12);
    }

    #[test]
    fn the_style_is_dark_unless_the_user_prefers_light() {
        let fixture = SettingsFixture::new(
            r#"<schemalist>
  <enum id="org.gnome.desktop.GDesktopColorScheme">
    <value nick="default" value="0"/>
    <value nick="prefer-dark" value="1"/>
    <value nick="prefer-light" value="2"/>
  </enum>
  <schema id="org.gnome.desktop.interface" path="/org/gnome/desktop/interface/">
    <key name="color-scheme" enum="org.gnome.desktop.GDesktopColorScheme"><default>'default'</default></key>
  </schema>
</schemalist>"#,
        );
        let interface = fixture.settings("org.gnome.desktop.interface");
        assert!(dark_style(Some(&interface)));
        assert!(dark_style(None));
        interface.set_string("color-scheme", "prefer-dark").unwrap();
        assert!(dark_style(Some(&interface)));
        interface
            .set_string("color-scheme", "prefer-light")
            .unwrap();
        assert!(!dark_style(Some(&interface)));
    }
}
