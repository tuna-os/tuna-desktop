//! Blur my Shell's own settings, read where the extension keeps them
//! (`/org/gnome/shell/extensions/blur-my-shell/`), so a GNOME user's
//! setup carries over to Tuna's built-in blur (blur.rs):
//!
//! - Each part's `blur` switch (panel, dash-to-dock, popup and its
//!   `blur-*` switches, appfolder, overview). A part is blurred when
//!   `org.tuna.shell.blur` and Blur my Shell both say so; both default
//!   to on, so either can turn a part off.
//! - Its effect pipelines (settings 2 and later): each part names one,
//!   or with `pipeline-auto-mode` (the default) one for the light and one
//!   for the dark style (`conveniences/style.js` `get_pipeline_id`). The
//!   look Tuna can draw is the pipeline's blur: its radius and brightness
//!   (`effects/blur/dual_kawase_params.js`). A pipeline the part names
//!   that does not exist is `pipeline_default`, as the extension's
//!   settings updater repairs it (`queue_missing_pipeline_references`).
//!   Its `color`, `noise` and `luminosity` effects come with it, in
//!   pipeline order, for the compositor to draw after the blur
//!   ([`tuna_shell_control::blur_effect`]); `refraction`, `wave` and the
//!   rest are left `undrawn`.
//!   The root `sigma` and `brightness` are read only without pipelines,
//!   as Blur my Shell 1 kept them; its migration made a radius of twice
//!   sigma (`migrate_dynamic_blur_pipelines`).
//! - `static-blur` per part (panel and dash-to-dock on, popup and
//!   applications off, the extension's defaults), and the root
//!   `power-saver` (blur.rs).

use gio::prelude::*;
use tuna_shell_control::{BlurEffect, BlurPart, PartBlurStyle, MAX_BLUR_EFFECTS};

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
    /// The pipeline's `color`, `noise` and `luminosity` effects, in
    /// order, at most [`MAX_BLUR_EFFECTS`].
    pub effects: Vec<BlurEffect>,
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

    /// `part`'s look for `SetBlurStyles`.
    pub fn style(&self, part: BlurPart) -> PartBlurStyle {
        let (sigma, brightness_milli) = self.wire();
        PartBlurStyle {
            part,
            sigma,
            brightness_milli,
            effects: self.effects.clone(),
        }
    }
}

/// A param in thousandths, clamped to `lo..=hi` (upstream's `utils.clamp`).
fn milli(value: Option<f64>, default: f64, lo: f64, hi: f64) -> f64 {
    (value.unwrap_or(default).clamp(lo, hi) * 1000.0).round()
}

/// The effect `kind` with `param`, if Tuna draws it, with upstream's
/// defaults for a param it leaves out.
fn drawn_effect(
    kind: &str,
    param: &dyn Fn(&str) -> Option<f64>,
    color: Option<[f64; 4]>,
) -> Option<BlurEffect> {
    match kind {
        "color" => {
            let rgba = color.unwrap_or([0.0; 4]);
            Some(BlurEffect::Color {
                rgba_milli: rgba.map(|c| milli(Some(c), 0.0, 0.0, 1.0) as u16),
                blend_mode: param("blend_mode").unwrap_or(0.0).clamp(0.0, 17.0).round() as u8,
            })
        }
        "noise" => Some(BlurEffect::Noise {
            noise_milli: milli(param("noise"), 0.4, 0.0, 1.0) as u16,
            lightness_milli: milli(param("lightness"), 0.4, 0.0, 2.0) as u16,
        }),
        "luminosity" => Some(BlurEffect::Luminosity {
            brightness_shift_milli: milli(param("brightness_shift"), 0.0, -1.0, 1.0) as i16,
            brightness_multiplicator_milli: milli(param("brightness_multiplicator"), 1.0, 0.0, 2.0)
                as u16,
            contrast_milli: milli(param("contrast"), 1.0, 0.0, 2.0) as u16,
            contrast_center_milli: milli(param("contrast_center"), 0.5, 0.0, 1.0) as u16,
            saturation_multiplicator_milli: milli(param("saturation_multiplicator"), 1.0, 0.0, 2.0)
                as u16,
        }),
        _ => None,
    }
}

