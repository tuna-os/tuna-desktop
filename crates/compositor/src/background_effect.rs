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
use smithay::backend::renderer::utils::{CommitCounter, RendererSurfaceStateUserData};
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
    get_region_attributes, with_states, with_surface_tree_downward, Cacheable, RectangleKind,
    RegionAttributes, TraversalAction,
};

use tuna_shell_control::{BlurEffect, BlurPart, PartBlurStyle, MAX_BLUR_EFFECTS};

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
    /// The shell's own surfaces, which take their part's [`BlurStyle`]
    /// too.
    shell: Vec<(Weak<WlSurface>, BlurPart)>,
    /// Each Blur my Shell part's look, by [`BlurPart::index`].
    styles: [BlurStyle; 5],
    /// The parts drawn with Blur my Shell's static blur.
    statics: StaticBlur,
}

/// Blur my Shell's `static-blur` (the shell's `SetStaticBlur`): the parts
/// drawn over the wallpaper blurred once instead of the live scene.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StaticBlur {
    pub panel: bool,
    pub dash: bool,
    pub popups: bool,
    pub windows: bool,
}

impl StaticBlur {
    /// Whether a surface of `part` is drawn static. The app folder dialog
    /// has no `static-blur` in Blur my Shell: always live.
    pub fn of(&self, part: BlurPart) -> bool {
        match part {
            BlurPart::Panel => self.panel,
            BlurPart::DashToDock => self.dash,
            BlurPart::Popup => self.popups,
            BlurPart::AppFolder => false,
            BlurPart::Applications => self.windows,
        }
    }
}

/// Blur my Shell's look for one part (its pipeline's blur `sigma` and
/// `brightness`, then its other effects), for the shell's surfaces and
/// the windows blurred behind as a whole; other clients' regions keep
/// Mutter's look.
#[derive(Debug, Clone, PartialEq)]
pub struct BlurStyle {
    /// Blur radius, logical pixels (twice the gaussian's sigma).
    pub radius: f64,
    /// What the blurred backdrop is multiplied by.
    pub brightness: f32,
    /// Drawn in order after the blur (`background_blur::COMPOSITE`).
    pub effects: Vec<BlurEffect>,
}

impl Default for BlurStyle {
    /// Mutter's `DEFAULT_BACKGROUND_BLUR_RADIUS`, unchanged brightness.
    fn default() -> Self {
        Self {
            radius: crate::background_blur::BLUR_RADIUS,
            brightness: 1.0,
            effects: Vec::new(),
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
            effects: Vec::new(),
        }
    }

    /// From one of `SetBlurStyles`' styles: as [`Self::from_wire`], with
    /// its effects (at most [`MAX_BLUR_EFFECTS`], each valid).
    pub fn from_part(style: &PartBlurStyle) -> Self {
        Self {
            effects: style
                .effects
                .iter()
                .copied()
                .filter(BlurEffect::valid)
                .take(MAX_BLUR_EFFECTS)
                .collect(),
            ..Self::from_wire(style.sigma, style.brightness_milli)
        }
    }

    fn hash_into(&self, hasher: &mut impl Hasher) {
        (self.radius.to_bits(), self.brightness.to_bits()).hash(hasher);
        self.effects.hash(hasher);
    }
}

