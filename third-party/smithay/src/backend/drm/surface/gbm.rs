use std::any::Any;
use std::os::unix::io::AsFd;
use std::sync::Arc;

use drm::control::{connector, crtc, framebuffer, plane, Mode};
use drm::{Device, DriverCapability};
use indexmap::IndexSet;

use crate::backend::allocator::dmabuf::{AsDmabuf, Dmabuf};
use crate::backend::allocator::format::get_opaque;
use crate::backend::allocator::gbm::{GbmBuffer, GbmConvertError};
use crate::backend::allocator::{Allocator, Format, Fourcc, Modifier, Slot, Swapchain};
use crate::backend::drm::error::AccessError;
use crate::backend::drm::gbm::{framebuffer_from_bo, GbmFramebuffer};
use crate::backend::drm::{plane_has_property, DrmError, DrmSurface};
use crate::backend::renderer::sync::SyncPoint;
use crate::backend::SwapBuffersError;
use crate::utils::{DevPath, Physical, Rectangle, Transform};

use tracing::{debug, info_span, instrument, trace, warn};

use super::{PlaneConfig, PlaneDamageClips, PlaneState, VrrSupport};

/// What the primary plane scans out: a buffer of the swapchain or a framebuffer of the caller's.
#[derive(Debug)]
enum ScanoutFb {
    Swapchain(Slot<GbmBuffer>),
    External {
        fb: GbmFramebuffer,
        // Dropped with the framebuffer, once the plane no longer reads it.
        _keep_alive: Box<dyn Any + Send>,
    },
}

impl ScanoutFb {
    fn handle(&self) -> framebuffer::Handle {
        match self {
            ScanoutFb::Swapchain(slot) => *slot.userdata().get::<GbmFramebuffer>().unwrap().as_ref(),
            ScanoutFb::External { fb, .. } => *fb.as_ref(),
        }
    }
}

/// A client's framebuffer placed on a KMS overlay plane alongside the primary plane.
#[derive(Debug)]
pub struct OverlayPlane {
    /// Handle of the overlay plane.
    pub handle: plane::Handle,
    /// Source rectangle in buffer coordinates.
    pub src: Rectangle<f64, crate::utils::Buffer>,
    /// Destination rectangle on the CRTC.
    pub dst: Rectangle<i32, Physical>,
    /// Transform of the framebuffer.
    pub transform: Transform,
    /// Opacity of the plane.
    pub alpha: f32,
    /// Framebuffer to scan out on the plane.
    pub fb: Arc<GbmFramebuffer>,
    /// Dropped once another flip replaces it on the plane or frames are discarded/reset.
    pub keep_alive: Box<dyn Any + Send>,
}

#[derive(Debug)]
struct SharedFb(Arc<GbmFramebuffer>);

impl AsRef<framebuffer::Handle> for SharedFb {
    fn as_ref(&self) -> &framebuffer::Handle {
        (*self.0).as_ref()
    }
}

#[derive(Debug)]
struct OverlayEntry<F> {
    handle: plane::Handle,
    src: Rectangle<f64, crate::utils::Buffer>,
    dst: Rectangle<i32, Physical>,
    transform: Transform,
    alpha: f32,
    fb: F,
    _keep_alive: Box<dyn Any + Send>,
}

impl From<OverlayPlane> for OverlayEntry<SharedFb> {
    fn from(plane: OverlayPlane) -> Self {
        Self {
            handle: plane.handle,
            src: plane.src,
            dst: plane.dst,
            transform: plane.transform,
            alpha: plane.alpha,
            fb: SharedFb(plane.fb),
            _keep_alive: plane.keep_alive,
        }
    }
}

impl<F: AsRef<framebuffer::Handle>> OverlayEntry<F> {
    fn as_plane_state(&self) -> PlaneState<'_> {
        PlaneState {
            handle: self.handle,
            config: Some(PlaneConfig {
                src: self.src,
                dst: self.dst,
                transform: self.transform,
                alpha: self.alpha,
                damage_clips: None,
                fb: *self.fb.as_ref(),
                fence: None,
            }),
        }
    }
}

/// Tracks placed overlay framebuffers and their keep-alives across pending,
/// active and reset states, and clears previously active planes when unplaced.
#[derive(Debug)]
struct OverlayState<F> {
    current: Vec<OverlayEntry<F>>,
    pending: Vec<OverlayEntry<F>>,
    retired: Vec<plane::Handle>,
}

impl<F> Default for OverlayState<F> {
    fn default() -> Self {
        Self {
            current: Vec::new(),
            pending: Vec::new(),
            retired: Vec::new(),
        }
    }
}

impl<F: AsRef<framebuffer::Handle>> OverlayState<F> {
    fn has_active_or_retired(&self) -> bool {
        !self.current.is_empty() || !self.pending.is_empty() || !self.retired.is_empty()
    }

