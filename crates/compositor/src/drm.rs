//! DRM/KMS hardware session backend (#52).
//!
//! The nested winit backend draws into a window of a host session; this
//! backend owns the display hardware itself, so Tuna Desktop can start as a
//! display-manager (GDM) session or from a TTY:
//!
//! - **Session**: libseat (logind or seatd) grants device access and
//!   reports VT pause/activate. Ctrl+Alt+F1..F12 switches VTs.
//! - **Device**: udev's primary GPU for the seat, or the first card with
//!   a connector when that one cannot drive a display (or
//!   `TUNA_DRM_DEVICE`), opened through the session; GBM allocates
//!   scanout buffers and EGL/GLES renders into them.
//! - **Outputs**: every connected connector with its preferred mode and
//!   a free CRTC, tiled left to right in the same order the output
//!   inventory uses. Each output renders when its previous page flip
//!   completed (vblank), so frames are paced by the display. Connectors
//!   for lease (non-desktop ones, [`lease`]) stay off the desktop.
//! - **Input**: libinput on the session's seat, on the main loop or, with
//!   `TUNA_HW_CURSOR=1`, on a thread ([`input_thread`]). Relative pointer motion
//!   is accumulated here and clamped to the output union, so the window
//!   manager keeps receiving absolute positions like the nested backend.
//!
//! The compositor draws the pointer itself on top of each frame
//! (`crate::cursor::draw`, called from `runtime.rs`): cursor themes,
//! requested shapes and client cursor surfaces. With `TUNA_HW_CURSOR=1` a
//! KMS cursor plane shows it instead where it can ([`cursor_plane`]), and
//! the input thread moves it, so it follows the hand while the main loop
//! stalls ([`cursor_thread::SharedPointer`], #1931, ADR 0015).
//!
//! With `TUNA_DIRECT_SCANOUT=1` an output that shows nothing but one opaque
//! fullscreen client buffer scans that buffer out instead of compositing it
//! ([`direct_scanout`], #1045). With `TUNA_VRR=1` an output that shows
//! nothing but one fullscreen window uses variable refresh rate ([`vrr`],
//! #2659). With `TUNA_OVERLAY_PLANES=1` the same decision for non-fullscreen
//! clients: which buffers the KMS overlay planes may show ([`overlay_planes`],
//! #3503, ADR 0031).

use smithay::backend::allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice};
use smithay::backend::allocator::Fourcc;
use smithay::backend::drm::{
    DrmDevice, DrmDeviceFd, DrmDeviceNotifier, DrmEvent, DrmEventMetadata, DrmEventTime,
    GbmBufferedSurface,
};
use smithay::backend::egl::{EGLContext, EGLDisplay};
use smithay::backend::libinput::LibinputSessionInterface;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::session::libseat::{LibSeatSession, LibSeatSessionNotifier};
use smithay::backend::session::{Event as SessionEvent, Session};
use smithay::output::{Mode, Output, PhysicalProperties, Subpixel};
use smithay::reexports::drm::control::{
    self, connector, crtc, Device as ControlDevice, ModeTypeFlags,
};
use smithay::reexports::input::Libinput;
use smithay::reexports::rustix::fs::OFlags;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{DeviceFd, Logical, Physical, Point, Rectangle, Size};
use std::time::Duration;

use self::input_event::{over_stage, relative_motion_inputs, DeviceId, InputRecord, SourceEvent};
use crate::windows::ManagerInput;

pub mod async_flip;
pub mod color;
pub mod cursor_plane;
pub mod cursor_thread;
pub mod devices;
pub mod direct_scanout;
pub mod input_drain;
pub mod input_event;
pub mod input_thread;
pub mod lease;
pub mod libinput;
pub mod libwacom;
pub mod main_loop_stall;
pub mod overlay_planes;
pub mod privacy;
pub mod tablet;
pub mod touch;
pub mod vrr;

/// Scanout surface type: GBM buffers on the DRM device, each queued
/// frame carrying the presentation feedback and frame callbacks of what
/// it drew (#89, #1843).
pub type ScanoutSurface =
    GbmBufferedSurface<GbmAllocator<DrmDeviceFd>, crate::frame_timing::QueuedFlip>;

/// A completed page flip: the frame is on the screen.
pub struct PageFlip {
    /// The flip was the primary output's (it paces fifo and commit
    /// timers, as one output's frame clock does in Mutter).
    pub primary: bool,
    /// Presentation feedback and frame callbacks of the surfaces the frame drew.
    pub flip: Option<crate::frame_timing::QueuedFlip>,
    /// Kernel vblank timestamp on CLOCK_MONOTONIC, when it gave one.
    pub time: Option<std::time::Duration>,
    /// Kernel vblank sequence.
    pub sequence: u64,
    /// The output's refresh interval, the shortest one if it `varies`.
    pub refresh: std::time::Duration,
    /// The frame was committed with variable refresh rate (#2659).
    pub varies: bool,
    /// The surface trees it shows, if it `varies`.
    pub shows: Vec<WlSurface>,
}

/// One connector with a CRTC.
pub struct DrmOutput {
    /// Inventory name, e.g. `eDP-1`.
    pub name: String,
    /// CRTC driving the connector.
    pub crtc: crtc::Handle,
    pub connector: connector::Handle,
    native_owner: Option<tuna_output::NativeOutputInfo>,
    /// GBM swapchain bound to the CRTC.
    surface: Option<ScanoutSurface>,
    recovery_mode: Option<control::Mode>,
    recovery_format: Option<Fourcc>,
    recovery_hdr: bool,
    /// Protocol output advertised to clients.
    pub output: Output,
    /// The connector's modes in Mutter's order (#340), each with the
    /// kernel mode it programs, and which one is preferred.
    pub modes: Vec<(crate::display_config::ModeSpec, control::Mode)>,
    pub preferred_mode: usize,
    /// Physical size in millimetres (the preferred-scale DPI).
    pub size_mm: (i32, i32),
    /// Mode size in physical pixels.
    pub size: Size<i32, Physical>,
    /// Top-left in the global logical space: GNOME's arrangement from
    /// monitors.xml, else left-to-right.
    pub loc: (i32, i32),
    /// Output scale from monitors.xml (`TUNA_SCALE` without one), #59.
    pub scale: f64,
    /// DisplayConfig transform (0-7) from monitors.xml or Settings, #345.
    pub transform: u32,
    /// Lit; GNOME Settings switched it off when false (#340).
    pub enabled: bool,
    /// Switched off and offered for DRM lease ([`lease`]).
    for_lease: bool,
    /// The connector leading the mirrored logical monitor this output
    /// clones (same region, scale and mode size); not a wl_output.
    pub mirror_of: Option<String>,
    /// The mode a just-applied mode change replaced, until its first
    /// commit succeeds: a refused commit returns to it.
    rollback_mode: Option<control::Mode>,
    rollback_color_mode: Option<crate::display_config::ColorMode>,
    awaiting_configuration_commit: bool,
    /// A refused commit restored the previous mode since the runtime
    /// last looked ([`DrmBackend::take_mode_reverted`]).
    mode_reverted: bool,
    /// Whether its scanout shows a frame drawn locked, for the sleep
    /// delay ([`DrmBackend::shows_locked`]).
    pub(crate) scanout_lock: crate::sleep::Scanout,
    /// A frame is queued and its page flip has not completed yet.
    pub pending: bool,
    /// When the frame now in flight (or last flipped) started rendering.
    pub render_started: Option<std::time::Instant>,
    /// When its last page flip completed.
    last_flip: crate::frame_timing::LastFlip,
    /// Its flips complete without waiting for a vblank.
    flips_at_once: bool,
    pacing_logged: bool,
    /// The next frame may not start before this: the refresh-rate cap
    /// for a device that flips at once
    /// ([`crate::frame_timing::pace_early_flip`], #1542).
    pub paced_until: Option<std::time::Instant>,
    pub(crate) last_frame: Option<crate::native_repaint::FrameSignature>,
    pub(crate) damage_tracker: Option<smithay::backend::renderer::damage::OutputDamageTracker>,
    pub(crate) beneath: crate::blur_beneath::BeneathDamage,
    wake_trace: bool,
    /// GAMMA_LUT/CTM of the CRTC (P-DS-03).
    color: color::CrtcColor,
    /// The connector's EDID blob, read at discovery.
    edid: Option<Vec<u8>>,
    connector_color: color::ConnectorColor,
    pub color_mode: crate::display_config::ColorMode,
    pub(crate) hdr_buffer: Option<crate::color_output::HdrBuffer>,
    /// The white point programmed on the CRTC.
    white_point: crate::color_manager::WhitePoint,
    /// The connector's privacy screen (#356).
    privacy: privacy::PrivacyScreen,
    /// The renderer applies Night Light: the CRTC takes no white point,
    /// or scans out BT.2100 with no calibration session open.
    pub tint_fallback: bool,
    /// The CRTC's cursor plane, with `TUNA_HW_CURSOR=1` (#1931).
    pub(crate) cursor_plane: Option<cursor_plane::CursorPlane>,
    /// Scans out fullscreen client buffers, with `TUNA_DIRECT_SCANOUT=1`
    /// (#1045).
    pub(crate) direct_scanout: Option<direct_scanout::DirectScanout>,
    /// Scans out non-fullscreen client buffers onto KMS overlay planes,
    /// with `TUNA_OVERLAY_PLANES=1` (#3503, ADR 0031).
    pub(crate) overlay_planes: Option<overlay_planes::OverlayPlanes>,
    /// Variable refresh rate, with `TUNA_VRR=1` (#2659).
    pub(crate) vrr: Option<vrr::Vrr>,
    /// The surface trees of the last frame queued with it on.
    vrr_shows: Vec<WlSurface>,
}

/// Mutter's mode spec of a kernel mode: resolution, refresh rate as
/// `meta_calculate_drm_mode_refresh_rate` computes it, interlacing.
pub fn mode_spec(mode: &control::Mode) -> crate::display_config::ModeSpec {
    let (width, height) = mode.size();
    let (_, _, htotal) = mode.hsync();
    let (_, _, vtotal) = mode.vsync();
    crate::display_config::ModeSpec {
        width: i32::from(width),
        height: i32::from(height),
        refresh: crate::display_config::drm_refresh_rate(
            mode.clock(),
            htotal,
            vtotal,
            mode.vscan(),
        ),
        interlaced: mode.flags().bits() & crate::display_config::DRM_MODE_FLAG_INTERLACE != 0,
    }
}

impl DrmOutput {
    pub fn surface(&self) -> &ScanoutSurface {
        self.surface
            .as_ref()
            .expect("DRM output surface is unavailable during GPU recovery")
    }

    pub(crate) fn surface_mut(&mut self) -> &mut ScanoutSurface {
        self.surface
            .as_mut()
            .expect("DRM output surface is unavailable during GPU recovery")
    }

    pub fn supported_color_modes(&self) -> &'static [crate::display_config::ColorMode] {
        use crate::display_config::ColorMode;
        if self.connector_color.caps.supports_bt2100()
            && is_ten_bit(self.surface().format())
            && self.hdr_buffer.is_some()
        {
            &[ColorMode::Default, ColorMode::Bt2100]
        } else {
            &[ColorMode::Default]
        }
    }
    fn stage_color_mode(&mut self, mode: crate::display_config::ColorMode) -> Result<(), String> {
        if self.surface().surface().is_legacy() {
            return if mode == crate::display_config::ColorMode::Default {
                Ok(())
            } else {
                Err("HDR requires atomic KMS".into())
            };
        }
        let color = self.connector_color.state(mode)?;
        self.surface_mut()
            .surface()
            .set_connector_color(vec![color])
            .map_err(|error| error.to_string())
    }

    pub fn trace_wake_submission(&mut self) {
        if !std::mem::take(&mut self.wake_trace) {
            return;
        }
        let state = self.surface().surface().get_crtc(self.crtc);
        eprintln!(
            "tuna-compositor: drm: wake frame queued {} commit_pending={} crtc={state:?}",
            self.name,
            self.surface().surface().commit_pending(),
        );
    }

    /// Size in logical pixels (mode size over scale, swapped under
    /// 90°/270° rotation).
    pub fn logical_size(&self) -> (i32, i32) {
        crate::orientation::logical_extent(self.size.w, self.size.h, self.scale, self.transform)
    }

    /// Shown as its own wl_output: lit and not a mirror clone.
    pub fn is_leader(&self) -> bool {
        self.enabled && self.mirror_of.is_none()
    }

    /// The output whose lock surface this one shows: a clone shows its
    /// leader's.
    pub fn logical_name(&self) -> &str {
        self.mirror_of.as_deref().unwrap_or(&self.name)
    }

    /// Position of the mode the CRTC is set to (or about to be) in
    /// [`modes`](Self::modes).
    fn current_mode_index(&self) -> Option<usize> {
        let mode = self.surface().pending_mode();
        self.modes.iter().position(|(_, m)| *m == mode).or_else(|| {
            let spec = mode_spec(&mode);
            self.modes.iter().position(|(s, _)| s.equals(&spec))
        })
    }

    /// Keep the current `mode` as the wl_output's only mode, flagged
    /// preferred when it is the monitor's preferred one: Mutter's
    /// wl_output sends the current mode alone, never the list
    /// (`meta-wayland-outputs.c`).
    fn advertise_mode(&self, mode: control::Mode) {
        let mode = Mode::from(mode);
        for other in self.output.modes() {
            if other != mode {
                self.output.delete_mode(other);
            }
        }
        if self
            .modes
            .get(self.preferred_mode)
            .is_some_and(|(_, preferred)| Mode::from(*preferred) == mode)
        {
            self.output.set_preferred(mode);
        }
    }

    fn reset_pacing(&mut self) {
        self.render_started = None;
        self.last_flip = Default::default();
        self.paced_until = None;
    }

    /// The client buffer that can stand in for this frame of `scene`
    /// ([`direct_scanout`]), tested on the plane.
    pub(crate) fn client_frame(
        &mut self,
        gbm: &GbmDevice<DrmDeviceFd>,
        renderer: &mut GlesRenderer,
        magnifier: bool,
        tinted: bool,
        scene: direct_scanout::SceneView<'_>,
    ) -> Option<direct_scanout::ClientFrame> {
        let surface = self.surface.as_ref()?;
        let conditions = direct_scanout::Conditions {
            crtc_lit: self.last_frame.is_some() && !surface.surface().commit_pending(),
            magnifier,
            hdr: self.color_mode == crate::display_config::ColorMode::Bt2100,
            tinted,
        };
        self.direct_scanout
            .as_mut()?
            .frame(surface, gbm, renderer, conditions, scene)
    }

    /// Decide and atomically test KMS overlay plane placements for `elements`
    /// ([`overlay_planes`]), when `TUNA_OVERLAY_PLANES=1`.
    #[expect(clippy::too_many_arguments)]
    pub(crate) fn overlay_planes_frame(
        &mut self,
        gbm: &GbmDevice<DrmDeviceFd>,
        renderer: &mut GlesRenderer,
        magnifier: bool,
        tinted: bool,
        signature: &crate::native_repaint::FrameSignature,
        pass: usize,
        elements: &[crate::scaled_surface::ScaledSurface],
        scale: f64,
        colors: &crate::color_render::ColorFrame,
        blurred: &[crate::background_blur::Behind],
    ) -> Option<overlay_planes::FramePlan> {
        let surface = self.surface.as_ref()?;
        let conditions = direct_scanout::Conditions {
            crtc_lit: self.last_frame.is_some() && !surface.surface().commit_pending(),
            magnifier,
            hdr: self.color_mode == crate::display_config::ColorMode::Bt2100,
            tinted,
        };
        Some(self.overlay_planes.as_mut()?.frame(
            surface, gbm, renderer, conditions, signature, pass, elements, scale, colors, blurred,
        ))
    }

    /// Decide variable refresh rate ([`vrr`]) for the frame about to be
    /// queued, whose pass `scene` shows only `window`.
    pub(crate) fn vrr_frame(
        &mut self,
        magnifier: bool,
        signature: &crate::native_repaint::FrameSignature,
        scene: usize,
        window: Option<u64>,
    ) {
        let (Some(vrr), Some(surface)) = (&mut self.vrr, &self.surface) else {
            return;
        };
        let conditions = vrr::Conditions {
            crtc_lit: self.last_frame.is_some() && !surface.surface().commit_pending(),
            magnifier,
        };
        vrr.frame(surface, vrr::plan(conditions, signature, scene, window));
    }

    /// A frame that shows the surface trees `roots` was queued.
    pub(crate) fn vrr_queued(&mut self, roots: &[WlSurface]) {
        if let Some(vrr) = &mut self.vrr {
            vrr.queued();
            self.vrr_shows.clear();
            if vrr.varies() {
                self.vrr_shows.extend_from_slice(roots);
            }
        }
    }

    /// What the output shows with variable refresh rate, nothing without.
    fn varying_roots(&self) -> &[WlSurface] {
        if self.refresh_varies() {
            &self.vrr_shows
        } else {
            &[]
        }
    }

    /// The frame's commit failed.
    pub(crate) fn vrr_commit_failed(&mut self, error: &str) {
        if let (Some(vrr), Some(surface)) = (&mut self.vrr, &self.surface) {
            vrr.commit_failed(surface, error);
        }
    }

    /// Turn variable refresh rate off outside a frame.
    fn reset_vrr(&mut self, off: vrr::Off) {
        if let Some(vrr) = &mut self.vrr {
            vrr.reset(self.surface.as_ref(), off);
        }
    }

    /// Whether the last queued frame was committed with variable refresh rate.
    pub(crate) fn refresh_varies(&self) -> bool {
        self.vrr.as_ref().is_some_and(|vrr| vrr.varies())
    }

    /// Show `pointer` on the CRTC's cursor plane, if the environment asks.
    fn attach_cursor_plane(
        &mut self,
        drm: &DrmDevice,
        gbm: &GbmDevice<DrmDeviceFd>,
        pointer: &cursor_thread::SharedPointer,
    ) {
        self.cursor_plane =
            cursor_plane::CursorPlane::from_env(&self.name, drm, gbm, self.crtc, pointer);
    }

    /// Take the pointer off the cursor plane: the CRTC goes off, changes
    /// mode or leaves the session. The render loop shows it again.
    fn reset_cursor_plane(&mut self) {
        if let Some(plane) = &mut self.cursor_plane {
            plane.reset();
        }
    }

    /// Nothing this output drew is known to be on screen any more: another
    /// VT owns it, scanout was reset or the CRTC turned off.
    fn reset_scanout(&mut self) {
        self.scanout_lock.reset();
        if let Some(direct) = &mut self.direct_scanout {
            direct.stopped();
        }
        if let Some(overlays) = &mut self.overlay_planes {
            overlays.stopped();
        }
    }

    /// Turn the CRTC off (GNOME Settings disabled the monitor): queued
    /// frames are dropped, never presented.
    fn switch_off(&mut self) {
        if !self.enabled {
            return;
        }
        // Before the CRTC: the kernel refuses to disable one whose cursor
        // plane still has a framebuffer.
        self.reset_cursor_plane();
        self.reset_vrr(vrr::Off::OutputOff);
        for flip in self.surface_mut().discard_pending_frames() {
            flip.discarded();
        }
        if let Err(error) = self.surface().surface().clear() {
            eprintln!("tuna-compositor: drm: {} off: {error}", self.name);
        }
        self.surface_mut().reset_buffers();
        if let Some(overlays) = &mut self.overlay_planes {
            overlays.release_claims();
        }
        self.enabled = false;
        self.mirror_of = None;
        self.rollback_mode = None;
        self.rollback_color_mode = None;
        self.awaiting_configuration_commit = false;
        self.pending = false;
        self.reset_pacing();
        self.reset_scanout();
        self.last_frame = None;
        self.damage_tracker = None;
    }

    /// The monitor was for lease and is lit again: a lessee may have
    /// changed connector and CRTC state, as another VT's owner may.
    fn reclaim_from_lease(&mut self) {
        if !std::mem::take(&mut self.for_lease) {
            return;
        }
        if let Err(error) = self.surface().surface().reset_state() {
            eprintln!(
                "tuna-compositor: drm: {}: reading scanout state after leasing failed: {error}",
                self.name
            );
        }
        self.white_point.invalidate();
    }

    /// A frame in a new mode reached the hardware: the mode stays.
    pub fn mode_committed(&mut self) {
        self.rollback_mode = None;
        self.rollback_color_mode = None;
        self.awaiting_configuration_commit = false;
    }

    /// The first commit in a new mode failed although the atomic test
    /// passed: return to the mode it replaced (Mutter falls back the
    /// same way when a modeset fails). Returns whether it did.
    pub fn revert_failed_mode(&mut self) -> bool {
        let old_color = self.rollback_color_mode.take();
        let old_mode = self.rollback_mode.take();
        if old_color.is_none() && old_mode.is_none() {
            return false;
        }
        self.mode_reverted = true;
        self.reset_cursor_plane();
        self.reset_vrr(vrr::Off::ModeChange);
        let old = old_mode.unwrap_or_else(|| self.surface().pending_mode());
        if let Some(mode) = old_color {
            if let Err(error) = self.stage_color_mode(mode) {
                eprintln!(
                    "tuna-compositor: drm: {}: restoring connector encoding failed: {error}",
                    self.name
                );
                return false;
            }
            self.color_mode = mode;
        }
        self.awaiting_configuration_commit = false;
        let failed = mode_spec(&self.surface().pending_mode()).id();
        if let Err(error) = self.surface_mut().use_mode(old) {
            eprintln!(
                "tuna-compositor: drm: {}: restoring the previous mode failed: {error}",
                self.name
            );
            return false;
        }
        let (w, h) = old.size();
        self.size = (i32::from(w), i32::from(h)).into();
        self.output
            .change_current_state(Some(Mode::from(old)), None, None, None);
        self.advertise_mode(old);
        self.last_frame = None;
        self.damage_tracker = None;
        eprintln!(
            "tuna-compositor: drm: {}: commit of {failed} failed; back to {}",
            self.name,
            mode_spec(&old).id()
        );
        true
    }
}

