//! Direct scanout of a fullscreen client buffer (#1045 step 2), behind
//! `TUNA_DIRECT_SCANOUT=1`.
//!
//! When the only thing an output shows is one opaque client buffer of the
//! mode's own size, the primary plane can read that buffer itself: no GLES
//! pass and no copy. [`plan`] decides that from the frame's signature, the
//! kernel's atomic test decides whether the plane takes the buffer, and
//! everything else is composited as before. The commit goes through the
//! output's `GbmBufferedSurface`, so page flips, presentation feedback and
//! frame callbacks are those of any other frame. The client gets its buffer
//! back only after another one replaced it on the plane. A surface may ask
//! for an async flip instead ([`super::async_flip`]).
//!
//! A composited pointer is part of the frame, so an output with one is
//! composited: direct scanout needs a hidden pointer, one on another output
//! or one on the cursor plane ([`super::cursor_plane`]).
//!
//! A client can only be scanned out if it allocates a layout the plane reads,
//! so a candidate's dmabuf feedback lists those ahead of the renderer's
//! ([`tranche_formats`], [`crate::State::set_scanout_feedback`]).

use std::error::Error;
use std::ffi::OsStr;
use std::io;

use smithay::backend::allocator::{
    format::{get_opaque, FormatSet},
    Buffer as _, Format, Modifier,
};
use smithay::backend::drm::gbm::{
    framebuffer_from_dmabuf, Error as FramebufferError, GbmFramebuffer,
};
use smithay::backend::drm::{DrmAccessError, GbmBufferedSurfaceError};
use smithay::backend::renderer::{
    element::{Element, Id, RenderElement, UnderlyingStorage},
    gles::GlesRenderer,
    utils::Buffer,
};
use smithay::reexports::wayland_server::{protocol::wl_surface::WlSurface, Resource as _};
use smithay::utils::{Physical, Rectangle};
use smithay::wayland::compositor::{with_surface_tree_downward, TraversalAction};

use super::async_flip::Flip;
use crate::native_repaint::FrameSignature;
use crate::scaled_surface::ScaledSurface;

/// Set to `1` to scan out fullscreen client buffers where possible.
pub const ENV: &str = "TUNA_DIRECT_SCANOUT";

/// Why an output's frame is composited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fallback {
    /// No frame has lit the CRTC in its current configuration yet.
    CrtcUnlit,
    Locked,
    Magnifier,
    /// The frame blends in FP16 and is encoded for a BT.2100 monitor.
    Hdr,
    /// The renderer tints the frame (Night Light without a CRTC ramp,
    /// colour filters, the screen-time grayscale).
    Tinted,
    /// The shield fades the frame to black.
    Blanking,
    Transform,
    /// An element is dimmed (modal dim, size-change snapshot), which a plane
    /// cannot do.
    Dimmed,
    /// The renderer draws something in front of the scene's elements: a pass
    /// above the scene, or the tile preview between them.
    DrawnOver,
    /// An element is not fully opaque (fading in or out).
    Translucent,
    /// More than one surface shows, or the one that does is not opaque,
    /// upright and exactly as large as the output.
    NotFullscreen,
    /// The surface's colours are converted for the output.
    ColorManaged,
    /// Dimmed, clipped or shared memory: no whole client dmabuf.
    NoDmabuf,
    /// The buffer is cropped, scaled, upside down, YUV or of an unnamed
    /// layout.
    Buffer,
    /// The kernel does not scan out this kind of buffer here.
    Refused,
    /// The attempt failed for a reason that says nothing of the buffer.
    Failed,
}

/// The error of the output's [`super::ScanoutSurface`].
pub(crate) type SurfaceError = GbmBufferedSurfaceError<io::Error>;

/// Whether the kernel turned a commit down because of what it would show, so
/// that this kind of buffer would fail again. A device that is paused, busy,
/// owned by another VT or gone says nothing of the buffer.
pub(super) fn commit_rejects_buffer(error: &SurfaceError) -> bool {
    // What a legacy surface, which has no atomic test, always answers.
    matches!(error, SurfaceError::NoSupportedPlaneFormat)
        || matches!(
            os_error(error),
            Some(libc::EINVAL | libc::ERANGE | libc::ENOSPC | libc::EOPNOTSUPP)
        )
}

