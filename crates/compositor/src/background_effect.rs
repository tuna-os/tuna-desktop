//! ext-background-effect-v1 at Mutter 51's version 1
//! (`meta-wayland-background-effect.c`): a client asks for the
//! content behind part of its surface to be blurred.
//!
//! As in Mutter the global is created unconditionally
//! (`meta_wayland_init_background_effect`). The blur capability is sent
//! only after the real scene framebuffer passes renderer admission.
//! One `ext_background_effect_surface_v1` per surface (`background_effect_exists`
//! on the manager otherwise);
//! `set_blur_region` copies the region into the surface's pending state,
//! applied on the next `wl_surface.commit` (synchronised subsurfaces
//! included), a NULL region removing the effect. On a destroyed surface it
//! raises `surface_destroyed`. Destroying the object unsets the pending
//! region, so the blur goes on the next commit, and the surface may take
//! a new object. The blur itself is drawn by `background_blur.rs`.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Mutex;

use smithay::backend::renderer::element::Id;
use smithay::backend::renderer::utils::RendererSurfaceStateUserData;
use smithay::reexports::wayland_protocols::ext::background_effect::v1::server::{
    ext_background_effect_manager_v1::{self, ExtBackgroundEffectManagerV1},
    ext_background_effect_surface_v1::{self, ExtBackgroundEffectSurfaceV1},
};
use smithay::reexports::wayland_server::{
    backend::{ClientId, GlobalId},
    protocol::wl_surface::WlSurface,
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, Weak,
};
use smithay::utils::{Logical, Rectangle, Size};
use smithay::wayland::compositor::{
    get_region_attributes, with_states, Cacheable, RectangleKind, RegionAttributes,
};

use tuna_shell_control::features::refraction_lighting::RefractionLighting;
use tuna_shell_control::features::refraction_sampling::RefractionSampling;
use tuna_shell_control::features::refraction_shape::RefractionShape;
use tuna_shell_control::features::static_blur::StaticBlur;
use tuna_shell_control::{BlurPart, BlurPartStyle};

use crate::wallpaper::StillLook;
use crate::State;

/// `META_EXT_BACKGROUND_EFFECT_V1_VERSION` in meta-wayland-versions.h.
pub const VERSION: u32 = 1;

/// A window blurred behind as a whole: its toplevel surface and its
/// frame's region, surface-local.
type WindowRegion = (Weak<WlSurface>, Vec<Rectangle<i32, Logical>>);

/// The global, and every surface that ever took an effect object.
pub(crate) struct BackgroundEffects {
    _global: GlobalId,
    surfaces: Vec<Weak<WlSurface>>,
    managers: Vec<Weak<ExtBackgroundEffectManagerV1>>,
    blur_supported: bool,
    /// Windows blurred behind as a whole though their clients asked for
    /// nothing (Blur my Shell's applications, [`WindowBlurPolicy`]): each
    /// toplevel surface with its window frame's region, surface-local.
    windows: Vec<WindowRegion>,
    /// The shell's own surfaces, which take [`BlurStyle`] too.
    shell: Vec<(Weak<WlSurface>, BlurPart)>,
    style: BlurStyle,
    /// Styles of single shell parts, over `style`.
    parts: std::collections::HashMap<BlurPart, BlurStyle>,
    /// The parts whose blur is static; none until the shell says so.
    still: StaticBlur,
    /// Where each part's lens looks up the backdrop.
    sampling: RefractionSampling,
    /// How each part's lens is shaped.
    shape: RefractionShape,
    /// Whether `windows` stay blurred in their overview previews.
    overview_windows: bool,
    /// How each part's glass is lit.
    lighting: RefractionLighting,
}

/// Blur my Shell's `sigma` and `brightness`, for the shell's surfaces and
/// the windows blurred behind as a whole; other clients' regions keep
/// Mutter's look.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlurStyle {
    /// Blur radius, logical pixels (twice the gaussian's sigma).
    pub radius: f64,
    /// What the blurred backdrop is multiplied by.
    pub brightness: f32,
    /// Saturation, grain and colour tint of the composite.
    pub effects: crate::background_blur::EffectParams,
}

impl Default for BlurStyle {
    /// Mutter's `DEFAULT_BACKGROUND_BLUR_RADIUS`, unchanged brightness.
    fn default() -> Self {
        Self {
            radius: crate::background_blur::BLUR_RADIUS,
            brightness: 1.0,
            effects: crate::background_blur::EffectParams::default(),
        }
    }
}

impl BlurStyle {
    /// From the shell's `SetBlurStyle`: sigma in logical pixels (the
    /// radius is twice it, as clutter-blur.c's sigma is half the
    /// radius), brightness in thousandths, both bounded.
    pub fn from_wire(sigma: u32, brightness_milli: u32) -> Self {
        Self {
            radius: f64::from(sigma.min(100)) * 2.0,
            brightness: (brightness_milli.min(2000) as f32) / 1000.0,
            effects: crate::background_blur::EffectParams::default(),
        }
    }
}