fn is_ten_bit(format: Fourcc) -> bool {
    matches!(
        format,
        Fourcc::Argb2101010 | Fourcc::Xrgb2101010 | Fourcc::Abgr2101010 | Fourcc::Xbgr2101010
    )
}

/// HDR-capable outputs scan out ten bits unless `TUNA_SDR_SCANOUT=1` asks for
/// eight, which gives up HDR. Intel's framebuffer compression does not take
/// the ten-bit format, so this is how its cost in power is measured.
fn prefers_ten_bit(hdr_capable: bool, sdr_scanout: Option<&std::ffi::OsStr>) -> bool {
    hdr_capable && sdr_scanout.is_none_or(|value| value != "1")
}

/// A candidate is usable only after allocation, KMS testing and renderer
/// binding succeed. The factory drops a failed candidate before retrying, so
/// its DRM surface releases the CRTC/plane claim before the SDR replacement.
fn negotiate_renderable_scanout<T>(
    prefer_ten_bit: bool,
    mut create_and_probe: impl FnMut(bool) -> Result<T, String>,
) -> Result<T, String> {
    if prefer_ten_bit {
        match create_and_probe(true) {
            Ok(surface) => return Ok(surface),
            Err(error) => {
                eprintln!("tuna-compositor: drm: ten-bit target unavailable; trying SDR: {error}")
            }
        }
    }
    create_and_probe(false)
}

/// Where and how a scanout surface is created.
struct ScanoutTarget {
    crtc: crtc::Handle,
    connector: connector::Handle,
    mode: control::Mode,
    color_mode: crate::display_config::ColorMode,
    keep_mapped: bool,
    prefer_ten_bit: bool,
}

/// Prefers a robust context. A driver can advertise robustness and still refuse
/// the attributes; the session then starts without GPU reset detection.
fn robust_or_plain_context<T, E: std::fmt::Display>(
    robust: impl FnOnce() -> Result<T, E>,
    plain: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    robust().or_else(|error| {
        eprintln!(
            "tuna-compositor: drm: robust EGL context refused ({error}); GPU reset detection is off"
        );
        plain()
    })
}

/// Creates the EGL context (robust when available) and the GLES renderer.
/// Returns the renderer and whether the context is robust.
fn create_renderer(display: &EGLDisplay) -> Result<(GlesRenderer, bool), String> {
    let context = robust_or_plain_context(
        || EGLContext::new_robust(display),
        || EGLContext::new(display),
    )
    .map_err(|error| format!("EGL context creation failed: {error}"))?;
    let robust = context.is_robust();
    // SAFETY: the context is current on the compositor thread only, which
    // creates and uses the renderer.
    let renderer = unsafe { GlesRenderer::new(context) }
        .map_err(|error| format!("GLES renderer creation failed: {error}"))?;
    Ok((renderer, robust))
}

fn create_scanout_surface(
    drm: &mut DrmDevice,
    gbm: &GbmDevice<DrmDeviceFd>,
    renderer: &mut GlesRenderer,
    connector_color: &mut color::ConnectorColor,
    target: ScanoutTarget,
) -> Result<ScanoutSurface, String> {
    let ScanoutTarget {
        crtc,
        connector,
        mode,
        color_mode,
        keep_mapped,
        prefer_ten_bit,
    } = target;
    negotiate_renderable_scanout(prefer_ten_bit, |ten_bit| {
        use smithay::backend::renderer::{Bind, Color32F, Frame, Renderer};
        let surface = drm
            .create_surface(crtc, mode, &[connector])
            .map_err(|error| error.to_string())?;
        if drm.is_atomic() {
            surface
                .set_connector_color(vec![connector_color.state(color_mode)?])
                .map_err(|error| error.to_string())?;
        }
        let formats: &[Fourcc] = if ten_bit {
            &[
                Fourcc::Argb2101010,
                Fourcc::Abgr2101010,
                Fourcc::Xrgb2101010,
                Fourcc::Xbgr2101010,
            ]
        } else {
            &[Fourcc::Argb8888, Fourcc::Xrgb8888]
        };
        let mut surface = GbmBufferedSurface::new(
            surface,
            GbmAllocator::new(
                gbm.clone(),
                GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
            )
            .keep_mapped(keep_mapped),
            formats,
            renderer
                .egl_context()
                .dmabuf_render_formats()
                .iter()
                .copied(),
        )
        .map_err(|error| error.to_string())?;
        let (mut dmabuf, _) = surface.next_buffer().map_err(|error| error.to_string())?;
        let mut target = renderer
            .bind(&mut dmabuf)
            .map_err(|error| error.to_string())?;
        let (width, height) = mode.size();
        let size = (i32::from(width), i32::from(height)).into();
        let mut frame = renderer
            .render(&mut target, size, smithay::utils::Transform::Normal)
            .map_err(|error| error.to_string())?;
        frame
            .clear(
                Color32F::new(0.0, 0.0, 0.0, 1.0),
                &[Rectangle::from_size(size)],
            )
            .map_err(|error| error.to_string())?;
        frame
            .finish()
            .map_err(|error| error.to_string())?
            .wait()
            .map_err(|_| "scanout renderability probe was interrupted".to_owned())?;
        Ok(surface)
    })
}

/// Shared startup/hotplug discovery. High precision is negotiated once:
/// capable outputs retain their ten-bit swapchain even in SDR mode.
/// `keep_mapped` is [`scanout_keep_mapped`] for this device's renderer.
fn discover_output(
    drm: &mut DrmDevice,
    gbm: &GbmDevice<DrmDeviceFd>,
    renderer: &mut GlesRenderer,
    resources: &control::ResourceHandles,
    info: &connector::Info,
    used: &[crtc::Handle],
    keep_mapped: bool,
) -> Result<Option<DrmOutput>, String> {
    use std::os::fd::AsFd;
    let handle = info.handle();
    let name = lease::connector_name(info);
    let crtc_modes: Vec<_> = info
        .modes()
        .iter()
        .map(|mode| crate::display_config::CrtcMode {
            spec: mode_spec(mode),
            flags: mode.flags().bits(),
        })
        .collect();
    let preferred = info
        .modes()
        .iter()
        .position(|mode| mode.mode_type().contains(ModeTypeFlags::PREFERRED));
    let Some(listed) = crate::display_config::monitor_modes(&crtc_modes, preferred) else {
        return Ok(None);
    };
    let modes: Vec<_> = listed
        .modes
        .iter()
        .map(|&i| (crtc_modes[i].spec, info.modes()[i]))
        .collect();
    let mode = modes[listed.preferred].1;
    let Some(crtc) = info
        .encoders()
        .iter()
        .filter_map(|encoder| drm.get_encoder(*encoder).ok())
        .flat_map(|encoder| resources.filter_crtcs(encoder.possible_crtcs()))
        .find(|crtc| !used.contains(crtc))
    else {
        return Ok(None);
    };
    let edid = color::connector_edid(drm, handle);
    let mut connector_color = color::ConnectorColor::discover(drm, handle, edid.as_deref());
    let prefer_ten_bit = prefers_ten_bit(
        connector_color.caps.supports_bt2100(),
        std::env::var_os("TUNA_SDR_SCANOUT").as_deref(),
    );
    let mut surface = create_scanout_surface(
        drm,
        gbm,
        renderer,
        &mut connector_color,
        ScanoutTarget {
            crtc,
            connector: handle,
            mode,
            color_mode: crate::display_config::ColorMode::Default,
            keep_mapped,
            prefer_ten_bit,
        },
    )?;
    let (w, h) = mode.size();
    let size = (i32::from(w), i32::from(h)).into();
    let hdr_buffer = if connector_color.caps.supports_bt2100() && is_ten_bit(surface.format()) {
        let probe = crate::color_output::HdrBuffer::new(renderer, size).and_then(|buffer| {
            let (mut dmabuf, _) = surface.next_buffer().map_err(|error| error.to_string())?;
            buffer.probe_scanout(renderer, &mut dmabuf)?;
            Ok(buffer)
        });
        match probe {
            Ok(buffer) => Some(buffer),
            Err(error) => {
                eprintln!("tuna-compositor: drm: HDR unavailable: {error}");
                None
            }
        }
    } else {
        None
    };
    let mut color = color::CrtcColor::new(drm, crtc);
    let mut white_point = crate::color_manager::WhitePoint::default();
    if let Err(error) = color.reset(drm) {
        eprintln!("tuna-compositor: drm: {name} colour reset: {error}");
        white_point.invalidate();
    }
    let direct_scanout = direct_scanout::DirectScanout::from_env(&name, || {
        use smithay::backend::renderer::ImportDma;
        direct_scanout::tranche_formats(
            renderer.dmabuf_formats(),
            &surface.surface().plane_info().formats,
        )
    });
    let overlay_planes = overlay_planes::OverlayPlanes::from_env(&name, &surface);
    let vrr = vrr::Vrr::from_env(&name, &surface, handle);
    let privacy = privacy::discover(drm, handle);
    let (mm_w, mm_h) = info.size().unwrap_or((0, 0));
    let output = Output::new(
        name.clone(),
        PhysicalProperties {
            size: (mm_w as i32, mm_h as i32).into(),
            subpixel: Subpixel::Unknown,
            make: "Tuna Desktop".to_owned(),
            model: name.clone(),
        },
    );
    let out_mode = Mode::from(mode);
    output.change_current_state(Some(out_mode), None, None, None);
    output.set_preferred(out_mode);
    let native_owner = crate::native_output::device(drm.device_fd().as_fd())
        .ok()
        .filter(|device| *device == drm.device_id())
        .and_then(|device| {
            crate::native_output::resolve(
                std::path::Path::new("/sys"),
                device,
                &name,
                u32::from(handle),
            )
            .ok()
        });
    Ok(Some(DrmOutput {
        name,
        crtc,
        connector: handle,
        native_owner,
        surface: Some(surface),
        recovery_mode: None,
        recovery_format: None,
        recovery_hdr: false,
        output,
        modes,
        preferred_mode: listed.preferred,
        size_mm: (mm_w as i32, mm_h as i32),
        size,
        loc: (0, 0),
        scale: 1.0,
        transform: 0,
        enabled: true,
        for_lease: false,
        mirror_of: None,
        rollback_mode: None,
        rollback_color_mode: None,
        awaiting_configuration_commit: false,
        mode_reverted: false,
        pending: false,
        render_started: None,
        last_flip: Default::default(),
        flips_at_once: false,
        pacing_logged: false,
        paced_until: None,
        scanout_lock: Default::default(),
        last_frame: None,
        damage_tracker: None,
        beneath: Default::default(),
        wake_trace: false,
        color,
        edid,
        connector_color,
        color_mode: crate::display_config::ColorMode::Default,
        hdr_buffer,
        white_point,
        privacy,
        tint_fallback: false,
        cursor_plane: None,
        direct_scanout,
        overlay_planes,
        vrr,
        vrr_shows: Vec::new(),
    }))
}