/// The errno behind `error`.
fn os_error(error: &(dyn Error + 'static)) -> Option<i32> {
    std::iter::successors(Some(error), |error| (*error).source())
        .find_map(|error| error.downcast_ref::<io::Error>())
        .and_then(io::Error::raw_os_error)
}

/// Whether a dmabuf that could not become a framebuffer never will. Drivers
/// name no common errno for a layout they do not know, but this step commits
/// nothing: only a shortage or an interruption has another cause.
pub(super) fn import_rejects_buffer(error: &io::Error) -> bool {
    !matches!(
        error.raw_os_error(),
        Some(libc::ENOMEM | libc::EMFILE | libc::ENFILE | libc::EINTR | libc::EAGAIN)
    )
}

/// What rules direct scanout out besides the frame's own elements.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Conditions {
    pub crtc_lit: bool,
    pub magnifier: bool,
    pub hdr: bool,
    pub tinted: bool,
}

/// What keeps `signature`'s frame from using the display engine instead of
/// the renderer, whatever the elements are: shared by [`plan`] and
/// [`super::overlay_planes`].
pub(crate) fn frame_blocker(c: Conditions, signature: &FrameSignature) -> Option<Fallback> {
    [
        (!c.crtc_lit, Fallback::CrtcUnlit),
        (signature.locked, Fallback::Locked),
        (c.magnifier, Fallback::Magnifier),
        (c.hdr, Fallback::Hdr),
        (c.tinted, Fallback::Tinted),
        (signature.blank_alpha > 0.0, Fallback::Blanking),
        (signature.transform != 0, Fallback::Transform),
    ]
    .into_iter()
    .find_map(|(blocked, reason)| blocked.then_some(reason))
}

/// Whether the topmost element of `signature`'s pass `scene` is all the
/// output shows and may replace the frame.
pub(crate) fn plan(
    c: Conditions,
    signature: &FrameSignature,
    scene: usize,
) -> Result<(), Fallback> {
    match frame_blocker(c, signature) {
        Some(reason) => Err(reason),
        None if !signature.shows_only_top_of(scene) => Err(Fallback::NotFullscreen),
        None => Ok(()),
    }
}

/// Whether a dmabuf of `size` and `format`, of which `source` is shown, can
/// stand in for a frame of `output` pixels.
fn fits(
    size: (i32, i32),
    format: Format,
    y_inverted: bool,
    source: Rectangle<f64, smithay::utils::Buffer>,
    output: (i32, i32),
) -> bool {
    size == output
        && source == Rectangle::from_size((f64::from(size.0), f64::from(size.1)).into())
        && !y_inverted
        && scannable(format)
}

/// Whether a buffer of `format` may go to the plane at all.
pub(super) fn scannable(format: Format) -> bool {
    // Without a modifier the layout is the driver's guess, and the plane
    // would show garbage where it guesses differently.
    format.modifier != Modifier::Invalid && !crate::color_management::is_ycbcr(format.code)
}

/// The formats of a scanout tranche: those the renderer imports, so that the
/// buffer can still be composited, and a primary plane of `plane` formats
/// reads.
pub(crate) fn tranche_formats(
    renderer: impl IntoIterator<Item = Format>,
    plane: &FormatSet,
) -> Vec<Format> {
    renderer
        .into_iter()
        .filter(|format| {
            scannable(*format)
                // The framebuffer is made opaque ([`DirectScanout::import`]).
                && plane.contains(&Format {
                    code: get_opaque(format.code).unwrap_or(format.code),
                    modifier: format.modifier,
                })
        })
        .collect()
}

/// The surfaces whose feedback has an output's scanout tranche.
#[derive(Debug)]
struct Hinted<T> {
    /// The latest frame's candidate.
    candidate: Option<T>,
    surfaces: Vec<T>,
}

impl<T: Clone + PartialEq> Hinted<T> {
    const NONE: Self = Self {
        candidate: None,
        surfaces: Vec::new(),
    };

    /// A frame has, or has not, a candidate, which gets the tranche.
    fn decided(&mut self, candidate: Option<T>) {
        if let Some(surface) = &candidate {
            if !self.surfaces.contains(surface) {
                self.surfaces.push(surface.clone());
            }
        }
        self.candidate = candidate;
    }