impl BlurStyle {
    /// The wallpaper copy that shows this style at `scale`, for the static
    /// blur. `None` when a copy cannot show it: brighter than the
    /// wallpaper, or with effects only the live blur's composite draws.
    pub(crate) fn still_look(&self, scale: f64) -> Option<StillLook> {
        (self.brightness <= 1.0 && self.effects.is_neutral()).then_some(StillLook {
            sigma: (self.radius / 2.0 * scale) as f32,
            brightness: self.brightness,
        })
    }
}

/// Which windows to blur behind as a whole (the shell's
/// `SetBlurWindows`, Blur my Shell's `applications` component).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WindowBlurPolicy {
    pub apps: Vec<String>,
    pub all: bool,
    pub except: Vec<String>,
}

/// Whether `app_id` is `name`: the whole id or its last dot-separated
/// part, case-insensitively (Blur my Shell lists X11 window classes, such
/// as `Ghostty` for `com.mitchellh.ghostty`).
fn names(app_id: &str, name: &str) -> bool {
    let last = app_id.rsplit('.').next().unwrap_or(app_id);
    app_id.eq_ignore_ascii_case(name) || last.eq_ignore_ascii_case(name)
}

impl WindowBlurPolicy {
    /// Whether a window of `app_id` is blurred behind.
    pub fn blurs(&self, app_id: Option<&str>) -> bool {
        let Some(app_id) = app_id.filter(|id| !id.is_empty()) else {
            return false;
        };
        if self.except.iter().any(|name| names(app_id, name)) {
            return false;
        }
        self.all || self.apps.iter().any(|name| names(app_id, name))
    }
}

/// The corner radius of a client-decorated window's frame: libadwaita's
/// `$window_radius` (`window.csd`, 15px since libadwaita 1.6), which
/// Blueshell and Ghostty draw.
pub const WINDOW_CORNER_RADIUS: i32 = 15;

/// The blur region of a window blurred behind as a whole: its `frame`,
/// with the corners rounded at `radius` when the client draws them
/// rounded (a floating or strip window; maximized, tiled and fullscreen
/// windows are square). A square region under a rounded window showed
/// the blurred backdrop in a square around each corner, so the window
/// read as square-cornered (#1871).
///
/// Like GTK 4.24's own rounded blur regions, each corner row is a
/// rectangle; a row starts where the arc crosses the row's centre,
/// rounded inward, so no blur reaches past the arc.
pub fn frame_region(frame: Rectangle<i32, Logical>, radius: i32) -> Vec<Rectangle<i32, Logical>> {
    let radius = radius.min(frame.size.w / 2).min(frame.size.h / 2).max(0);
    if radius == 0 {
        return vec![frame];
    }
    let r = f64::from(radius);
    let inset = |row: i32| {
        let dy = r - (f64::from(row) + 0.5);
        (r - (r * r - dy * dy).max(0.0).sqrt()).ceil() as i32
    };
    let (x, y, w, h) = (frame.loc.x, frame.loc.y, frame.size.w, frame.size.h);
    let mut top: Vec<Rectangle<i32, Logical>> = Vec::new();
    for row in 0..radius {
        let i = inset(row);
        match top.last_mut() {
            Some(last) if last.loc.x == x + i => last.size.h += 1,
            _ => top.push(Rectangle::new(
                (x + i, y + row).into(),
                (w - 2 * i, 1).into(),
            )),
        }
    }
    let bottom = top.iter().rev().map(|band| {
        let row = band.loc.y - y;
        Rectangle::new((band.loc.x, y + h - row - band.size.h).into(), band.size)
    });
    let middle = Rectangle::new((x, y + radius).into(), (w, h - 2 * radius).into());
    let mut region = top.clone();
    if middle.size.h > 0 {
        region.push(middle);
    }
    region.extend(bottom);
    region
}

/// A committed blur region, as the renderer reads it.
#[derive(Debug, Clone)]
pub(crate) struct Blurred {
    /// The surface's render element id (`Id::from_wayland_resource`).
    pub id: Id,
    /// Damage-tracking id of the area the blur samples.
    pub marker: Id,
    /// Changes whenever the committed region or the style does.
    pub commit: usize,
    /// Whether Blur my Shell's static blur is on for this surface's part.
    pub still: bool,
    /// Whether this surface is the top bar.
    pub bar: bool,
    /// The shell part or application style, when this surface takes one.
    pub style: Option<BlurStyle>,
    /// Surface-local, clipped to the surface's size.
    pub rects: Vec<Rectangle<i32, Logical>>,
    /// The surface's size (its viewport destination).
    pub size: Size<i32, Logical>,
    /// Whether this surface takes a shell-specified style, for consumers
    /// that don't need the per-part style.
    pub styled: bool,
    /// The render element ids of the surface and its subsurfaces, for a
    /// window blurred behind as a whole (empty: the blur sits under the
    /// surface's own element). GTK offloads a maximized window's content
    /// to a subsurface below the toplevel, so the blur goes beneath the
    /// tree's back-most element (`background_blur::back_most`).
    pub tree: Vec<Id>,
}