    fn push_cleared<'a>(
        &self,
        states: &mut Vec<PlaneState<'a>>,
        handles: impl Iterator<Item = plane::Handle>,
    ) {
        for handle in handles {
            if !states.iter().any(|state| state.handle == handle) {
                states.push(PlaneState { handle, config: None });
            }
        }
    }

    fn test_plane_states<'a>(
        &self,
        primary: PlaneState<'a>,
        overlays: impl IntoIterator<Item = PlaneState<'a>>,
    ) -> Vec<PlaneState<'a>> {
        let mut states = vec![primary];
        for overlay in overlays {
            if !states.iter().any(|state| state.handle == overlay.handle) {
                states.push(overlay);
            }
        }
        self.push_cleared(
            &mut states,
            self.current
                .iter()
                .map(|entry| entry.handle)
                .chain(self.pending.iter().map(|entry| entry.handle))
                .chain(self.retired.iter().copied()),
        );
        states
    }

    fn commit_plane_states<'a>(
        &'a self,
        primary: PlaneState<'a>,
        overlays: &'a [OverlayEntry<F>],
    ) -> Vec<PlaneState<'a>> {
        let mut states = Vec::with_capacity(1 + overlays.len() + self.current.len() + self.retired.len());
        states.push(primary);
        for overlay in overlays {
            states.push(overlay.as_plane_state());
        }
        self.push_cleared(
            &mut states,
            self.current
                .iter()
                .map(|entry| entry.handle)
                .chain(self.retired.iter().copied()),
        );
        states
    }

    fn mark_submitted(&mut self, overlays: Vec<OverlayEntry<F>>) {
        self.pending = overlays;
        self.retired.clear();
    }

    fn frame_submitted(&mut self) {
        let previous = std::mem::replace(&mut self.current, std::mem::take(&mut self.pending));
        drop(previous);
    }

    fn retire_entries(&mut self, entries: impl IntoIterator<Item = OverlayEntry<F>>) {
        for entry in entries {
            if !self.retired.contains(&entry.handle) {
                self.retired.push(entry.handle);
            }
        }
    }

    fn discard_pending(&mut self) {
        let pending = std::mem::take(&mut self.pending);
        self.retire_entries(pending);
    }

    fn reset(&mut self) {
        let pending = std::mem::take(&mut self.pending);
        let current = std::mem::take(&mut self.current);
        self.retire_entries(pending);
        self.retire_entries(current);
    }
}

/// A frame that [`GbmBufferedSurface::flip_framebuffer_async`] did not submit, handed back whole.
#[derive(Debug)]
pub struct RefusedFlip<U, E: std::error::Error + Send + Sync + 'static> {
    /// The framebuffer that was to be shown.
    pub fb: GbmFramebuffer,
    /// What keeps the framebuffer's content valid.
    pub keep_alive: Box<dyn Any + Send>,
    /// The user data of the frame.
    pub user_data: U,
    /// Why it was refused; `None` if another frame or a modeset is pending.
    pub error: Option<Error<E>>,
}

#[derive(Debug)]
struct QueuedFb<U> {
    fb: ScanoutFb,
    sync: Option<SyncPoint>,
    damage: Option<Vec<Rectangle<i32, Physical>>>,
    overlays: Vec<OverlayEntry<SharedFb>>,
    user_data: U,
}

/// Simplified abstraction of a swapchain for gbm-buffers displayed on a [`DrmSurface`].
#[derive(Debug)]
pub struct GbmBufferedSurface<A: Allocator<Buffer = GbmBuffer> + 'static, U> {
    current_fb: ScanoutFb,
    pending_fb: Option<(ScanoutFb, U)>,
    queued_fb: Option<QueuedFb<U>>,
    next_fb: Option<Slot<GbmBuffer>>,
    overlays: OverlayState<SharedFb>,
    swapchain: Swapchain<A>,
    drm: Arc<DrmSurface>,
    is_opaque: bool,
    supports_fencing: bool,
    span: tracing::Span,
}