/// Hardware session state.
pub struct DrmBackend {
    /// libseat session (device access, VT switching).
    pub session: LibSeatSession,
    /// Opened KMS device.
    pub drm: DrmDevice,
    /// GLES renderer on the device's EGL display.
    pub(crate) renderer: Option<GlesRenderer>,
    egl_display: EGLDisplay,
    pub(crate) gbm: GbmDevice<DrmDeviceFd>,
    pub(crate) reset_monitor: crate::gpu_reset::ResetMonitor,
    pub(crate) reset_injection: crate::gpu_reset::ProofResetInjection,
    pub(crate) pending_gpu_reset: Option<crate::gpu_reset::ResetStatus>,
    keep_scanout_mapped: bool,
    /// Lit outputs, primary first.
    pub outputs: Vec<DrmOutput>,
    /// libinput on the main loop or its own thread, suspended while the
    /// session is paused. Carries out what `devices` and `tablets` ask of
    /// their devices.
    input: input_thread::InputControl,
    /// Whether the session currently owns the VT.
    pub active: bool,
    sleep_reset_pending: bool,
    /// DisplayConfig `PowerSaveMode` is not on (#355): nothing is submitted.
    powered_off: bool,
    /// Power saving turned every CRTC off; activation keeps them off.
    outputs_disabled: bool,
    wake_scanout_blocked: bool,
    wake_event_traces: u8,
    pointer: Point<f64, Logical>,
    /// The pointer as the cursor planes show it, which the input thread
    /// moves too (#1931).
    shared_pointer: cursor_thread::SharedPointer,
    corner_pressure: crate::corner_pressure::CornerPressure,
    /// Dash to Dock's pressure barriers, and the outputs whose hidden
    /// dock a push revealed since the runtime last looked.
    dock_pressure: crate::dock_pressure::DockPressure,
    dock_revealed: Vec<String>,
    hot_corner_active: bool,
    relative_motion_events: u64,
    /// Ctrl+Alt+F<n> VT switching (Mutter's `switch-to-session-<n>`).
    vt_chord: VtChord,
    /// The input devices present, for GNOME's touchpad and mouse settings
    /// (#60) and the keyboards' lock LEDs.
    devices: devices::SeatDevices,
    /// Mutter's seat touch-mode and the last pointing device, for the
    /// on-screen keyboard's auto-show (#349).
    touch_mode: crate::osk::TouchMode,
    input_settings: tuna_shell_control::InputSettings,
    /// Drawing tablets and pads (P-IN-05).
    tablets: tablet::Tablets,
    /// Touchscreens and the monitor each drives (P-DS-04).
    touchscreens: touch::Touchscreens,
    /// Bumped by every applied layout, reverted mode or connector
    /// hotplug (#340).
    layout_generation: u64,
    rollback_layout: Option<Vec<crate::display_config::OutputLayout>>,
    connectors_changed: bool,
    /// The lid switches (by libinput sysname) that last reported the lid
    /// closed. A switch re-added after a VT switch or suspend counts as
    /// open until libinput reports its initial closed state, which it
    /// does in the same dispatch.
    closed_lids: Vec<String>,
    /// Mutter's privacy screen policy (#356).
    privacy: crate::privacy_screen::PrivacyScreens,
    /// A setting read that arrived off-seat, applied on activation.
    privacy_read_pending: Option<bool>,
    /// A setting write the runtime owes GSettings (the hotkey).
    privacy_write: Option<bool>,
    /// Connectors `TUNA_DEBUG_LEASE_CONNECTORS` keeps off the desktop for lease.
    lease_names: Vec<String>,
    /// A deferred `frame_submitted()` -> `submit()` failed and dropped its frame,
    /// so the runtime owes a repaint on the next tick.
    deferred_frame_owed: bool,
}

/// Connectors a hotplug rescan found connected or gone, by name.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct ConnectorChanges {
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

impl ConnectorChanges {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }
}

/// Event sources the runtime installs on its loop.
pub struct DrmSources {
    /// Session pause/activate.
    pub session: LibSeatSessionNotifier,
    /// VBlank and device errors.
    pub drm: DrmDeviceNotifier,
    /// Input events, from libinput on the main loop or on its own thread.
    /// Those of the devices already present come first.
    pub input: input_thread::InputSource<LibSeatSession>,
    /// DRM device `change` uevents (privacy screen hw-state, #356);
    /// `None` when udev cannot be monitored.
    pub udev: Option<smithay::backend::udev::UdevBackend>,
}

/// Why the hardware session could not start.
#[derive(Debug)]
pub struct DrmInitError(pub String);

impl std::fmt::Display for DrmInitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "drm backend: {}", self.0)
    }
}

/// The card to scan out on: the first of `cards` (udev's primary GPU
/// first) that has a connector, else the first card.
///
/// Apple Silicon and many other SoCs split rendering and display into two
/// DRM devices, and the render-only one can sort first. It has no
/// connectors, so nothing can be shown on it; Mesa still renders on it
/// through the display card (Mutter ignores it as an output the same way).
fn display_card(
    cards: &[std::path::PathBuf],
    sys_drm: &std::path::Path,
) -> Option<std::path::PathBuf> {
    // A connector of cardN is listed as /sys/class/drm/cardN-<name>.
    let connectors: Vec<String> = std::fs::read_dir(sys_drm)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|entry| entry.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default();
    let has_connector = |card: &&std::path::PathBuf| {
        card.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                let prefix = format!("{name}-");
                connectors.iter().any(|entry| entry.starts_with(&prefix))
            })
    };
    cards
        .iter()
        .find(has_connector)
        .or_else(|| cards.first())
        .cloned()
}

fn err(context: &str) -> impl Fn(String) -> DrmInitError + '_ {
    move |e| DrmInitError(format!("{context}: {e}"))
}

// Evdev keycodes (backend keycodes minus the XKB offset of 8).
const KEY_LEFTCTRL: u32 = 29;
const KEY_RIGHTCTRL: u32 = 97;
const KEY_LEFTALT: u32 = 56;
const KEY_RIGHTALT: u32 = 100;
const KEY_F1: u32 = 59;
const KEY_F10: u32 = 68;
const KEY_F11: u32 = 87;
const KEY_F12: u32 = 88;

/// VT number for an evdev function-key code, if it is F1..F12.
pub fn vt_for_key(keycode: u32) -> Option<i32> {
    match keycode {
        KEY_F1..=KEY_F10 => Some((keycode - KEY_F1 + 1) as i32),
        KEY_F11 => Some(11),
        KEY_F12 => Some(12),
        _ => None,
    }
}

/// What the backend does with one key for Ctrl+Alt+F<n> VT switching.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VtKey {
    /// The chord: switch to this VT and deliver the key to nobody.
    Switch(i32),
    /// The release of a function key whose press switched VT.
    Swallow,
    /// Not the chord: the key goes on to the seat.
    Forward,
}

/// Ctrl+Alt+F1..F12, Mutter 51's non-maskable `switch-to-session-<n>`
/// bindings: it works locked, in the overview and under a client's
/// shortcut inhibitor. It tracks each physical Ctrl and Alt key, so
/// releasing one of two held Ctrl keys keeps the chord armed, and it
/// swallows the release of a function key whose press switched VT, as a
/// Mutter binding consumes its release; the focused client never gets an
/// unpaired release.
#[derive(Debug, Default)]
pub struct VtChord {
    /// Bit 0 left, bit 1 right.
    ctrl: u8,
    alt: u8,
    /// Function keys pressed as a chord whose release is still due.
    switched: Vec<u32>,
}

impl VtChord {
    /// One evdev key event.
    pub fn key(&mut self, code: u32, pressed: bool) -> VtKey {
        let set = |mask: &mut u8, bit: u8| {
            if pressed {
                *mask |= bit;
            } else {
                *mask &= !bit;
            }
        };
        match code {
            KEY_LEFTCTRL => set(&mut self.ctrl, 1),
            KEY_RIGHTCTRL => set(&mut self.ctrl, 2),
            KEY_LEFTALT => set(&mut self.alt, 1),
            KEY_RIGHTALT => set(&mut self.alt, 2),
            _ => {}
        }
        if pressed {
            if self.ctrl != 0 && self.alt != 0 {
                if let Some(vt) = vt_for_key(code) {
                    if !self.switched.contains(&code) {
                        self.switched.push(code);
                    }
                    return VtKey::Switch(vt);
                }
            }
            // A plain press of a key whose chord release never came: its
            // own release belongs to the client again.
            self.switched.retain(|&k| k != code);
            return VtKey::Forward;
        }
        match self.switched.iter().position(|&k| k == code) {
            Some(i) => {
                self.switched.swap_remove(i);
                VtKey::Swallow
            }
            None => VtKey::Forward,
        }
    }

    /// The session paused: Ctrl and Alt are released on the other VT,
    /// out of our sight, and a resumed device reports no key held when it
    /// came back, so no modifier stays armed for the next F-key. A
    /// switching key's release is still swallowed: libinput reports it as
    /// the revoked device goes away, before or after the pause.
    pub fn session_paused(&mut self) {
        self.ctrl = 0;
        self.alt = 0;
    }
}

/// Clamp a pointer position into the union of output rectangles.
pub fn clamp_to_outputs(
    pos: Point<f64, Logical>,
    outputs: &[Rectangle<i32, Logical>],
) -> Point<f64, Logical> {
    if outputs.iter().any(|r| r.to_f64().contains(pos)) {
        return pos;
    }
    // Nearest point on the nearest output.
    let mut best = pos;
    let mut best_d = f64::INFINITY;
    for r in outputs {
        if r.size.w <= 0 || r.size.h <= 0 {
            continue;
        }
        let r = r.to_f64();
        let x = pos.x.clamp(r.loc.x, r.loc.x + r.size.w - 1.0);
        let y = pos.y.clamp(r.loc.y, r.loc.y + r.size.h - 1.0);
        let d = (x - pos.x).powi(2) + (y - pos.y).powi(2);
        if d < best_d {
            best_d = d;
            best = (x, y).into();
        }
    }
    best
}

/// The connected connectors of `outputs` with their modes.
fn startup_connectors(outputs: &[DrmOutput]) -> Vec<crate::display_config::StartupConnector> {
    outputs
        .iter()
        .map(|o| crate::display_config::StartupConnector {
            name: o.name.clone(),
            modes: o.modes.iter().map(|(spec, _)| *spec).collect(),
            preferred: o.preferred_mode,
            supported_color_modes: o.supported_color_modes().to_vec(),
        })
        .collect()
}

/// The scale of a monitor without a stored configuration: `TUNA_SCALE`,
/// else 1.
pub fn fallback_scale() -> f64 {
    std::env::var("TUNA_SCALE")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .map(crate::runtime::clamp_scale)
        .unwrap_or(1.0)
}

/// Whether scanout buffers stay mapped for their life
/// ([`GbmAllocator::keep_mapped`]): only when OpenGL (`GL_RENDERER`) is
/// Mesa's software rasterizer. On KMS that is kms_swrast, which otherwise
/// maps and unmaps the target for every frame it draws, faulting its pages
/// in again each time (#503). A hardware driver may copy a buffer to map it.
fn scanout_keep_mapped(gl_renderer: Option<&str>) -> bool {
    gl_renderer.is_some_and(tuna_shell_control::gl::is_software_renderer)
}

impl DrmBackend {
    pub fn renderer(&self) -> &GlesRenderer {
        self.renderer
            .as_ref()
            .expect("DRM renderer is unavailable during GPU recovery")
    }

    pub fn renderer_mut(&mut self) -> &mut GlesRenderer {
        self.renderer
            .as_mut()
            .expect("DRM renderer is unavailable during GPU recovery")
    }

    /// The reset the last render met, if any. `error` is that render's
    /// failure: whether it named the lost context.
    pub fn take_gpu_reset(&mut self, error: Option<bool>) -> Option<crate::gpu_reset::ResetStatus> {
        // Off-seat or powered off KMS cannot be reset: a reset found at a
        // page flip waits for the first render that may submit again.
        if error.is_none() && !self.scanout_ready() {
            return None;
        }
        if let Some(status) = self.pending_gpu_reset.take() {
            return Some(status);
        }
        let context_lost = error?;
        let Some(renderer) = self.renderer.as_mut() else {
            return Some(crate::gpu_reset::ResetStatus::Unknown);
        };
        let mut probe =
            crate::gpu_reset::RendererResetProbe::new(renderer, &mut self.reset_injection);
        self.reset_monitor.after_error(context_lost, &mut probe)
    }

    pub fn recover_gpu(&mut self, status: crate::gpu_reset::ResetStatus) -> Result<(), String> {
        let mut last_error = String::new();
        for attempt in 0..3 {
            self.drop_gpu_resources();
            let result = (|| {
                self.reset_kms()?;
                let (renderer, robust) = create_renderer(&self.egl_display)?;
                self.renderer = Some(renderer);
                let (drm, gbm, renderer, outputs) = (
                    &mut self.drm,
                    &self.gbm,
                    self.renderer.as_mut().expect("renderer was just created"),
                    &mut self.outputs,
                );
                for output in outputs {
                    let mode = output
                        .recovery_mode
                        .expect("output mode is retained during recovery");
                    let format = output
                        .recovery_format
                        .expect("output format is retained during recovery");
                    let scanout = create_scanout_surface(
                        drm,
                        gbm,
                        renderer,
                        &mut output.connector_color,
                        ScanoutTarget {
                            crtc: output.crtc,
                            connector: output.connector,
                            mode,
                            color_mode: output.color_mode,
                            keep_mapped: self.keep_scanout_mapped,
                            prefer_ten_bit: is_ten_bit(format),
                        },
                    )?;
                    output.surface = Some(scanout);
                    if let Some(overlays) = &mut output.overlay_planes {
                        overlays.reclaim(output.surface.as_ref().expect("just set"));
                    }
                    if output.recovery_hdr {
                        let size = (output.size.w, output.size.h).into();
                        let hdr = crate::color_output::HdrBuffer::new(renderer, size)
                            .map_err(|error| format!("HDR buffer recreation failed: {error}"))?;
                        let (mut dmabuf, _) = output
                            .surface_mut()
                            .next_buffer()
                            .map_err(|error| error.to_string())?;
                        hdr.probe_scanout(renderer, &mut dmabuf)?;
                        output.hdr_buffer = Some(hdr);
                    }
                    output.surface_mut().reset_buffers();
                    output.recovery_mode = None;
                    output.recovery_format = None;
                    output.recovery_hdr = false;
                    output.pending = false;
                    output.reset_pacing();
                    output.reset_scanout();
                    output.last_frame = None;
                    output.damage_tracker = None;
                }
                self.reset_monitor.rearm(robust);
                self.pending_gpu_reset = None;
                Ok(robust)
            })();
            match result {
                Ok(robust) => {
                    eprintln!(
                        "tuna-compositor: drm: gpu reset: recovered (status={}, robust={robust})",
                        status.as_str()
                    );
                    return Ok(());
                }
                Err(error) => {
                    last_error = error;
                    if attempt < 2 {
                        std::thread::sleep(Duration::from_millis(50 << attempt));
                    }
                }
            }
        }
        Err(format!("GPU renderer recovery failed: {last_error}"))
    }

    fn drop_gpu_resources(&mut self) {
        for output in &mut self.outputs {
            // Before the CRTC, as in `switch_off`: the reset must not find
            // the cursor plane still holding a framebuffer.
            output.reset_cursor_plane();
            output.reset_vrr(vrr::Off::OutputOff);
            if let Some(mut surface) = output.surface.take() {
                if output.recovery_mode.is_none() {
                    output.recovery_mode = Some(surface.pending_mode());
                }
                if output.recovery_format.is_none() {
                    output.recovery_format = Some(surface.format());
                }
                for flip in surface.discard_pending_frames() {
                    flip.discarded();
                }
                drop(surface);
            }
            if let Some(overlays) = &mut output.overlay_planes {
                overlays.release_claims();
            }
            output.recovery_hdr |= output.hdr_buffer.take().is_some();
            output.pending = false;
            output.reset_pacing();
            output.reset_scanout();
            output.last_frame = None;
            output.damage_tracker = None;
        }
        self.renderer.take();
    }

    pub fn native_outputs(&self) -> Vec<tuna_output::NativeOutputInfo> {
        use std::os::fd::AsFd;
        if !self.active || !self.drm.is_active() {
            return Vec::new();
        }
        let Ok(device) = crate::native_output::device(self.drm.device_fd().as_fd()) else {
            return Vec::new();
        };
        if device != self.drm.device_id() {
            return Vec::new();
        }
        // Identity is captured during actual connector discovery, not scanned
        // every render tick. Shell admission revalidates canonical status/object.
        self.outputs
            .iter()
            .filter_map(|output| output.native_owner.as_ref())
            .filter(|owner| owner.drm_device == device)
            .cloned()
            .collect()
    }