impl Blurred {
    /// Whether this surface draws the wallpaper's blurred copy, if there is
    /// one. The dash is blurred live in the `overview`, over the backdrop
    /// there. The bar has no blur in the overview, but the shell takes it
    /// away only a frame or more after the overview opens: until then the
    /// bar looks as it did, rather than being blurred anew for that frame.
    pub(crate) fn takes_still(&self, overview: bool) -> bool {
        self.still && (self.bar || !overview)
    }
}

impl BackgroundEffects {
    pub(crate) fn new(dh: &DisplayHandle) -> Self {
        Self {
            _global: dh.create_global::<State, ExtBackgroundEffectManagerV1, ()>(VERSION, ()),
            surfaces: Vec::new(),
            managers: Vec::new(),
            blur_supported: false,
            windows: Vec::new(),
            shell: Vec::new(),
            style: BlurStyle::default(),
            parts: std::collections::HashMap::new(),
            still: StaticBlur::default(),
            sampling: RefractionSampling::default(),
            shape: RefractionShape::default(),
            overview_windows: false,
            lighting: RefractionLighting::default(),
        }
    }

    /// The shell's surfaces now (they take the [`BlurStyle`]).
    pub(crate) fn set_shell_surfaces(&mut self, surfaces: Vec<(WlSurface, BlurPart)>) {
        self.shell = surfaces
            .iter()
            .map(|(s, part)| (s.downgrade(), *part))
            .collect();
    }

    /// The style of one shell part (`SetBlurPartStyle`).
    pub(crate) fn set_part_style(&mut self, style: BlurPartStyle) {
        self.parts.insert(
            style.part,
            BlurStyle {
                radius: f64::from(style.sigma.min(100)) * 2.0,
                brightness: (style.brightness_milli.min(2000) as f32) / 1000.0,
                effects: crate::background_blur::EffectParams::from_wire(&style.effects),
            },
        );
    }

    /// The style `part` draws with: its own, else the one in force.
    pub(crate) fn style_of(&self, part: BlurPart) -> BlurStyle {
        let mut style = self.parts.get(&part).copied().unwrap_or(self.style);
        style
            .effects
            .refraction
            .set_sampling(self.sampling.of(part));
        style.effects.refraction.set_shape(self.shape.of(part));
        style
            .effects
            .refraction
            .set_lighting(self.lighting.of(part));
        style
    }

    /// Blur my Shell's refraction `falloff`, `rgb_fringing` and
    /// `backdrop_zoom` (the `refraction_sampling` feature).
    pub(crate) fn set_sampling(&mut self, sampling: RefractionSampling) {
        self.sampling = sampling;
    }

    /// Blur my Shell's refraction `refraction_style`, `rim_width`, `reach`
    /// and `texture_repeat` (the `refraction_shape` feature).
    pub(crate) fn set_shape(&mut self, shape: RefractionShape) {
        self.shape = shape;
    }

    /// Blur my Shell's `blur-on-overview` (the `overview_window_blur`
    /// feature).
    pub(crate) fn set_overview_windows(&mut self, on: bool) {
        self.overview_windows = on;
    }

    /// Whether windows blurred behind as a whole are so in the overview.
    pub(crate) fn overview_windows(&self) -> bool {
        self.overview_windows
    }

    /// Blur my Shell's refraction lighting (the `refraction_lighting`
    /// feature).
    pub(crate) fn set_lighting(&mut self, lighting: RefractionLighting) {
        self.lighting = lighting;
    }

    /// Blur my Shell's `static-blur` keys (the `static_blur` feature).
    pub(crate) fn set_static(&mut self, still: StaticBlur) {
        self.still = still;
    }

    /// Whether `part` shows the wallpaper blurred once.
    fn is_still(&self, part: BlurPart) -> bool {
        match part {
            BlurPart::Panel => self.still.panel,
            BlurPart::DashToDock => self.still.dash_to_dock,
            _ => false,
        }
    }

    /// The looks of the wallpaper copies an output at `scale` may draw: one
    /// when the bar's and the dock's are the same.
    pub(crate) fn still_looks(&self, scale: f64) -> Vec<StillLook> {
        let mut looks = Vec::new();
        for part in [BlurPart::Panel, BlurPart::DashToDock] {
            let look = self.style_of(part).still_look(scale);
            if let Some(look) = look.filter(|look| self.is_still(part) && !looks.contains(look)) {
                looks.push(look);
            }
        }
        looks
    }

    /// Blur my Shell's sigma and brightness.
    pub(crate) fn set_style(&mut self, style: BlurStyle) {
        // `SetBlurStyle` carries no effects: keep the ones last sent.
        self.style = BlurStyle {
            effects: self.style.effects,
            ..style
        };
    }