    /// Withdraw the tranche from what is neither the candidate nor still
    /// `fullscreen` on the output. A pointer, a notification or the lock
    /// screen in front of a fullscreen window ends its candidacy but not its
    /// tranche: the client would allocate all its buffers twice over.
    fn settle(&mut self, fullscreen: impl Fn(&T) -> bool) {
        let candidate = &self.candidate;
        self.surfaces
            .retain(|surface| candidate.as_ref() == Some(surface) || fullscreen(surface));
    }
}

/// A client's buffer as a framebuffer the plane accepted.
pub(crate) struct ClientFrame {
    pub fb: GbmFramebuffer,
    /// Released to the client when dropped.
    pub buffer: Buffer,
    pub format: Format,
    /// The element, and so the surface, it is of.
    pub element: Id,
    /// Its place in the scene's elements.
    pub index: usize,
}

/// The scene a frame would draw.
pub(crate) struct SceneView<'a> {
    pub signature: &'a FrameSignature,
    /// Which of the signature's passes `elements` are.
    pub pass: usize,
    /// Front to back.
    pub elements: &'a [ScaledSurface],
    pub scale: f64,
    pub colors: &'a crate::color_render::ColorFrame,
    /// The surface trees the frame shows.
    pub roots: &'a [WlSurface],
}

impl SceneView<'_> {
    /// The element that is all the output shows, once [`plan`] accepted the
    /// frame, and its place in the scene.
    fn candidate(&self) -> Result<(usize, &ScaledSurface), Fallback> {
        let frame = Rectangle::from_size(self.signature.size.into());
        let found = topmost_in(self.elements, self.scale, frame).ok_or(Fallback::NotFullscreen)?;
        if self.colors.manages(found.1.id()) {
            return Err(Fallback::ColorManaged);
        }
        Ok(found)
    }

    /// The surface the element called `id` draws.
    fn surface(&self, id: &Id) -> Option<WlSurface> {
        let mut found = None;
        for root in self.roots.iter().filter(|root| root.is_alive()) {
            with_surface_tree_downward(
                root,
                (),
                |_, _, ()| TraversalAction::DoChildren(()),
                |surface, _, ()| {
                    if Id::from_wayland_resource(surface) == *id {
                        found = Some(surface.clone());
                    }
                },
                |_, _, ()| true,
            );
        }
        found
    }
}

/// The topmost of `elements` (front to back) that shows in `frame`, and
/// its place among them.
fn topmost_in<E: Element>(
    elements: &[E],
    scale: f64,
    frame: Rectangle<i32, Physical>,
) -> Option<(usize, &E)> {
    elements.iter().enumerate().find(|(_, e)| {
        let geometry = e.geometry(scale.into());
        !geometry.is_empty() && geometry.overlaps(frame)
    })
}

/// One output's direct scanout.
pub struct DirectScanout {
    name: String,
    /// The last queued frame was a client's buffer.
    active: bool,
    frames: u64,
    /// Of those, the ones flipped async (#2660).
    async_frames: u64,
    /// Async flips the kernel refused, shown by a normal flip instead.
    async_refused: u64,
    fallback: Option<Fallback>,
    /// Kinds of buffer refused since the last frame that had no candidate:
    /// composited without asking for every frame again.
    refused: Vec<Format>,
    /// What both the renderer and the primary plane read.
    tranche: Vec<Format>,
    hinted: Hinted<WlSurface>,
}

impl DirectScanout {
    /// `tranche` gives the output's [`tranche_formats`].
    pub(crate) fn from_env(name: &str, tranche: impl FnOnce() -> Vec<Format>) -> Option<Self> {
        enabled(std::env::var_os(ENV).as_deref()).then(|| Self::new(name, tranche()))
    }

    fn new(name: &str, tranche: Vec<Format>) -> Self {
        Self {
            name: name.to_owned(),
            active: false,
            frames: 0,
            async_frames: 0,
            async_refused: 0,
            fallback: None,
            refused: Vec::new(),
            tranche,
            hinted: Hinted::NONE,
        }
    }