/// The Blur my Shell part a shell layer surface of `namespace` belongs
/// to: the bar, the dash (and dock), the app folder dialog, or a pop-up
/// (menus, banners, OSDs, switchers, dialogs and everything else).
pub fn part_of_namespace(namespace: &str) -> BlurPart {
    use tuna_shell_control::layer_namespaces as ns;
    match namespace {
        ns::GTK_PANEL_NAMESPACE | ns::PANEL_NAMESPACE => BlurPart::Panel,
        ns::DASH_NAMESPACE | ns::DOCK_NAMESPACE => BlurPart::DashToDock,
        ns::FOLDER_DIALOG_NAMESPACE => BlurPart::AppFolder,
        _ => BlurPart::Popup,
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
    /// Changes whenever the committed region does.
    pub commit: CommitCounter,
    /// Surface-local, clipped to the surface's size.
    pub rects: Vec<Rectangle<i32, Logical>>,
    /// The surface's size (its viewport destination).
    pub size: Size<i32, Logical>,
    /// The look of the shell's own surface's part, or of a window
    /// blurred behind as a whole (`applications`); `None` keeps Mutter's.
    pub style: Option<BlurStyle>,
    /// Drawn over the wallpaper blurred once ([`StaticBlur`]), not the
    /// live scene. Only styled surfaces can be.
    pub static_blur: bool,
    /// The region's hash, for the renderer to change `commit` by.
    pub hash: usize,
    /// A window blurred behind as a whole (Blur my Shell's application
    /// blur): the render element ids of its whole subsurface tree, so the
    /// blur goes beneath all of it. GTK offloads a maximized or fullscreen
    /// window's GL content (Ghostty, video) into a subsurface placed
    /// *below* the toplevel and punches a hole for it; a blur drawn just
    /// under the toplevel would cover that content with a blurred copy of
    /// itself. Empty for a client's own blur region, which stays beneath
    /// the surface that asked for it, as in Mutter.
    pub tree: Vec<Id>,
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
            styles: Default::default(),
            statics: StaticBlur::default(),
        }
    }

    /// The shell's surfaces now, each with its part (they take its
    /// [`BlurStyle`]).
    pub(crate) fn set_shell_surfaces(&mut self, surfaces: Vec<(WlSurface, BlurPart)>) {
        self.shell = surfaces
            .iter()
            .map(|(s, part)| (s.downgrade(), *part))
            .collect();
    }

    /// Blur my Shell's static-blur parts.
    pub(crate) fn set_static(&mut self, statics: StaticBlur) {
        self.statics = statics;
    }

    /// The static-blur parts in force.
    pub(crate) fn statics(&self) -> StaticBlur {
        self.statics
    }

    /// Whether the shell surface `surface` is blurred static now (its
    /// part's `static-blur`).
    pub(crate) fn is_static(&self, surface: &WlSurface) -> bool {
        self.shell
            .iter()
            .find(|(weak, _)| weak.upgrade().ok().as_ref() == Some(surface))
            .is_some_and(|(_, part)| self.statics.of(*part))
    }

    /// Whether the window `surface` is blurred behind static now.
    pub(crate) fn is_static_window(&self, surface: &WlSurface) -> bool {
        self.statics.windows
            && self
                .windows
                .iter()
                .any(|(weak, _)| weak.upgrade().ok().as_ref() == Some(surface))
    }

    /// Blur my Shell's sigma and brightness for every part
    /// (`SetBlurStyle`), without effects.
    pub(crate) fn set_style(&mut self, style: BlurStyle) {
        self.styles = std::array::from_fn(|_| style.clone());
    }

    /// One part's look (`SetBlurStyles`).
    pub(crate) fn set_part_style(&mut self, part: BlurPart, style: BlurStyle) {
        self.styles[part.index()] = style;
    }

    /// `part`'s style in force.
    pub(crate) fn style(&self, part: BlurPart) -> &BlurStyle {
        &self.styles[part.index()]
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
            .filter(|(surface, _, _)| blur_region(surface).is_none())
            .map(|(surface, rects, part)| {
                let tree = surface_tree(&surface);
                (surface, rects, part, tree)
            });
        requested
            .map(|(surface, rects, part)| (surface, rects, part, Vec::new()))
            .chain(windows)
            .filter_map(|(surface, rects, part, tree)| {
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
                let mut hasher = DefaultHasher::new();
                for rect in &rects {
                    (rect.loc.x, rect.loc.y, rect.size.w, rect.size.h).hash(&mut hasher);
                }
                // A new look repaints the styled blur.
                let style = part.map(|part| self.style(part).clone());
                if let Some(style) = &style {
                    style.hash_into(&mut hasher);
                }
                // Turning static blur on or off repaints it too.
                let still = part.is_some_and(|part| self.statics.of(part));
                still.hash(&mut hasher);
                let hash = hasher.finish() as usize;
                Some(Blurred {
                    id: Id::from_wayland_resource(&surface),
                    marker,
                    commit: CommitCounter::from(hash),
                    rects,
                    size,
                    style,
                    static_blur: still,
                    hash,
                    tree,
                })
            })
            .collect()
    }
}

