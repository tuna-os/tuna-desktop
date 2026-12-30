//! Which client buffers a KMS overlay plane may show instead of the renderer
//! (#3503, ADR 0031), behind `TUNA_OVERLAY_PLANES=1`.
//!
//! [`assign`] is the decision alone: it takes the frame's conditions, the
//! scene's elements front to back and the planes the CRTC offers, and says
//! which element goes on which plane. Whatever it does not place is
//! composited into the primary plane as before. The same conditions that rule
//! out direct scanout rule this out for the whole frame
//! ([`direct_scanout::frame_blocker`]), as do a dimmed element and anything
//! the renderer draws in front of the scene, and the kernel's atomic test has
//! the last word on every placement.
//!
//! [`OverlayPlanes`] claims the CRTC's overlay planes, imports candidate
//! dmabufs, tests placements atomically via [`super::ScanoutSurface::test_planes`],
//! hands [`OverlayPlane`] entries to `GbmBufferedSurface::queue_buffer_with_overlays`,
//! and reports per-output state for `TUNA_COMPOSITOR_STATE`.
//!
//! On vkms, `D-OVERLAY-PLANES-STATE` checks that the state field is omitted by
//! default and has its schema with the flag, and `D-OVERLAY-PLANES` that an
//! overlay plane reads a windowed client's own buffer. Composed pixels are not
//! read back, the cost on a physical GPU is unmeasured, and the flag stays off
//! by default.

use std::any::Any;
use std::ffi::OsStr;
use std::sync::Arc;

use smithay::backend::allocator::dmabuf::{Dmabuf as AllocDmabuf, WeakDmabuf};
use smithay::backend::allocator::{format::FormatSet, Buffer as _, Format};
use smithay::backend::drm::gbm::{
    framebuffer_from_dmabuf, Error as FramebufferError, GbmFramebuffer,
};
use smithay::backend::drm::{DrmAccessError, OverlayPlane, PlaneClaim, PlaneConfig, PlaneState};
use smithay::backend::renderer::element::{Element, Id, RenderElement, UnderlyingStorage};
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::reexports::drm::control::{framebuffer, plane};
use smithay::utils::{Buffer as BufferSpace, Physical, Rectangle, Transform};

use super::direct_scanout::{
    commit_rejects_buffer, frame_blocker, import_rejects_buffer, scannable, Conditions, Fallback,
    SurfaceError,
};
use crate::background_blur::Behind;
use crate::color_render::ColorFrame;
use crate::native_repaint::FrameSignature;
use crate::scaled_surface::ScaledSurface;

/// Set to `1` to offer client buffers to the KMS overlay planes.
pub const ENV: &str = "TUNA_OVERLAY_PLANES";

/// Whether [`ENV`]'s value turns overlay planes on: only exactly `1`.
pub(crate) fn enabled(value: Option<&OsStr>) -> bool {
    value == Some(OsStr::new("1"))
}

/// An overlay plane of the CRTC.
#[derive(Debug, Clone)]
pub(crate) struct Plane {
    /// Which plane, for the caller to map back to its handle.
    pub id: u32,
    pub formats: FormatSet,
}

/// A client's whole dmabuf, as an element shows it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Dmabuf {
    pub format: Format,
    pub size: (i32, i32),
    /// The part of the buffer shown.
    pub source: Rectangle<f64, BufferSpace>,
    pub y_inverted: bool,
}

/// One element of the scene.
#[derive(Debug, Clone)]
pub(crate) struct Candidate {
    pub geometry: Rectangle<i32, Physical>,
    /// `None` for what has no whole client dmabuf: shared memory, or dimmed
    /// or clipped by the renderer.
    pub dmabuf: Option<Dmabuf>,
    /// The surface's colours are converted for the output.
    pub color_managed: bool,
    /// How opaque the renderer draws it: an overlay plane shows the buffer
    /// as it is, so only `1.0` may leave the composite.
    pub alpha: f32,
    /// The buffer transform the renderer applies, which a plane may only
    /// apply as `Normal` here.
    pub transform: Transform,
}

/// Why an element is composited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reason {
    /// The frame, or this element, is one that [`Fallback`] names.
    Fallback(Fallback),
    /// Every plane that reads its format is taken, or lies above the plane a
    /// nearer element has, or the CRTC has no overlay plane.
    NoFreePlane,
    /// The CRTC has overlay planes, but none lists the buffer's format and
    /// modifier. The kernel was not asked.
    NoPlaneReadsFormat,
    /// The element reaches outside the output, which a plane cannot show
    /// (its CRTC position would be negative or past the mode). The kernel
    /// was not asked.
    OffOutput,
    /// A composited element in front of it overlaps it, and the primary
    /// plane lies beneath every overlay.
    Covered,
}

impl Reason {
    /// Its name in `TUNA_COMPOSITOR_STATE`.
    pub(crate) fn state_name(self) -> String {
        match self {
            Self::Fallback(reason) => format!("{reason:?}"),
            Self::NoFreePlane => "NoFreePlane".to_owned(),
            Self::NoPlaneReadsFormat => "NoPlaneReadsFormat".to_owned(),
            Self::OffOutput => "OffOutput".to_owned(),
            Self::Covered => "Covered".to_owned(),
        }
    }
}

/// An element given a plane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Placement {
    /// Its place in the candidates.
    pub element: usize,
    /// The [`Plane::id`].
    pub plane: u32,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Assignment {
    pub placed: Vec<Placement>,
    /// The elements that stay composited, each with its reason.
    pub composited: Vec<(usize, Reason)>,
}

/// Whether `candidate` is a buffer an overlay plane may read, as it is.
fn eligible(candidate: &Candidate) -> Result<Dmabuf, Fallback> {
    if candidate.color_managed {
        return Err(Fallback::ColorManaged);
    }
    let dmabuf = candidate.dmabuf.ok_or(Fallback::NoDmabuf)?;
    if candidate.alpha != 1.0 {
        return Err(Fallback::Translucent);
    }
    let whole = Rectangle::from_size((f64::from(dmabuf.size.0), f64::from(dmabuf.size.1)).into());
    let unscaled = dmabuf.size == (candidate.geometry.size.w, candidate.geometry.size.h);
    if candidate.transform != Transform::Normal
        || dmabuf.y_inverted
        || dmabuf.source != whole
        || !unscaled
        || !scannable(dmabuf.format)
    {
        return Err(Fallback::Buffer);
    }
    Ok(dmabuf)
}

/// What keeps the renderer from leaving any of `signature`'s scene to a
/// plane: the frame-wide conditions of direct scanout, and what the renderer
/// draws in a way an overlay plane would hide or cannot do. Overlay planes
/// lie above the primary plane, so a window on one is drawn over whatever the
/// renderer puts in front of it.
///
/// - `dimmed` (modal dim, size-change snapshots, overview thumbnails) is the
///   renderer's brightness.
/// - A pass after `scene`, or the tile preview between the scene's elements
///   (`under_tile`), is drawn in front of windows.
///
/// `decor` is drawn beneath the windows, on the primary plane, and `effects`
/// are the Night Light gains that `conditions.tinted` already refuses, so
/// neither stops a placement.
fn frame_refusal(
    conditions: Conditions,
    signature: &FrameSignature,
    scene: usize,
) -> Option<Fallback> {
    frame_blocker(conditions, signature).or_else(|| {
        if !signature.dimmed.is_empty() {
            Some(Fallback::Dimmed)
        } else if signature.under_tile != 0 || !signature.nothing_over(scene) {
            Some(Fallback::DrawnOver)
        } else {
            None
        }
    })
}