    /// The client buffer that can replace this frame, tested against
    /// `surface`; `None` composites it.
    pub(crate) fn frame(
        &mut self,
        surface: &super::ScanoutSurface,
        gbm: &smithay::backend::allocator::gbm::GbmDevice<smithay::backend::drm::DrmDeviceFd>,
        renderer: &mut GlesRenderer,
        conditions: Conditions,
        scene: SceneView<'_>,
    ) -> Option<ClientFrame> {
        let candidate =
            plan(conditions, scene.signature, scene.pass).and_then(|()| scene.candidate());
        // Even one whose present buffer is turned down below: its client is
        // the one that needs to hear what the plane reads. An unlit CRTC
        // says nothing of the scene.
        if !matches!(candidate, Err(Fallback::CrtcUnlit)) {
            let element = candidate.as_ref().ok().map(|(_, element)| element.id());
            self.hinted
                .decided(element.and_then(|id| scene.surface(id)));
        }
        let frame = candidate.and_then(|(index, element)| {
            self.import(surface, gbm, renderer, index, element, scene.signature.size)
        });
        self.decided(frame.as_ref().err().copied());
        frame.ok()
    }

    /// Record why the frame is composited, if it is.
    fn decided(&mut self, fallback: Option<Fallback>) {
        self.fallback = fallback;
        // Another window, or the same one later, gets a new attempt. An
        // unlit CRTC says nothing of the scene: a failed commit leaves one.
        if !matches!(
            fallback,
            None | Some(Fallback::Refused | Fallback::Failed | Fallback::CrtcUnlit)
        ) {
            self.refused.clear();
        }
    }

    fn import(
        &mut self,
        surface: &super::ScanoutSurface,
        gbm: &smithay::backend::allocator::gbm::GbmDevice<smithay::backend::drm::DrmDeviceFd>,
        renderer: &mut GlesRenderer,
        index: usize,
        element: &ScaledSurface,
        output: (i32, i32),
    ) -> Result<ClientFrame, Fallback> {
        if element.brightness() != 1.0 {
            return Err(Fallback::NoDmabuf);
        }
        let Some(UnderlyingStorage::Wayland(buffer)) = element.underlying_storage(renderer) else {
            return Err(Fallback::NoDmabuf);
        };
        let dmabuf =
            smithay::wayland::dmabuf::get_dmabuf(buffer).map_err(|_| Fallback::NoDmabuf)?;
        let (size, format) = (dmabuf.size(), dmabuf.format());
        if !fits(
            (size.w, size.h),
            format,
            dmabuf.y_inverted(),
            element.src(),
            output,
        ) {
            return Err(Fallback::Buffer);
        }
        if self.refused.contains(&format) {
            return Err(Fallback::Refused);
        }
        // The surface is opaque, so an alpha channel is ignored.
        let fb = framebuffer_from_dmabuf(surface.surface().device_fd(), gbm, dmabuf, true, false)
            .map_err(|error| {
            let (FramebufferError::Import(source)
            | FramebufferError::Drm(DrmAccessError { source, .. })) = &error;
            let error_text = format!("{error}: {source}");
            self.failed(format, &error_text, import_rejects_buffer(source))
        })?;
        surface
            .test_framebuffer(&fb)
            .map_err(|error| self.commit_failed(format, &error))?;
        Ok(ClientFrame {
            fb,
            buffer: buffer.clone(),
            format,
            element: element.id().clone(),
            index,
        })
    }

    /// The kernel did not take a commit, or its test, that shows a buffer of
    /// `format`.
    pub(crate) fn commit_failed(&mut self, format: Format, error: &SurfaceError) -> Fallback {
        self.failed(format, &error.to_string(), commit_rejects_buffer(error))
    }

    /// A buffer of `format` cannot be shown now or, if it was `rejected`, for
    /// as long as this scene lasts.
    fn failed(&mut self, format: Format, error: &str, rejected: bool) -> Fallback {
        let fallback = if rejected {
            self.refused.push(format);
            Fallback::Refused
        } else {
            Fallback::Failed
        };
        // One that is tried again may fail the same way every frame.
        if rejected || self.fallback != Some(fallback) {
            eprintln!(
                "tuna-compositor: drm: {}: direct scanout of {format:?}: {error}; compositing",
                self.name
            );
        }
        self.fallback = Some(fallback);
        fallback
    }

    /// A frame was queued: a client's buffer, or a composited one.
    pub(crate) fn queued(&mut self, direct: bool) {
        self.active = direct;
        self.frames += u64::from(direct);
    }

    /// What was queued is no longer on screen: the CRTC went off, its buffers
    /// were dropped or another VT owns it.
    pub(crate) fn stopped(&mut self) {
        self.active = false;
    }