impl<A, U> GbmBufferedSurface<A, U>
where
    A: Allocator<Buffer = GbmBuffer>,
    A::Error: std::error::Error + Send + Sync,
{
    /// Create a new `GbmBufferedSurface` from a given compatible combination
    /// of a surface, an allocator and renderer formats.
    ///
    /// The provided color_formats are tested in order until a working configuration is found.
    ///
    /// To successfully call this function, you need to have a renderer,
    /// which can render into a Dmabuf, and a gbm allocator that can produce
    /// buffers of a supported format for rendering.
    pub fn new(
        drm: DrmSurface,
        mut allocator: A,
        color_formats: &[Fourcc],
        renderer_formats: impl IntoIterator<Item = Format>,
    ) -> Result<GbmBufferedSurface<A, U>, Error<A::Error>> {
        let span = info_span!(parent: drm.span(), "drm_gbm");
        let _guard = span.enter();

        let mut error = None;
        let drm = Arc::new(drm);
        let renderer_formats = renderer_formats.into_iter().collect::<Vec<_>>();

        for format in color_formats {
            debug!("Testing color format: {}", format);
            match Self::new_internal(drm.clone(), allocator, renderer_formats.clone(), *format) {
                Ok((current_fb, swapchain, is_opaque)) => {
                    drop(_guard);
                    let supports_fencing = !drm.is_legacy()
                        && drm
                            .get_driver_capability(DriverCapability::SyncObj)
                            .map(|val| val != 0)
                            .map_err(|err| {
                                Error::DrmError(DrmError::Access(AccessError {
                                    errmsg: "Failed to query driver capability",
                                    dev: drm.dev_path(),
                                    source: err,
                                }))
                            })?
                        && plane_has_property(&*drm, drm.plane(), "IN_FENCE_FD")?;

                    return Ok(GbmBufferedSurface {
                        current_fb: ScanoutFb::Swapchain(current_fb),
                        pending_fb: None,
                        queued_fb: None,
                        next_fb: None,
                        overlays: OverlayState::default(),
                        swapchain,
                        drm,
                        is_opaque,
                        supports_fencing,
                        span,
                    });
                }
                Err((alloc, err)) => {
                    warn!("Preferred format {} not available: {:?}", format, err);
                    allocator = alloc;
                    error = Some(err);
                }
            }
        }
        Err(error.unwrap())
    }

    #[allow(clippy::type_complexity)]
    fn new_internal(
        drm: Arc<DrmSurface>,
        allocator: A,
        mut renderer_formats: Vec<Format>,
        code: Fourcc,
    ) -> Result<(Slot<GbmBuffer>, Swapchain<A>, bool), (A, Error<A::Error>)> {
        // select a format
        let mut plane_formats = drm.plane_info().formats.iter().copied().collect::<IndexSet<_>>();
        let opaque_code = get_opaque(code).unwrap_or(code);
        if !plane_formats
            .iter()
            .any(|fmt| fmt.code == code || fmt.code == opaque_code)
        {
            return Err((allocator, Error::NoSupportedPlaneFormat));
        }
        plane_formats.retain(|fmt| fmt.code == code || fmt.code == opaque_code);
        renderer_formats.retain(|fmt| fmt.code == code);

        let plane_modifiers = plane_formats
            .iter()
            .map(|fmt| fmt.modifier)
            .collect::<IndexSet<_>>();
        let renderer_modifiers = renderer_formats
            .iter()
            .map(|fmt| fmt.modifier)
            .collect::<IndexSet<_>>();

        trace!("Plane formats: {:?}", plane_formats);
        trace!("Renderer formats: {:?}", renderer_formats);
        debug!(
            "Remaining intersected modifiers: {:?}",
            plane_modifiers
                .intersection(&renderer_modifiers)
                .collect::<IndexSet<_>>()
        );

        if plane_formats.is_empty() {
            return Err((allocator, Error::NoSupportedPlaneFormat));
        } else if renderer_formats.is_empty() {
            return Err((allocator, Error::NoSupportedRendererFormat));
        }

        let formats = {
            // Special case: if a format supports explicit LINEAR (but no implicit Modifiers)
            // and the other doesn't support any modifier, force Implicit.
            // This should at least result in a working pipeline possibly with a linear buffer,
            // but we cannot be sure.
            if (plane_formats.len() == 1
                && plane_formats.iter().next().unwrap().modifier == Modifier::Invalid
                && renderer_formats.iter().all(|x| x.modifier != Modifier::Invalid)
                && renderer_formats.iter().any(|x| x.modifier == Modifier::Linear))
                || (renderer_formats.len() == 1
                    && renderer_formats.first().unwrap().modifier == Modifier::Invalid
                    && plane_formats.iter().all(|x| x.modifier != Modifier::Invalid)
                    && plane_formats.iter().any(|x| x.modifier == Modifier::Linear))
            {
                vec![Format {
                    code,
                    modifier: Modifier::Invalid,
                }]
            } else {
                plane_modifiers
                    .intersection(&renderer_modifiers)
                    .cloned()
                    .map(|modifier| Format { code, modifier })
                    .collect::<Vec<_>>()
            }
        };
        debug!("Testing Formats: {:?}", formats);

        let modifiers = formats.iter().map(|x| x.modifier).collect::<Vec<_>>();
        let mode = drm.pending_mode();

        let mut swapchain: Swapchain<A> = Swapchain::new(
            allocator,
            mode.size().0 as u32,
            mode.size().1 as u32,
            code,
            modifiers,
        );

        // Test format
        let buffer = match swapchain.acquire() {
            Ok(buffer) => buffer.unwrap(),
            Err(err) => return Err((swapchain.allocator, Error::GbmError(err))),
        };
        let format = Format {
            code,
            modifier: buffer.modifier(), // no guarantee
                                         // that this is stable across allocations, but
                                         // we want to print that here for debugging proposes.
                                         // It has no further use.
        };

        let use_opaque = !plane_formats.iter().any(|f| f.code == code);
        let fb = match framebuffer_from_bo(drm.device_fd(), &buffer, use_opaque) {
            Ok(fb) => fb,
            Err(err) => return Err((swapchain.allocator, Error::DrmError(err.into()))),
        };
        match buffer.export() {
            Ok(dmabuf) => dmabuf,
            Err(err) => return Err((swapchain.allocator, err.into())),
        };
        buffer.userdata().insert_if_missing(|| fb);

        let handle = buffer.userdata().get::<GbmFramebuffer>().unwrap();

        let plane_state = PlaneState {
            handle: drm.plane(),
            config: Some(PlaneConfig {
                src: Rectangle::from_size((mode.size().0 as i32, mode.size().1 as i32).into()).to_f64(),
                dst: Rectangle::from_size((mode.size().0 as i32, mode.size().1 as i32).into()),
                alpha: 1.0,
                transform: Transform::Normal,
                damage_clips: None,
                fb: *handle.as_ref(),
                fence: None,
            }),
        };

        match drm.test_state([plane_state], true) {
            Ok(_) => {
                debug!("Choosen format: {:?}", format);
                Ok((buffer, swapchain, use_opaque))
            }
            Err(err) => {
                warn!(
                    "Mode-setting failed with automatically selected buffer format {:?}: {}",
                    format, err
                );
                Err((swapchain.allocator, err.into()))
            }
        }
    }

    /// Retrieves the next buffer to be rendered into and it's age.
    ///
    /// *Note*: This function can be called multiple times and
    /// will return the same buffer until it is queued (see [`GbmBufferedSurface::queue_buffer`]).
    #[instrument(level = "trace", skip_all, parent = &self.span, err)]
    #[profiling::function]
    pub fn next_buffer(&mut self) -> Result<(Dmabuf, u8), Error<A::Error>> {
        if !self.drm.is_active() {
            return Err(Error::<A::Error>::DrmError(DrmError::DeviceInactive));
        }

        if self.next_fb.is_none() {
            let slot = self
                .swapchain
                .acquire()
                .map_err(Error::GbmError)?
                .ok_or(Error::NoFreeSlotsError)?;

            let maybe_buffer = slot.userdata().get::<GbmFramebuffer>();
            if maybe_buffer.is_none() {
                let fb = framebuffer_from_bo(self.drm.device_fd(), &slot, self.is_opaque)
                    .map_err(|err| Error::DrmError(err.into()))?;
                slot.userdata().insert_if_missing(|| fb);
            }

            self.next_fb = Some(slot);
        }

        let slot = self.next_fb.as_ref().unwrap();
        Ok((slot.export()?, slot.age()))
    }

    /// Test the pending mode and connector encoding with the actual next
    /// swapchain framebuffer, rather than an unrelated 8-bit dumb buffer.
    pub fn test_next_buffer(&mut self) -> Result<(), Error<A::Error>> {
        self.next_buffer()?;
        let slot = self.next_fb.as_ref().unwrap();
        let fb = *slot.userdata().get::<GbmFramebuffer>().unwrap().as_ref();
        self.test_fb(fb, true)
    }

    /// Test whether the primary plane can scan out `fb` over the whole current mode, without a
    /// modeset, in place of a swapchain buffer (see [`GbmBufferedSurface::queue_framebuffer`]).
    ///
    /// *Note*: The legacy drm api has no such test; this always fails for legacy surfaces.
    pub fn test_framebuffer(&self, fb: &GbmFramebuffer) -> Result<(), Error<A::Error>> {
        if self.drm.is_legacy() {
            return Err(Error::NoSupportedPlaneFormat);
        }
        self.test_fb(*fb.as_ref(), false)
    }

    fn test_fb(&self, fb: framebuffer::Handle, allow_modeset: bool) -> Result<(), Error<A::Error>> {
        let (w, h) = self.pending_mode().size();
        self.drm
            .test_state(
                [PlaneState {
                    handle: self.drm.plane(),
                    config: Some(PlaneConfig {
                        src: Rectangle::from_size((i32::from(w), i32::from(h)).into()).to_f64(),
                        dst: Rectangle::from_size((i32::from(w), i32::from(h)).into()),
                        transform: Transform::Normal,
                        alpha: 1.0,
                        damage_clips: None,
                        fb,
                        fence: None,
                    }),
                }],
                allow_modeset,
            )
            .map_err(Error::DrmError)
    }

    /// Test an atomic plane configuration combining the primary plane's next (or current)
    /// framebuffer with the given overlay `PlaneState` entries, clearing any previously active
    /// overlay planes not listed in `overlays`.
    ///
    /// *Note*: The legacy drm api has no such test; this always fails for legacy surfaces.
    pub fn test_planes<'a>(
        &self,
        overlays: impl IntoIterator<Item = PlaneState<'a>>,
    ) -> Result<(), Error<A::Error>> {
        if self.drm.is_legacy() {
            return Err(Error::NoSupportedPlaneFormat);
        }
        let fb = self
            .next_fb
            .as_ref()
            .and_then(|slot| slot.userdata().get::<GbmFramebuffer>())
            .map(|fb| *fb.as_ref())
            .unwrap_or_else(|| self.current_fb.handle());
        let (w, h) = self.pending_mode().size();
        let primary = PlaneState {
            handle: self.drm.plane(),
            config: Some(PlaneConfig {
                src: Rectangle::from_size((i32::from(w), i32::from(h)).into()).to_f64(),
                dst: Rectangle::from_size((i32::from(w), i32::from(h)).into()),
                transform: Transform::Normal,
                alpha: 1.0,
                damage_clips: None,
                fb,
                fence: None,
            }),
        };
        let states = self.overlays.test_plane_states(primary, overlays);
        self.drm.test_state(states, false).map_err(Error::DrmError)
    }

    /// Queues the current buffer for rendering.
    ///
    /// Returns [`Error::NoBuffer`] in case [`GbmBufferedSurface::next_buffer`] has not been called
    /// prior to this function.
    ///
    /// *Note*: This function needs to be followed up with [`GbmBufferedSurface::frame_submitted`]
    /// when a vblank event is received, that denotes successful scanout of the buffer.
    /// Otherwise the underlying swapchain will eventually run out of buffers.
    ///
    /// `user_data` can be used to attach some data to a specific buffer and later retrieved with [`GbmBufferedSurface::frame_submitted`]
    #[profiling::function]
    pub fn queue_buffer(
        &mut self,
        sync: Option<SyncPoint>,
        damage: Option<Vec<Rectangle<i32, Physical>>>,
        user_data: U,
    ) -> Result<(), Error<A::Error>> {
        self.queue_buffer_with_overlays(sync, damage, Vec::new(), user_data)
    }

    /// Queues the current buffer for rendering together with placed overlay planes.
    ///
    /// Each [`OverlayPlane`]'s framebuffer and keep-alive are retained until the next flip replaces
    /// them or frames are discarded/reset. Any previously active overlay planes absent from
    /// `overlays` are cleared in the same atomic commit/page-flip.
    #[profiling::function]
    pub fn queue_buffer_with_overlays(
        &mut self,
        sync: Option<SyncPoint>,
        damage: Option<Vec<Rectangle<i32, Physical>>>,
        overlays: Vec<OverlayPlane>,
        user_data: U,
    ) -> Result<(), Error<A::Error>> {
        if !self.drm.is_active() {
            return Err(Error::<A::Error>::DrmError(DrmError::DeviceInactive));
        }
        if !overlays.is_empty() && self.drm.is_legacy() {
            return Err(Error::NoSupportedPlaneFormat);
        }

        let next_fb = self.next_fb.take().ok_or(Error::<A::Error>::NoBuffer)?;

        self.swapchain.submitted(&next_fb);

        self.queued_fb = Some(QueuedFb {
            fb: ScanoutFb::Swapchain(next_fb),
            sync,
            damage,
            overlays: overlays.into_iter().map(OverlayEntry::from).collect(),
            user_data,
        });
        if self.pending_fb.is_none() {
            self.submit()?;
        }
        Ok(())
    }

    /// Queues a framebuffer that is not part of the swapchain, e.g. of a client buffer, to be
    /// scanned out over the whole mode instead of a rendered buffer.
    ///
    /// `fb` should have passed [`GbmBufferedSurface::test_framebuffer`]. `fb` and `keep_alive` are
    /// dropped once another buffer replaced it on the plane, so `keep_alive` can hold whatever
    /// keeps the buffer's content valid. Buffer ages do not account for this frame: repaint the
    /// next swapchain buffer whole.
    ///
    /// Like [`GbmBufferedSurface::queue_buffer`] this needs to be followed up with
    /// [`GbmBufferedSurface::frame_submitted`].
    #[profiling::function]
    pub fn queue_framebuffer(
        &mut self,
        fb: GbmFramebuffer,
        keep_alive: Box<dyn Any + Send>,
        user_data: U,
    ) -> Result<(), Error<A::Error>> {
        if !self.drm.is_active() {
            return Err(Error::<A::Error>::DrmError(DrmError::DeviceInactive));
        }

        self.queued_fb = Some(QueuedFb {
            fb: ScanoutFb::External {
                fb,
                _keep_alive: keep_alive,
            },
            sync: None,
            damage: None,
            overlays: Vec::new(),
            user_data,
        });
        if self.pending_fb.is_none() {
            self.submit()?;
        }
        Ok(())
    }

    /// Flips to a framebuffer like [`GbmBufferedSurface::queue_framebuffer`], but without waiting for
    /// a vblank (see [`DrmSurface::page_flip_async`]).
    ///
    /// The flip is submitted now or not at all: if a frame or a modeset is pending, or the flip is
    /// refused, everything is handed back, to be passed to [`GbmBufferedSurface::queue_framebuffer`].
    ///
    /// Like [`GbmBufferedSurface::queue_buffer`] a submitted flip needs to be followed up with
    /// [`GbmBufferedSurface::frame_submitted`].
    #[profiling::function]
    pub fn flip_framebuffer_async(
        &mut self,
        fb: GbmFramebuffer,
        keep_alive: Box<dyn Any + Send>,
        user_data: U,
    ) -> Result<(), Box<RefusedFlip<U, A::Error>>> {
        let flip = if self.pending_fb.is_some()
            || self.queued_fb.is_some()
            || self.overlays.has_active_or_retired()
            || self.drm.commit_pending()
        {
            Err(None)
        } else {
            let (w, h) = self.drm.pending_mode().size();
            let size = (i32::from(w), i32::from(h));
            let plane_state = PlaneState {
                handle: self.plane(),
                config: Some(PlaneConfig {
                    src: Rectangle::from_size(size.into()).to_f64(),
                    dst: Rectangle::from_size(size.into()),
                    transform: Transform::Normal,
                    alpha: 1.0,
                    damage_clips: None,
                    fb: *fb.as_ref(),
                    fence: None,
                }),
            };
            self.drm
                .page_flip_async([plane_state], true)
                .map_err(|err| Some(Error::DrmError(err)))
        };
        match flip {
            Ok(()) => {
                let fb = ScanoutFb::External {
                    fb,
                    _keep_alive: keep_alive,
                };
                self.pending_fb = Some((fb, user_data));
                Ok(())
            }
            Err(error) => Err(Box::new(RefusedFlip {
                fb,
                keep_alive,
                user_data,
                error,
            })),
        }
    }

    /// Discard buffers abandoned by a device reset, without submitting any
    /// queued frame or claiming that a pending frame was displayed.
    ///
    /// Returns the pending and queued user data (at most two entries), so the
    /// caller can discard presentation feedback. The unqueued next buffer is
    /// released too. The current scanout buffer remains retained until KMS
    /// state is reset. Callers must reset the device/surface state and buffer
    /// pool before rendering again, and ignore stale pre-reset completions.
    pub fn discard_pending_frames(&mut self) -> Vec<U> {
        let mut discarded = Vec::with_capacity(2);
        self.next_fb = None;
        self.overlays.discard_pending();
        if let Some((_fb, user_data)) = self.pending_fb.take() {
            discarded.push(user_data);
        }
        if let Some(queued) = self.queued_fb.take() {
            discarded.push(queued.user_data);
        }
        discarded
    }

    /// Marks the current frame as submitted.
    ///
    /// *Note*: Needs to be called, after the vblank event of the matching [`DrmDevice`](super::super::DrmDevice)
    /// was received after calling [`GbmBufferedSurface::queue_buffer`] on this surface.
    /// Otherwise the underlying swapchain will run out of buffers eventually.
    ///
    /// Returns the user data that was stored with [`GbmBufferedSurface::queue_buffer`] if a buffer was pending, otherwise
    /// `None` is returned.
    #[profiling::function]
    pub fn frame_submitted(&mut self) -> Result<Option<U>, Error<A::Error>> {
        if let Some((mut pending, user_data)) = self.pending_fb.take() {
            std::mem::swap(&mut pending, &mut self.current_fb);
            self.overlays.frame_submitted();
            if self.queued_fb.is_some() {
                self.submit()?;
            }
            Ok(Some(user_data))
        } else {
            Ok(None)
        }
    }

    #[profiling::function]
    fn submit(&mut self) -> Result<(), Error<A::Error>> {
        // yes it does not look like it, but both of these lines should be safe in all cases.
        let QueuedFb {
            fb,
            sync,
            damage,
            overlays,
            user_data,
        } = self.queued_fb.take().unwrap();
        let mode = self.drm.pending_mode();
        let src = Rectangle::from_size((mode.size().0 as i32, mode.size().1 as i32).into()).to_f64();
        let dst = Rectangle::from_size((mode.size().0 as i32, mode.size().1 as i32).into());

        let damage_clips = damage.and_then(|damage| {
            PlaneDamageClips::from_damage(self.drm.device_fd(), src, dst, damage)
                .ok()
                .flatten()
        });

        // Try to extract a native fence out of the supplied sync point if any
        // If the sync point has no native fence or the surface does not support
        // fencing force a wait
        let fence = if let Some(sync) = sync {
            if !self.supports_fencing {
                // we probably don't want to fail to submit in this case, lets hope on implicit sync
                let _ = sync.wait();
                None
            } else {
                let fence = sync.export();

                if fence.is_none() {
                    let _ = sync.wait();
                }

                fence
            }
        } else {
            None
        };

        let plane_state = PlaneState {
            handle: self.plane(),
            config: Some(PlaneConfig {
                src,
                dst,
                transform: Transform::Normal,
                alpha: 1.0,
                damage_clips: damage_clips.as_ref().map(|d| d.blob()),
                fb: fb.handle(),
                fence: fence.as_ref().map(|fence| fence.as_fd()),
            }),
        };

        let plane_states = self.overlays.commit_plane_states(plane_state, &overlays);
        let flip = if self.drm.commit_pending() {
            self.drm.commit(plane_states, true)
        } else {
            self.drm.page_flip(plane_states, true)
        };
        if flip.is_ok() {
            self.pending_fb = Some((fb, user_data));
            self.overlays.mark_submitted(overlays);
        }
        flip.map_err(Error::DrmError)
    }

    /// Reset the underlying buffers and drop any retained overlay framebuffers.
    pub fn reset_buffers(&mut self) {
        self.swapchain.reset_buffers();
        self.overlays.reset();
    }

    /// Reset the age for all buffers.
    ///
    /// This can be used to efficiently clear the damage history without having to
    /// modify the damage for each surface.
    pub fn reset_buffer_ages(&mut self) {
        self.swapchain.reset_buffer_ages();
    }

    /// Returns the underlying [`crtc`](drm::control::crtc) of this surface
    pub fn crtc(&self) -> crtc::Handle {
        self.drm.crtc()
    }

    /// Returns the underlying [`plane`](drm::control::plane) of this surface
    pub fn plane(&self) -> plane::Handle {
        self.drm.plane()
    }

    /// Currently used [`connector`](drm::control::connector)s of this `Surface`
    pub fn current_connectors(&self) -> impl IntoIterator<Item = connector::Handle> {
        self.drm.current_connectors()
    }

    /// Returns the pending [`connector`](drm::control::connector)s
    /// used for the next frame queued via [`queue_buffer`](GbmBufferedSurface::queue_buffer).
    pub fn pending_connectors(&self) -> impl IntoIterator<Item = connector::Handle> {
        self.drm.pending_connectors()
    }

    /// Tries to add a new [`connector`](drm::control::connector)
    /// to be used after the next commit.
    ///
    /// **Warning**: You need to make sure, that the connector is not used with another surface
    /// or was properly removed via `remove_connector` + `commit` before adding it to another surface.
    /// Behavior if failing to do so is undefined, but might result in rendering errors or the connector
    /// getting removed from the other surface without updating it's internal state.
    ///
    /// Fails if the `connector` is not compatible with the underlying [`crtc`](drm::control::crtc)
    /// (e.g. no suitable [`encoder`](drm::control::encoder) may be found)
    /// or is not compatible with the currently pending
    /// [`Mode`](drm::control::Mode).
    pub fn add_connector(&self, connector: connector::Handle) -> Result<(), Error<A::Error>> {
        self.drm.add_connector(connector).map_err(Error::DrmError)
    }

    /// Tries to mark a [`connector`](drm::control::connector)
    /// for removal on the next commit.    
    pub fn remove_connector(&self, connector: connector::Handle) -> Result<(), Error<A::Error>> {
        self.drm.remove_connector(connector).map_err(Error::DrmError)
    }

    /// Tries to replace the current connector set with the newly provided one on the next commit.
    ///
    /// Fails if one new `connector` is not compatible with the underlying [`crtc`](drm::control::crtc)
    /// (e.g. no suitable [`encoder`](drm::control::encoder) may be found)
    /// or is not compatible with the currently pending
    /// [`Mode`](drm::control::Mode).    
    pub fn set_connectors(&self, connectors: &[connector::Handle]) -> Result<(), Error<A::Error>> {
        self.drm.set_connectors(connectors).map_err(Error::DrmError)
    }

    /// Returns the currently active [`Mode`](drm::control::Mode)
    /// of the underlying [`crtc`](drm::control::crtc)    
    pub fn current_mode(&self) -> Mode {
        self.drm.current_mode()
    }

    /// Returns the currently pending [`Mode`](drm::control::Mode)
    /// to be used after the next commit.    
    pub fn pending_mode(&self) -> Mode {
        self.drm.pending_mode()
    }

    /// Tries to set a new [`Mode`](drm::control::Mode)
    /// to be used after the next commit.
    ///
    /// Fails if the mode is not compatible with the underlying
    /// [`crtc`](drm::control::crtc) or any of the
    /// pending [`connector`](drm::control::connector)s.
    pub fn use_mode(&mut self, mode: Mode) -> Result<(), Error<A::Error>> {
        self.drm.use_mode(mode).map_err(Error::DrmError)?;
        let (w, h) = mode.size();
        self.swapchain.resize(w as _, h as _);
        // An acquired but unqueued buffer belongs to the old dimensions.
        self.next_fb = None;
        Ok(())
    }

    /// Returns if Variable Refresh Rate is advertised as supported by the given connector.
    ///
    /// See [`DrmSurface::vrr_supported`] for more details.
    pub fn vrr_supported(&self, conn: connector::Handle) -> Result<VrrSupport, Error<A::Error>> {
        self.drm.vrr_supported(conn).map_err(Error::DrmError)
    }

    /// Returns whether the next frame state would set Variable Refresh Rate as enabled.
    ///
    /// See [`DrmSurface::vrr_enabled`] for more details.
    pub fn vrr_enabled(&self) -> bool {
        self.drm.vrr_enabled()
    }

    /// Tries to set Variable Refresh Rate (VRR) for the next frame.
    //
    /// Doing so might cause the next frame to trigger a modeset.
    /// Check [`GbmBufferedSurface::vrr_supported`], which indicates if VRR can be
    /// used without a modeset on the attached connectors./
    pub fn use_vrr(&self, vrr: bool) -> Result<(), Error<A::Error>> {
        self.drm.use_vrr(vrr).map_err(Error::DrmError)
    }

    /// Returns a reference to the underlying drm surface
    pub fn surface(&self) -> &DrmSurface {
        &self.drm
    }

    /// Get the format of the underlying swapchain
    pub fn format(&self) -> Fourcc {
        self.swapchain.format()
    }
}