/// A `color` param: Blur my Shell's `(dddd)`, or an array of numbers.
fn rgba(value: &glib::Variant) -> Option<[f64; 4]> {
    let value = value.as_variant().unwrap_or_else(|| value.clone());
    if !value.is_container() || value.n_children() != 4 {
        return None;
    }
    let mut rgba = [0.0; 4];
    for (i, c) in rgba.iter_mut().enumerate() {
        *c = number(&value.child_value(i))?;
    }
    Some(rgba)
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

/// The blur of pipeline `id` in `pipelines` (Blur my Shell's
/// `a{sa{sv}}`): its first blur effect's `unscaled_radius` (or `radius`)
/// and `brightness`, with the extension's defaults (30, 0.6) for one it
/// leaves out. A pipeline with no blur effect draws none: radius 0,
/// brightness 1. `None` when there is no such pipeline.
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
    let mut effects_drawn = Vec::new();
    let mut undrawn = Vec::new();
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
        if !BLUR_EFFECTS.contains(&kind.as_str()) {
            let color = params
                .as_ref()
                .and_then(|p| p.lookup_value("color", None))
                .and_then(|v| rgba(&v));
            match drawn_effect(&kind, &param, color) {
                Some(effect) if effects_drawn.len() < MAX_BLUR_EFFECTS => {
                    effects_drawn.push(effect)
                }
                _ => undrawn.push(kind),
            }
            continue;
        }
        if blur.is_some() {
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
        radius,
        brightness,
        effects: effects_drawn,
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

/// A Blur my Shell switch whose default is `default`: `key` in `part`,
/// `default` when the schema or key is missing.
pub fn flag(part: Option<&gio::Settings>, key: &str, default: bool) -> bool {
    match part {
        Some(part) if has_key(part, key) => part.boolean(key),
        _ => default,
    }
}

/// Blur my Shell's `power-saver`: while the power profile is Power Saver
/// (`saving`) and the root key is on (its default), nothing is blurred
/// (`_update_power_saver` in extension.js).
pub fn paused(root: Option<&gio::Settings>, saving: bool) -> bool {
    saving && flag(root, "power-saver", true)
}

/// Blur my Shell's dash style: `style-dash-to-dock` 0 is transparent.
pub fn dash_transparent(dash: Option<&gio::Settings>) -> bool {
    dash.is_some_and(|d| has_key(d, "style-dash-to-dock") && d.int("style-dash-to-dock") == 0)
}

/// A popup corner radius key of Blur my Shell's (`screenshot-corner-radius`
/// ...), in logical pixels, only while `override-corner-radii` is on: off
/// (the default), the extension keeps the theme's corners
/// (`blur_surface.js` `uses_themed_radius`).
pub fn corner_radius(popup: Option<&gio::Settings>, key: &str) -> Option<u32> {
    let popup = popup?;
    if !(has_key(popup, "override-corner-radii") && popup.boolean("override-corner-radii")) {
        return None;
    }
    has_key(popup, key).then(|| popup.int(key).clamp(0, 999) as u32)
}

/// Blur my Shell's style for the overview's components
/// (`overview.js` `OVERVIEW_COMPONENTS_STYLE`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComponentStyle {
    Light,
    Dark,
    Transparent,
}

/// The overview's `style-components` (0 light, 1 dark, 2 transparent,
/// 3 automatic: light or dark by the shell's style, `get_component_style`),
/// or `None` with `override-overview-component-style` off.
pub fn overview_components(overview: Option<&gio::Settings>, dark: bool) -> Option<ComponentStyle> {
    let automatic = if dark {
        ComponentStyle::Dark
    } else {
        ComponentStyle::Light
    };
    let Some(overview) = overview else {
        return Some(automatic);
    };
    if has_key(overview, "override-overview-component-style")
        && !overview.boolean("override-overview-component-style")
    {
        return None;
    }
    let style = if has_key(overview, "style-components") {
        overview.int("style-components")
    } else {
        3
    };
    Some(match style {
        0 => ComponentStyle::Light,
        1 => ComponentStyle::Dark,
        2 => ComponentStyle::Transparent,
        _ => automatic,
    })
}

/// The lock screen's blur from Blur my Shell's `lockscreen` component:
/// its pipeline's blur while its `blur` is on and the extension has
/// pipelines; `None` keeps GNOME 51's own (sigma 20, brightness 0.65),
/// which the extension leaves alone too when its `blur` is off.
pub fn lock_blur(
    root: Option<&gio::Settings>,
    lockscreen: Option<&gio::Settings>,
    dark: bool,
) -> Option<PipelineBlur> {
    if !switch(lockscreen, "blur") {
        return None;
    }
    part_blur(root, lockscreen, dark)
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
    fn a_pipelines_blur_is_its_first_blur_effect() {
        let pipelines = owner_pipelines();
        let default = pipeline_blur(&pipelines, "pipeline_default").unwrap();
        assert_eq!((default.radius, default.brightness), (30.0, 0.6));
        assert!(default.undrawn.is_empty());
        assert_eq!(default.wire(), (15, 600));
        let migrated = pipeline_blur(&pipelines, "pipeline_migrated_dynamic_blur").unwrap();
        assert_eq!(migrated.wire(), (30, 600));
        // An int32 brightness, and its colour.
        let light = pipeline_blur(&pipelines, "pipeline_default_light").unwrap();
        assert_eq!((light.radius, light.brightness), (30.0, 1.0));
        assert!(light.undrawn.is_empty());
        assert_eq!(light.effects.len(), 1);
        // No blur effect: nothing blurred, the other effects drawn.
        let glass = pipeline_blur(&pipelines, "pipeline_liquid_glass").unwrap();
        assert_eq!((glass.radius, glass.brightness), (0.0, 1.0));
        assert_eq!(glass.undrawn, ["refraction"]);
        assert!(pipeline_blur(&pipelines, "pipeline_missing").is_none());
    }

    /// Blur my Shell's three stock pipelines with effects, parsed into
    /// what `SetBlurStyles` sends.
    #[test]
    fn the_stock_pipelines_parse_into_their_effects() {
        let pipelines = owner_pipelines();
        let light = pipeline_blur(&pipelines, "pipeline_default_light").unwrap();
        assert_eq!(
            light.style(BlurPart::Panel),
            PartBlurStyle {
                part: BlurPart::Panel,
                sigma: 15,
                brightness_milli: 1000,
                effects: vec![BlurEffect::Color {
                    rgba_milli: [1000, 1000, 1000, 500],
                    blend_mode: 3,
                }],
            }
        );
        let dark = pipeline_blur(&pipelines, "pipeline_classic_dark_background").unwrap();
        assert_eq!(dark.wire(), (15, 600));
        assert_eq!(
            dark.effects,
            [BlurEffect::Color {
                rgba_milli: [400, 400, 400, 350],
                blend_mode: 17,
            }]
        );
        assert!(dark.undrawn.is_empty());
        let glass = pipeline_blur(&pipelines, "pipeline_liquid_glass").unwrap();
        assert_eq!(glass.wire(), (0, 1000));
        assert_eq!(
            glass.effects,
            [
                BlurEffect::Luminosity {
                    brightness_shift_milli: 0,
                    brightness_multiplicator_milli: 1000,
                    contrast_milli: 1000,
                    contrast_center_milli: 500,
                    saturation_multiplicator_milli: 1100,
                },
                // Upstream's default lightness, 0.4.
                BlurEffect::Noise {
                    noise_milli: 100,
                    lightness_milli: 400,
                },
            ]
        );
        assert_eq!(glass.undrawn, ["refraction"]);
        for part in BlurPart::ALL {
            assert!(glass.style(part).valid());
        }
        // Out-of-range params clamp to upstream's bounds.
        let wild = glib::Variant::parse(
            Some(glib::VariantTy::new("a{sa{sv}}").unwrap()),
            "{'p': {'effects': <[<{'type': <'color'>, 'params': <{'color': <(2.0, -1.0, 0.5, 9.0)>, 'blend_mode': <40>}>}>, <{'type': <'noise'>, 'params': <{'noise': <5.0>, 'lightness': <-3.0>}>}>, <{'type': <'wave'>}>]>}}",
        )
        .unwrap();
        let wild = pipeline_blur(&wild, "p").unwrap();
        assert_eq!(
            wild.effects,
            [
                BlurEffect::Color {
                    rgba_milli: [1000, 0, 500, 1000],
                    blend_mode: 17,
                },
                BlurEffect::Noise {
                    noise_milli: 1000,
                    lightness_milli: 0,
                },
            ]
        );
        assert_eq!(wild.undrawn, ["wave"]);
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
            "blur-candidates",
            "blur-keyboard",
            "blur-screenshot",
            "blur-behind-dialogs",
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
    fn the_screenshot_corner_radius_applies_only_with_override_corner_radii() {
        let fixture = fixture();
        let popup = fixture.settings("org.tuna.shell.blur-my-shell.popup");
        let schema = popup.settings_schema().unwrap();
        assert_eq!(
            schema.key("screenshot-corner-radius").value_type().as_str(),
            "i"
        );
        assert_eq!(
            schema.key("override-corner-radii").value_type().as_str(),
            "b"
        );
        // The extension's defaults: the theme's corners.
        assert_eq!(
            corner_radius(Some(&popup), "screenshot-corner-radius"),
            None
        );
        assert_eq!(corner_radius(None, "screenshot-corner-radius"), None);
        popup.set_boolean("override-corner-radii", true).unwrap();
        assert_eq!(
            corner_radius(Some(&popup), "screenshot-corner-radius"),
            Some(32)
        );
        popup.set_int("screenshot-corner-radius", 0).unwrap();
        assert_eq!(
            corner_radius(Some(&popup), "screenshot-corner-radius"),
            Some(0)
        );
        popup.set_int("screenshot-corner-radius", -5).unwrap();
        assert_eq!(
            corner_radius(Some(&popup), "screenshot-corner-radius"),
            Some(0)
        );
        assert_eq!(corner_radius(Some(&popup), "no-such-radius"), None);
    }

    #[test]
    fn style_components_follow_the_key_or_the_shell_style() {
        let fixture = fixture();
        let overview = fixture.settings("org.tuna.shell.blur-my-shell.overview");
        let schema = overview.settings_schema().unwrap();
        assert_eq!(schema.key("style-components").value_type().as_str(), "i");
        // 3, automatic: the shell's style.
        assert_eq!(
            overview_components(Some(&overview), true),
            Some(ComponentStyle::Dark)
        );
        assert_eq!(
            overview_components(Some(&overview), false),
            Some(ComponentStyle::Light)
        );
        assert_eq!(overview_components(None, true), Some(ComponentStyle::Dark));
        for (value, style) in [
            (0, ComponentStyle::Light),
            (1, ComponentStyle::Dark),
            (2, ComponentStyle::Transparent),
            (7, ComponentStyle::Dark),
        ] {
            overview.set_int("style-components", value).unwrap();
            assert_eq!(
                overview_components(Some(&overview), true),
                Some(style),
                "{value}"
            );
        }
        overview
            .set_boolean("override-overview-component-style", false)
            .unwrap();
        assert_eq!(overview_components(Some(&overview), true), None);
    }

    #[test]
    fn the_lock_screen_keeps_gnomes_blur_until_a_pipeline_is_set() {
        let fixture = fixture();
        let root = fixture.settings("org.tuna.shell.blur-my-shell");
        let lock = fixture.settings("org.tuna.shell.blur-my-shell.lockscreen");
        // No pipelines (Tuna's default): GNOME 51's lock blur.
        assert_eq!(lock_blur(Some(&root), Some(&lock), true), None);
        assert_eq!(lock_blur(None, None, true), None);
        // The root sigma alone (Blur my Shell 1) leaves it too.
        root.set_int("sigma", 30).unwrap();
        assert_eq!(lock_blur(Some(&root), Some(&lock), true), None);
        root.set_value("pipelines", &owner_pipelines()).unwrap();
        assert_eq!(
            lock_blur(Some(&root), Some(&lock), true).unwrap().wire(),
            (15, 600)
        );
        assert_eq!(
            lock_blur(Some(&root), Some(&lock), false).unwrap().wire(),
            (15, 1000)
        );
        lock.set_boolean("pipeline-auto-mode", false).unwrap();
        lock.set_string("pipeline", "pipeline_migrated_dynamic_blur")
            .unwrap();
        assert_eq!(
            lock_blur(Some(&root), Some(&lock), true).unwrap().wire(),
            (30, 600)
        );
        // Its blur off: GNOME's own again, as the extension leaves it.
        lock.set_boolean("blur", false).unwrap();
        assert_eq!(lock_blur(Some(&root), Some(&lock), true), None);
    }

    #[test]
    fn static_blur_and_power_saver_keep_blur_my_shells_keys_and_defaults() {
        let fixture = fixture();
        // Blur my Shell's defaults: the bar and the dock static, pop-ups
        // and windows live.
        for (id, default) in [
            ("org.tuna.shell.blur-my-shell.panel", true),
            ("org.tuna.shell.blur-my-shell.dash-to-dock", true),
            ("org.tuna.shell.blur-my-shell.popup", false),
            ("org.tuna.shell.blur-my-shell.applications", false),
        ] {
            let part = fixture.settings(id);
            let key = part.settings_schema().unwrap().key("static-blur");
            assert_eq!(key.value_type().as_str(), "b", "{id}");
            assert_eq!(flag(Some(&part), "static-blur", !default), default, "{id}");
            part.set_boolean("static-blur", !default).unwrap();
            assert_eq!(flag(Some(&part), "static-blur", default), !default, "{id}");
        }
        assert!(flag(None, "static-blur", true));
        assert!(!flag(None, "static-blur", false));
        let root = fixture.settings("org.tuna.shell.blur-my-shell");
        assert_eq!(
            root.settings_schema()
                .unwrap()
                .key("power-saver")
                .value_type()
                .as_str(),
            "b"
        );
        // On by default: Power Saver pauses the blur, other profiles not.
        assert!(paused(Some(&root), true));
        assert!(!paused(Some(&root), false));
        assert!(paused(None, true), "the extension's default");
        root.set_boolean("power-saver", false).unwrap();
        assert!(!paused(Some(&root), true));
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