    /// How a queued client buffer was `wanted` on screen, and the flip that
    /// was `used`.
    pub(crate) fn flipped(&mut self, wanted: Flip, used: Flip) {
        match (wanted, used) {
            (_, Flip::Async) => self.async_frames += 1,
            (Flip::Async, Flip::Vsync) => self.async_refused += 1,
            (Flip::Vsync, Flip::Vsync) => {}
        }
    }

    /// The plane shows a client's buffer, so the swapchain's buffers and
    /// their damage history miss what is on screen.
    pub(crate) fn active(&self) -> bool {
        self.active
    }

    /// Withdraw the tranche from windows no longer `fullscreen` here.
    pub(crate) fn settle(&mut self, fullscreen: impl Fn(&WlSurface) -> bool) {
        self.hinted
            .settle(|surface| surface.is_alive() && fullscreen(surface));
    }

    /// The output shows nothing: withdraw the tranche from every surface.
    pub(crate) fn withdraw(&mut self) {
        self.hinted = Hinted::NONE;
        self.stopped();
    }

    /// The surfaces to tell of the tranche, for
    /// [`crate::State::set_scanout_feedback`].
    pub(crate) fn hinted(&self) -> impl Iterator<Item = (WlSurface, &[Format])> {
        self.hinted
            .surfaces
            .iter()
            .map(|surface| (surface.clone(), self.tranche.as_slice()))
    }

    /// `feedback`: the dmabuf global can carry the tranche to a client.
    pub(crate) fn snapshot(&self, feedback: bool) -> serde_json::Value {
        let tranche: Vec<_> = self
            .tranche
            .iter()
            .map(|format| {
                serde_json::json!({
                    "code": format.code.to_string(),
                    // Hexadecimal: JSON readers round large numbers.
                    "modifier": format!("{:#x}", u64::from(format.modifier)),
                })
            })
            .collect();
        serde_json::json!({
            "tranche_given":
                feedback && !tranche.is_empty() && !self.hinted.surfaces.is_empty(),
            "tranche": tranche,
            "output": self.name,
            "in_use": self.active,
            "frames": self.frames,
            "async_frames": self.async_frames,
            "async_refused": self.async_refused,
            "fallback": self.fallback.map(|reason| format!("{reason:?}")),
        })
    }
}