    /// The colour, grain and saturation the shell sent (`SetBlurEffects`).
    pub(crate) fn set_effects(&mut self, effects: crate::background_blur::EffectParams) {
        self.style.effects = effects;
    }

    /// The style in force.
    pub(crate) fn style(&self) -> BlurStyle {
        self.style
    }

    /// The windows blurred behind as a whole now: toplevel surfaces with
    /// their window frames' regions ([`frame_region`]), surface-local. A
    /// surface with its own committed region keeps that instead.
    pub(crate) fn set_blurred_windows(
        &mut self,
        windows: Vec<(WlSurface, Vec<Rectangle<i32, Logical>>)>,
    ) {
        self.windows = windows
            .into_iter()
            .map(|(surface, frame)| (surface.downgrade(), frame))
            .collect();
    }

    /// Re-admit after a scene format/context change; revoke on draw failure.
    /// The global remains available even when the device cannot render blur.
    pub(crate) fn set_blur_supported(&mut self, supported: bool) -> bool {
        if self.blur_supported == supported {
            return false;
        }
        self.blur_supported = supported;
        let capabilities = self.capabilities();
        self.managers.retain(|weak| {
            if let Ok(manager) = weak.upgrade() {
                manager.capabilities(capabilities);
                true
            } else {
                false
            }
        });
        true
    }

    fn capabilities(&self) -> ext_background_effect_manager_v1::Capability {
        if self.blur_supported {
            ext_background_effect_manager_v1::Capability::Blur
        } else {
            ext_background_effect_manager_v1::Capability::empty()
        }
    }

    /// Live surfaces with a non-empty committed blur region; nothing to
    /// look at (and no work for the renderer) when no client asked.
    pub(crate) fn blurred(&self) -> Vec<Blurred> {
        if !self.blur_supported {
            return Vec::new();
        }
        let requested = self
            .surfaces
            .iter()
            .filter_map(|weak| weak.upgrade().ok())
            .filter_map(|surface| {
                let rects = blur_region(&surface)?;
                let part = self
                    .shell
                    .iter()
                    .find(|(weak, _)| weak.upgrade().ok().as_ref() == Some(&surface))
                    .map(|(_, part)| *part);
                Some((surface, rects, part))
            });
        let windows = self
            .windows
            .iter()
            .filter_map(|(weak, region)| {
                Some((
                    weak.upgrade().ok()?,
                    region.clone(),
                    Some(BlurPart::Applications),
                ))
            })
            .filter(|(surface, ..)| blur_region(surface).is_none());
        let whole = |surface: &WlSurface| {
            blur_region(surface).is_none()
                && self
                    .windows
                    .iter()
                    .any(|(weak, _)| weak.upgrade().ok().as_ref() == Some(surface))
        };
        requested
            .chain(windows)
            .filter_map(|(surface, rects, part)| {
                let style = part.map(|part| self.style_of(part));
                let (size, marker) = with_states(&surface, |states| {
                    let size = states
                        .data_map
                        .get::<RendererSurfaceStateUserData>()?
                        .lock()
                        .unwrap()
                        .view()?
                        .dst;
                    let marker = states
                        .data_map
                        .get_or_insert_threadsafe(|| BlurMarker(Id::new()))
                        .0
                        .clone();
                    Some((size, marker))
                })?;
                let rects = clip(&rects, size);
                if rects.is_empty() {
                    return None;
                }
                let styled = style.is_some();
                let mut hasher = DefaultHasher::new();
                for rect in &rects {
                    (rect.loc.x, rect.loc.y, rect.size.w, rect.size.h).hash(&mut hasher);
                }
                // A new sigma or brightness repaints the styled blur.
                if let (true, Some(style)) = (styled, style) {
                    (style.radius.to_bits(), style.brightness.to_bits()).hash(&mut hasher);
                    let e = style.effects;
                    (e.saturation.to_bits(), e.noise.to_bits(), e.blend_mode).hash(&mut hasher);
                    e.color.map(f32::to_bits).hash(&mut hasher);
                    let glass = e.refraction;
                    (glass.strength.to_bits(), glass.edge_size.to_bits()).hash(&mut hasher);
                    glass.tint.map(f32::to_bits).hash(&mut hasher);
                    [glass.falloff, glass.fringing, glass.zoom]
                        .map(f32::to_bits)
                        .hash(&mut hasher);
                    [glass.style, glass.rim, glass.reach]
                        .map(f32::to_bits)
                        .hash(&mut hasher);
                    glass.mirrored.hash(&mut hasher);
                    glass.lighting.hash_into(&mut hasher);
                }
                Some(Blurred {
                    id: Id::from_wayland_resource(&surface),
                    style,
                    marker,
                    commit: hasher.finish() as usize,
                    still: part.is_some_and(|part| self.is_still(part)),
                    bar: part == Some(BlurPart::Panel),
                    rects,
                    size,
                    styled,
                    tree: if whole(&surface) {
                        let mut tree = Vec::new();
                        smithay::wayland::compositor::with_surface_tree_downward(
                            &surface,
                            (),
                            |_, _, ()| smithay::wayland::compositor::TraversalAction::DoChildren(()),
                            |child, _, ()| tree.push(Id::from_wayland_resource(child)),
                            |_, _, ()| true,
                        );
                        tree
                    } else {
                        Vec::new()
                    },
                })
            })
            .collect()
    }
}