    /// What the outputs keep from leases and offer for lease.
    pub fn lease_desktop(&self) -> lease::Desktop {
        self.lease_desktop_after(&[])
    }

    /// [`lease_desktop`](Self::lease_desktop) once `layouts` apply.
    pub fn lease_desktop_after(
        &self,
        layouts: &[crate::display_config::OutputLayout],
    ) -> lease::Desktop {
        lease::Desktop::new(self.outputs.iter().map(|out| {
            let (lit, for_lease) = layouts
                .iter()
                .find(|layout| layout.connector == out.name)
                .map_or((out.enabled, out.for_lease), |layout| {
                    (layout.enabled.is_some(), layout.for_lease)
                });
            lease::OutputResources {
                connector: out.connector,
                crtc: out.crtc,
                plane: out.surface().plane(),
                lit,
                for_lease,
            }
        }))
    }

    /// The `wp_drm_lease_device_v1` global for this device (Mutter's
    /// native backend only).
    pub fn lease_device(
        &self,
        dh: &smithay::reexports::wayland_server::DisplayHandle,
    ) -> Result<lease::LeaseDevice, String> {
        lease::LeaseDevice::new(
            dh,
            &self.drm,
            self.lease_desktop(),
            lease::debug_lease_connectors(),
        )
    }

    /// Open the seat, the primary GPU, every connected output, and
    /// libinput. Fails with a readable reason (no seat daemon, no GPU,
    /// nothing connected) so the launcher can report it.
    pub fn new() -> Result<(Self, DrmSources), DrmInitError> {
        let (mut session, session_notifier) =
            LibSeatSession::new().map_err(|e| err("libseat session")(e.to_string()))?;
        let seat = session.seat();
        let path = match std::env::var_os("TUNA_DRM_DEVICE") {
            Some(path) => std::path::PathBuf::from(path),
            None => {
                let mut cards: Vec<_> = smithay::backend::udev::primary_gpu(&seat)
                    .ok()
                    .flatten()
                    .into_iter()
                    .collect();
                cards.extend(smithay::backend::udev::all_gpus(&seat).unwrap_or_default());
                display_card(&cards, std::path::Path::new("/sys/class/drm"))
                    .ok_or_else(|| DrmInitError(format!("no GPU on seat {seat}")))?
            }
        };
        let fd = session
            .open(
                &path,
                OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK,
            )
            .map_err(|e| err("open drm device")(format!("{}: {e}", path.display())))?;
        let fd = DrmDeviceFd::new(DeviceFd::from(fd));
        let (mut drm, drm_notifier) =
            DrmDevice::new(fd.clone(), true).map_err(|e| err("drm device")(e.to_string()))?;
        let gbm = GbmDevice::new(fd.clone()).map_err(|e| err("gbm device")(e.to_string()))?;
        // SAFETY: the GBM device outlives the display; both are held for
        // the backend's lifetime through the renderer's context.
        let egl_display = unsafe { EGLDisplay::new(gbm.clone()) }
            .map_err(|e| err("egl display")(e.to_string()))?;
        let (mut renderer, robust) =
            create_renderer(&egl_display).map_err(|e| err("egl/gles renderer")(e))?;
        let reset_injection = crate::gpu_reset::ProofResetInjection::from_env()
            .map_err(|error| err("gpu reset proof injection")(error))?;
        let keep_scanout_mapped =
            scanout_keep_mapped(crate::runtime::gl_renderer_name(&mut renderer).as_deref());
        if keep_scanout_mapped {
            eprintln!("tuna-compositor: drm: software rendering; scanout buffers stay mapped");
        }

        let resources = drm
            .resource_handles()
            .map_err(|e| err("drm resources")(e.to_string()))?;
        let mut used: Vec<crtc::Handle> = Vec::new();
        let mut outputs = Vec::new();
        let shared_pointer = cursor_thread::SharedPointer::new((0.0, 0.0).into(), Vec::new());
        let lease_names = lease::debug_lease_connectors();
        let mut for_lease = 0usize;
        for handle in resources.connectors() {
            let info = match drm.get_connector(*handle, true) {
                Ok(info) => info,
                Err(error) => {
                    eprintln!("tuna-compositor: drm: skip connector: {error}");
                    continue;
                }
            };
            if info.state() != connector::State::Connected {
                continue;
            }
            let name = lease::connector_name(&info);
            // Connectors for lease never join the desktop (Mutter's
            // meta_gpu_kms_read_current skips non-desktop ones).
            if lease::is_for_lease(&name, lease::non_desktop(&drm, *handle), &lease_names) {
                eprintln!("tuna-compositor: drm: connector {name} is for lease, not the desktop");
                for_lease += 1;
                continue;
            }
            match discover_output(
                &mut drm,
                &gbm,
                &mut renderer,
                &resources,
                &info,
                &used,
                keep_scanout_mapped,
            ) {
                Ok(Some(mut output)) => {
                    output.attach_cursor_plane(&drm, &gbm, &shared_pointer);
                    used.push(output.crtc);
                    outputs.push(output);
                }
                Ok(None) => {}
                Err(error) => eprintln!("tuna-compositor: drm: skip connector: {error}"),
            }
        }
        // Mutter runs with no monitor at all; a device whose connected
        // connectors are all for lease (a headset alone) still starts, so
        // the lease device can offer them. Nothing connected stays an error.
        if outputs.is_empty() && for_lease == 0 {
            return Err(DrmInitError(format!(
                "no connected output on {}",
                path.display()
            )));
        }
        // GNOME's configuration for exactly these connectors (#59,
        // #340): modes, scale, position, rotation, mirrors and switched
        // off monitors; the rest at TUNA_SCALE (or 1), left to right.
        let connectors = startup_connectors(&outputs);
        let names: Vec<String> = connectors.iter().map(|c| c.name.clone()).collect();
        let stored = crate::monitors::load(&names);
        let fallback_scale = fallback_scale();
        let layouts =
            crate::display_config::startup_layouts(stored.as_ref(), &connectors, fallback_scale);

        let (input_control, input) =
            if cursor_plane::enabled(std::env::var_os(cursor_plane::ENV).as_deref()) {
                let (control, source) =
                    input_thread::start(seat.clone(), session.clone(), shared_pointer.clone())
                        .map_err(DrmInitError)?;
                (
                    input_thread::InputControl::Thread(control),
                    input_thread::InputSource::Thread(source),
                )
            } else {
                let mut libinput =
                    Libinput::new_with_udev(LibinputSessionInterface::from(session.clone()));
                libinput
                    .udev_assign_seat(&seat)
                    .map_err(|()| DrmInitError(format!("libinput: cannot assign seat {seat}")))?;
                // The devices already present are queued now, without making
                // the fd readable: the draining source hands them over on
                // the loop's first dispatch instead of at the first later
                // input (Mutter's seat processes its events right after
                // assigning it). The input thread's loop does the same.
                let source = input_drain::LibinputSource::new(libinput.clone());
                let devices = source.devices();
                let (source, drain) = input_drain::Draining::new(source)
                    .map_err(|e| DrmInitError(format!("libinput: drain ping: {e}")))?;
                (
                    input_thread::InputControl::on_loop(libinput, devices, drain),
                    input_thread::InputSource::OnLoop(source),
                )
            };
        let mut backend = Self {
            session,
            drm,
            renderer: Some(renderer),
            egl_display,
            gbm,
            reset_monitor: crate::gpu_reset::ResetMonitor::new(robust),
            reset_injection,
            pending_gpu_reset: None,
            keep_scanout_mapped,
            outputs,
            input: input_control,
            active: true,
            sleep_reset_pending: false,
            powered_off: false,
            outputs_disabled: false,
            wake_scanout_blocked: false,
            wake_event_traces: 0,
            pointer: (0.0, 0.0).into(),
            shared_pointer,
            vt_chord: VtChord::default(),
            devices: Default::default(),
            touch_mode: Default::default(),
            input_settings: Default::default(),
            tablets: Default::default(),
            touchscreens: Default::default(),
            corner_pressure: Default::default(),
            dock_pressure: Default::default(),
            dock_revealed: Vec::new(),
            hot_corner_active: true,
            relative_motion_events: 0,
            layout_generation: 0,
            rollback_layout: None,
            connectors_changed: false,
            closed_lids: Vec::new(),
            privacy: Default::default(),
            privacy_read_pending: None,
            privacy_write: None,
            lease_names,
            deferred_frame_owed: false,
        };
        // With every connector for lease there is no layout to apply.
        if backend.outputs.is_empty() {
            eprintln!("tuna-compositor: drm: no desktop output; every connector is for lease");
        } else if let Err(error) = backend.apply_layout(&layouts) {
            // A stored mode the kernel refused: Mutter falls back to its
            // default configuration the same way.
            eprintln!("tuna-compositor: drm: stored display configuration not applied: {error}");
            let linear = crate::display_config::startup_layouts(None, &connectors, fallback_scale);
            backend
                .apply_layout(&linear)
                .map_err(|e| DrmInitError(format!("output layout: {e}")))?;
        }
        backend.log_outputs();
        if let Some(first) = backend.outputs.first() {
            let (first_w, first_h) = first.logical_size();
            backend.pointer = (
                f64::from(first.loc.0) + f64::from(first_w) / 2.0,
                f64::from(first.loc.1) + f64::from(first_h) / 2.0,
            )
                .into();
        }
        backend.sync_shared_outputs();
        backend.shared_pointer.resync(backend.pointer);
        // Connector hotplug arrives as a udev change of the DRM device,
        // as Mutter's MetaUdev reports it (`hotplug` signal).
        let udev = match smithay::backend::udev::UdevBackend::new(&seat) {
            Ok(udev) => {
                let device = backend.drm.device_id();
                if !udev.device_list().any(|(id, _)| id == device) {
                    eprintln!(
                        "tuna-compositor: drm: {} is not a GPU of seat {seat}; connector hotplug is not followed",
                        path.display()
                    );
                }
                Some(udev)
            }
            Err(error) => {
                eprintln!("tuna-compositor: drm: udev monitor: {error}; connector hotplug is not followed");
                None
            }
        };
        Ok((
            backend,
            DrmSources {
                session: session_notifier,
                drm: drm_notifier,
                input,
                udev,
            },
        ))
    }

    /// The lit outputs in the log, as the DRM smoke proof reads them.
    pub fn log_outputs(&self) {
        for out in &self.outputs {
            if !out.enabled {
                eprintln!(
                    "tuna-compositor: drm: connector {} switched off{}",
                    out.name,
                    if out.for_lease { ", for lease" } else { "" }
                );
                continue;
            }
            eprintln!(
                "tuna-compositor: drm: output {} {}x{} at {},{} scale {} transform {}{}",
                out.name,
                out.size.w,
                out.size.h,
                out.loc.0,
                out.loc.1,
                out.scale,
                out.transform,
                out.mirror_of
                    .as_ref()
                    .map(|leader| format!(" mirroring {leader}"))
                    .unwrap_or_default(),
            );
        }
    }

    /// Whether a udev change concerns this backend's DRM device.
    pub fn is_device(&self, device_id: u64) -> bool {
        self.drm.device_id() == device_id
    }

    /// The connected connectors with their modes, for choosing a
    /// configuration.
    pub fn startup_connectors(&self) -> Vec<crate::display_config::StartupConnector> {
        startup_connectors(&self.outputs)
    }

    /// Reprobe every connector on-seat, using the same EDID, format and
    /// renderer admission as startup. Replaced sinks cannot retain a cached
    /// HDR capability. Connectors now for lease leave the desktop; new ones
    /// are lit on a CRTC neither the desktop nor a lease (`leased_crtcs`)
    /// holds. A monitor whose own CRTC is leased is left alone while it is
    /// connected: replacing it would switch the lessee's CRTC off, and the
    /// lease's end is another device change. Runtime owns the
    /// stored/current/previous layout policy.
    pub fn rescan_connectors(&mut self, leased_crtcs: &[crtc::Handle]) -> ConnectorChanges {
        let mut changes = ConnectorChanges::default();
        if !self.active || !self.drm.is_active() {
            return changes;
        }
        let resources = match self.drm.resource_handles() {
            Ok(resources) => resources,
            Err(error) => {
                eprintln!("tuna-compositor: drm: hotplug: resources: {error}");
                return changes;
            }
        };
        let mut protocol_outputs = Vec::new();
        self.outputs.retain_mut(|out| {
            let connected = self
                .drm
                .get_connector(out.connector, true)
                .is_ok_and(|info| {
                    info.state() == connector::State::Connected
                        && !lease::is_for_lease(
                            &out.name,
                            lease::non_desktop(&self.drm, out.connector),
                            &self.lease_names,
                        )
                });
            if connected && !out.enabled && leased_crtcs.contains(&out.crtc) {
                return true;
            }
            let edid = connected
                .then(|| color::connector_edid(&self.drm, out.connector))
                .flatten();
            let caps =
                color::ConnectorColor::discover(&self.drm, out.connector, edid.as_deref()).caps;
            if !connected || out.edid != edid || out.connector_color.caps != caps {
                if connected {
                    protocol_outputs.push((out.connector, out.output.clone()));
                }
                for flip in out.surface_mut().discard_pending_frames() {
                    flip.discarded();
                }
                out.switch_off();
                changes.removed.push(out.name.clone());
                false
            } else {
                true
            }
        });
        let mut used: Vec<crtc::Handle> = self
            .outputs
            .iter()
            .map(|out| out.crtc)
            .chain(leased_crtcs.iter().copied())
            .collect();
        for handle in resources.connectors() {
            if self.outputs.iter().any(|out| out.connector == *handle) {
                continue;
            }
            let info = match self.drm.get_connector(*handle, true) {
                Ok(info) => info,
                Err(error) => {
                    eprintln!("tuna-compositor: drm: hotplug connector: {error}");
                    continue;
                }
            };
            if info.state() != connector::State::Connected {
                continue;
            }
            let name = lease::connector_name(&info);
            if lease::is_for_lease(
                &name,
                lease::non_desktop(&self.drm, *handle),
                &self.lease_names,
            ) {
                continue;
            }
            let (drm, gbm, renderer, keep_scanout_mapped) = (
                &mut self.drm,
                &self.gbm,
                self.renderer
                    .as_mut()
                    .expect("DRM renderer is unavailable during GPU recovery"),
                self.keep_scanout_mapped,
            );
            match discover_output(
                drm,
                gbm,
                renderer,
                &resources,
                &info,
                &used,
                keep_scanout_mapped,
            ) {
                Ok(Some(mut output)) => {
                    if let Some((_, protocol)) = protocol_outputs
                        .iter()
                        .find(|(connector, _)| connector == handle)
                    {
                        output.output = protocol.clone();
                    }
                    output.attach_cursor_plane(drm, gbm, &self.shared_pointer);
                    used.push(output.crtc);
                    changes.added.push(output.name.clone());
                    self.outputs.push(output);
                }
                Ok(None) => {}
                Err(error) => eprintln!("tuna-compositor: drm: hotplug connector: {error}"),
            }
        }
        if !changes.is_empty() {
            self.rollback_layout = None;
            self.connectors_changed = true;
            self.layout_generation += 1;
            self.sync_shared_outputs();
        }
        changes
    }