/// Give the elements of `candidates` (front to back) planes out of `planes`
/// (lowest first), as far as the frame and `accepts`, the kernel's atomic
/// test, allow. `accepts` is given the element, the plane it is offered and
/// the placements made so far, because the kernel's limits on bandwidth,
/// scalers and `zpos` are joint: the test has to cover the primary plane and
/// every overlay already chosen, not the element alone.
///
/// `scene` is the index of the pass in `signature.groups` that the candidates
/// are the elements of. The caller, which builds both, supplies it.
///
/// Every overlay lies above the primary plane, so an element may only leave
/// the composite if no composited element in front of it overlaps it, and a
/// nearer element takes a higher plane than a farther one.
#[cfg_attr(not(test), expect(dead_code))]
pub(crate) fn assign(
    conditions: Conditions,
    signature: &FrameSignature,
    scene: usize,
    planes: &[Plane],
    candidates: &[Candidate],
    mut accepts: impl FnMut(&Candidate, &Plane, &[Placement]) -> bool,
) -> Assignment {
    assign_indexed(
        conditions,
        signature,
        scene,
        planes,
        candidates,
        |_, candidate, plane, placed| accepts(candidate, plane, placed),
    )
}

/// Like [`assign`], passing each candidate's index in `candidates` to `accepts`.
pub(crate) fn assign_indexed(
    conditions: Conditions,
    signature: &FrameSignature,
    scene: usize,
    planes: &[Plane],
    candidates: &[Candidate],
    mut accepts: impl FnMut(usize, &Candidate, &Plane, &[Placement]) -> bool,
) -> Assignment {
    let mut out = Assignment::default();
    if let Some(blocker) = frame_refusal(conditions, signature, scene) {
        out.composited = (0..candidates.len())
            .map(|element| (element, Reason::Fallback(blocker)))
            .collect();
        return out;
    }
    // Planes below this index are still free.
    let mut ceiling = planes.len();
    let mut composited_above: Vec<Rectangle<i32, Physical>> = Vec::new();
    for (element, candidate) in candidates.iter().enumerate() {
        let placed = place(
            element,
            candidate,
            signature,
            planes,
            ceiling,
            &Placed {
                above: &composited_above,
                placements: &out.placed,
            },
            &mut accepts,
        );
        match placed {
            Ok(index) => {
                ceiling = index;
                out.placed.push(Placement {
                    element,
                    plane: planes[index].id,
                });
            }
            Err(reason) => {
                composited_above.push(candidate.geometry);
                out.composited.push((element, reason));
            }
        }
    }
    out
}

/// What the elements in front of the one being placed have come to.
struct Placed<'a> {
    /// The geometry of every composited element so far.
    above: &'a [Rectangle<i32, Physical>],
    placements: &'a [Placement],
}

/// The index in `planes` of the highest plane below `ceiling` that takes
/// `candidate`.
fn place(
    element: usize,
    candidate: &Candidate,
    signature: &FrameSignature,
    planes: &[Plane],
    ceiling: usize,
    placed: &Placed<'_>,
    accepts: &mut impl FnMut(usize, &Candidate, &Plane, &[Placement]) -> bool,
) -> Result<usize, Reason> {
    let dmabuf = eligible(candidate).map_err(Reason::Fallback)?;
    if !Rectangle::from_size(signature.size.into()).contains_rect(candidate.geometry) {
        return Err(Reason::OffOutput);
    }
    if placed
        .above
        .iter()
        .any(|above| above.overlaps(candidate.geometry))
    {
        return Err(Reason::Covered);
    }
    let reads = |plane: &Plane| plane.formats.contains(&dmabuf.format);
    if !planes.is_empty() && !planes.iter().any(reads) {
        return Err(Reason::NoPlaneReadsFormat);
    }
    if !planes[..ceiling].iter().any(reads) {
        return Err(Reason::NoFreePlane);
    }
    planes[..ceiling]
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, plane)| reads(plane))
        .find(|(_, plane)| accepts(element, candidate, plane, placed.placements))
        .map(|(index, _)| index)
        .ok_or(Reason::Fallback(Fallback::Refused))
}

struct ClaimedPlane {
    info: Plane,
    handle: plane::Handle,
    _claim: Option<PlaneClaim>,
}

const MAX_FB_CACHE: usize = 64;
const MAX_VERDICT_CACHE: usize = 256;

#[derive(Clone, PartialEq, Eq)]
struct PlacementSpec {
    plane: u32,
    dmabuf: WeakDmabuf,
    src: [u64; 4],
    dst: Rectangle<i32, Physical>,
    transform: Transform,
    alpha: u32,
}

impl PlacementSpec {
    fn new(plane: u32, dmabuf: &WeakDmabuf, candidate: &Candidate, info: &Dmabuf) -> Self {
        Self {
            plane,
            dmabuf: dmabuf.clone(),
            src: [
                info.source.loc.x.to_bits(),
                info.source.loc.y.to_bits(),
                info.source.size.w.to_bits(),
                info.source.size.h.to_bits(),
            ],
            dst: candidate.geometry,
            transform: candidate.transform,
            alpha: candidate.alpha.to_bits(),
        }
    }

    fn is_alive(&self) -> bool {
        self.dmabuf.upgrade().is_some()
    }
}

#[derive(Clone, PartialEq, Eq)]
struct VerdictKey {
    target: PlacementSpec,
    mode: (i32, i32),
    prior: Vec<PlacementSpec>,
}

impl VerdictKey {
    fn is_alive(&self) -> bool {
        self.target.is_alive() && self.prior.iter().all(PlacementSpec::is_alive)
    }
}

fn plane_config(
    src: Rectangle<f64, BufferSpace>,
    dst: Rectangle<i32, Physical>,
    transform: Transform,
    alpha: f32,
    fb: framebuffer::Handle,
) -> PlaneConfig<'static> {
    PlaneConfig {
        src,
        dst,
        transform,
        alpha,
        damage_clips: None,
        fb,
        fence: None,
    }
}

struct PlannedOverlay<Fb> {
    handle: plane::Handle,
    src: Rectangle<f64, BufferSpace>,
    dst: Rectangle<i32, Physical>,
    transform: Transform,
    alpha: f32,
    fb: Arc<Fb>,
    keep_alive: Box<dyn Any + Send>,
}

struct PlanOutput<Fb> {
    overlays: Vec<PlannedOverlay<Fb>>,
    placed: Vec<Placement>,
    placed_formats: Vec<(usize, u32, Format)>,
    composited: Vec<(usize, Reason)>,
}

/// Result of planning KMS overlay planes for one frame.
pub(crate) struct FramePlan {
    pub overlays: Vec<OverlayPlane>,
    pub placed: Vec<Placement>,
    pub placed_formats: Vec<(usize, u32, Format)>,
    pub composited: Vec<(usize, Reason)>,
}

struct PendingCommit {
    placed_formats: Vec<(usize, u32, Format)>,
    composited: Vec<(usize, Reason)>,
}

/// One output's KMS overlay planes (#3503, ADR 0031), behind `TUNA_OVERLAY_PLANES=1`.
pub struct OverlayPlanes<Fb = GbmFramebuffer> {
    name: String,
    claimed: Vec<ClaimedPlane>,
    planes: Vec<Plane>,
    active: Vec<Placement>,
    frames: u64,
    composited_frames: u64,
    composited: Vec<(usize, Reason)>,
    /// `(plane, format)` pairs refused by atomic `test_planes` or commit.
    refused: Vec<(u32, Format)>,
    /// Formats whose dmabuf import was rejected by the device.
    refused_imports: Vec<Format>,
    /// Cached imported framebuffers keyed by live `WeakDmabuf`.
    fb_cache: Vec<(WeakDmabuf, Arc<Fb>)>,
    /// Cached atomic `test_planes` verdicts keyed by buffer, plane, geometry and prior placements.
    verdict_cache: Vec<(VerdictKey, bool)>,
    /// Most recent queued frame waiting for `frame_submitted()` completion.
    pending_commit: Option<PendingCommit>,
    scene_key: Vec<(Id, Rectangle<i32, Physical>, Format)>,
    skip_next_frame: bool,
    last_failure: Option<Fallback>,
}

impl OverlayPlanes<GbmFramebuffer> {
    pub(crate) fn from_env(name: &str, surface: &super::ScanoutSurface) -> Option<Self> {
        enabled(std::env::var_os(ENV).as_deref()).then(|| {
            let mut out = Self::new(name);
            out.reclaim(surface);
            out
        })
    }