/// Errors thrown by a [`GbmBufferedSurface`]
#[derive(Debug, thiserror::Error)]
pub enum Error<E: std::error::Error + Send + Sync + 'static> {
    /// No supported pixel format for the given plane could be determined
    #[error("No supported plane buffer format found")]
    NoSupportedPlaneFormat,
    /// No supported pixel format for the given renderer could be determined
    #[error("No supported renderer buffer format found")]
    NoSupportedRendererFormat,
    /// The supported pixel formats of the renderer and plane are incompatible
    #[error("Supported plane and renderer buffer formats are incompatible")]
    FormatsNotCompatible,
    /// The swapchain is exhausted, you need to call `frame_submitted`
    #[error("Failed to allocate a new buffer")]
    NoFreeSlotsError,
    /// Failed to renderer using the given renderer
    #[error("Failed to render test frame")]
    InitialRenderingError,
    /// Error accessing the drm device
    #[error("The underlying drm surface encounted an error: {0}")]
    DrmError(#[from] DrmError),
    /// Error importing the rendered buffer to libgbm for scan-out
    #[error("The underlying gbm device encounted an error: {0}")]
    GbmError(#[source] E),
    /// Error exporting as Dmabuf
    #[error("The allocated buffer could not be exported as a dmabuf: {0}")]
    AsDmabufError(#[from] GbmConvertError),
    /// No buffer to queue
    #[error("No buffer has been acquired to get queued")]
    NoBuffer,
}

impl<E: std::error::Error + Send + Sync + 'static> From<Error<E>> for SwapBuffersError {
    #[inline]
    fn from(err: Error<E>) -> SwapBuffersError {
        match err {
            x @ Error::NoSupportedPlaneFormat
            | x @ Error::NoSupportedRendererFormat
            | x @ Error::FormatsNotCompatible
            | x @ Error::InitialRenderingError => SwapBuffersError::ContextLost(Box::new(x)),
            x @ Error::NoFreeSlotsError | x @ Error::NoBuffer => {
                SwapBuffersError::TemporaryFailure(Box::new(x))
            }
            Error::DrmError(err) => err.into(),
            Error::GbmError(err) => SwapBuffersError::ContextLost(Box::new(err)),
            Error::AsDmabufError(err) => SwapBuffersError::ContextLost(Box::new(err)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroU32;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug)]
    struct DropCounter(Arc<AtomicUsize>);

    impl Drop for DropCounter {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[derive(Debug)]
    struct FakeFb {
        handle: framebuffer::Handle,
        drops: Arc<AtomicUsize>,
    }

    impl AsRef<framebuffer::Handle> for FakeFb {
        fn as_ref(&self) -> &framebuffer::Handle {
            &self.handle
        }
    }

    impl Drop for FakeFb {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn plane_handle(id: u32) -> plane::Handle {
        NonZeroU32::new(id).unwrap().into()
    }

    fn fb_handle(id: u32) -> framebuffer::Handle {
        NonZeroU32::new(id).unwrap().into()
    }

    fn primary_state(fb: framebuffer::Handle) -> PlaneState<'static> {
        PlaneState {
            handle: plane_handle(1),
            config: Some(PlaneConfig {
                src: Rectangle::from_size((1280.0, 800.0).into()).to_f64(),
                dst: Rectangle::from_size((1280, 800).into()),
                transform: Transform::Normal,
                alpha: 1.0,
                damage_clips: None,
                fb,
                fence: None,
            }),
        }
    }

    fn overlay_entry(
        plane: u32,
        fb_id: u32,
        fb_drops: &Arc<AtomicUsize>,
        ka_drops: &Arc<AtomicUsize>,
    ) -> OverlayEntry<FakeFb> {
        OverlayEntry {
            handle: plane_handle(plane),
            src: Rectangle::from_size((300.0, 200.0).into()),
            dst: Rectangle::new((100, 100).into(), (300, 200).into()),
            transform: Transform::Normal,
            alpha: 1.0,
            fb: FakeFb {
                handle: fb_handle(fb_id),
                drops: Arc::clone(fb_drops),
            },
            _keep_alive: Box::new(DropCounter(Arc::clone(ka_drops))),
        }
    }

    #[test]
    fn overlay_state_carries_placed_overlays_and_clears_unplaced_planes() {
        let mut state: OverlayState<FakeFb> = OverlayState::default();
        let fb_drops = Arc::new(AtomicUsize::new(0));
        let ka_drops = Arc::new(AtomicUsize::new(0));

        let o10 = overlay_entry(10, 100, &fb_drops, &ka_drops);
        let test_with_10 = state.test_plane_states(primary_state(fb_handle(50)), [o10.as_plane_state()]);
        assert_eq!(test_with_10.len(), 2);
        assert_eq!(test_with_10[0].handle, plane_handle(1));
        assert!(test_with_10[0].config.is_some());
        assert_eq!(test_with_10[1].handle, plane_handle(10));
        assert_eq!(test_with_10[1].config.as_ref().unwrap().fb, fb_handle(100));

        let commit_10 = state.commit_plane_states(primary_state(fb_handle(50)), std::slice::from_ref(&o10));
        assert_eq!(commit_10.len(), 2);
        drop(test_with_10);
        drop(commit_10);
        state.mark_submitted(vec![o10]);
        state.frame_submitted();
        assert_eq!(fb_drops.load(Ordering::SeqCst), 0);
        assert_eq!(ka_drops.load(Ordering::SeqCst), 0);

        // Next frame moves placement to plane 11 and leaves plane 10 unplaced:
        // both test_plane_states and commit_plane_states must clear plane 10.
        let o11 = overlay_entry(11, 101, &fb_drops, &ka_drops);
        let test_with_11 = state.test_plane_states(primary_state(fb_handle(51)), [o11.as_plane_state()]);
        assert_eq!(test_with_11.len(), 3);
        assert_eq!(test_with_11[1].handle, plane_handle(11));
        assert!(test_with_11[1].config.is_some());
        assert_eq!(test_with_11[2].handle, plane_handle(10));
        assert!(test_with_11[2].config.is_none());
        drop(test_with_11);

        let commit_11 = state.commit_plane_states(primary_state(fb_handle(51)), std::slice::from_ref(&o11));
        assert_eq!(commit_11.len(), 3);
        assert_eq!(commit_11[2].handle, plane_handle(10));
        assert!(commit_11[2].config.is_none());
        drop(commit_11);

        state.mark_submitted(vec![o11]);
        // Frame 10's buffer stays alive until frame_submitted completes the flip.
        assert_eq!(fb_drops.load(Ordering::SeqCst), 0);
        assert_eq!(ka_drops.load(Ordering::SeqCst), 0);
        state.frame_submitted();
        assert_eq!(fb_drops.load(Ordering::SeqCst), 1);
        assert_eq!(ka_drops.load(Ordering::SeqCst), 1);

        // Next frame places nothing: plane 11 must be cleared alongside primary.
        let commit_none = state.commit_plane_states(primary_state(fb_handle(52)), &[]);
        assert_eq!(commit_none.len(), 2);
        assert_eq!(commit_none[0].handle, plane_handle(1));
        assert_eq!(commit_none[1].handle, plane_handle(11));
        assert!(commit_none[1].config.is_none());
        drop(commit_none);

        state.mark_submitted(Vec::new());
        state.frame_submitted();
        assert_eq!(fb_drops.load(Ordering::SeqCst), 2);
        assert_eq!(ka_drops.load(Ordering::SeqCst), 2);
        assert!(!state.has_active_or_retired());
    }

    #[test]
    fn overlay_keep_alive_is_retained_until_replaced_discarded_or_reset() {
        let mut state: OverlayState<FakeFb> = OverlayState::default();
        let fb_drops = Arc::new(AtomicUsize::new(0));
        let ka_drops = Arc::new(AtomicUsize::new(0));

        // Frame 1 becomes current.
        state.mark_submitted(vec![overlay_entry(10, 100, &fb_drops, &ka_drops)]);
        state.frame_submitted();
        assert_eq!(fb_drops.load(Ordering::SeqCst), 0);
        assert_eq!(ka_drops.load(Ordering::SeqCst), 0);

        // Frame 2 is pending; discard_pending drops Frame 2 while retaining Frame 1.
        state.mark_submitted(vec![overlay_entry(11, 101, &fb_drops, &ka_drops)]);
        state.discard_pending();
        assert_eq!(fb_drops.load(Ordering::SeqCst), 1);
        assert_eq!(ka_drops.load(Ordering::SeqCst), 1);

        // Reset drops current Frame 1 and retires plane 10 alongside discarded pending plane 11.
        state.reset();
        assert_eq!(fb_drops.load(Ordering::SeqCst), 2);
        assert_eq!(ka_drops.load(Ordering::SeqCst), 2);
        assert!(state.has_active_or_retired());

        // A failed commit does not clear retired planes 10 and 11.
        let commit_none = state.commit_plane_states(primary_state(fb_handle(52)), &[]);
        assert_eq!(commit_none.len(), 3);
        assert_eq!(commit_none[1].handle, plane_handle(11));
        assert!(commit_none[1].config.is_none());
        assert_eq!(commit_none[2].handle, plane_handle(10));
        assert!(commit_none[2].config.is_none());
        drop(commit_none);
        assert!(state.has_active_or_retired());

        // Once submitted successfully, retired planes 10 and 11 are cleared.
        state.mark_submitted(Vec::new());
        state.frame_submitted();
        assert!(!state.has_active_or_retired());
    }

    #[test]
    fn overlay_discard_and_reset_retire_pending_planes_so_next_commit_clears_them() {
        let mut state: OverlayState<FakeFb> = OverlayState::default();
        let fb_drops = Arc::new(AtomicUsize::new(0));
        let ka_drops = Arc::new(AtomicUsize::new(0));

        // A pending flip on plane 11 (without a current overlay) discarded by
        // discard_pending must retire plane 11 so the next test and commit clear it.
        state.mark_submitted(vec![overlay_entry(11, 101, &fb_drops, &ka_drops)]);
        state.discard_pending();
        assert_eq!(fb_drops.load(Ordering::SeqCst), 1);
        assert_eq!(ka_drops.load(Ordering::SeqCst), 1);
        assert!(state.has_active_or_retired());
        let commit_after_discard = state.commit_plane_states(primary_state(fb_handle(52)), &[]);
        assert_eq!(commit_after_discard.len(), 2);
        assert_eq!(commit_after_discard[1].handle, plane_handle(11));
        assert!(commit_after_discard[1].config.is_none());
        drop(commit_after_discard);

        state.mark_submitted(Vec::new());
        state.frame_submitted();
        assert!(!state.has_active_or_retired());

        // A pending flip on plane 12 retired by reset must also be cleared on the next commit.
        state.mark_submitted(vec![overlay_entry(12, 102, &fb_drops, &ka_drops)]);
        state.reset();
        assert_eq!(fb_drops.load(Ordering::SeqCst), 2);
        assert_eq!(ka_drops.load(Ordering::SeqCst), 2);
        assert!(state.has_active_or_retired());
        let test_after_reset = state.test_plane_states(primary_state(fb_handle(53)), []);
        assert_eq!(test_after_reset.len(), 2);
        assert_eq!(test_after_reset[1].handle, plane_handle(12));
        assert!(test_after_reset[1].config.is_none());
        drop(test_after_reset);
        let commit_after_reset = state.commit_plane_states(primary_state(fb_handle(53)), &[]);
        assert_eq!(commit_after_reset.len(), 2);
        assert_eq!(commit_after_reset[1].handle, plane_handle(12));
        assert!(commit_after_reset[1].config.is_none());
    }
}