    /// Apply a layout (#340), all or nothing. Every new mode is tested
    /// on the hardware first: Smithay's `use_mode` makes an atomic
    /// TEST_ONLY commit with a test buffer and keeps the old mode when
    /// the kernel refuses; one refusal returns every output already
    /// switched to its previous mode. Then outputs switch off, the rest
    /// take their position, scale, rotation and mirror leader, and the
    /// primary leader moves first. The next frame commits the modes;
    /// should that commit still fail, the output returns to its old
    /// mode ([`DrmOutput::revert_failed_mode`]).
    pub fn apply_layout(
        &mut self,
        layouts: &[crate::display_config::OutputLayout],
    ) -> Result<(), String> {
        let mut plan = Vec::with_capacity(layouts.len());
        let mut prepared_hdr = Vec::new();
        for layout in layouts {
            let index = self
                .outputs
                .iter()
                .position(|o| o.name == layout.connector)
                .ok_or_else(|| format!("connector '{}' not found", layout.connector))?;
            let target = match &layout.enabled {
                None => None,
                Some(enabled) => {
                    let out = &self.outputs[index];
                    if !out.supported_color_modes().contains(&enabled.color_mode) {
                        return Err(format!(
                            "{}: color mode {} is unsupported by the native pipeline",
                            out.name, enabled.color_mode as u32
                        ));
                    }
                    let mode = match enabled.mode {
                        None => out.surface().pending_mode(),
                        Some(spec) => out
                            .modes
                            .iter()
                            .find(|(s, _)| s.equals(&spec))
                            .map(|(_, m)| *m)
                            .ok_or_else(|| {
                                format!("mode {} not available on {}", spec.id(), out.name)
                            })?,
                    };
                    let (w, h) = mode.size();
                    let size = (i32::from(w), i32::from(h)).into();
                    if enabled.color_mode == crate::display_config::ColorMode::Bt2100
                        && !out
                            .hdr_buffer
                            .as_ref()
                            .is_some_and(|buffer| buffer.fits(size))
                    {
                        prepared_hdr.push((
                            index,
                            crate::color_output::HdrBuffer::new(self.renderer_mut(), size)?,
                        ));
                    }
                    Some((enabled, mode))
                }
            };
            plan.push((index, target));
        }
        if plan.iter().all(|(_, target)| target.is_none()) {
            return Err("at least one output must stay on".into());
        }
        let previous = crate::display_config::output_layouts(&self.display_state().live_config());
        // Nothing visible changes during preflight. Test connector metadata,
        // colorspace, bit depth, mode and the real negotiated framebuffer in
        // one atomic request, then undo every staged change on any refusal.
        let mut tested = Vec::new();
        for (index, target) in &plan {
            let Some((enabled, mode)) = target else {
                continue;
            };
            let out = &mut self.outputs[*index];
            let old = out.surface().pending_mode();
            let old_color = out.color_mode;
            // Before the tests, which then see what the next frame commits.
            // The frame after it decides again, also if a test refuses.
            out.reset_vrr(vrr::Off::ModeChange);
            let was_for_lease = out.for_lease;
            out.reclaim_from_lease();
            tested.push((*index, old, old_color, was_for_lease));
            let result = out
                .stage_color_mode(enabled.color_mode)
                .and_then(|()| {
                    out.surface_mut()
                        .use_mode(*mode)
                        .map_err(|error| error.to_string())
                })
                .and_then(|()| {
                    out.surface_mut()
                        .test_next_buffer()
                        .map_err(|error| error.to_string())
                });
            if let Err(error) = result {
                for (index, old, old_color, was_for_lease) in tested.into_iter().rev() {
                    let output = &mut self.outputs[index];
                    output.for_lease = was_for_lease;
                    if let Err(rollback_error) = output.stage_color_mode(old_color).and_then(|()| {
                        output
                            .surface_mut()
                            .use_mode(old)
                            .map_err(|error| error.to_string())
                    }) {
                        eprintln!("tuna-compositor: drm: {}: rolling back tested configuration failed: {rollback_error}", output.name);
                    }
                }
                return Err(format!(
                    "{}: native configuration refused: {error}",
                    self.outputs[*index].name
                ));
            }
        }
        if self.rollback_layout.is_none() {
            self.rollback_layout = Some(previous);
        }
        for (index, buffer) in prepared_hdr {
            self.outputs[index].hdr_buffer = Some(buffer);
        }
        // Commit phase.
        for ((index, target), requested) in plan.into_iter().zip(layouts) {
            let out = &mut self.outputs[index];
            let Some((layout, mode)) = target else {
                out.switch_off();
                out.for_lease = requested.for_lease;
                continue;
            };
            let replaced = tested.iter().find(|(i, ..)| *i == index);
            out.rollback_mode = replaced.map(|(_, mode, ..)| *mode);
            out.rollback_color_mode = replaced.map(|(_, _, color, _)| *color);
            out.awaiting_configuration_commit = true;
            out.reset_cursor_plane();
            if !out.enabled {
                out.surface_mut().reset_buffers();
                if let Some(overlays) = &mut out.overlay_planes {
                    let surface = out.surface.as_ref().expect("DRM surface is available");
                    overlays.reclaim(surface);
                }
                out.pending = false;
                out.reset_scanout();
            }
            out.reset_pacing();
            out.color_mode = layout.color_mode;
            out.enabled = true;
            out.mirror_of = layout.mirror_of.clone();
            let (w, h) = mode.size();
            out.size = (i32::from(w), i32::from(h)).into();
            out.scale = crate::runtime::clamp_scale(layout.scale);
            out.loc = layout.loc;
            out.transform = if crate::orientation::transform_is_supported(layout.transform) {
                layout.transform
            } else {
                0
            };
            out.output.change_current_state(
                Some(Mode::from(mode)),
                Some(crate::orientation::smithay_transform(out.transform)),
                Some(if out.scale == 1.0 {
                    smithay::output::Scale::Integer(1)
                } else {
                    smithay::output::Scale::Fractional(out.scale)
                }),
                Some(out.loc.into()),
            );
            out.advertise_mode(mode);
            out.last_frame = None;
            out.damage_tracker = None;
        }
        // GNOME's primary monitor first: it carries the top bar and
        // paces the frame clock.
        let primary = layouts.iter().find(|l| {
            l.enabled
                .as_ref()
                .is_some_and(|e| e.primary && e.mirror_of.is_none())
        });
        if let Some(position) =
            primary.and_then(|p| self.outputs.iter().position(|o| o.name == p.connector))
        {
            let primary = self.outputs.remove(position);
            self.outputs.insert(0, primary);
        }
        // meta_monitor_manager_rebuild: every privacy screen takes the
        // setting again.
        self.privacy_step(|policy, targets| policy.rebuild(targets));
        self.layout_generation += 1;
        self.sync_shared_outputs();
        Ok(())
    }

    /// Bumped by every applied layout, reverted mode and privacy screen
    /// change: the runtime republishes the display state when it moves.
    pub fn layout_generation(&self) -> u64 {
        self.layout_generation
    }

    /// The layout the next [`take_mode_reverted`](Self::take_mode_reverted)
    /// restores, if any.
    pub fn layout_to_restore(&self) -> Option<&[crate::display_config::OutputLayout]> {
        self.rollback_layout
            .as_deref()
            .filter(|_| self.outputs.iter().any(|out| out.mode_reverted))
    }

    /// Whether a refused commit restored an output's previous mode
    /// since the last call.
    pub fn take_mode_reverted(&mut self) -> bool {
        let mut reverted = false;
        for out in &mut self.outputs {
            reverted |= std::mem::take(&mut out.mode_reverted);
        }
        if reverted {
            if let Some(previous) = self.rollback_layout.take() {
                if let Err(error) = self.apply_layout(&previous) {
                    eprintln!(
                        "tuna-compositor: drm: restoring display configuration failed: {error}"
                    );
                }
                self.rollback_layout = None;
            }
            self.layout_generation += 1;
            self.sync_shared_outputs();
        } else if self
            .outputs
            .iter()
            .all(|out| !out.awaiting_configuration_commit)
        {
            self.rollback_layout = None;
        }
        reverted
    }

    /// The earliest refresh-rate cap on an enabled output, if any
    /// ([`DrmOutput::paced_until`]).
    pub fn paced_until(&self) -> Option<std::time::Instant> {
        self.outputs
            .iter()
            .filter(|out| out.enabled)
            .filter_map(|out| out.paced_until)
            .min()
    }

    pub fn configuration_pending(&self) -> bool {
        self.outputs
            .iter()
            .any(|out| out.awaiting_configuration_commit || out.mode_reverted)
    }

    /// Whether a laptop lid is closed (Mutter's `lid-is-closed`), from
    /// libinput's lid switches.
    pub fn lid_closed(&self) -> bool {
        !self.closed_lids.is_empty()
    }

    pub fn take_connectors_changed(&mut self) -> bool {
        std::mem::take(&mut self.connectors_changed)
    }

    /// Whether KMS properties can be programmed now (on-seat).
    fn privacy_programmable(&self) -> bool {
        self.active && self.drm.is_active()
    }