    /// Claim available overlay planes on `surface`'s CRTC, sorted lowest `zpos` first.
    pub(crate) fn reclaim(&mut self, surface: &super::ScanoutSurface) {
        self.release_claims();
        self.refused.clear();
        self.refused_imports.clear();
        self.scene_key.clear();
        self.last_failure = None;
        let drm = surface.surface();
        if drm.is_legacy() {
            return;
        }
        let mut candidates: Vec<_> = drm
            .planes()
            .overlay
            .iter()
            .filter_map(|info| {
                drm.claim_plane(info.handle).map(|claim| {
                    (
                        info.zpos.unwrap_or(0),
                        u32::from(info.handle),
                        ClaimedPlane {
                            info: Plane {
                                id: u32::from(info.handle),
                                formats: info.formats.clone(),
                            },
                            handle: info.handle,
                            _claim: Some(claim),
                        },
                    )
                })
            })
            .collect();
        candidates.sort_by_key(|(zpos, id, _)| (*zpos, *id));
        self.claimed = candidates.into_iter().map(|(_, _, plane)| plane).collect();
        self.planes = self
            .claimed
            .iter()
            .map(|plane| plane.info.clone())
            .collect();
    }

    /// Decide and atomically test overlay placements for the current frame.
    #[expect(clippy::too_many_arguments)]
    pub(crate) fn frame(
        &mut self,
        surface: &super::ScanoutSurface,
        gbm: &smithay::backend::allocator::gbm::GbmDevice<smithay::backend::drm::DrmDeviceFd>,
        renderer: &mut GlesRenderer,
        conditions: Conditions,
        signature: &FrameSignature,
        pass: usize,
        elements: &[ScaledSurface],
        scale: f64,
        colors: &ColorFrame,
        blurred: &[Behind],
    ) -> FramePlan {
        let mut dmabufs: Vec<Option<AllocDmabuf>> = vec![None; elements.len()];
        let mut keep_alives: Vec<Option<Box<dyn Any + Send>>> = Vec::with_capacity(elements.len());
        let mut element_ids: Vec<Id> = Vec::with_capacity(elements.len());
        let candidates: Vec<Candidate> = elements
            .iter()
            .enumerate()
            .map(|(index, element)| {
                element_ids.push(element.id().clone());
                let has_blur = blurred.iter().any(|blur| blur.index == index);
                let mut keep_alive: Option<Box<dyn Any + Send>> = None;
                let dmabuf = if has_blur || element.brightness() != 1.0 {
                    None
                } else if let Some(UnderlyingStorage::Wayland(buffer)) =
                    element.underlying_storage(renderer)
                {
                    smithay::wayland::dmabuf::get_dmabuf(buffer)
                        .ok()
                        .map(|dmabuf| {
                            dmabufs[index] = Some(dmabuf.clone());
                            keep_alive = Some(Box::new(buffer.clone()));
                            let size = dmabuf.size();
                            Dmabuf {
                                format: dmabuf.format(),
                                size: (size.w, size.h),
                                source: element.src(),
                                y_inverted: dmabuf.y_inverted(),
                            }
                        })
                } else {
                    None
                };
                keep_alives.push(keep_alive);
                Candidate {
                    geometry: element.geometry(scale.into()),
                    dmabuf,
                    color_managed: colors.manages(element.id()),
                    alpha: element.alpha(),
                    transform: element.transform(),
                }
            })
            .collect();

        let drm_fd = surface.surface().device_fd();
        let plan = self.plan_candidates(
            conditions,
            signature,
            pass,
            &candidates,
            &element_ids,
            &dmabufs,
            keep_alives,
            |dmabuf| {
                framebuffer_from_dmabuf(drm_fd, gbm, dmabuf, false, false).map_err(|error| {
                    let (FramebufferError::Import(source)
                    | FramebufferError::Drm(DrmAccessError { source, .. })) = &error;
                    (format!("{error}: {source}"), import_rejects_buffer(source))
                })
            },
            |states| surface.test_planes(states),
        );

        FramePlan {
            overlays: plan
                .overlays
                .into_iter()
                .map(|overlay| OverlayPlane {
                    handle: overlay.handle,
                    src: overlay.src,
                    dst: overlay.dst,
                    transform: overlay.transform,
                    alpha: overlay.alpha,
                    fb: overlay.fb,
                    keep_alive: overlay.keep_alive,
                })
                .collect(),
            placed: plan.placed,
            placed_formats: plan.placed_formats,
            composited: plan.composited,
        }
    }
}

impl<Fb: AsRef<framebuffer::Handle>> OverlayPlanes<Fb> {
    fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            claimed: Vec::new(),
            planes: Vec::new(),
            active: Vec::new(),
            frames: 0,
            composited_frames: 0,
            composited: Vec::new(),
            refused: Vec::new(),
            refused_imports: Vec::new(),
            fb_cache: Vec::new(),
            verdict_cache: Vec::new(),
            pending_commit: None,
            scene_key: Vec::new(),
            skip_next_frame: false,
            last_failure: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(name: &str, planes: Vec<Plane>) -> Self {
        let mut out = Self::new(name);
        out.claimed = planes
            .iter()
            .filter_map(|p| {
                std::num::NonZeroU32::new(p.id).map(|id| ClaimedPlane {
                    info: p.clone(),
                    handle: id.into(),
                    _claim: None,
                })
            })
            .collect();
        out.planes = planes;
        out
    }

    fn prune_caches(&mut self) {
        self.fb_cache.retain(|(weak, _)| weak.upgrade().is_some());
        self.verdict_cache.retain(|(key, _)| key.is_alive());
    }

    /// Release all claimed overlay planes (output switched off or dropped).
    pub(crate) fn release_claims(&mut self) {
        self.claimed.clear();
        self.planes.clear();
        self.fb_cache.clear();
        self.stopped();
    }