/// The surface's committed blur region, surface-local and unclipped
/// (`None`: no effect).
pub fn blur_region(surface: &WlSurface) -> Option<Vec<Rectangle<i32, Logical>>> {
    with_states(surface, |states| {
        states
            .cached_state
            .get::<BlurRegionState>()
            .current()
            .region
            .clone()
    })
}

/// The double-buffered blur region (`background_blur_region` and
/// `background_blur_region_set` of MetaWaylandSurfaceState).
#[derive(Debug, Default, Clone)]
struct BlurRegionState {
    region: Option<Vec<Rectangle<i32, Logical>>>,
    set: bool,
}

impl Cacheable for BlurRegionState {
    fn commit(&mut self, _dh: &DisplayHandle) -> Self {
        // Like Mutter's state reset after a commit: nothing pending.
        Self {
            region: self.region.take(),
            set: std::mem::take(&mut self.set),
        }
    }

    fn merge_into(self, into: &mut Self, _dh: &DisplayHandle) {
        if self.set {
            into.region = self.region;
            into.set = true;
        }
    }
}

/// Whether the surface has its effect object (Mutter's
/// `BACKGROUND_EFFECT_SURFACE_DATA`).
#[derive(Default)]
struct EffectObject(Mutex<bool>);

/// The damage-tracking id of a surface's blur sample area.
struct BlurMarker(Id);

/// Regions are kept within this many pixels of the origin: a client's
/// "everything" region (`i32::MAX` wide) must not overflow.
const REGION_LIMIT: i32 = 1 << 24;

/// A wl_region as disjoint rectangles, in the order its adds and
/// subtracts were made.
fn flatten(attributes: &RegionAttributes) -> Vec<Rectangle<i32, Logical>> {
    let mut rects: Vec<Rectangle<i32, Logical>> = Vec::new();
    for (kind, rect) in &attributes.rects {
        let x0 = rect.loc.x.clamp(-REGION_LIMIT, REGION_LIMIT);
        let y0 = rect.loc.y.clamp(-REGION_LIMIT, REGION_LIMIT);
        let x1 = rect
            .loc
            .x
            .saturating_add(rect.size.w)
            .clamp(-REGION_LIMIT, REGION_LIMIT);
        let y1 = rect
            .loc
            .y
            .saturating_add(rect.size.h)
            .clamp(-REGION_LIMIT, REGION_LIMIT);
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        let rect = Rectangle::new((x0, y0).into(), (x1 - x0, y1 - y0).into());
        match kind {
            RectangleKind::Add => {
                let fresh = Rectangle::subtract_rects_many([rect], rects.iter().copied());
                rects.extend(fresh);
            }
            RectangleKind::Subtract => {
                rects = Rectangle::subtract_rects_many(rects, [rect]);
            }
        }
    }
    rects
}

/// The region clipped to the surface (Mutter's actor-surface sync
/// intersects it with the surface rectangle).
fn clip(
    rects: &[Rectangle<i32, Logical>],
    size: Size<i32, Logical>,
) -> Vec<Rectangle<i32, Logical>> {
    let bounds = Rectangle::from_size(size);
    rects
        .iter()
        .filter_map(|rect| rect.intersection(bounds))
        .filter(|rect| !rect.is_empty())
        .collect()
}

impl GlobalDispatch<ExtBackgroundEffectManagerV1, ()> for State {
    fn bind(
        state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ExtBackgroundEffectManagerV1>,
        _data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let manager = data_init.init(resource, ());
        let effects = &mut state.protocols.background_effects;
        manager.capabilities(effects.capabilities());
        effects.managers.retain(|weak| weak.upgrade().is_ok());
        effects.managers.push(manager.downgrade());
    }
}

impl Dispatch<ExtBackgroundEffectManagerV1, ()> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &ExtBackgroundEffectManagerV1,
        request: ext_background_effect_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            ext_background_effect_manager_v1::Request::GetBackgroundEffect { id, surface } => {
                let exists = with_states(&surface, |states| {
                    let object = states
                        .data_map
                        .get_or_insert_threadsafe(EffectObject::default);
                    let mut exists = object.0.lock().unwrap();
                    std::mem::replace(&mut *exists, true)
                });
                if exists {
                    resource.post_error(
                        ext_background_effect_manager_v1::Error::BackgroundEffectExists,
                        "Background effect resource already exists on surface",
                    );
                    return;
                }
                data_init.init(id, surface.downgrade());
                let effects = &mut state.protocols.background_effects;
                effects.surfaces.retain(|weak| weak.upgrade().is_ok());
                if !effects
                    .surfaces
                    .iter()
                    .any(|weak| weak.id() == surface.id())
                {
                    effects.surfaces.push(surface.downgrade());
                }
            }
            ext_background_effect_manager_v1::Request::Destroy => {}
            _ => unreachable!(),
        }
    }
}