    /// Run one privacy screen policy step over every output, then
    /// republish on change and queue the setting write it asks for.
    fn privacy_step(
        &mut self,
        step: impl FnOnce(
            &mut crate::privacy_screen::PrivacyScreens,
            &mut [privacy::Target<'_>],
        ) -> crate::privacy_screen::Outcome,
    ) {
        if !self.privacy_programmable() {
            return;
        }
        let drm = &self.drm;
        let mut targets: Vec<privacy::Target<'_>> = self
            .outputs
            .iter_mut()
            .map(|out| privacy::Target {
                drm,
                name: &out.name,
                connector: out.connector,
                active: out.enabled,
                screen: &mut out.privacy,
            })
            .collect();
        let outcome = step(&mut self.privacy, &mut targets);
        drop(targets);
        if outcome.monitors_changed {
            self.layout_generation += 1;
        }
        if let Some(value) = outcome.write_setting {
            self.privacy_write = Some(value);
        }
    }

    /// A read of `org.gnome.desktop.privacy` `privacy-screen`. Off-seat
    /// it waits for activation.
    pub fn privacy_setting_read(&mut self, value: bool) {
        if !self.privacy_programmable() {
            self.privacy_read_pending = Some(value);
            return;
        }
        self.privacy_step(|policy, targets| policy.setting_read(value, targets));
    }

    /// The setting write a hardware change asked for, once.
    pub fn take_privacy_setting_write(&mut self) -> Option<bool> {
        self.privacy_write.take()
    }

    /// Re-read every privacy screen's hw-state; returns whether any changed.
    fn privacy_refresh(&mut self) -> bool {
        let mut changed = false;
        for out in &mut self.outputs {
            changed |= privacy::refresh(&self.drm, out.connector, &mut out.privacy);
        }
        changed
    }

    /// A udev `change` of a DRM device: the kernel announces a privacy
    /// screen hw-state change (the firmware hotkey) this way, as a
    /// connector property event. An unrequested change writes the
    /// setting back (`on_kms_resources_changed`).
    pub fn on_device_changed(&mut self, device: libc::dev_t) {
        if device != self.drm.device_id() || !self.privacy_programmable() {
            return;
        }
        if self.privacy_refresh() {
            self.privacy_step(|policy, targets| policy.hardware_changed(targets));
        }
    }

    /// Activation: another VT owner may have switched the privacy
    /// screens. Re-read them, apply a setting read that arrived
    /// off-seat, and switch every screen to the setting again (mutter
    /// reprograms every output's privacy screen after
    /// `meta_onscreen_native_invalidate`).
    fn privacy_resume(&mut self) {
        let refreshed = self.privacy_programmable() && self.privacy_refresh();
        if let Some(value) = self.privacy_read_pending.take() {
            self.privacy_setting_read(value);
        }
        let generation = self.layout_generation;
        self.privacy_step(|policy, targets| policy.rebuild(targets));
        if refreshed && self.layout_generation == generation {
            self.layout_generation += 1;
        }
    }

    /// What `org.gnome.Mutter.DisplayConfig` reports (#340): every
    /// connector with its modes, and one logical monitor per lit leader
    /// with its clones. The primary leader is first.
    pub fn display_state(&self) -> crate::display_config::DisplayState {
        use crate::display_config::{DisplayState, LogicalState, MonitorState};
        let monitors = self
            .outputs
            .iter()
            .map(|out| {
                let properties = out.output.physical_properties();
                let builtin = crate::orientation::is_builtin_panel(&out.name);
                MonitorState {
                    spec: crate::monitors::MonitorSpec {
                        connector: out.name.clone(),
                        vendor: properties.make,
                        product: properties.model.clone(),
                        // Mutter's serial; the connector keeps session
                        // restore stable.
                        serial: out.name.clone(),
                    },
                    display_name: if builtin {
                        "Built-in display".to_owned()
                    } else {
                        properties.model
                    },
                    builtin,
                    width_mm: out.size_mm.0,
                    height_mm: out.size_mm.1,
                    modes: out.modes.iter().map(|(spec, _)| *spec).collect(),
                    preferred: out.preferred_mode,
                    current: out.enabled.then(|| out.current_mode_index()).flatten(),
                    color_mode: out.color_mode,
                    supported_color_modes: out.supported_color_modes().to_vec(),
                    privacy_screen: out.privacy.state(),
                    for_lease: out.for_lease,
                }
            })
            .collect();
        let logical = self
            .outputs
            .iter()
            .filter(|out| out.is_leader())
            .enumerate()
            .map(|(index, leader)| LogicalState {
                x: leader.loc.0,
                y: leader.loc.1,
                scale: leader.scale,
                transform: leader.transform,
                primary: index == 0,
                monitors: std::iter::once(leader.name.clone())
                    .chain(
                        self.outputs
                            .iter()
                            .filter(|o| {
                                o.enabled && o.mirror_of.as_deref() == Some(leader.name.as_str())
                            })
                            .map(|o| o.name.clone()),
                    )
                    .collect(),
            })
            .collect();
        DisplayState {
            serial: 0,
            monitors,
            logical,
        }
    }

    /// The monitors Mutter's colour manager registers with colord: every
    /// connector with its EDID identity and CRTC gamma size. The primary
    /// is the primary leader (`meta_monitor_is_primary`), the first lit
    /// leader as in [`Self::display_state`], not whichever output is
    /// first: a switched-off or mirroring output is never primary.
    pub fn colord_monitors(&self) -> Vec<crate::color_manager::ColordMonitor> {
        let atomic = self.drm.is_atomic();
        let primary = self
            .outputs
            .iter()
            .find(|o| o.is_leader())
            .map(|o| o.name.as_str());
        self.outputs
            .iter()
            .map(|out| crate::color_manager::ColordMonitor {
                identity: crate::edid::MonitorIdentity::new(
                    &out.name,
                    out.edid.as_deref(),
                    primary == Some(out.name.as_str()),
                    out.size_mm,
                    color::pnp_vendor_name,
                ),
                gamma_lut_size: out.color.caps(atomic).gamma_lut_size,
            })
            .collect()
    }

    /// Each connector's CRTC gamma size (calibration `GammaLutSize`).
    pub fn gamma_sizes(&self) -> Vec<(String, usize)> {
        let atomic = self.drm.is_atomic();
        self.outputs
            .iter()
            .map(|out| (out.name.clone(), out.color.caps(atomic).gamma_lut_size))
            .collect()
    }

    /// Program every lit output's white point (`update_white_point`):
    /// calibration session ramps, else the assigned profile's vcgt
    /// scaled by the Night Light `temperature` (BT.2100 outputs keep it
    /// neutral, see [`crate::color_manager::WhitePoint::update_output`]).
    /// Off-seat nothing is programmed; activation programs again. Returns
    /// whether the renderer applies Night Light to any output.
    pub fn update_white_points(
        &mut self,
        share: &crate::color_manager::ColorShare,
        temperature: u32,
    ) -> bool {
        use crate::color_manager::WhitePointUpdate;
        if !self.active || !self.drm.is_active() {
            return self.outputs.iter().any(|o| o.tint_fallback);
        }
        let atomic = self.drm.is_atomic();
        for out in &mut self.outputs {
            // do_update: an inactive monitor is not updated.
            if !out.enabled {
                continue;
            }
            let device = share.device(&out.name);
            let session = share.calibration_for(&out.name);
            let white_point = out.white_point.update_output(
                out.color_mode == crate::display_config::ColorMode::Bt2100,
                out.color.caps(atomic),
                device.as_ref().is_some_and(|d| d.assigned.is_some()),
                device.as_ref().and_then(|d| d.calibration.as_deref()),
                session.as_ref().map(Option::as_ref),
                temperature,
            );
            out.tint_fallback = white_point.renderer_night_light;
            if let WhitePointUpdate::Program(programming) = white_point.update {
                if let Err(error) = out.color.program(&self.drm, &programming) {
                    eprintln!("tuna-compositor: drm: {} white point: {error}", out.name);
                    out.white_point.invalidate();
                }
            }
        }
        self.outputs.iter().any(|o| o.enabled && o.tint_fallback)
    }

    /// Whether `output` takes Night Light in the renderer.
    pub fn tints(&self, output: &str) -> bool {
        self.outputs
            .iter()
            .any(|o| o.name == output && o.tint_fallback)
    }

    /// Only admitted native output encodings, for protocol descriptions.
    pub fn output_colour_states(&self) -> Vec<(String, crate::color_state::Params)> {
        self.outputs
            .iter()
            .map(|out| {
                (
                    out.name.clone(),
                    if out.color_mode == crate::display_config::ColorMode::Bt2100 {
                        crate::color_state::hdr_output_params()
                    } else {
                        crate::color_state::output_params()
                    },
                )
            })
            .collect()
    }

    /// The CRTC colour state as the kernel reports it, for the state
    /// file the DRM smoke proof reads (GAMMA_LUT readback).
    pub fn color_state(&self) -> Vec<serde_json::Value> {
        let atomic = self.drm.is_atomic();
        self.outputs
            .iter()
            .map(|out| {
                let caps = out.color.caps(atomic);
                let lut = out.color.read_gamma_lut(&self.drm);
                serde_json::json!({
                    "connector": out.name,
                    "gamma_lut_size": caps.gamma_lut_size,
                    "ctm": caps.ctm,
                    "edid_md5": out.edid.as_deref().map(crate::edid::md5_hex),
                    "tint_fallback": out.tint_fallback,
                    "color_mode": out.color_mode as u32,
                    "supported_color_modes": out.supported_color_modes().iter().map(|mode| *mode as u32).collect::<Vec<_>>(),
                    "scanout_format": format!("{:?}", out.surface().format()),
                    "fp16_composition": out.color_mode == crate::display_config::ColorMode::Bt2100 && out.hdr_buffer.is_some(),
                    "connector_encoding": out.connector_color.readback(&self.drm),
                    "sink_bt2020_rgb": out.connector_color.caps.edid.bt2020_rgb,
                    "sink_pq": out.connector_color.caps.edid.pq,
                    "sink_static_metadata_type1": out.connector_color.caps.edid.static_metadata_type1,
                    "gamma_lut": lut.map(|l| serde_json::json!({
                        "red": l.red, "green": l.green, "blue": l.blue,
                    })),
                })
            })
            .collect()
    }

    /// The mode each CRTC is actually set to, as the kernel reports it
    /// (`drmModeGetCrtc`): what the DRM smoke proof compares against
    /// the mode GNOME Settings asked for.
    pub fn crtc_modes(&self) -> Vec<(String, Option<String>)> {
        self.outputs
            .iter()
            .map(|out| {
                let mode = self
                    .drm
                    .get_crtc(out.crtc)
                    .ok()
                    .and_then(|info| info.mode())
                    .map(|mode| mode_spec(&mode).id());
                (out.name.clone(), mode)
            })
            .collect()
    }

    /// Output rectangles in the global logical space.
    pub fn output_rects(&self) -> Vec<Rectangle<i32, Logical>> {
        self.outputs
            .iter()
            .filter(|o| o.enabled)
            .map(|o| Rectangle::new(o.loc.into(), o.logical_size().into()))
            .collect()
    }

    /// Current pointer position (global logical space).
    /// The hidden docks' edge strips as pointer barriers, and Dash to
    /// Dock's pressure threshold (0: off).
    pub fn set_dock_barriers(
        &mut self,
        barriers: Vec<crate::dock_pressure::Barrier>,
        threshold: u32,
    ) {
        self.dock_pressure.set(barriers, threshold);
    }

    /// The outputs whose hidden dock a push revealed.
    pub fn take_dock_pressure(&mut self) -> Vec<String> {
        std::mem::take(&mut self.dock_revealed)
    }

    pub fn pointer(&self) -> Point<f64, Logical> {
        self.pointer
    }

    /// Session pause/activate from libseat.
    pub fn on_session_event(&mut self, event: SessionEvent) {
        self.corner_pressure.reset();
        match event {
            SessionEvent::PauseSession => {
                eprintln!("tuna-compositor: drm: session paused");
                self.active = false;
                // Ctrl and Alt go up on the other VT, out of our sight.
                self.vt_chord.session_paused();
                self.input.suspend();
                // While the device may still take it.
                for out in &mut self.outputs {
                    out.reset_vrr(vrr::Off::VtSwitch);
                }
                self.drm.pause();
                // Another VT owns the screen now.
                for out in &mut self.outputs {
                    out.reset_cursor_plane();
                    out.reset_scanout();
                }
            }
            SessionEvent::ActivateSession => {
                eprintln!("tuna-compositor: drm: session activated");
                // This re-adds every device.
                self.input.resume();
                // Display power saving (#355) keeps every CRTC off across
                // a VT switch: the next owner may have lit them.
                if let Err(e) = self.drm.activate(self.outputs_disabled) {
                    eprintln!("tuna-compositor: drm: activate failed: {e}");
                }
                for out in &mut self.outputs {
                    // Another VT owner may have changed connector encoding
                    // without changing EDID/capabilities. Re-read current KMS
                    // state so the retained pending HDR properties are dirty
                    // and are committed again with the next framebuffer.
                    if let Err(error) = out.surface().surface().reset_state() {
                        eprintln!(
                            "tuna-compositor: drm: {}: restoring scanout state failed: {error}",
                            out.name
                        );
                        self.wake_scanout_blocked = true;
                    }
                    if let Some(plane) = &mut out.cursor_plane {
                        plane.reclaim();
                    }
                    out.surface_mut().reset_buffers();
                    out.pending = false;
                    out.reset_pacing();
                    out.reset_scanout();
                    out.last_frame = None;
                    out.damage_tracker = None;
                    // Another VT owner may have changed the ramp
                    // (meta_onscreen_native_invalidate).
                    out.white_point.invalidate();
                    if let Some(vrr) = &mut out.vrr {
                        vrr.resumed(if out.enabled && !self.powered_off {
                            vrr::Off::CrtcUnlit
                        } else {
                            vrr::Off::OutputOff
                        });
                    }
                }
                self.active = true;
                self.privacy_resume();
                if self.sleep_reset_pending {
                    // No lease outlives the session's pause.
                    self.resume_from_sleep(&[]);
                }
            }
        }
    }

    /// Recover scanout after real system sleep, independently of VT events.
    /// The CRTCs in `leased` are their lessees'.
    pub fn resume_from_sleep(&mut self, leased: &[crtc::Handle]) {
        self.wake_scanout_blocked = true;
        if !self.active {
            // Never program KMS off-seat; retain the wake until activation.
            self.sleep_reset_pending = true;
            return;
        }
        self.sleep_reset_pending = false;
        eprintln!("tuna-compositor: drm: system wake scanout reset");
        let trace = std::env::var_os("TUNA_LOCK_TRACE").is_some();
        self.wake_event_traces = if trace { 2 } else { 0 };
        if let Err(error) = self.retire_scanout(trace, leased) {
            eprintln!("tuna-compositor: drm: wake {error}");
            // An unsuccessful reset cannot retire old kernel completions.
            // Stay masked without submitting a frame whose feedback could
            // be attached to an abandoned flip. VT activation can recover.
            self.sleep_reset_pending = true;
            return;
        }
        self.wake_scanout_blocked = false;
        if trace {
            for out in &self.outputs {
                eprintln!(
                    "tuna-compositor: drm: wake reset {} atomic={} commit_pending={} crtc={:?}",
                    out.name,
                    self.drm.is_atomic(),
                    out.surface().surface().commit_pending(),
                    self.drm.get_crtc(out.crtc),
                );
            }
        }
    }

    /// Drop pending and queued flips, turn every CRTC off and drain the
    /// completions the disable commit retired. The next frame commits the
    /// retained modes and surfaces again. The CRTCs in `leased` stay as
    /// their lessees set them.
    fn retire_scanout(&mut self, trace: bool, leased: &[crtc::Handle]) -> Result<(), String> {
        // Pending and queued flips can be lost across S3. Drop both without
        // submitting an old queued scene or claiming presentation. Ordinary
        // frame_submitted() would submit queued_fb as a side effect.
        for out in &mut self.outputs {
            for flip in out.surface_mut().discard_pending_frames() {
                flip.discarded();
            }
            out.surface_mut().reset_buffers();
            out.pending = false;
            out.reset_pacing();
            out.reset_scanout();
            out.last_frame = None;
            out.damage_tracker = None;
            out.wake_trace = trace;
            out.reset_cursor_plane();
            out.reset_vrr(vrr::Off::OutputOff);
        }
        // Reset actual connector/plane state too: an active VT does not imply
        // that the kernel restored its framebuffer.
        let count = if leased.is_empty() {
            self.reset_kms()?
        } else {
            self.clear_outputs()?
        };
        if trace {
            eprintln!("tuna-compositor: drm: wake obsolete events drained={count}");
        }
        Ok(())
    }

    /// Turn every CRTC off and drain the completions of earlier flips.
    /// The blocking disable commit has retired previous scanout. Drain
    /// its already queued completions before the first new submission.
    /// A valid modeset event can report the last vblank before submission,
    /// so its timestamp cannot identify an abandoned frame.
    fn reset_kms(&mut self) -> Result<usize, String> {
        reset_and_drain(
            &mut self.drm,
            |drm| drm.reset_state().map_err(|error| error.to_string()),
            |drm| drm.receive_events().map(|events| events.count()),
        )
    }

    /// [`reset_kms`](Self::reset_kms) for the lit outputs alone, while
    /// leases hold other CRTCs of the device.
    fn clear_outputs(&mut self) -> Result<usize, String> {
        let outputs = &self.outputs;
        reset_and_drain(
            &mut self.drm,
            |_| {
                outputs
                    .iter()
                    .filter(|out| out.enabled)
                    .try_for_each(|out| {
                        out.surface()
                            .surface()
                            .clear()
                            .map_err(|error| format!("{}: {error}", out.name))
                    })
            },
            |drm| drm.receive_events().map(|events| events.count()),
        )
    }

    /// DisplayConfig `PowerSaveMode` left on (#355): no frame is submitted
    /// until [`power_on`](Self::power_on). With `disable_outputs` every
    /// CRTC turns off, as Mutter's `meta_kms_device_disable`; off-seat the
    /// next activation does it. The CRTCs in `leased` stay on: they show
    /// their lessees' content.
    pub fn power_off(&mut self, disable_outputs: bool, leased: &[crtc::Handle]) {
        self.powered_off = true;
        if self.active {
            for out in &mut self.outputs {
                out.reset_cursor_plane();
                out.reset_vrr(vrr::Off::OutputOff);
            }
        }
        if !disable_outputs || self.outputs_disabled {
            return;
        }
        self.outputs_disabled = true;
        if !self.active {
            return;
        }
        if let Err(error) = self.retire_scanout(false, leased) {
            eprintln!("tuna-compositor: drm: power save {error}");
            // Same recovery as an unsuccessful wake reset: never attach new
            // feedback to a flip the disable may not have retired.
            self.wake_scanout_blocked = true;
            self.sleep_reset_pending = true;
        }
    }

    /// DisplayConfig `PowerSaveMode` back on (#355): every output repaints
    /// in full, and that frame modesets the CRTCs back on.
    pub fn power_on(&mut self) {
        self.powered_off = false;
        self.outputs_disabled = false;
        for out in &mut self.outputs {
            out.last_frame = None;
            out.damage_tracker = None;
        }
    }

    /// A failed wake reset/drain must not submit until recovery succeeds;
    /// display power saving submits nothing (#355).
    pub fn scanout_ready(&self) -> bool {
        self.active && !self.wake_scanout_blocked && !self.powered_off
    }

    /// Whether what every lit output scans out was drawn locked, so the
    /// lock is what stays on screen if the system sleeps now. CRTCs
    /// display power saving turned off show nothing. Another VT's or a
    /// failed reset's scanout is not ours to vouch for.
    pub fn shows_locked(&self) -> bool {
        self.active
            && !self.wake_scanout_blocked
            && (self.outputs_disabled
                || self
                    .outputs
                    .iter()
                    .filter(|out| out.enabled)
                    .all(|out| out.scanout_lock.shows_locked()))
    }

    /// Page flip completion: the output may render again, and what its
    /// frame drew has been presented.
    pub fn on_drm_event(
        &mut self,
        event: DrmEvent,
        metadata: &mut Option<DrmEventMetadata>,
    ) -> Option<PageFlip> {
        match event {
            DrmEvent::VBlank(crtc) => {
                if self.wake_event_traces != 0 {
                    self.wake_event_traces -= 1;
                    eprintln!(
                        "tuna-compositor: drm: wake pageflip crtc={crtc:?} metadata={metadata:?}",
                    );
                }
                let index = self.outputs.iter().position(|o| o.crtc == crtc)?;
                let out = &mut self.outputs[index];
                let flip = match out.surface_mut().frame_submitted() {
                    Ok(flip) => {
                        if let Some(overlays) = &mut out.overlay_planes {
                            overlays.frame_submitted();
                        }
                        flip
                    }
                    Err(e) => {
                        eprintln!("tuna-compositor: drm: frame_submitted: {e}");
                        recover_deferred_overlay_failure(
                            out.overlay_planes.as_mut(),
                            &mut out.last_frame,
                            &mut out.damage_tracker,
                            &mut self.deferred_frame_owed,
                            &e,
                        );
                        out.vrr_commit_failed(&e.to_string());
                        if let Some(renderer) = self.renderer.as_mut() {
                            let mut probe = crate::gpu_reset::RendererResetProbe::new(
                                renderer,
                                &mut self.reset_injection,
                            );
                            let lost = crate::gpu_reset::error_is_context_lost(&e);
                            if let Some(status) = self.reset_monitor.after_error(lost, &mut probe) {
                                self.pending_gpu_reset = Some(status);
                            }
                        }
                        None
                    }
                };
                out.pending = false;
                let varies = out.refresh_varies();
                if let Some(plane) = &mut out.cursor_plane {
                    plane.scanned_out();
                }
                let (time, sequence) = match metadata.as_ref() {
                    Some(meta) => (
                        match meta.time {
                            DrmEventTime::Monotonic(time) => Some(time),
                            DrmEventTime::Realtime(_) => None,
                        },
                        u64::from(meta.sequence),
                    ),
                    None => (None, 0),
                };
                let refresh = crate::frame_timing::refresh_of(&out.output);
                let flipped = std::time::Instant::now();
                let tearing = flip.as_ref().is_some_and(|flip| flip.tearing);
                let interval = out.last_flip.completed(flipped, time, tearing);
                (out.flips_at_once, out.paced_until) =
                    crate::frame_timing::pace_early_flip_interval(
                        // With variable refresh rate the interval says
                        // nothing about waiting for a vblank.
                        interval.filter(|_| !varies),
                        flipped,
                        out.render_started,
                        refresh,
                        out.flips_at_once,
                    );
                if out.flips_at_once && out.paced_until.is_some() && !out.pacing_logged {
                    out.pacing_logged = true;
                    eprintln!(
                        "tuna-compositor: drm: {} flips without waiting for vblank; frames capped at the refresh rate",
                        out.name
                    );
                }
                out.scanout_lock.flipped();
                Some(PageFlip {
                    primary: index == 0,
                    flip,
                    time,
                    sequence,
                    refresh,
                    varies,
                    shows: out.varying_roots().to_vec(),
                })
            }
            DrmEvent::Error(e) => {
                eprintln!("tuna-compositor: drm: device error: {e}");
                None
            }
        }
    }

    /// Translate one libinput event into manager inputs, handling the
    /// pieces only the hardware backend owns: relative pointer motion
    /// (accumulated, clamped) and Ctrl+Alt+F<n> VT switching (consumed).
    pub fn translate(
        &mut self,
        event: SourceEvent,
        layout: &[(Rectangle<i32, Logical>, bool)],
    ) -> Vec<ManagerInput> {
        self.note_touch_mode(&event);
        match event {
            SourceEvent::Input(record) => self.translate_record(record, layout),
            SourceEvent::DeviceAdded { id, info, tablet } => {
                // A lid switch reports its initial state only when closed.
                if info.lid_switch {
                    self.closed_lids.retain(|lid| *lid != info.sysname);
                }
                let commands = self.devices.added(id, info.clone(), &self.input_settings);
                self.input.execute(commands);
                let monitors = self.mapped_monitors();
                self.tablets.set_monitors(monitors);
                self.run_tablet_commands();
                if let Some(tablet) = tablet {
                    self.tablets.device_added(id, &info, tablet);
                    self.run_tablet_commands();
                }
                self.sync_touch_monitors();
                self.touchscreens.device_added(id, &info);
                self.recount_touch_devices();
                Vec::new()
            }
            SourceEvent::DeviceRemoved { id } => {
                self.corner_pressure.reset();
                let commands = self.devices.removed(id, &self.input_settings);
                self.tablets.device_removed(id);
                self.touchscreens.device_removed(id);
                self.input.execute(commands);
                self.recount_touch_devices();
                Vec::new()
            }
            // Drawing tablets (P-IN-05): queued for the window manager.
            SourceEvent::TabletTool(record) => {
                self.tablet_tool(record);
                Vec::new()
            }
            SourceEvent::TabletPad(record) => {
                self.tablets.pad_event(record);
                Vec::new()
            }
        }
    }

    /// [`Self::translate`] for a plain record.
    fn translate_record(
        &mut self,
        record: InputRecord,
        layout: &[(Rectangle<i32, Logical>, bool)],
    ) -> Vec<ManagerInput> {
        // The input thread recorded each of these before it sent it.
        if self.input.on_thread()
            && matches!(
                record,
                InputRecord::RelativeMotion { .. } | InputRecord::AbsoluteMotion { .. }
            )
        {
            self.shared_pointer.take_motion();
        }
        match record {
            InputRecord::RelativeMotion {
                delta,
                delta_unaccel,
                time,
                ..
            } => {
                self.relative_motion_events = self.relative_motion_events.saturating_add(1);
                if let Some(output) = self.dock_pressure.motion(self.pointer, delta, time / 1000) {
                    self.dock_revealed.push(output);
                }
                let rects = self.output_rects();
                let (attempt, corner) = self.corner_pressure.motion(
                    self.pointer,
                    delta,
                    time / 1000,
                    layout,
                    self.input_settings.right_to_left,
                    self.active && self.hot_corner_active && self.input_settings.hot_corners,
                );
                // No output to move on: the pointer stays where it was
                // instead of wandering off into space no output covers.
                if !rects.is_empty() {
                    self.pointer = clamp_to_outputs(attempt, &rects);
                }
                self.shared_pointer.set_outputs(rects);
                self.shared_pointer.resync(self.pointer);
                relative_motion_inputs(self.pointer, delta, delta_unaccel, corner, time)
            }
            // Absolute pointers span the whole desktop, unrotated: Mutter
            // maps no pointer device to a monitor (meta-seat-impl.c
            // POINTER_MOTION_ABSOLUTE).
            InputRecord::AbsoluteMotion { norm, time, .. } => {
                let pos = over_stage(norm, self.stage_extents()).into();
                // With no output lit there is nowhere to point: the pointer
                // holds, as for relative motion.
                if self.output_rects().is_empty() {
                    return Vec::new();
                }
                self.observe_motion(pos);
                vec![ManagerInput::Motion {
                    pos,
                    time: (time / 1000) as u32,
                }]
            }
            InputRecord::Key {
                keycode, pressed, ..
            } => {
                match self.vt_chord.key(keycode, pressed) {
                    VtKey::Switch(vt) => {
                        eprintln!("tuna-compositor: drm: switching to VT {vt}");
                        // The next owner may not know the property. Pausing
                        // can be too late: the session may have lost the
                        // device by then.
                        for out in &mut self.outputs {
                            out.reset_vrr(vrr::Off::VtSwitch);
                        }
                        match self.session.change_vt(vt) {
                            // The pause is another event: frames until then
                            // must not turn it on again.
                            Ok(()) => {
                                let now = std::time::Instant::now();
                                for vrr in self.outputs.iter_mut().filter_map(|o| o.vrr.as_mut()) {
                                    vrr.vt_switch_requested(now);
                                }
                            }
                            Err(e) => {
                                eprintln!("tuna-compositor: drm: change_vt({vt}): {e}");
                            }
                        }
                        return Vec::new();
                    }
                    VtKey::Swallow => return Vec::new(),
                    VtKey::Forward => {}
                }
                record.direct_input().into_iter().collect()
            }
            // Touchscreens (#345): each contact through its device's
            // monitor mapping (meta-seat-impl.c TOUCH_DOWN/TOUCH_MOTION),
            // as touch: Mutter moves no pointer for a touch. The seat
            // slot is unique across touchscreens, as Clutter's sequence.
            InputRecord::TouchDown {
                device,
                slot,
                norm,
                time,
            } => vec![ManagerInput::TouchDown {
                slot,
                pos: self.touch_position(device.id, norm),
                time: (time / 1000) as u32,
            }],
            InputRecord::TouchMotion {
                device,
                slot,
                norm,
                time,
            } => vec![ManagerInput::TouchMotion {
                slot,
                pos: self.touch_position(device.id, norm),
                time: (time / 1000) as u32,
            }],
            record => record.direct_input().into_iter().collect(),
        }
    }

    /// An absolute position the pointer moved to (touch or absolute
    /// pointer): hot-corner pressure and the drawn cursor follow it.
    fn observe_motion(&mut self, pos: Point<f64, Logical>) {
        self.corner_pressure.observe_position(pos);
        self.pointer = pos;
        self.shared_pointer.resync(pos);
    }

    /// The touchscreens' monitors, retaken when the layout moved.
    fn sync_touch_monitors(&mut self) {
        let generation = self.layout_generation;
        if !self.touchscreens.monitors_current(generation) {
            let monitors = self.mapped_monitors();
            self.touchscreens.set_monitors(generation, monitors);
        }
    }

    /// Mutter's stage extents (`meta_viewport_info_get_extents`).
    fn stage_extents(&mut self) -> (f64, f64) {
        self.sync_touch_monitors();
        self.touchscreens.stage()
    }

    /// Where a touch contact lands: its touchscreen's mapping, or the
    /// whole desktop for a device the mapper does not know.
    fn touch_position(&mut self, id: DeviceId, norm: (f64, f64)) -> Point<f64, Logical> {
        self.sync_touch_monitors();
        self.touchscreens.position(id, norm).unwrap_or(self.pointer)
    }

    /// GNOME's touchpad and mouse settings on every device, now and as
    /// devices arrive (#60).
    /// Count native relative delivery without recording movement or input text.
    pub fn relative_motion_events(&self) -> u64 {
        self.relative_motion_events
    }

    pub fn set_hot_corner_active(&mut self, active: bool) {
        self.hot_corner_active = active;
        if !active {
            self.corner_pressure.reset();
        }
    }

    pub fn apply_input_settings(&mut self, settings: &tuna_shell_control::InputSettings) {
        if self.input_settings.hot_corners != settings.hot_corners
            || self.input_settings.right_to_left != settings.right_to_left
        {
            self.corner_pressure.reset();
        }
        self.input_settings = settings.clone();
        let commands = self.devices.configure(settings);
        self.input.execute(commands);
    }

    /// The seat's touch-mode state (#349).
    pub fn touch_mode(&self) -> crate::osk::TouchMode {
        self.touch_mode
    }

    /// Follow mutter's tablet-mode switch and GNOME's
    /// `last-device-changed`, which skips keyboards.
    fn note_touch_mode(&mut self, event: &SourceEvent) {
        use smithay::backend::input::{Switch, SwitchState};
        let touchscreen = match event {
            SourceEvent::Input(InputRecord::SwitchToggle {
                sysname,
                switch,
                state,
                ..
            }) => {
                let on = *state == SwitchState::On;
                match switch {
                    Some(Switch::TabletMode) => self.touch_mode.tablet_mode = on,
                    Some(Switch::Lid) => {
                        self.closed_lids.retain(|lid| lid != sysname);
                        if on {
                            self.closed_lids.push(sysname.clone());
                        }
                    }
                    _ => {}
                }
                None
            }
            SourceEvent::Input(record) => record.device().map(|device| device.touch),
            SourceEvent::TabletTool(record) => record.used_device().map(|device| device.touch),
            _ => None,
        };
        if let Some(touchscreen) = touchscreen {
            self.touch_mode.last_touchscreen = touchscreen;
        }
    }

    /// Recount the device classes mutter's `update_touch_mode` reads.
    fn recount_touch_devices(&mut self) {
        self.touch_mode.has_touchscreen = self.devices.any(|info| info.touch);
        self.touch_mode.has_pointer = self.devices.any(|info| info.pointer);
        self.touch_mode.has_tablet_switch = self.devices.any(|info| info.tablet_mode_switch);
    }

    /// The seat keyboard's LED state now: lit on every keyboard when it
    /// changed.
    pub fn sync_keyboard_leds(&mut self, state: Option<smithay::input::keyboard::LedState>) {
        let commands = self.devices.sync_leds(state);
        self.input.execute(commands);
    }

    /// Live libinput state for every tracked device (#343), see
    /// [`libinput::device_state`]. With libinput on its own thread, what that
    /// last sent: a device it has not yet reported is left out.
    pub fn input_device_states(&self) -> Vec<serde_json::Value> {
        self.devices
            .ids()
            .filter_map(|id| self.input.device_state(id))
            .collect()
    }

    /// The lit logical monitors as the input mapper matches them: the
    /// DisplayConfig identity (vendor, product, the connector as serial),
    /// physical size, desktop rectangle, transform, mode size and
    /// whether it is the built-in panel.
    fn mapped_monitors(&self) -> Vec<crate::input_mapper::Monitor> {
        self.outputs
            .iter()
            .filter(|out| out.is_leader())
            .map(|out| {
                let properties = out.output.physical_properties();
                let (w, h) = out.logical_size();
                crate::input_mapper::Monitor {
                    connector: out.name.clone(),
                    vendor: properties.make,
                    product: properties.model,
                    serial: out.name.clone(),
                    width_mm: out.size_mm.0,
                    height_mm: out.size_mm.1,
                    rect: Rectangle::new(out.loc.into(), (w, h).into()),
                    transform: out.transform,
                    mode: (out.size.w, out.size.h),
                    builtin: crate::orientation::is_builtin_panel(&out.name),
                }
            })
            .collect()
    }

    fn tablet_tool(&mut self, record: input_event::ToolRecord) {
        let monitors = self.mapped_monitors();
        self.tablets.set_monitors(monitors);
        self.run_tablet_commands();
        self.tablets.tool_event(record);
        self.run_tablet_commands();
    }

    /// Apply the settings the tablets just resolved.
    fn run_tablet_commands(&mut self) {
        let commands = self.tablets.take_commands();
        self.input.execute(commands);
    }

    /// Tablet events the last libinput dispatch produced, in order.
    pub fn take_tablet_events(&mut self) -> Vec<crate::tablet::TabletEvent> {
        self.tablets.take_events()
    }

    /// The hardware tablets and pads (pad OSD requests and labels).
    pub fn tablets(&mut self) -> &mut tablet::Tablets {
        &mut self.tablets
    }

    /// The tablet, stylus, pad and touchscreen settings paths to read.
    pub(crate) fn peripheral_settings_wanted(
        &self,
    ) -> std::collections::BTreeSet<(crate::tablet_settings::Kind, String)> {
        let mut wanted = self.tablets.wanted();
        wanted.extend(self.touchscreens.wanted());
        wanted
    }

    /// Apply a completed tablet and touchscreen settings read.
    pub(crate) fn set_peripheral_settings(
        &mut self,
        mut snapshot: crate::tablet_settings::Snapshot,
    ) {
        self.sync_touch_monitors();
        self.touchscreens
            .set_outputs(std::mem::take(&mut snapshot.touchscreens));
        let monitors = self.mapped_monitors();
        self.tablets.set_monitors(monitors);
        self.run_tablet_commands();
        self.tablets.set_settings(snapshot);
        self.run_tablet_commands();
    }

    /// Touchscreens for the compositor state file.
    pub fn touchscreens_introspect(&self) -> serde_json::Value {
        self.touchscreens.introspect()
    }

    /// Tablets and pads for the compositor state file, with the calibration
    /// libinput reports, as [`Self::input_device_states`] has it.
    pub fn tablets_introspect(&self, locked: bool) -> serde_json::Value {
        self.tablets
            .introspect(|id| self.input.calibration(id), locked)
    }

    /// Move the drawn cursor to where the window manager put the pointer.
    pub fn set_pointer(&mut self, pos: Point<f64, Logical>) {
        if pos != self.pointer {
            self.corner_pressure.observe_position(pos);
        }
        self.pointer = pos;
        self.shared_pointer.resync(pos);
        if !self.active {
            return;
        }
        // On the plane a move needs no repaint (#1931).
        for out in &mut self.outputs {
            let rect = Rectangle::new(out.loc.into(), out.logical_size().into()).to_f64();
            if let Some(plane) = &mut out.cursor_plane {
                plane.track(rect.contains(pos).then_some(pos));
            }
        }
    }

    /// Each output's cursor plane for the state file, `None` without
    /// `TUNA_HW_CURSOR=1`. `locked` leaves the positions out.
    pub fn cursor_planes(&self, locked: bool) -> Option<Vec<serde_json::Value>> {
        let planes: Vec<_> = self
            .outputs
            .iter()
            .filter_map(|out| out.cursor_plane.as_ref())
            .map(|plane| plane.snapshot(locked))
            .collect();
        (!planes.is_empty()).then_some(planes)
    }

    /// Whether the device can flip without waiting for a vblank through the
    /// KMS API in use (#2660).
    pub fn async_page_flips(&self) -> bool {
        use smithay::reexports::drm::{Device, DriverCapability};
        let capability = if self.drm.is_atomic() {
            DriverCapability::AtomicASyncPageFlip
        } else {
            DriverCapability::ASyncPageFlip
        };
        matches!(self.drm.get_driver_capability(capability), Ok(1))
    }

    /// Each output's direct scanout for the state file, `None` without
    /// `TUNA_DIRECT_SCANOUT=1`. `feedback`: clients can hear of its tranche.
    pub fn direct_scanout(&self, feedback: bool) -> Option<Vec<serde_json::Value>> {
        let outputs: Vec<_> = self
            .outputs
            .iter()
            .filter_map(|out| out.direct_scanout.as_ref())
            .map(|direct| direct.snapshot(feedback))
            .collect();
        (!outputs.is_empty()).then_some(outputs)
    }

    /// Whether a deferred flip failed inside `on_drm_event` (`frame_submitted()`),
    /// requiring a repaint on the next tick.
    pub fn take_frame_owed(&mut self) -> bool {
        std::mem::take(&mut self.deferred_frame_owed)
    }

    /// Each output's overlay planes for the state file, `None` without
    /// `TUNA_OVERLAY_PLANES=1`.
    pub fn overlay_planes(&self) -> Option<Vec<serde_json::Value>> {
        let outputs: Vec<_> = self
            .outputs
            .iter()
            .filter_map(|out| out.overlay_planes.as_ref())
            .map(|overlays| overlays.snapshot())
            .collect();
        (!outputs.is_empty()).then_some(outputs)
    }

    /// Each output's variable refresh rate for the state file, `None`
    /// without `TUNA_VRR=1`.
    pub fn vrr(&self) -> Option<Vec<serde_json::Value>> {
        let outputs: Vec<_> = self
            .outputs
            .iter()
            .filter_map(|out| out.vrr.as_ref())
            .map(|vrr| vrr.snapshot())
            .collect();
        (!outputs.is_empty()).then_some(outputs)
    }

    /// The outputs whose refresh interval varies now (#2659).
    pub fn varying(&self) -> crate::frame_timing::Varying {
        crate::frame_timing::Varying {
            primary: self.outputs.first().is_some_and(|o| o.refresh_varies()),
            shown: self
                .outputs
                .iter()
                .flat_map(|out| out.varying_roots())
                .cloned()
                .collect(),
        }
    }

    /// A pointer lock/confine, session lock or input capture began or
    /// ended: the input thread moves no cursor while this is set.
    pub fn set_pointer_constrained(&self, constrained: bool) {
        self.shared_pointer.set_constrained(constrained);
    }

    fn sync_shared_outputs(&self) {
        self.shared_pointer.set_outputs(self.output_rects());
    }
}

/// Recover overlay state and force a full repaint when a deferred
/// `frame_submitted()` -> `submit()` fails after `queue_buffer_with_overlays`
/// already skipped placed elements from the primary composite.
fn recover_deferred_overlay_failure<
    Fb: AsRef<smithay::reexports::drm::control::framebuffer::Handle>,
>(
    overlay_planes: Option<&mut overlay_planes::OverlayPlanes<Fb>>,
    last_frame: &mut Option<crate::native_repaint::FrameSignature>,
    damage_tracker: &mut Option<smithay::backend::renderer::damage::OutputDamageTracker>,
    frame_owed: &mut bool,
    error: &direct_scanout::SurfaceError,
) {
    if let Some(overlays) = overlay_planes {
        let _ = overlays.deferred_commit_failed(error);
    }
    *last_frame = None;
    *damage_tracker = None;
    *frame_owed = true;
}

/// Reset KMS, then retire the completions of flips submitted before it:
/// events match an output by CRTC alone, so a stale one would complete the
/// first new frame. Returns how many were drained.
fn reset_and_drain<D>(
    device: &mut D,
    reset: impl FnOnce(&mut D) -> Result<(), String>,
    mut receive: impl FnMut(&mut D) -> std::io::Result<usize>,
) -> Result<usize, String> {
    reset(device).map_err(|error| format!("KMS reset failed: {error}"))?;
    drain_reset_events(|| receive(device)).map_err(|error| format!("event drain failed: {error}"))
}

impl Drop for DrmBackend {
    /// The cursor planes go before the CRTCs they are on.
    fn drop(&mut self) {
        for out in &mut self.outputs {
            out.reset_cursor_plane();
        }
    }
}

/// Bound nonblocking 1024-byte DRM event reads after the synchronous reset.
/// No new frames are submitted until the old queue reaches WouldBlock.
fn drain_reset_events(
    mut receive: impl FnMut() -> std::io::Result<usize>,
) -> std::io::Result<usize> {
    let mut drained = 0;
    for _ in 0..32 {
        match receive() {
            Ok(0) => return Ok(drained),
            Ok(count) => drained += count,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return Ok(drained),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::other(
        "DRM event queue did not become empty after reset",
    ))
}

#[cfg(test)]
mod wake_event_tests {
    use super::{drain_reset_events, reset_and_drain};
    use std::io::{Error, ErrorKind};

    #[derive(Default)]
    struct FakeDevice {
        /// Completions queued before the reset, then what the reset retired.
        queued: usize,
        calls: Vec<&'static str>,
    }

    #[test]
    fn a_kms_reset_retires_the_flips_submitted_before_it() {
        let mut device = FakeDevice {
            queued: 1,
            ..Default::default()
        };
        let drained = reset_and_drain(
            &mut device,
            |device| {
                device.calls.push("reset");
                device.queued += 1;
                Ok(())
            },
            |device| {
                device.calls.push("receive");
                match std::mem::take(&mut device.queued) {
                    0 => Err(Error::from(ErrorKind::WouldBlock)),
                    count => Ok(count),
                }
            },
        );
        assert_eq!(drained, Ok(2));
        assert_eq!(device.queued, 0);
        assert_eq!(device.calls, ["reset", "receive", "receive"]);
    }

    #[test]
    fn a_kms_reset_or_drain_that_fails_is_a_failed_attempt() {
        let drain = reset_and_drain(
            &mut (),
            |_| Ok(()),
            |_| Err(Error::from(ErrorKind::PermissionDenied)),
        );
        assert!(drain.is_err_and(|error| error.starts_with("event drain failed: ")));
        let mut received = 0;
        let reset = reset_and_drain(
            &mut received,
            |_| Err("busy".to_owned()),
            |received| {
                *received += 1;
                Ok(0)
            },
        );
        assert_eq!(reset, Err("KMS reset failed: busy".to_owned()));
        assert_eq!(received, 0);
    }

    #[test]
    fn old_completions_are_drained_before_new_submission() {
        let mut reads = [
            Ok(2),
            Err(Error::from(ErrorKind::Interrupted)),
            Ok(1),
            Err(Error::from(ErrorKind::WouldBlock)),
        ]
        .into_iter();
        assert_eq!(drain_reset_events(|| reads.next().unwrap()).unwrap(), 3);
        assert!(reads.next().is_none());
    }

    #[test]
    fn unbounded_or_failed_drain_never_qualifies_as_empty() {
        let mut calls = 0;
        assert!(drain_reset_events(|| {
            calls += 1;
            Ok(1)
        })
        .is_err());
        assert_eq!(calls, 32);
        assert_eq!(
            drain_reset_events(|| Err(Error::from(ErrorKind::PermissionDenied)))
                .unwrap_err()
                .kind(),
            ErrorKind::PermissionDenied
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `/sys/class/drm` with these entries, as the kernel lays it out.
    fn sys_drm(entries: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for entry in entries {
            std::fs::create_dir(dir.path().join(entry)).unwrap();
        }
        dir
    }

    fn cards(names: &[&str]) -> Vec<std::path::PathBuf> {
        names
            .iter()
            .map(|name| std::path::Path::new("/dev/dri").join(name))
            .collect()
    }

    #[test]
    fn a_render_only_card_is_passed_over() {
        // Apple Silicon: the GPU sorts first and has no connector.
        let sys = sys_drm(&["card0", "card1", "card1-eDP-1", "renderD128"]);
        assert_eq!(
            display_card(&cards(&["card0", "card1"]), sys.path()),
            Some("/dev/dri/card1".into())
        );
    }

    #[test]
    fn the_first_card_with_a_connector_wins() {
        let sys = sys_drm(&["card0", "card0-eDP-1", "card1", "card1-DP-1"]);
        assert_eq!(
            display_card(&cards(&["card0", "card1"]), sys.path()),
            Some("/dev/dri/card0".into())
        );
    }

    #[test]
    fn one_cards_connectors_are_not_anothers() {
        // card1 must not claim card10's connector.
        let sys = sys_drm(&["card1", "card10", "card10-HDMI-A-1"]);
        assert_eq!(
            display_card(&cards(&["card1", "card10"]), sys.path()),
            Some("/dev/dri/card10".into())
        );
    }

    #[test]
    fn without_any_connector_the_first_card_is_kept() {
        let sys = sys_drm(&["card0"]);
        assert_eq!(
            display_card(&cards(&["card0"]), sys.path()),
            Some("/dev/dri/card0".into())
        );
        assert_eq!(display_card(&[], sys.path()), None);
    }

    #[test]
    fn a_robust_context_skips_the_plain_attempt() {
        let context = robust_or_plain_context(
            || Ok::<_, String>("robust"),
            || panic!("the plain context must not be tried"),
        );
        assert_eq!(context, Ok("robust"));
    }

    #[test]
    fn a_refused_robust_context_falls_back_to_a_plain_one() {
        let context = robust_or_plain_context(|| Err("bad attribute"), || Ok("plain"));
        assert_eq!(context, Ok("plain"));
    }

    #[test]
    fn the_plain_context_error_is_returned_when_both_fail() {
        let context =
            robust_or_plain_context(|| Err::<(), _>("bad attribute"), || Err("no memory"));
        assert_eq!(context, Err("no memory"));
    }

    #[test]
    fn function_keys_map_to_vts() {
        assert_eq!(vt_for_key(KEY_F1), Some(1));
        assert_eq!(vt_for_key(KEY_F10), Some(10));
        assert_eq!(vt_for_key(KEY_F11), Some(11));
        assert_eq!(vt_for_key(KEY_F12), Some(12));
        assert_eq!(vt_for_key(30), None);
    }

    const KEY_F2: u32 = KEY_F1 + 1;
    const KEY_F3: u32 = KEY_F1 + 2;

    #[test]
    fn ctrl_alt_function_key_switches_and_swallows_its_release() {
        let mut chord = VtChord::default();
        assert_eq!(chord.key(KEY_LEFTCTRL, true), VtKey::Forward);
        assert_eq!(chord.key(KEY_LEFTALT, true), VtKey::Forward);
        assert_eq!(chord.key(KEY_F3, true), VtKey::Switch(3));
        // The client saw no press, so it gets no release either.
        assert_eq!(chord.key(KEY_F3, false), VtKey::Swallow);
        assert_eq!(chord.key(KEY_LEFTALT, false), VtKey::Forward);
        assert_eq!(chord.key(KEY_LEFTCTRL, false), VtKey::Forward);
        // A plain F3 afterwards is the client's, press and release.
        assert_eq!(chord.key(KEY_F3, true), VtKey::Forward);
        assert_eq!(chord.key(KEY_F3, false), VtKey::Forward);
    }

    #[test]
    fn the_chord_needs_both_ctrl_and_alt() {
        let mut chord = VtChord::default();
        chord.key(KEY_RIGHTCTRL, true);
        assert_eq!(chord.key(KEY_F2, true), VtKey::Forward);
        assert_eq!(chord.key(KEY_F2, false), VtKey::Forward);
        chord.key(KEY_RIGHTCTRL, false);
        chord.key(KEY_RIGHTALT, true);
        assert_eq!(chord.key(KEY_F2, true), VtKey::Forward);
        chord.key(KEY_RIGHTCTRL, true);
        // Right-hand modifiers count as GNOME's <Primary><Alt>.
        assert_eq!(chord.key(KEY_F12, true), VtKey::Switch(12));
        // Not a function key: no VT, the key goes on.
        assert_eq!(chord.key(30, true), VtKey::Forward);
    }

    #[test]
    fn releasing_one_of_two_ctrl_keys_keeps_the_chord() {
        let mut chord = VtChord::default();
        chord.key(KEY_LEFTCTRL, true);
        chord.key(KEY_RIGHTCTRL, true);
        chord.key(KEY_LEFTALT, true);
        chord.key(KEY_LEFTCTRL, false);
        assert_eq!(chord.key(KEY_F1, true), VtKey::Switch(1));
    }

    #[test]
    fn a_pause_drops_the_modifiers_released_on_the_other_vt() {
        let mut chord = VtChord::default();
        chord.key(KEY_LEFTCTRL, true);
        chord.key(KEY_LEFTALT, true);
        assert_eq!(chord.key(KEY_F3, true), VtKey::Switch(3));
        // logind pauses us; Ctrl and Alt go up on VT 3.
        chord.session_paused();
        // Back on our VT: a plain F-key is not the chord.
        assert_eq!(chord.key(KEY_F2, true), VtKey::Forward);
        assert_eq!(chord.key(KEY_F2, false), VtKey::Forward);
        // libinput's late release of the switching key is still swallowed.
        assert_eq!(chord.key(KEY_F3, false), VtKey::Swallow);
        assert_eq!(chord.key(KEY_F3, false), VtKey::Forward);
    }

    #[test]
    fn a_fresh_press_reclaims_a_switching_key_whose_release_was_lost() {
        let mut chord = VtChord::default();
        chord.key(KEY_LEFTCTRL, true);
        chord.key(KEY_LEFTALT, true);
        assert_eq!(chord.key(KEY_F3, true), VtKey::Switch(3));
        chord.session_paused();
        // The release never came (the device went away first). The next
        // plain F3 and its release are the client's, never half-swallowed.
        assert_eq!(chord.key(KEY_F3, true), VtKey::Forward);
        assert_eq!(chord.key(KEY_F3, false), VtKey::Forward);
    }

    #[test]
    fn repeated_round_trips_never_latch_the_chord() {
        let mut chord = VtChord::default();
        for _ in 0..5 {
            chord.key(KEY_LEFTCTRL, true);
            chord.key(KEY_LEFTALT, true);
            assert_eq!(chord.key(KEY_F3, true), VtKey::Switch(3));
            chord.session_paused();
            // Back again: libinput's suspend releases arrive late.
            assert_eq!(chord.key(KEY_F3, false), VtKey::Swallow);
            chord.key(KEY_LEFTALT, false);
            chord.key(KEY_LEFTCTRL, false);
            assert_eq!(chord.key(KEY_F2, true), VtKey::Forward);
            assert_eq!(chord.key(KEY_F2, false), VtKey::Forward);
        }
    }

    #[test]
    fn pointer_clamps_into_the_output_union() {
        let outputs = [
            Rectangle::new((0, 0).into(), (1920, 1080).into()),
            Rectangle::new((1920, 0).into(), (1280, 800).into()),
        ];
        let inside: Point<f64, Logical> = (2000.0, 100.0).into();
        assert_eq!(clamp_to_outputs(inside, &outputs), inside);
        // Below the shorter right-hand output: pulled up onto it.
        let below = clamp_to_outputs((2500.0, 1000.0).into(), &outputs);
        assert_eq!(below, (2500.0, 799.0).into());
        // Far left: onto the left edge of the first output.
        let left = clamp_to_outputs((-50.0, 10.0).into(), &outputs);
        assert_eq!(left, (0.0, 10.0).into());
    }
    #[test]
    fn sdr_scanout_opts_out_of_ten_bits_only_when_exactly_one() {
        use std::ffi::OsStr;
        assert!(prefers_ten_bit(true, None));
        assert!(prefers_ten_bit(true, Some(OsStr::new("0"))));
        assert!(!prefers_ten_bit(true, Some(OsStr::new("1"))));
        assert!(!prefers_ten_bit(false, None));
    }

    #[test]
    fn unusable_ten_bit_candidate_is_released_before_sdr_replacement() {
        use std::cell::Cell;
        struct Target<'a>(&'a Cell<usize>, bool);
        impl Drop for Target<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        let dropped = Cell::new(0);
        let mut attempts = Vec::new();
        let target = negotiate_renderable_scanout(true, |ten_bit| {
            attempts.push(ten_bit);
            if !ten_bit {
                assert_eq!(
                    dropped.get(),
                    1,
                    "old CRTC/plane claim must already be released"
                );
            }
            let candidate = Target(&dropped, ten_bit);
            if ten_bit {
                Err("negotiated framebuffer cannot be rendered".to_owned())
            } else {
                Ok(candidate)
            }
        })
        .unwrap();
        assert_eq!(attempts, [true, false]);
        assert!(
            !target.1,
            "the returned surface must actually be the SDR replacement"
        );
        drop(target);
        assert_eq!(dropped.get(), 2);
    }

    #[test]
    fn renderable_ten_bit_needs_no_fallback_and_failed_sdr_is_not_admitted() {
        let mut attempts = Vec::new();
        let target = negotiate_renderable_scanout(true, |ten_bit| {
            attempts.push(ten_bit);
            Ok(ten_bit)
        })
        .unwrap();
        assert!(target);
        assert_eq!(attempts, [true]);
        let mut attempts = Vec::new();
        let result = negotiate_renderable_scanout::<()>(true, |ten_bit| {
            attempts.push(ten_bit);
            Err(if ten_bit {
                "ten-bit probe"
            } else {
                "SDR probe"
            }
            .to_owned())
        });
        assert_eq!(result, Err("SDR probe".to_owned()));
        assert_eq!(attempts, [true, false]);
    }

    #[test]
    fn only_software_gl_keeps_scanout_buffers_mapped() {
        assert!(scanout_keep_mapped(Some(
            "llvmpipe (LLVM 20.1.2, 256 bits)"
        )));
        assert!(scanout_keep_mapped(Some("softpipe")));
        assert!(!scanout_keep_mapped(Some(
            "AMD Radeon Graphics (radeonsi, renoir, LLVM 20.1.2, DRM 3.61)"
        )));
        assert!(!scanout_keep_mapped(Some(
            "Mesa Intel(R) Graphics (ADL GT2)"
        )));
        assert!(!scanout_keep_mapped(None));
    }

    #[test]
    fn deferred_frame_submitted_error_recovers_overlays_and_marks_frame_owed() {
        use smithay::backend::allocator::{Format, Fourcc, Modifier};
        use smithay::backend::renderer::damage::OutputDamageTracker;
        use smithay::backend::renderer::Color32F;
        use smithay::reexports::drm::control::framebuffer;
        use smithay::utils::Transform;

        #[derive(Debug)]
        struct FakeFb(framebuffer::Handle);
        impl AsRef<framebuffer::Handle> for FakeFb {
            fn as_ref(&self) -> &framebuffer::Handle {
                &self.0
            }
        }

        let argb = Format {
            code: Fourcc::Argb8888,
            modifier: Modifier::Linear,
        };
        let mut overlays: overlay_planes::OverlayPlanes<FakeFb> =
            overlay_planes::OverlayPlanes::for_test(
                "DP-1",
                vec![overlay_planes::Plane {
                    id: 11,
                    formats: [argb].into_iter().collect(),
                }],
            );
        overlays.queued(
            vec![overlay_planes::Placement {
                element: 0,
                plane: 11,
            }],
            vec![(0, 11, argb)],
            vec![(1, overlay_planes::Reason::NoFreePlane)],
        );

        let mut last_frame = Some(crate::native_repaint::FrameSignature {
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
            dimmed: Vec::new(),
            groups: Vec::new(),
        });
        let mut damage_tracker = Some(OutputDamageTracker::new(
            (1280, 800),
            1.0,
            Transform::Normal,
        ));
        let mut frame_owed = false;
        let err =
            direct_scanout::SurfaceError::GbmError(std::io::Error::from_raw_os_error(libc::EINVAL));

        super::recover_deferred_overlay_failure(
            Some(&mut overlays),
            &mut last_frame,
            &mut damage_tracker,
            &mut frame_owed,
            &err,
        );

        assert!(frame_owed);
        assert!(last_frame.is_none());
        assert!(damage_tracker.is_none());
        let snap = overlays.snapshot();
        assert_eq!(snap["in_use"], false);
        assert_eq!(
            snap["composited"],
            serde_json::json!([
                {"element": 0, "reason": "Refused"},
                {"element": 1, "reason": "NoFreePlane"},
            ])
        );
    }
}