/// Whether [`ENV`]'s value turns direct scanout on: only exactly `1`.
fn enabled(value: Option<&OsStr>) -> bool {
    value == Some(OsStr::new("1"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::OwnedFd;

    use crate::native_repaint::Tracked;
    use smithay::backend::allocator::Fourcc;
    use smithay::backend::drm::{DrmDevice, DrmDeviceFd, DrmError};
    use smithay::backend::renderer::element::{solid::SolidColorRenderElement, Id, Kind};
    use smithay::backend::renderer::Color32F;

    const LIT: Conditions = Conditions {
        crtc_lit: true,
        magnifier: false,
        hdr: false,
        tinted: false,
    };
    const SIZE: (i32, i32) = (1280, 800);

    fn element(x: i32, w: i32, alpha: f32) -> SolidColorRenderElement {
        SolidColorRenderElement::new(
            Id::new(),
            Rectangle::new((x, 0).into(), (w, SIZE.1).into()),
            0usize,
            Color32F::new(alpha, 0.0, 0.0, alpha),
            Kind::Unspecified,
        )
    }

    /// #3144: an element clipped to nothing is not what the output shows.
    #[test]
    fn a_fully_clipped_element_is_no_scanout_candidate() {
        let frame = Rectangle::from_size(SIZE.into());
        let scene = [element(100, 0, 1.0), element(0, SIZE.0, 1.0)];
        let found = topmost_in(&scene, 1.0, frame).map(|(index, _)| index);
        assert_eq!(found, Some(1));
    }

    /// A frame of a wallpaper pass, a scene pass (front to back) and a pass
    /// over both.
    fn frame(
        scene: &[SolidColorRenderElement],
        over: &[SolidColorRenderElement],
    ) -> FrameSignature {
        let wallpaper = [element(0, SIZE.0, 1.0)];
        let passes = [
            Tracked::pass(&wallpaper, 1.0),
            Tracked::pass(scene, 1.0),
            Tracked::pass(over, 1.0),
        ];
        FrameSignature {
            effects: Vec::new(),
            size: SIZE,
            location: (0, 0),
            scale: 1.0,
            transform: 0,
            locked: false,
            background: Color32F::BLACK,
            blank_alpha: 0.0,
            accent: [0.0; 3],
            decor: Vec::new(),
            under_tile: 0,
            dimmed: Vec::new(),
            groups: FrameSignature::groups(&passes, Rectangle::from_size(SIZE.into())),
        }
    }

    #[test]
    fn direct_scanout_is_off_unless_the_flag_is_exactly_one() {
        assert!(enabled(Some(OsStr::new("1"))));
        for value in [None, Some(""), Some("0"), Some("true")] {
            assert!(!enabled(value.map(OsStr::new)), "{value:?}");
        }
    }

    #[test]
    fn direct_scanout_takes_one_opaque_element_covering_the_output() {
        let full = || element(0, SIZE.0, 1.0);
        assert_eq!(plan(LIT, &frame(&[full()], &[]), 1), Ok(()));
        // What lies under it, or on another output, does not show.
        let under = [full(), element(0, 300, 1.0)];
        assert_eq!(plan(LIT, &frame(&under, &[]), 1), Ok(()));
        let elsewhere = [element(SIZE.0, 300, 1.0), full()];
        let beside = element(SIZE.0, 24, 1.0);
        assert_eq!(plan(LIT, &frame(&elsewhere, &[beside]), 1), Ok(()));

        let composited = [
            frame(&[], &[]),
            frame(&[element(0, SIZE.0 - 1, 1.0)], &[]),
            frame(&[element(1, SIZE.0, 1.0)], &[]),
            frame(&[element(0, SIZE.0, 0.5)], &[]),
            // A popup or notification in front.
            frame(&[element(0, 300, 1.0), full()], &[]),
            // A composited pointer over everything.
            frame(&[full()], &[element(600, 24, 0.5)]),
        ];
        for (case, frame) in composited.iter().enumerate() {
            assert_eq!(plan(LIT, frame, 1), Err(Fallback::NotFullscreen), "{case}");
        }
        let mut dimmed = frame(&[full()], &[]);
        dimmed.dimmed = vec![(Id::new(), 0.5f32.to_bits())];
        assert_eq!(plan(LIT, &dimmed, 1), Err(Fallback::NotFullscreen));
    }

    #[test]
    fn direct_scanout_leaves_what_only_the_renderer_can_do_to_it() {
        let plain = frame(&[element(0, SIZE.0, 1.0)], &[]);
        let conditions = [
            (
                Conditions {
                    crtc_lit: false,
                    ..LIT
                },
                Fallback::CrtcUnlit,
            ),
            (
                Conditions {
                    magnifier: true,
                    ..LIT
                },
                Fallback::Magnifier,
            ),
            (Conditions { hdr: true, ..LIT }, Fallback::Hdr),
            (
                Conditions {
                    tinted: true,
                    ..LIT
                },
                Fallback::Tinted,
            ),
        ];
        for (conditions, reason) in conditions {
            assert_eq!(plan(conditions, &plain, 1), Err(reason));
        }
        let mut locked = plain.clone();
        locked.locked = true;
        assert_eq!(plan(LIT, &locked, 1), Err(Fallback::Locked));
        let mut blanking = plain.clone();
        blanking.blank_alpha = 0.1;
        assert_eq!(plan(LIT, &blanking, 1), Err(Fallback::Blanking));
        let mut rotated = plain;
        rotated.transform = 2;
        assert_eq!(plan(LIT, &rotated, 1), Err(Fallback::Transform));
    }

    #[test]
    fn direct_scanout_takes_only_a_whole_unscaled_buffer_of_a_known_layout() {
        let linear = Format {
            code: Fourcc::Xrgb8888,
            modifier: Modifier::Linear,
        };
        let whole = Rectangle::from_size((1280.0, 800.0).into());
        assert!(fits(SIZE, linear, false, whole, SIZE));
        assert!(!fits(SIZE, linear, true, whole, SIZE), "upside down");
        let twice = Rectangle::from_size((2560.0, 1600.0).into());
        assert!(!fits((2560, 1600), linear, false, twice, SIZE), "scaled");
        let cropped = Rectangle::from_size((640.0, 800.0).into());
        assert!(!fits(SIZE, linear, false, cropped, SIZE), "cropped");
        let implicit = Format {
            modifier: Modifier::Invalid,
            ..linear
        };
        assert!(!fits(SIZE, implicit, false, whole, SIZE), "implicit layout");
        let yuv = Format {
            code: Fourcc::Nv12,
            ..linear
        };
        assert!(!fits(SIZE, yuv, false, whole, SIZE), "YUV");
    }

    #[test]
    fn a_scanout_tranche_is_what_the_renderer_and_the_plane_both_read() {
        let tiled = Modifier::I915_x_tiled;
        let f = |code, modifier| Format { code, modifier };
        let renderer = [
            f(Fourcc::Argb8888, tiled),
            f(Fourcc::Xrgb8888, Modifier::Linear),
            f(Fourcc::Xrgb8888, Modifier::Invalid),
            f(Fourcc::Xrgb8888, Modifier::I915_y_tiled),
            f(Fourcc::Abgr8888, Modifier::Linear),
            f(Fourcc::Nv12, Modifier::Linear),
        ];
        let plane: FormatSet = [
            f(Fourcc::Xrgb8888, tiled),
            f(Fourcc::Xrgb8888, Modifier::Linear),
            f(Fourcc::Xrgb8888, Modifier::Invalid),
            // Its framebuffer would be XBGR8888, which this plane lacks.
            f(Fourcc::Abgr8888, Modifier::Linear),
            f(Fourcc::Nv12, Modifier::Linear),
            f(Fourcc::Rgb565, Modifier::Linear),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            tranche_formats(renderer, &plane),
            [
                f(Fourcc::Argb8888, tiled),
                f(Fourcc::Xrgb8888, Modifier::Linear)
            ]
        );
        assert!(tranche_formats(renderer, &FormatSet::default()).is_empty());
    }

    #[test]
    fn a_scanout_tranche_outlives_interruptions_but_not_fullscreen() {
        let mut hinted = Hinted::NONE;
        hinted.decided(None);
        hinted.settle(|_| true);
        assert!(hinted.surfaces.is_empty(), "no candidate yet");
        hinted.decided(Some(1));
        hinted.settle(|_| true);
        assert_eq!(hinted.surfaces, [1]);
        // A pointer, a notification or the lock screen over the window.
        hinted.decided(None);
        hinted.settle(|_| true);
        assert_eq!(hinted.surfaces, [1]);
        // Another fullscreen window on the output, then back.
        hinted.decided(Some(2));
        hinted.settle(|_| true);
        hinted.decided(Some(1));
        hinted.settle(|_| true);
        assert_eq!(hinted.surfaces, [1, 2]);
        // The second leaves fullscreen, moves to another output or closes.
        hinted.settle(|surface| *surface != 2);
        assert_eq!(hinted.surfaces, [1]);
        // One that merely covers the output has it while it is a candidate.
        hinted.settle(|_| false);
        assert_eq!(hinted.surfaces, [1]);
        hinted.decided(None);
        hinted.settle(|_| false);
        assert!(hinted.surfaces.is_empty());
    }

    #[test]
    fn direct_scanout_asks_a_refusing_kernel_again_only_for_a_new_scene() {
        let format = Format {
            code: Fourcc::Xrgb8888,
            modifier: Modifier::Linear,
        };
        let mut direct = DirectScanout::new("Virtual-1", Vec::new());
        direct.commit_failed(format, &os(libc::EINVAL));
        // A failed commit leaves the CRTC unlit for a frame.
        for reason in [
            Some(Fallback::Refused),
            Some(Fallback::CrtcUnlit),
            Some(Fallback::Failed),
            None,
        ] {
            direct.decided(reason);
            assert_eq!(direct.refused, [format], "{reason:?}");
        }
        direct.decided(Some(Fallback::NotFullscreen));
        assert!(direct.refused.is_empty());
    }

    /// A surface error with `errno` at the end of its chain of causes.
    fn os(errno: i32) -> SurfaceError {
        SurfaceError::GbmError(io::Error::from_raw_os_error(errno))
    }

    #[test]
    fn direct_scanout_refuses_a_layout_only_for_errors_that_reject_the_buffer() {
        let format = Format {
            code: Fourcc::Xrgb8888,
            modifier: Modifier::Linear,
        };
        for error in [
            os(libc::EINVAL),
            os(libc::ERANGE),
            os(libc::ENOSPC),
            os(libc::EOPNOTSUPP),
            SurfaceError::NoSupportedPlaneFormat,
        ] {
            let mut direct = DirectScanout::new("Virtual-1", Vec::new());
            assert_eq!(direct.commit_failed(format, &error), Fallback::Refused);
            assert_eq!(direct.refused, [format], "{error}");
            assert_eq!(direct.snapshot(true)["fallback"], "Refused");
        }
        for error in [
            SurfaceError::DrmError(DrmError::DeviceInactive),
            os(libc::EACCES),
            os(libc::EPERM),
            os(libc::EBUSY),
            os(libc::EAGAIN),
            os(libc::EINTR),
            os(libc::ENOMEM),
            os(libc::ENODEV),
        ] {
            let mut direct = DirectScanout::new("Virtual-1", Vec::new());
            assert_eq!(direct.commit_failed(format, &error), Fallback::Failed);
            assert!(direct.refused.is_empty(), "{error}");
            assert_eq!(direct.snapshot(true)["fallback"], "Failed");
        }
    }

    /// The kernel's errno, as the commit that failed wraps it.
    #[test]
    fn a_failed_drm_commit_names_its_errno() {
        let null = std::fs::File::open("/dev/null").unwrap();
        let fd = DrmDeviceFd::new(OwnedFd::from(null).into());
        let Err(error) = DrmDevice::new(fd, false) else {
            panic!("/dev/null is no DRM device");
        };
        assert_eq!(os_error(&SurfaceError::DrmError(error)), Some(libc::ENOTTY));
    }

    #[test]
    fn direct_scanout_retries_an_import_that_failed_for_want_of_resources() {
        for errno in [libc::ENOMEM, libc::EMFILE, libc::ENFILE, libc::EINTR] {
            let error = io::Error::from_raw_os_error(errno);
            assert!(!import_rejects_buffer(&error), "{error}");
        }
        for errno in [libc::EINVAL, libc::ENOSYS, libc::ENOENT] {
            let error = io::Error::from_raw_os_error(errno);
            assert!(import_rejects_buffer(&error), "{error}");
        }
        assert!(import_rejects_buffer(&io::Error::other("no errno")));
    }

    #[test]
    fn direct_scanout_is_not_in_use_once_the_output_stops_showing_it() {
        for stop in [DirectScanout::stopped, DirectScanout::withdraw] {
            let mut direct = DirectScanout::new("Virtual-1", Vec::new());
            direct.queued(true);
            assert_eq!(direct.snapshot(true)["in_use"], true);
            stop(&mut direct);
            assert_eq!(direct.snapshot(true)["in_use"], false);
            assert!(!direct.active());
            assert_eq!(direct.snapshot(true)["frames"], 1, "still counted");
        }
    }

    #[test]
    fn direct_scanout_counts_client_frames_and_reports_the_last_queued() {
        let mut direct = DirectScanout::new("Virtual-1", Vec::new());
        direct.queued(true);
        direct.queued(true);
        assert!(direct.active());
        assert_eq!(direct.snapshot(true)["frames"], 2);
        direct.flipped(Flip::Async, Flip::Async);
        direct.flipped(Flip::Async, Flip::Vsync);
        direct.flipped(Flip::Async, Flip::Async);
        direct.flipped(Flip::Vsync, Flip::Vsync);
        direct.decided(Some(Fallback::NotFullscreen));
        direct.queued(false);
        assert_eq!(
            direct.snapshot(true),
            serde_json::json!({
                "output": "Virtual-1", "in_use": false, "frames": 2,
                "async_frames": 2, "async_refused": 1, "fallback": "NotFullscreen",
                "tranche": [], "tranche_given": false,
            })
        );
    }

    #[test]
    fn direct_scanout_reports_its_tranche_whatever_the_global_can_carry() {
        let linear = Format {
            code: Fourcc::Xrgb8888,
            modifier: Modifier::Linear,
        };
        let direct = DirectScanout::new("Virtual-1", vec![linear]);
        for feedback in [false, true] {
            let state = direct.snapshot(feedback);
            assert_eq!(
                state["tranche"],
                serde_json::json!([{ "code": "XR24", "modifier": "0x0" }])
            );
            assert_eq!(state["tranche_given"], false, "no surface has it");
        }
    }
}