impl Dispatch<ExtBackgroundEffectSurfaceV1, Weak<WlSurface>> for State {
    fn request(
        _state: &mut Self,
        _client: &Client,
        resource: &ExtBackgroundEffectSurfaceV1,
        request: ext_background_effect_surface_v1::Request,
        data: &Weak<WlSurface>,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            ext_background_effect_surface_v1::Request::SetBlurRegion { region } => {
                let Ok(surface) = data.upgrade() else {
                    resource.post_error(
                        ext_background_effect_surface_v1::Error::SurfaceDestroyed,
                        "Surface destroyed",
                    );
                    return;
                };
                // Copy semantics: the wl_region may go right after.
                let region = region.map(|region| flatten(&get_region_attributes(&region)));
                with_states(&surface, |states| {
                    let mut cached = states.cached_state.get::<BlurRegionState>();
                    let pending = cached.pending();
                    pending.region = region;
                    pending.set = true;
                });
            }
            ext_background_effect_surface_v1::Request::Destroy => {}
            _ => unreachable!(),
        }
    }

    fn destroyed(
        _state: &mut Self,
        _client: ClientId,
        _resource: &ExtBackgroundEffectSurfaceV1,
        data: &Weak<WlSurface>,
    ) {
        // background_effect_surface_destructor: unset the pending region
        // (the blur goes on the next commit) and free the surface for a
        // new object.
        let Ok(surface) = data.upgrade() else {
            return;
        };
        with_states(&surface, |states| {
            {
                let mut cached = states.cached_state.get::<BlurRegionState>();
                let pending = cached.pending();
                pending.region = None;
                pending.set = true;
            }
            if let Some(object) = states.data_map.get::<EffectObject>() {
                *object.0.lock().unwrap() = false;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_part_draws_with_its_own_style_and_the_rest_keep_the_global_one() {
        use super::{BackgroundEffects, BlurStyle};
        use tuna_shell_control::{BlurEffects, BlurPart, BlurPartStyle, BlurRefraction};
        let display = smithay::reexports::wayland_server::Display::<crate::State>::new().unwrap();
        let mut effects = BackgroundEffects::new(&display.handle());
        effects.set_style(BlurStyle::from_wire(12, 1000));
        let tint = BlurEffects {
            color_rgba_milli: [1000, 0, 0, 500],
            blend_mode: 3,
            refraction: BlurRefraction {
                strength_milli: 1000,
                edge_size: 32,
                tint_rgba_milli: [714, 714, 714, 100],
            },
            ..BlurEffects::NEUTRAL
        };
        effects.set_part_style(BlurPartStyle {
            part: BlurPart::DashToDock,
            sigma: 20,
            brightness_milli: 600,
            effects: tint,
        });
        let dock = effects.style_of(BlurPart::DashToDock);
        assert_eq!((dock.radius, dock.brightness), (40.0, 0.6));
        assert_eq!(dock.effects.blend_mode, 3);
        assert_eq!(dock.effects.color[3], 0.5);
        let glass = dock.effects.refraction;
        assert_eq!((glass.strength, glass.edge_size), (1.0, 32.0));
        for part in [BlurPart::Panel, BlurPart::Popup, BlurPart::Applications] {
            assert_eq!(effects.style_of(part), effects.style(), "{part:?}");
        }
        // A later global style leaves the part's alone.
        effects.set_style(BlurStyle::from_wire(30, 500));
        assert_eq!(effects.style_of(BlurPart::DashToDock), dock);
        assert_eq!(effects.style_of(BlurPart::Panel).radius, 60.0);
    }

    #[test]
    fn a_parts_refraction_takes_its_own_sampling_and_a_zoom_blurs_live() {
        use tuna_shell_control::features::refraction_sampling::{
            GlassSampling, RefractionSampling,
        };
        let dh = smithay::reexports::wayland_server::Display::<State>::new().unwrap();
        let mut effects = BackgroundEffects::new(&dh.handle());
        effects.set_sampling(RefractionSampling {
            dash_to_dock: GlassSampling {
                backdrop_zoom_milli: 2000,
                ..GlassSampling::NEUTRAL
            },
            ..RefractionSampling::default()
        });
        assert_eq!(
            effects
                .style_of(BlurPart::DashToDock)
                .effects
                .refraction
                .zoom,
            2.0
        );
        assert_eq!(effects.style_of(BlurPart::Panel), BlurStyle::default());
        assert!(effects.style_of(BlurPart::Panel).still_look(1.0).is_some());
        assert!(effects
            .style_of(BlurPart::DashToDock)
            .still_look(1.0)
            .is_none());
    }

    #[test]
    fn a_parts_glass_takes_its_own_shape() {
        use tuna_shell_control::features::refraction_shape::{GlassShape, RefractionShape};
        let dh = smithay::reexports::wayland_server::Display::<State>::new().unwrap();
        let mut effects = BackgroundEffects::new(&dh.handle());
        effects.set_shape(RefractionShape {
            dash_to_dock: GlassShape {
                reach_milli: 40_000,
                mirrored: true,
                ..GlassShape::NEUTRAL
            },
            ..RefractionShape::default()
        });
        let dock = effects.style_of(BlurPart::DashToDock).effects.refraction;
        assert_eq!((dock.reach, dock.mirrored), (40.0, true));
        assert_eq!(effects.style_of(BlurPart::Panel), BlurStyle::default());
    }

    #[test]
    fn a_parts_glass_takes_its_own_lighting_and_blurs_live() {
        use tuna_shell_control::features::refraction_lighting::{
            GlassLighting, RefractionLighting,
        };
        let dh = smithay::reexports::wayland_server::Display::<State>::new().unwrap();
        let mut effects = BackgroundEffects::new(&dh.handle());
        effects.set_lighting(RefractionLighting {
            dash_to_dock: GlassLighting {
                shadow_milli: 300,
                ..GlassLighting::NEUTRAL
            },
            ..RefractionLighting::default()
        });
        let dock = effects.style_of(BlurPart::DashToDock);
        assert_eq!(dock.effects.refraction.lighting.shadow, 0.3);
        assert!(dock.still_look(1.0).is_none());
        assert_eq!(effects.style_of(BlurPart::Panel), BlurStyle::default());
    }

    #[test]
    fn a_static_blur_needs_its_key_and_a_look_a_copy_can_show() {
        use super::BackgroundEffects;
        use tuna_shell_control::features::static_blur::StaticBlur;
        use tuna_shell_control::{BlurEffects, BlurPart, BlurPartStyle, BlurRefraction};
        let display = smithay::reexports::wayland_server::Display::<crate::State>::new().unwrap();
        let mut effects = BackgroundEffects::new(&display.handle());
        let style = |part, brightness_milli, effects| BlurPartStyle {
            part,
            sigma: 20,
            brightness_milli,
            effects,
        };
        for part in [BlurPart::Panel, BlurPart::DashToDock, BlurPart::Popup] {
            effects.set_part_style(style(part, 600, BlurEffects::NEUTRAL));
        }
        // Live until the shell says otherwise, and in every other part.
        assert!(effects.still_looks(1.0).is_empty());
        let (panel, dash_to_dock) = (true, true);
        effects.set_static(StaticBlur {
            panel,
            dash_to_dock,
        });
        for part in [BlurPart::Popup, BlurPart::AppFolder, BlurPart::Applications] {
            assert!(!effects.is_still(part), "{part:?}");
        }
        // The bar and the dock share a copy while they look the same.
        let looks = effects.still_looks(1.5);
        assert_eq!(looks.len(), 1);
        assert_eq!((looks[0].sigma, looks[0].brightness), (30.0, 0.6));
        effects.set_part_style(style(BlurPart::DashToDock, 1000, BlurEffects::NEUTRAL));
        assert_eq!(effects.still_looks(1.0).len(), 2);
        effects.set_static(StaticBlur {
            panel: false,
            dash_to_dock,
        });
        assert_eq!(effects.still_looks(1.0)[0].brightness, 1.0);
        // Brighter than the wallpaper, or with effects of its own: live.
        let glass = |refraction| BlurEffects {
            refraction,
            ..BlurEffects::NEUTRAL
        };
        for (brightness, own) in [
            (1001, BlurEffects::NEUTRAL),
            (
                1000,
                BlurEffects {
                    color_rgba_milli: [1000, 0, 0, 500],
                    ..BlurEffects::NEUTRAL
                },
            ),
            (
                1000,
                BlurEffects {
                    noise_milli: 300,
                    ..BlurEffects::NEUTRAL
                },
            ),
            (
                1000,
                BlurEffects {
                    saturation_milli: 1500,
                    ..BlurEffects::NEUTRAL
                },
            ),
            (
                1000,
                glass(BlurRefraction {
                    strength_milli: 1000,
                    edge_size: 32,
                    tint_rgba_milli: [0; 4],
                }),
            ),
            (
                1000,
                glass(BlurRefraction {
                    strength_milli: 0,
                    edge_size: 0,
                    tint_rgba_milli: [714, 714, 714, 100],
                }),
            ),
        ] {
            effects.set_part_style(style(BlurPart::DashToDock, brightness, own));
            assert!(effects.still_looks(1.0).is_empty(), "{brightness} {own:?}");
        }
    }

    #[test]
    fn window_blur_names_an_app_by_id_or_last_part_and_never_an_exception() {
        use super::WindowBlurPolicy;
        let policy = WindowBlurPolicy {
            apps: vec!["org.tunaos.blueshell".into(), "Ghostty".into()],
            all: false,
            except: vec!["Plank".into()],
        };
        assert!(policy.blurs(Some("org.tunaos.blueshell")));
        assert!(policy.blurs(Some("com.mitchellh.ghostty")));
        assert!(!policy.blurs(Some("org.gnome.Nautilus")));
        assert!(!policy.blurs(None));
        assert!(!policy.blurs(Some("")));
        let all = WindowBlurPolicy {
            all: true,
            ..policy.clone()
        };
        assert!(all.blurs(Some("org.gnome.Nautilus")));
        assert!(!all.blurs(Some("net.launchpad.plank")));
        assert!(!WindowBlurPolicy::default().blurs(Some("org.tunaos.blueshell")));
    }

    use super::*;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Logical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    /// Whether logical pixel (`px`, `py`) is in `region`.
    fn covers(region: &[Rectangle<i32, Logical>], px: i32, py: i32) -> bool {
        region.iter().any(|r| r.contains((px, py)))
    }

    #[test]
    fn a_rounded_window_frame_blurs_nothing_past_its_corners() {
        let frame = rect(26, 23, 600, 400);
        let region = frame_region(frame, WINDOW_CORNER_RADIUS);
        // Disjoint bands inside the frame.
        for (i, a) in region.iter().enumerate() {
            assert!(frame.contains_rect(*a), "{a:?} leaves the frame");
            for b in &region[i + 1..] {
                assert!(!a.overlaps(*b), "{a:?} overlaps {b:?}");
            }
        }
        // The corner pixels themselves are not blurred (#1871) ...
        let (right, bottom) = (26 + 600 - 1, 23 + 400 - 1);
        for (px, py) in [(26, 23), (right, 23), (26, bottom), (right, bottom)] {
            assert!(!covers(&region, px, py), "corner ({px}, {py}) blurred");
        }
        // ... nor any pixel whose centre lies outside the arc.
        let r = f64::from(WINDOW_CORNER_RADIUS);
        for dy in 0..WINDOW_CORNER_RADIUS {
            for dx in 0..WINDOW_CORNER_RADIUS {
                let (cx, cy) = (r - (f64::from(dx) + 0.5), r - (f64::from(dy) + 0.5));
                if cx * cx + cy * cy > r * r {
                    for (px, py) in [
                        (26 + dx, 23 + dy),
                        (right - dx, 23 + dy),
                        (26 + dx, bottom - dy),
                        (right - dx, bottom - dy),
                    ] {
                        assert!(!covers(&region, px, py), "({px}, {py}) past the arc");
                    }
                }
            }
        }
        // The edges' middles and the whole interior still blur.
        for (px, py) in [
            (26 + 300, 23),
            (26, 23 + 200),
            (right, 23 + 200),
            (26 + 300, bottom),
        ] {
            assert!(covers(&region, px, py), "({px}, {py}) unblurred");
        }
        let area: i32 = region.iter().map(|r| r.size.w * r.size.h).sum();
        let lost = 600 * 400 - area;
        // Four corners of 15px: a bit more than (4 - pi) r^2 = 193px.
        assert!((193..=320).contains(&lost), "lost {lost}px");
    }

    #[test]
    fn a_square_or_tiny_frame_stays_whole_or_bounded() {
        let frame = rect(0, 0, 640, 480);
        assert_eq!(frame_region(frame, 0), vec![frame]);
        // A radius wider than half the window is bounded by it.
        let tiny = rect(5, 5, 10, 6);
        let region = frame_region(tiny, WINDOW_CORNER_RADIUS);
        assert!(!region.is_empty());
        assert!(region
            .iter()
            .all(|r| tiny.contains_rect(*r) && r.size.w > 0 && r.size.h > 0));
    }

    fn area(rects: &[Rectangle<i32, Logical>]) -> i64 {
        rects
            .iter()
            .map(|r| i64::from(r.size.w) * i64::from(r.size.h))
            .sum()
    }

    #[test]
    fn regions_flatten_in_order_and_clip_to_the_surface() {
        let region = RegionAttributes {
            rects: vec![
                (RectangleKind::Add, rect(0, 0, 100, 100)),
                (RectangleKind::Add, rect(50, 50, 100, 100)),
                (RectangleKind::Subtract, rect(0, 0, 10, 10)),
            ],
        };
        let rects = flatten(&region);
        assert_eq!(area(&rects), 100 * 100 + 100 * 100 - 50 * 50 - 10 * 10);
        for (i, a) in rects.iter().enumerate() {
            for b in &rects[i + 1..] {
                assert!(!a.overlaps(*b), "{a:?} overlaps {b:?}");
            }
        }
        let clipped = clip(&rects, (120, 80).into());
        assert_eq!(area(&clipped), 100 * 80 - 10 * 10 + 20 * 30);
    }

    #[test]
    fn an_everything_region_does_not_overflow() {
        let region = RegionAttributes {
            rects: vec![(RectangleKind::Add, rect(10, 10, i32::MAX, i32::MAX))],
        };
        let clipped = clip(&flatten(&region), (64, 48).into());
        assert_eq!(clipped, vec![rect(10, 10, 54, 38)]);
    }
}