/// The render element ids of `surface` and every subsurface beneath it.
fn surface_tree(surface: &WlSurface) -> Vec<Id> {
    let mut ids = Vec::new();
    with_surface_tree_downward(
        surface,
        (),
        |_, _, _| TraversalAction::DoChildren(()),
        |surface, _, _| ids.push(Id::from_wayland_resource(surface)),
        |_, _, _| true,
    );
    ids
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
    fn static_blur_follows_each_parts_key() {
        use super::{part_of_namespace, StaticBlur};
        use tuna_shell_control::{
            BlurPart, DASH_NAMESPACE, GTK_BANNERS_NAMESPACE, GTK_PANEL_NAMESPACE,
        };
        // Blur my Shell's defaults: the bar and the dock static, pop-ups
        // and windows live.
        let upstream = StaticBlur {
            panel: true,
            dash: true,
            popups: false,
            windows: false,
        };
        assert!(upstream.of(part_of_namespace(GTK_PANEL_NAMESPACE)));
        assert!(upstream.of(part_of_namespace(DASH_NAMESPACE)));
        assert!(!upstream.of(part_of_namespace(GTK_BANNERS_NAMESPACE)));
        assert!(!upstream.of(BlurPart::Applications));
        let all = StaticBlur {
            panel: true,
            dash: true,
            popups: true,
            windows: true,
        };
        assert!(all.of(BlurPart::Popup) && all.of(BlurPart::Applications));
        // The app folder dialog has no static-blur key: always live.
        assert!(!all.of(BlurPart::AppFolder));
        for part in BlurPart::ALL {
            assert!(!StaticBlur::default().of(part), "{part:?}");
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
    fn each_shell_surface_takes_its_parts_style() {
        use tuna_shell_control::layer_namespaces as ns;
        assert_eq!(part_of_namespace(ns::GTK_PANEL_NAMESPACE), BlurPart::Panel);
        assert_eq!(part_of_namespace(ns::DASH_NAMESPACE), BlurPart::DashToDock);
        assert_eq!(
            part_of_namespace(ns::FOLDER_DIALOG_NAMESPACE),
            BlurPart::AppFolder
        );
        for popup in [
            ns::OSD_NAMESPACE,
            ns::GTK_BANNERS_NAMESPACE,
            ns::SWITCHER_NAMESPACE,
        ] {
            assert_eq!(part_of_namespace(popup), BlurPart::Popup);
        }
        let color = BlurEffect::Color {
            rgba_milli: [1000, 1000, 1000, 500],
            blend_mode: 3,
        };
        let style = BlurStyle::from_part(&PartBlurStyle {
            part: BlurPart::Panel,
            sigma: 15,
            brightness_milli: 1000,
            effects: vec![
                color,
                BlurEffect::Color {
                    rgba_milli: [0; 4],
                    blend_mode: 99,
                },
            ],
        });
        assert_eq!(style.radius, 30.0);
        assert_eq!(style.effects, vec![color], "an invalid effect is dropped");
        let wild = BlurStyle::from_part(&PartBlurStyle {
            part: BlurPart::Popup,
            sigma: u32::MAX,
            brightness_milli: u32::MAX,
            effects: vec![color; 20],
        });
        assert_eq!((wild.radius, wild.brightness), (200.0, 2.0));
        assert_eq!(wild.effects.len(), MAX_BLUR_EFFECTS);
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