    #[expect(clippy::too_many_arguments)]
    fn plan_candidates(
        &mut self,
        conditions: Conditions,
        signature: &FrameSignature,
        pass: usize,
        candidates: &[Candidate],
        element_ids: &[Id],
        dmabufs: &[Option<AllocDmabuf>],
        mut keep_alives: Vec<Option<Box<dyn Any + Send>>>,
        mut import_fb: impl FnMut(&AllocDmabuf) -> Result<Fb, (String, bool)>,
        mut test_planes: impl FnMut(Vec<PlaneState<'_>>) -> Result<(), SurfaceError>,
    ) -> PlanOutput<Fb> {
        self.prune_caches();

        if std::mem::take(&mut self.skip_next_frame) {
            let reason = self.last_failure.unwrap_or(Fallback::Failed);
            return PlanOutput {
                overlays: Vec::new(),
                placed: Vec::new(),
                placed_formats: Vec::new(),
                composited: (0..candidates.len())
                    .map(|element| (element, Reason::Fallback(reason)))
                    .collect(),
            };
        }

        if let Some(blocker) = frame_refusal(conditions, signature, pass) {
            if blocker != Fallback::CrtcUnlit {
                self.refused.clear();
                self.refused_imports.clear();
                self.verdict_cache.clear();
                self.scene_key.clear();
            }
            return PlanOutput {
                overlays: Vec::new(),
                placed: Vec::new(),
                placed_formats: Vec::new(),
                composited: (0..candidates.len())
                    .map(|element| (element, Reason::Fallback(blocker)))
                    .collect(),
            };
        }

        let new_key: Vec<_> = element_ids
            .iter()
            .zip(candidates)
            .filter_map(|(id, candidate)| {
                eligible(candidate)
                    .ok()
                    .map(|dmabuf| (id.clone(), candidate.geometry, dmabuf.format))
            })
            .collect();
        if new_key != self.scene_key {
            self.refused.clear();
            self.refused_imports.clear();
            self.scene_key = new_key;
        }

        let mut imported: Vec<Option<Result<Arc<Fb>, Fallback>>> =
            (0..candidates.len()).map(|_| None).collect();
        let name = &self.name;
        let claimed = &self.claimed;
        let refused = &mut self.refused;
        let refused_imports = &mut self.refused_imports;
        let fb_cache = &mut self.fb_cache;
        let verdict_cache = &mut self.verdict_cache;
        let last_failure = &mut self.last_failure;
        let mode = signature.size;
        let plane_handle = |id: u32| {
            claimed
                .iter()
                .find(|plane| plane.info.id == id)
                .map(|plane| plane.handle)
        };

        let assignment = assign_indexed(
            conditions,
            signature,
            pass,
            &self.planes,
            candidates,
            |index, candidate, plane, placements_so_far| {
                let Some(dmabuf_info) = candidate.dmabuf else {
                    return false;
                };
                let format = dmabuf_info.format;
                if refused.contains(&(plane.id, format)) {
                    return false;
                }
                if imported[index].is_none() {
                    let result = if refused_imports.contains(&format) {
                        Err(Fallback::Refused)
                    } else if let Some(dmabuf) = dmabufs.get(index).and_then(|d| d.as_ref()) {
                        let weak = dmabuf.weak();
                        if let Some((_, cached)) = fb_cache.iter().find(|(k, _)| *k == weak) {
                            Ok(Arc::clone(cached))
                        } else {
                            match import_fb(dmabuf) {
                                Ok(fb) => {
                                    let arc = Arc::new(fb);
                                    if fb_cache.len() >= MAX_FB_CACHE {
                                        fb_cache.remove(0);
                                    }
                                    fb_cache.push((weak, Arc::clone(&arc)));
                                    Ok(arc)
                                }
                                Err((msg, rejected)) => {
                                    if rejected || *last_failure != Some(Fallback::Failed) {
                                        eprintln!(
                                            "tuna-compositor: drm: {name}: overlay import of {format:?}: {msg}; compositing"
                                        );
                                    }
                                    if rejected {
                                        if !refused_imports.contains(&format) {
                                            refused_imports.push(format);
                                        }
                                        Fallback::Refused
                                    } else {
                                        *last_failure = Some(Fallback::Failed);
                                        Fallback::Failed
                                    }
                                    .into_err()
                                }
                            }
                        }
                    } else {
                        Err(Fallback::NoDmabuf)
                    };
                    imported[index] = Some(result);
                }
                let Some(Ok(candidate_fb)) = imported[index].as_ref() else {
                    return false;
                };
                let Some(candidate_handle) = plane_handle(plane.id) else {
                    return false;
                };
                let Some(candidate_dmabuf) = dmabufs.get(index).and_then(|d| d.as_ref()) else {
                    return false;
                };

                let mut prior = Vec::with_capacity(placements_so_far.len());
                for prev in placements_so_far {
                    let Some(prev_dmabuf) = dmabufs.get(prev.element).and_then(|d| d.as_ref())
                    else {
                        return false;
                    };
                    let prev_cand = &candidates[prev.element];
                    let Some(prev_info) = prev_cand.dmabuf else {
                        return false;
                    };
                    prior.push(PlacementSpec::new(
                        prev.plane,
                        &prev_dmabuf.weak(),
                        prev_cand,
                        &prev_info,
                    ));
                }
                let verdict_key = VerdictKey {
                    target: PlacementSpec::new(
                        plane.id,
                        &candidate_dmabuf.weak(),
                        candidate,
                        &dmabuf_info,
                    ),
                    mode,
                    prior,
                };
                if let Some((_, verdict)) = verdict_cache.iter().find(|(k, _)| *k == verdict_key) {
                    return *verdict;
                }

                let mut states = Vec::with_capacity(placements_so_far.len() + 1);
                for prev in placements_so_far {
                    let Some(Some(Ok(prev_fb))) = imported.get(prev.element) else {
                        return false;
                    };
                    let Some(prev_handle) = plane_handle(prev.plane) else {
                        return false;
                    };
                    let prev_cand = &candidates[prev.element];
                    let Some(prev_dmabuf) = prev_cand.dmabuf else {
                        return false;
                    };
                    states.push(PlaneState {
                        handle: prev_handle,
                        config: Some(plane_config(
                            prev_dmabuf.source,
                            prev_cand.geometry,
                            prev_cand.transform,
                            prev_cand.alpha,
                            *AsRef::<framebuffer::Handle>::as_ref(prev_fb.as_ref()),
                        )),
                    });
                }
                states.push(PlaneState {
                    handle: candidate_handle,
                    config: Some(plane_config(
                        dmabuf_info.source,
                        candidate.geometry,
                        candidate.transform,
                        candidate.alpha,
                        *AsRef::<framebuffer::Handle>::as_ref(candidate_fb.as_ref()),
                    )),
                });

                match test_planes(states) {
                    Ok(()) => {
                        if verdict_cache.len() >= MAX_VERDICT_CACHE {
                            verdict_cache.remove(0);
                        }
                        verdict_cache.push((verdict_key, true));
                        true
                    }
                    Err(error) => {
                        let rejected = commit_rejects_buffer(&error);
                        if rejected {
                            if verdict_cache.len() >= MAX_VERDICT_CACHE {
                                verdict_cache.remove(0);
                            }
                            verdict_cache.push((verdict_key, false));
                            if placements_so_far.is_empty()
                                && !refused.contains(&(plane.id, format))
                            {
                                refused.push((plane.id, format));
                                eprintln!(
                                    "tuna-compositor: drm: {name}: overlay plane {} of {format:?}: {error}; compositing",
                                    plane.id
                                );
                            }
                        } else if *last_failure != Some(Fallback::Failed) {
                            *last_failure = Some(Fallback::Failed);
                            eprintln!(
                                "tuna-compositor: drm: {name}: overlay plane {} test failed: {error}; compositing",
                                plane.id
                            );
                        }
                        false
                    }
                }
            },
        );

        let mut overlays = Vec::with_capacity(assignment.placed.len());
        let mut placed_formats = Vec::with_capacity(assignment.placed.len());
        for placement in &assignment.placed {
            let Some(handle) = plane_handle(placement.plane) else {
                continue;
            };
            let Some(Some(Ok(fb))) = imported.get(placement.element) else {
                continue;
            };
            let Some(keep_alive) = keep_alives
                .get_mut(placement.element)
                .and_then(Option::take)
            else {
                continue;
            };
            let candidate = &candidates[placement.element];
            let Some(dmabuf) = candidate.dmabuf else {
                continue;
            };
            placed_formats.push((placement.element, placement.plane, dmabuf.format));
            overlays.push(PlannedOverlay {
                handle,
                src: dmabuf.source,
                dst: candidate.geometry,
                transform: candidate.transform,
                alpha: candidate.alpha,
                fb: Arc::clone(fb),
                keep_alive,
            });
        }

        PlanOutput {
            overlays,
            placed: assignment.placed,
            placed_formats,
            composited: assignment.composited,
        }
    }

    /// A frame was queued onto the output's `GbmBufferedSurface`.
    pub(crate) fn queued(
        &mut self,
        placed: Vec<Placement>,
        placed_formats: Vec<(usize, u32, Format)>,
        composited: Vec<(usize, Reason)>,
    ) {
        self.active = placed;
        if self.active.is_empty() {
            self.composited_frames += 1;
        } else {
            self.frames += 1;
            self.last_failure = None;
        }
        self.composited = composited.clone();
        self.pending_commit = Some(PendingCommit {
            placed_formats,
            composited,
        });
    }

    /// The pending flip on the output's `GbmBufferedSurface` completed without error.
    pub(crate) fn frame_submitted(&mut self) {
        self.pending_commit = None;
    }

    /// A deferred flip submitted from `frame_submitted()` failed: recover the
    /// queued overlay plan via [`Self::commit_failed`] (or clear stale active
    /// state) and report whether overlays were active or queued.
    pub(crate) fn deferred_commit_failed(&mut self, error: &SurfaceError) -> bool {
        let Some(pending) = self.pending_commit.take() else {
            return false;
        };
        if !pending.placed_formats.is_empty() {
            self.commit_failed(&pending.placed_formats, &pending.composited, error);
            return true;
        }
        if !self.active.is_empty() {
            self.stopped();
            return true;
        }
        false
    }

    /// Direct scanout took the whole frame on the primary plane.
    pub(crate) fn direct_scanout(&mut self) {
        self.active.clear();
        self.composited.clear();
        self.pending_commit = None;
        self.verdict_cache.clear();
        self.skip_next_frame = false;
    }

    /// Active overlay scanout stopped (output off, VT switch, GPU reset).
    pub(crate) fn stopped(&mut self) {
        self.active.clear();
        self.pending_commit = None;
        self.verdict_cache.clear();
        self.skip_next_frame = false;
    }

    /// The primary + overlay commit failed: fall back to full compositing and
    /// refuse rejected `(plane, format)` pairs for this scene.
    pub(crate) fn commit_failed(
        &mut self,
        placed_formats: &[(usize, u32, Format)],
        composited: &[(usize, Reason)],
        error: &SurfaceError,
    ) {
        self.active.clear();
        self.pending_commit = None;
        self.verdict_cache.clear();
        let rejected = commit_rejects_buffer(error);
        let fallback = if rejected {
            for &(_, plane, format) in placed_formats {
                if !self.refused.contains(&(plane, format)) {
                    self.refused.push((plane, format));
                }
            }
            Fallback::Refused
        } else {
            self.skip_next_frame = true;
            Fallback::Failed
        };
        if rejected || self.last_failure != Some(fallback) {
            eprintln!(
                "tuna-compositor: drm: {}: overlay commit failed: {error}; falling back to compositing",
                self.name
            );
        }
        self.last_failure = Some(fallback);
        let mut combined = composited.to_vec();
        for &(element, _, _) in placed_formats {
            combined.push((element, Reason::Fallback(fallback)));
        }
        combined.sort_by_key(|(element, _)| *element);
        self.composited = combined;
    }

    /// Per-output snapshot for `TUNA_COMPOSITOR_STATE`.
    pub(crate) fn snapshot(&self) -> serde_json::Value {
        serde_json::json!({
            "output": self.name,
            "planes": self.planes.iter().map(|plane| plane.id).collect::<Vec<_>>(),
            "in_use": !self.active.is_empty(),
            "placements": self.active.iter().map(|placement| serde_json::json!({
                "element": placement.element,
                "plane": placement.plane,
            })).collect::<Vec<_>>(),
            "frames": self.frames,
            "composited_frames": self.composited_frames,
            "composited": self.composited.iter().map(|(element, reason)| serde_json::json!({
                "element": element,
                "reason": reason.state_name(),
            })).collect::<Vec<_>>(),
        })
    }
}

trait IntoFallbackErr<T> {
    fn into_err(self) -> Result<T, Fallback>;
}

impl<T> IntoFallbackErr<T> for Fallback {
    fn into_err(self) -> Result<T, Fallback> {
        Err(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drm::direct_scanout::Conditions;
    use smithay::backend::allocator::{Fourcc, Modifier};
    use smithay::backend::renderer::element::Id;
    use smithay::backend::renderer::Color32F;

    const LIT: Conditions = Conditions {
        crtc_lit: true,
        magnifier: false,
        hdr: false,
        tinted: false,
    };
    /// The pass of the signature's groups that holds the candidates.
    const SCENE: usize = 0;
    const ARGB: Format = Format {
        code: Fourcc::Argb8888,
        modifier: Modifier::Linear,
    };

    fn signature() -> FrameSignature {
        FrameSignature {
            effects: Vec::new(),
            size: (1280, 800),
            location: (0, 0),
            scale: 1.0,
            transform: 0,
            locked: false,
            background: Color32F::BLACK,
            blank_alpha: 0.0,
            accent: [0.0; 3],
            decor: Vec::new(),
            under_tile: 0,
            dimmed: Vec::<(Id, u32)>::new(),
            groups: Vec::new(),
        }
    }

    fn plane(id: u32, formats: &[Format]) -> Plane {
        Plane {
            id,
            formats: formats.iter().copied().collect(),
        }
    }

    /// A window of `w` by `h` at `x`, 0 on a buffer that fits it.
    fn window(x: i32, w: i32, h: i32) -> Candidate {
        Candidate {
            geometry: Rectangle::new((x, 0).into(), (w, h).into()),
            dmabuf: Some(Dmabuf {
                format: ARGB,
                size: (w, h),
                source: Rectangle::from_size((f64::from(w), f64::from(h)).into()),
                y_inverted: false,
            }),
            color_managed: false,
            alpha: 1.0,
            transform: Transform::Normal,
        }
    }

    fn run(planes: &[Plane], candidates: &[Candidate]) -> Assignment {
        assign(LIT, &signature(), SCENE, planes, candidates, |_, _, _| true)
    }

    #[test]
    fn only_exactly_one_turns_overlay_planes_on() {
        assert!(enabled(Some(OsStr::new("1"))));
        for value in [None, Some(""), Some("0"), Some("true"), Some("11")] {
            assert!(!enabled(value.map(OsStr::new)), "{value:?}");
        }
    }

    #[test]
    fn windows_take_planes_nearest_on_the_highest() {
        let planes = [plane(10, &[ARGB]), plane(11, &[ARGB])];
        let found = run(&planes, &[window(0, 300, 200), window(400, 300, 200)]);
        assert_eq!(
            found.placed,
            [
                Placement {
                    element: 0,
                    plane: 11
                },
                Placement {
                    element: 1,
                    plane: 10
                }
            ]
        );
        assert!(found.composited.is_empty());
    }

    #[test]
    fn what_no_plane_is_left_for_is_composited() {
        let found = run(
            &[plane(10, &[ARGB])],
            &[window(0, 300, 200), window(400, 300, 200)],
        );
        assert_eq!(found.placed.len(), 1);
        assert_eq!(found.composited, [(1, Reason::NoFreePlane)]);
        // And none at all, as on a CRTC without overlays.
        let none = run(&[], &[window(0, 300, 200)]);
        assert_eq!(none.composited, [(0, Reason::NoFreePlane)]);
    }

    #[test]
    fn a_composited_element_in_front_covers_what_lies_behind() {
        let mut shm = window(100, 300, 200);
        shm.dmabuf = None;
        let planes = [plane(10, &[ARGB])];
        let found = run(&planes, &[shm.clone(), window(0, 300, 200)]);
        assert!(found.placed.is_empty());
        assert_eq!(
            found.composited,
            [
                (0, Reason::Fallback(Fallback::NoDmabuf)),
                (1, Reason::Covered)
            ]
        );
        // Beside it, the window does not need the primary plane's order.
        let beside = run(&planes, &[shm, window(600, 300, 200)]);
        assert_eq!(beside.placed.len(), 1);
    }

    #[test]
    fn a_plane_that_does_not_read_the_format_is_not_used() {
        let xrgb = Format {
            code: Fourcc::Xrgb8888,
            modifier: Modifier::Linear,
        };
        let found = run(&[plane(10, &[xrgb])], &[window(0, 300, 200)]);
        assert_eq!(found.composited, [(0, Reason::NoPlaneReadsFormat)]);
        // A plane that does is found below one that does not.
        let found = run(
            &[plane(10, &[ARGB]), plane(11, &[xrgb])],
            &[window(0, 300, 200)],
        );
        assert_eq!(found.placed[0].plane, 10);
    }

    #[test]
    fn a_nearer_element_on_a_lower_plane_leaves_the_farther_one_composited() {
        let xrgb = Format {
            code: Fourcc::Xrgb8888,
            modifier: Modifier::Linear,
        };
        // Plane 11 is free but does not read the format, and lies above the
        // plane the nearer window took: the farther window may not use it.
        let planes = [plane(10, &[ARGB]), plane(11, &[xrgb])];
        let found = run(&planes, &[window(0, 300, 200), window(400, 300, 200)]);
        assert_eq!(
            found.placed,
            [Placement {
                element: 0,
                plane: 10
            }]
        );
        assert_eq!(found.composited, [(1, Reason::NoFreePlane)]);
    }

    #[test]
    fn an_element_reaching_outside_the_output_stays_composited() {
        let planes = [plane(10, &[ARGB])];
        let mut asked = 0;
        for x in [-100, 1280 - 299, 1280] {
            let found = assign(
                LIT,
                &signature(),
                SCENE,
                &planes,
                &[window(x, 300, 200)],
                |_, _, _| {
                    asked += 1;
                    true
                },
            );
            assert!(found.placed.is_empty(), "{x}");
            assert_eq!(found.composited, [(0, Reason::OffOutput)], "{x}");
        }
        let mut tall = window(0, 300, 200);
        tall.geometry.loc.y = 700;
        let found = run(&planes, &[tall]);
        assert_eq!(found.composited, [(0, Reason::OffOutput)]);
        assert_eq!(asked, 0);
        // Flush against both edges is inside.
        let found = run(&planes, &[window(1280 - 300, 300, 200)]);
        assert_eq!(found.placed.len(), 1);
    }

    #[test]
    fn the_kernel_is_asked_with_the_placements_made_before() {
        let planes = [plane(10, &[ARGB]), plane(11, &[ARGB]), plane(12, &[ARGB])];
        let candidates = [window(0, 300, 200), window(400, 300, 200)];
        let mut seen = Vec::new();
        let found = assign(
            LIT,
            &signature(),
            SCENE,
            &planes,
            &candidates,
            |candidate, plane, placed| {
                seen.push((candidate.geometry.loc.x, plane.id, placed.len()));
                true
            },
        );
        assert_eq!(found.placed.len(), 2);
        assert_eq!(seen, [(0, 12, 0), (400, 11, 1)]);
    }

    #[test]
    fn what_passes_alone_but_not_with_the_placements_before_is_composited() {
        // A joint limit: the kernel takes one overlay, as a single scaler or
        // a bandwidth budget would allow, however many planes are offered.
        let planes = [plane(10, &[ARGB]), plane(11, &[ARGB])];
        let candidates = [window(0, 300, 200), window(400, 300, 200)];
        let found = assign(
            LIT,
            &signature(),
            SCENE,
            &planes,
            &candidates,
            |_, _, placed| placed.is_empty(),
        );
        assert_eq!(
            found.placed,
            [Placement {
                element: 0,
                plane: 11
            }]
        );
        assert_eq!(found.composited, [(1, Reason::Fallback(Fallback::Refused))]);
    }

    #[test]
    fn the_kernels_refusal_composites_the_element_or_tries_a_lower_plane() {
        let planes = [plane(10, &[ARGB]), plane(11, &[ARGB])];
        let refused = assign(
            LIT,
            &signature(),
            SCENE,
            &planes,
            &[window(0, 300, 200)],
            |_, _, _| false,
        );
        assert!(refused.placed.is_empty());
        assert_eq!(
            refused.composited,
            [(0, Reason::Fallback(Fallback::Refused))]
        );
        let lower = assign(
            LIT,
            &signature(),
            SCENE,
            &planes,
            &[window(0, 300, 200)],
            |_, plane, _| plane.id == 10,
        );
        assert_eq!(lower.placed[0].plane, 10);
    }

    #[test]
    fn a_buffer_the_plane_cannot_read_as_it_is_stays_composited() {
        let planes = [plane(10, &[ARGB])];
        let mut cases = Vec::new();
        let mut color = window(0, 300, 200);
        color.color_managed = true;
        cases.push((color, Fallback::ColorManaged));
        let mut shm = window(0, 300, 200);
        shm.dmabuf = None;
        cases.push((shm, Fallback::NoDmabuf));
        let mut upside_down = window(0, 300, 200);
        upside_down.dmabuf.as_mut().unwrap().y_inverted = true;
        cases.push((upside_down, Fallback::Buffer));
        let mut cropped = window(0, 300, 200);
        cropped.dmabuf.as_mut().unwrap().source = Rectangle::from_size((150.0, 200.0).into());
        cases.push((cropped, Fallback::Buffer));
        let mut scaled = window(0, 300, 200);
        scaled.geometry.size = (600, 400).into();
        cases.push((scaled, Fallback::Buffer));
        let mut implicit = window(0, 300, 200);
        implicit.dmabuf.as_mut().unwrap().format.modifier = Modifier::Invalid;
        cases.push((implicit, Fallback::Buffer));
        let mut yuv = window(0, 300, 200);
        yuv.dmabuf.as_mut().unwrap().format.code = Fourcc::Nv12;
        cases.push((yuv, Fallback::Buffer));
        let mut fading = window(0, 300, 200);
        fading.alpha = 0.5;
        cases.push((fading, Fallback::Translucent));
        for transform in [
            Transform::_90,
            Transform::_180,
            Transform::_270,
            Transform::Flipped,
            Transform::Flipped180,
        ] {
            // A 180 degree buffer is as large as the window: only the
            // transform tells it from a plain one.
            let mut turned = window(0, 300, 200);
            turned.transform = transform;
            cases.push((turned, Fallback::Buffer));
        }
        for (case, (candidate, reason)) in cases.into_iter().enumerate() {
            let found = run(&planes, &[candidate]);
            assert!(found.placed.is_empty(), "{case}");
            assert_eq!(found.composited, [(0, Reason::Fallback(reason))], "{case}");
        }
    }

    #[test]
    fn a_frame_only_the_renderer_can_draw_is_composited_whole() {
        let planes = [plane(10, &[ARGB]), plane(11, &[ARGB])];
        let candidates = [window(0, 300, 200), window(400, 300, 200)];
        let mut locked = signature();
        locked.locked = true;
        let mut blanking = signature();
        blanking.blank_alpha = 0.1;
        let mut rotated = signature();
        rotated.transform = 2;
        let cases = [
            (
                Conditions {
                    crtc_lit: false,
                    ..LIT
                },
                signature(),
                Fallback::CrtcUnlit,
            ),
            (
                Conditions {
                    magnifier: true,
                    ..LIT
                },
                signature(),
                Fallback::Magnifier,
            ),
            (Conditions { hdr: true, ..LIT }, signature(), Fallback::Hdr),
            (
                Conditions {
                    tinted: true,
                    ..LIT
                },
                signature(),
                Fallback::Tinted,
            ),
            (LIT, locked, Fallback::Locked),
            (LIT, blanking, Fallback::Blanking),
            (LIT, rotated, Fallback::Transform),
        ];
        for (conditions, signature, reason) in cases {
            // The test says yes to anything: the frame decides.
            let found = assign(
                conditions,
                &signature,
                SCENE,
                &planes,
                &candidates,
                |_, _, _| true,
            );
            assert!(found.placed.is_empty(), "{reason:?}");
            assert_eq!(
                found.composited,
                [(0, Reason::Fallback(reason)), (1, Reason::Fallback(reason))]
            );
        }
    }

    #[test]
    fn the_kernel_is_asked_only_about_what_can_be_placed() {
        let planes = [plane(10, &[ARGB])];
        let mut shm = window(0, 300, 200);
        shm.dmabuf = None;
        let mut asked = 0;
        assign(LIT, &signature(), SCENE, &planes, &[shm], |_, _, _| {
            asked += 1;
            true
        });
        assert_eq!(asked, 0);
    }

    /// A placed window on a plane, in a frame whose signature `change` alters.
    fn frame_with(change: impl FnOnce(&mut FrameSignature)) -> Assignment {
        let mut frame = signature();
        change(&mut frame);
        let planes = [plane(10, &[ARGB]), plane(11, &[ARGB])];
        let candidates = [window(0, 300, 200), window(400, 300, 200)];
        // The kernel says yes to anything: the frame decides.
        assign(LIT, &frame, SCENE, &planes, &candidates, |_, _, _| true)
    }

    fn element() -> crate::native_repaint::ElementSignature {
        use crate::native_repaint::{ElementSignature, Tracked};
        use smithay::backend::renderer::element::solid::SolidColorBuffer;
        use smithay::backend::renderer::element::solid::SolidColorRenderElement;
        use smithay::backend::renderer::element::Kind;
        let buffer = SolidColorBuffer::new((10, 10), Color32F::BLACK);
        let element =
            SolidColorRenderElement::from_buffer(&buffer, (0, 0), 1.0, 1.0, Kind::Unspecified);
        ElementSignature::capture(&Tracked::new(&element, 1.0))
    }

    #[test]
    fn a_dimmed_element_composites_the_whole_frame() {
        let found = frame_with(|frame| frame.dimmed = vec![(Id::new(), 0.5f32.to_bits())]);
        assert!(found.placed.is_empty());
        assert_eq!(
            found.composited,
            [
                (0, Reason::Fallback(Fallback::Dimmed)),
                (1, Reason::Fallback(Fallback::Dimmed))
            ]
        );
    }

    #[test]
    fn what_the_renderer_draws_in_front_of_the_scene_composites_the_whole_frame() {
        // A pass after the scene (the top layer, a flash, the effects).
        let over = frame_with(|frame| frame.groups = vec![Vec::new(), vec![element()]]);
        // The tile preview between the scene's elements.
        let tile = frame_with(|frame| frame.under_tile = 1);
        for found in [over, tile] {
            assert!(found.placed.is_empty());
            assert_eq!(
                found.composited,
                [
                    (0, Reason::Fallback(Fallback::DrawnOver)),
                    (1, Reason::Fallback(Fallback::DrawnOver))
                ]
            );
        }
        // The scene's own pass and empty passes after it stop nothing.
        let scene = frame_with(|frame| frame.groups = vec![vec![element()], Vec::new()]);
        assert_eq!(scene.placed.len(), 2);
        // A pass beneath the scene lies under the planes too.
        let mut beneath = signature();
        beneath.groups = vec![vec![element()], vec![element()]];
        let planes = [plane(10, &[ARGB])];
        let found = assign(
            LIT,
            &beneath,
            1,
            &planes,
            &[window(0, 300, 200)],
            |_, _, _| true,
        );
        assert_eq!(found.placed.len(), 1);
    }

    #[test]
    fn overlay_planes_snapshot_reports_placements_counts_and_composited_reasons() {
        let mut overlays: OverlayPlanes<FakeFb> =
            OverlayPlanes::for_test("DP-1", vec![plane(10, &[ARGB]), plane(11, &[ARGB])]);
        assert_eq!(
            overlays.snapshot(),
            serde_json::json!({
                "output": "DP-1",
                "planes": [10, 11],
                "in_use": false,
                "placements": [],
                "frames": 0,
                "composited_frames": 0,
                "composited": [],
            })
        );

        overlays.queued(
            vec![Placement {
                element: 0,
                plane: 11,
            }],
            vec![(0, 11, ARGB)],
            vec![(1, Reason::NoFreePlane), (2, Reason::Covered)],
        );
        assert_eq!(
            overlays.snapshot(),
            serde_json::json!({
                "output": "DP-1",
                "planes": [10, 11],
                "in_use": true,
                "placements": [{"element": 0, "plane": 11}],
                "frames": 1,
                "composited_frames": 0,
                "composited": [
                    {"element": 1, "reason": "NoFreePlane"},
                    {"element": 2, "reason": "Covered"},
                ],
            })
        );

        // A composited frame clears active placements and counts composited_frames.
        overlays.queued(
            Vec::new(),
            Vec::new(),
            vec![(0, Reason::Fallback(Fallback::Locked))],
        );
        assert_eq!(
            overlays.snapshot(),
            serde_json::json!({
                "output": "DP-1",
                "planes": [10, 11],
                "in_use": false,
                "placements": [],
                "frames": 1,
                "composited_frames": 1,
                "composited": [{"element": 0, "reason": "Locked"}],
            })
        );

        // Stopping clears in_use and placements while keeping counts.
        overlays.queued(
            vec![Placement {
                element: 0,
                plane: 10,
            }],
            vec![(0, 10, ARGB)],
            Vec::new(),
        );
        assert_eq!(overlays.snapshot()["in_use"], true);
        overlays.stopped();
        assert_eq!(overlays.snapshot()["in_use"], false);
        assert_eq!(overlays.snapshot()["placements"], serde_json::json!([]));
        assert_eq!(overlays.snapshot()["frames"], 2);

        // Direct scanout clears active, composited and pending commit state.
        overlays.queued(
            vec![Placement {
                element: 0,
                plane: 10,
            }],
            vec![(0, 10, ARGB)],
            vec![(1, Reason::NoFreePlane)],
        );
        overlays.direct_scanout();
        assert_eq!(overlays.snapshot()["in_use"], false);
        assert_eq!(overlays.snapshot()["composited"], serde_json::json!([]));
        assert!(overlays.pending_commit.is_none());
    }

    #[test]
    fn overlay_planes_commit_failure_records_refusal_and_falls_back() {
        use std::io;
        let mut overlays: OverlayPlanes<FakeFb> =
            OverlayPlanes::for_test("DP-1", vec![plane(10, &[ARGB]), plane(11, &[ARGB])]);
        let refused_err = SurfaceError::GbmError(io::Error::from_raw_os_error(libc::EINVAL));
        overlays.commit_failed(&[(0, 11, ARGB)], &[(1, Reason::NoFreePlane)], &refused_err);
        assert_eq!(overlays.refused, [(11, ARGB)]);
        assert!(!overlays.skip_next_frame);
        assert_eq!(
            overlays.snapshot()["composited"],
            serde_json::json!([
                {"element": 0, "reason": "Refused"},
                {"element": 1, "reason": "NoFreePlane"},
            ])
        );

        // Transient failure skips overlays on the next frame so it composites in full.
        let transient_err = SurfaceError::GbmError(io::Error::from_raw_os_error(libc::EBUSY));
        overlays.commit_failed(&[(0, 10, ARGB)], &[], &transient_err);
        assert!(overlays.skip_next_frame);
        assert_eq!(
            overlays.snapshot()["composited"],
            serde_json::json!([{"element": 0, "reason": "Failed"}])
        );
    }

    #[derive(Debug)]
    struct FakeFb(framebuffer::Handle);

    impl AsRef<framebuffer::Handle> for FakeFb {
        fn as_ref(&self) -> &framebuffer::Handle {
            &self.0
        }
    }

    fn fake_fb(id: u32) -> FakeFb {
        FakeFb(std::num::NonZeroU32::new(id).unwrap().into())
    }

    fn test_dmabuf(format: Format, w: i32, h: i32) -> AllocDmabuf {
        use smithay::backend::allocator::dmabuf::DmabufFlags;
        let file = tempfile::tempfile().unwrap();
        let mut builder =
            AllocDmabuf::builder((w, h), format.code, format.modifier, DmabufFlags::empty());
        builder.add_plane(file.into(), 0, 0, (w * 4) as u32);
        builder.build().unwrap()
    }

    #[test]
    fn overlay_planes_caches_fb_and_verdict_across_steady_frames_and_invalidates_on_change() {
        let mut overlays: OverlayPlanes<FakeFb> =
            OverlayPlanes::for_test("DP-1", vec![plane(10, &[ARGB]), plane(11, &[ARGB])]);
        let sig = signature();
        let id0 = Id::new();
        let id1 = Id::new();
        let d0 = test_dmabuf(ARGB, 300, 200);
        let d1 = test_dmabuf(ARGB, 300, 200);
        let c0 = window(0, 300, 200);
        let c1 = window(400, 300, 200);

        let mut imports = 0usize;
        let mut tests = 0usize;
        let mut next_fb = 100u32;

        // Frame 1: cold cache imports and tests both candidates.
        let p1 = overlays.plan_candidates(
            LIT,
            &sig,
            SCENE,
            &[c0.clone(), c1.clone()],
            &[id0.clone(), id1.clone()],
            &[Some(d0.clone()), Some(d1.clone())],
            vec![Some(Box::new(())), Some(Box::new(()))],
            |_| {
                imports += 1;
                next_fb += 1;
                Ok(fake_fb(next_fb))
            },
            |states| {
                tests += 1;
                assert!(states.iter().all(|s| {
                    s.config
                        .as_ref()
                        .is_some_and(|c| c.transform == Transform::Normal && c.alpha == 1.0)
                }));
                Ok(())
            },
        );
        assert_eq!(p1.placed.len(), 2);
        assert_eq!(p1.overlays.len(), 2);
        assert_eq!(imports, 2);
        assert_eq!(tests, 2);
        overlays.queued(p1.placed, p1.placed_formats, p1.composited);

        // Frame 2: steady scene hits both fb_cache and verdict_cache with 0 imports / 0 tests.
        let p2 = overlays.plan_candidates(
            LIT,
            &sig,
            SCENE,
            &[c0.clone(), c1.clone()],
            &[id0.clone(), id1.clone()],
            &[Some(d0.clone()), Some(d1.clone())],
            vec![Some(Box::new(())), Some(Box::new(()))],
            |_| {
                imports += 1;
                Ok(fake_fb(999))
            },
            |_| {
                tests += 1;
                Ok(())
            },
        );
        assert_eq!(p2.placed.len(), 2);
        assert_eq!(imports, 2);
        assert_eq!(tests, 2);

        // Frame 3: moving candidate 0 invalidates verdict for both (prior changed), but keeps fb_cache.
        let moved = window(50, 300, 200);
        let p3 = overlays.plan_candidates(
            LIT,
            &sig,
            SCENE,
            &[moved.clone(), c1.clone()],
            &[id0.clone(), id1.clone()],
            &[Some(d0.clone()), Some(d1.clone())],
            vec![Some(Box::new(())), Some(Box::new(()))],
            |_| {
                imports += 1;
                Ok(fake_fb(999))
            },
            |_| {
                tests += 1;
                Ok(())
            },
        );
        assert_eq!(p3.placed.len(), 2);
        assert_eq!(imports, 2);
        assert_eq!(tests, 4);

        // Frame 4: transient commit failure invalidates verdict cache and skips one frame, then recovers.
        let transient_err = SurfaceError::GbmError(std::io::Error::from_raw_os_error(libc::EBUSY));
        overlays.commit_failed(&p3.placed_formats, &p3.composited, &transient_err);
        let skipped = overlays.plan_candidates(
            LIT,
            &sig,
            SCENE,
            &[moved.clone(), c1.clone()],
            &[id0.clone(), id1.clone()],
            &[Some(d0.clone()), Some(d1.clone())],
            vec![Some(Box::new(())), Some(Box::new(()))],
            |_| {
                imports += 1;
                Ok(fake_fb(999))
            },
            |_| {
                tests += 1;
                Ok(())
            },
        );
        assert!(skipped.placed.is_empty());
        assert_eq!(
            skipped.composited,
            [
                (0, Reason::Fallback(Fallback::Failed)),
                (1, Reason::Fallback(Fallback::Failed))
            ]
        );
        assert_eq!(tests, 4);

        // Frame 5: verdict cache was cleared by commit_failed, so it re-tests without re-importing.
        let recovered = overlays.plan_candidates(
            LIT,
            &sig,
            SCENE,
            &[moved, c1],
            &[id0, id1],
            &[Some(d0), Some(d1)],
            vec![Some(Box::new(())), Some(Box::new(()))],
            |_| {
                imports += 1;
                Ok(fake_fb(999))
            },
            |_| {
                tests += 1;
                Ok(())
            },
        );
        assert_eq!(recovered.placed.len(), 2);
        assert_eq!(imports, 2);
        assert_eq!(tests, 6);
    }

    #[test]
    fn overlay_planes_refuses_failed_import_per_format_not_per_plane() {
        let mut overlays: OverlayPlanes<FakeFb> =
            OverlayPlanes::for_test("DP-1", vec![plane(10, &[ARGB]), plane(11, &[ARGB])]);
        let sig = signature();
        let id0 = Id::new();
        let d0 = test_dmabuf(ARGB, 300, 200);
        let c0 = window(0, 300, 200);

        // Transient import error (ENOMEM) does not refuse the format and retries next frame.
        let mut imports = 0usize;
        let mut tests = 0usize;
        let p0 = overlays.plan_candidates(
            LIT,
            &sig,
            SCENE,
            std::slice::from_ref(&c0),
            std::slice::from_ref(&id0),
            std::slice::from_ref(&Some(d0.clone())),
            vec![Some(Box::new(()))],
            |_| {
                imports += 1;
                Err(("ENOMEM".to_owned(), false))
            },
            |_| {
                tests += 1;
                Ok(())
            },
        );
        assert!(p0.placed.is_empty());
        assert!(overlays.refused.is_empty());
        assert!(overlays.refused_imports.is_empty());
        assert_eq!(imports, 1);
        assert_eq!(tests, 0);

        // Rejecting import error (EINVAL) refuses only the format, not (plane, format),
        // and does not retry for the second plane or on the following frame.
        let p1 = overlays.plan_candidates(
            LIT,
            &sig,
            SCENE,
            std::slice::from_ref(&c0),
            std::slice::from_ref(&id0),
            std::slice::from_ref(&Some(d0.clone())),
            vec![Some(Box::new(()))],
            |_| {
                imports += 1;
                Err(("EINVAL".to_owned(), true))
            },
            |_| {
                tests += 1;
                Ok(())
            },
        );
        assert!(p1.placed.is_empty());
        assert_eq!(imports, 2);
        assert_eq!(tests, 0);
        assert!(overlays.refused.is_empty());
        assert_eq!(overlays.refused_imports, [ARGB]);

        let p2 = overlays.plan_candidates(
            LIT,
            &sig,
            SCENE,
            &[c0],
            &[id0],
            &[Some(d0)],
            vec![Some(Box::new(()))],
            |_| {
                imports += 1;
                Ok(fake_fb(101))
            },
            |_| {
                tests += 1;
                Ok(())
            },
        );
        assert!(p2.placed.is_empty());
        assert_eq!(imports, 2);
        assert_eq!(tests, 0);
    }

    #[test]
    fn overlay_planes_deferred_commit_failure_recovers_queued_plan() {
        use std::io;
        let mut overlays: OverlayPlanes<FakeFb> =
            OverlayPlanes::for_test("DP-1", vec![plane(10, &[ARGB]), plane(11, &[ARGB])]);
        let refused_err = SurfaceError::GbmError(io::Error::from_raw_os_error(libc::EINVAL));

        // Queued frame waiting for frame_submitted(): an error in frame_submitted()
        // runs commit_failed and updates refused + composited.
        overlays.queued(
            vec![Placement {
                element: 0,
                plane: 11,
            }],
            vec![(0, 11, ARGB)],
            vec![(1, Reason::NoFreePlane)],
        );
        assert!(overlays.deferred_commit_failed(&refused_err));
        assert_eq!(overlays.refused, [(11, ARGB)]);
        assert_eq!(overlays.snapshot()["in_use"], false);
        assert_eq!(
            overlays.snapshot()["composited"],
            serde_json::json!([
                {"element": 0, "reason": "Refused"},
                {"element": 1, "reason": "NoFreePlane"},
            ])
        );
        assert!(!overlays.deferred_commit_failed(&refused_err));

        // Once frame_submitted() succeeds, deferred_commit_failed is a no-op.
        overlays.queued(
            vec![Placement {
                element: 0,
                plane: 10,
            }],
            vec![(0, 10, ARGB)],
            Vec::new(),
        );
        overlays.frame_submitted();
        assert!(!overlays.deferred_commit_failed(&refused_err));
    }
}
