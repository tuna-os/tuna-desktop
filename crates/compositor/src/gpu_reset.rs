//! GPU reset detection, teardown helpers, and recovery state tracking
//! (Mutter !5247).
//!
//! Compositors built on GLES/EGL recover from kernel GPU hangs or power-loss
//! context resets without ending the session or dropping client windows:
//! 1. Request `EGL_LOSE_CONTEXT_ON_RESET_EXT` at context creation (Smithay).
//! 2. Poll `glGetGraphicsResetStatus` once per rendered frame (or failed
//!    swap/draw) when supported — zero GL/EGL calls on idle ticks.
//! 3. Tear down backend GL/EGL/GBM/DRM scanout objects, clear compositor
//!    offscreen/snapshot caches, invalidate every mapped surface tree's
//!    imported textures (`invalidate_on_context_loss`), force an immediate
//!    full repaint, and send `wl_surface.frame` callbacks plus pacing updates
//!    for every mapped surface while preserving the session lock.

use std::time::{Duration, Instant};

use smithay::backend::egl::EGLError;
use smithay::backend::renderer::gles::{GlesError, GraphicsResetStatus};
use smithay::backend::renderer::utils::RendererSurfaceStateUserData;
use smithay::backend::SwapBuffersError;
use smithay::desktop::utils::send_frames_surface_tree;
use smithay::input::pointer::CursorImageStatus;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::{with_surface_tree_downward, TraversalAction};

use crate::windows::WindowManager;
use crate::State;

/// Opt-in proof control file path for injecting a GPU reset sequence in
/// [`Runtime`](crate::runtime::Runtime) tests/proofs when
/// `TUNA_COMPOSITOR_STATE` is active.
pub const PROOF_RESET_FILE_ENV: &str = "TUNA_PROOF_GPU_RESET_FILE";

const BASE_RETRY_DELAY: Duration = Duration::from_millis(50);
const MAX_RETRY_SHIFT: u32 = 4;
const MAX_RECOVERY_FAILURES: u32 = 20;

/// What triggered a GPU reset recovery pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetTrigger {
    Guilty,
    Innocent,
    Unknown,
    ContextLost,
    Proof,
}

impl ResetTrigger {
    pub fn from_gles_status(status: GraphicsResetStatus) -> Option<Self> {
        match status {
            GraphicsResetStatus::NoError => None,
            GraphicsResetStatus::Guilty => Some(Self::Guilty),
            GraphicsResetStatus::Innocent => Some(Self::Innocent),
            GraphicsResetStatus::Unknown => Some(Self::Unknown),
        }
    }

    pub fn from_gles_error(error: &GlesError) -> Option<Self> {
        match error {
            GlesError::ContextActivationError(make_current)
                if matches!(make_current.egl_error(), EGLError::ContextLost) =>
            {
                Some(Self::ContextLost)
            }
            _ => None,
        }
    }

    pub fn from_swap_error(error: &SwapBuffersError) -> Option<Self> {
        match error {
            SwapBuffersError::ContextLost(_) => Some(Self::ContextLost),
            SwapBuffersError::TemporaryFailure(_) | SwapBuffersError::AlreadySwapped => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Guilty => "guilty",
            Self::Innocent => "innocent",
            Self::Unknown => "unknown",
            Self::ContextLost => "context_lost",
            Self::Proof => "proof",
        }
    }
}

/// Tracks robustness capability, recovery progress, retry backoff, and
/// state-snapshot reporting across GPU resets.
#[derive(Debug, Clone)]
pub struct GpuResetState {
    robust_context: bool,
    reset_status_supported: bool,
    reset_count: u64,
    last_status: Option<&'static str>,
    locked_during_last_reset: bool,
    force_full_repaint: bool,
    consecutive_failures: u32,
    next_retry_at: Option<Instant>,
    pending_trigger: Option<ResetTrigger>,
}

impl GpuResetState {
    pub fn new(robust_context: bool, reset_status_supported: bool) -> Self {
        Self {
            robust_context,
            reset_status_supported,
            reset_count: 0,
            last_status: None,
            locked_during_last_reset: false,
            force_full_repaint: false,
            consecutive_failures: 0,
            next_retry_at: None,
            pending_trigger: None,
        }
    }

    pub fn set_capabilities(&mut self, robust_context: bool, reset_status_supported: bool) {
        self.robust_context = robust_context;
        self.reset_status_supported = reset_status_supported;
    }

    pub fn note_trigger(&mut self, trigger: ResetTrigger) {
        if self.pending_trigger.is_none() {
            self.pending_trigger = Some(trigger);
        }
    }

    pub fn is_pending(&self) -> bool {
        self.pending_trigger.is_some()
    }

    pub fn pending_trigger(&self) -> Option<ResetTrigger> {
        self.pending_trigger
    }

    pub fn retry_due(&self, now: Instant) -> bool {
        self.pending_trigger.is_some() && self.next_retry_at.is_none_or(|due| now >= due)
    }

    pub fn retry_deadline(&self) -> Option<Instant> {
        self.pending_trigger.and(self.next_retry_at)
    }

    pub fn record_success(
        &mut self,
        trigger: ResetTrigger,
        locked: bool,
        robust_context: bool,
        reset_status_supported: bool,
    ) {
        self.robust_context = robust_context;
        self.reset_status_supported = reset_status_supported;
        self.reset_count = self.reset_count.saturating_add(1);
        self.last_status = Some(trigger.as_str());
        self.locked_during_last_reset = locked;
        self.force_full_repaint = true;
        self.consecutive_failures = 0;
        self.next_retry_at = None;
        self.pending_trigger = None;
    }

    pub fn record_failure(&mut self, now: Instant) -> Result<Duration, &'static str> {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        if self.consecutive_failures >= MAX_RECOVERY_FAILURES {
            return Err("GPU reset recovery failed repeatedly");
        }
        let delay = retry_backoff(self.consecutive_failures);
        self.next_retry_at = Some(now + delay);
        Ok(delay)
    }

    pub fn force_full_repaint(&self) -> bool {
        self.force_full_repaint
    }

    pub fn take_force_full_repaint(&mut self) -> bool {
        std::mem::take(&mut self.force_full_repaint)
    }

    pub fn reset_count(&self) -> u64 {
        self.reset_count
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "robust_context": self.robust_context,
            "reset_status_supported": self.reset_status_supported,
            "reset_count": self.reset_count,
            "last_status": self.last_status,
            "locked_during_last_reset": self.locked_during_last_reset,
            "pending": self.pending_trigger.is_some(),
        })
    }
}

fn retry_backoff(failures: u32) -> Duration {
    let shift = failures.saturating_sub(1).min(MAX_RETRY_SHIFT);
    BASE_RETRY_DELAY.saturating_mul(1u32 << shift)
}

/// Every mapped surface root across the desktop, lock screen, popups,
/// dnd icon, pointer/tablet cursors, and X11 windows.
pub fn mapped_surface_roots(state: &State, manager: &WindowManager) -> Vec<WlSurface> {
    let mut roots = crate::frame_timing::frame_roots(state, manager);
    for status in state.tablet_cursor_images.values() {
        if let CursorImageStatus::Surface(surface) = status {
            if !roots.contains(surface) {
                roots.push(surface.clone());
            }
        }
    }
    roots
}

/// Clears all imported GL textures and seen-commit markers on every mapped
/// surface (and subsurface) so the new GL context re-imports cleanly on next draw.
pub fn invalidate_surface_trees(state: &State, manager: &WindowManager) {
    for root in mapped_surface_roots(state, manager) {
        with_surface_tree_downward(
            &root,
            (),
            |_, _, _| TraversalAction::DoChildren(()),
            |_, states, _| {
                if let Some(data) = states.data_map.get::<RendererSurfaceStateUserData>() {
                    data.lock().unwrap().invalidate_on_context_loss();
                }
            },
            |_, _, _| true,
        );
    }
}

/// Delivers immediate zero-delay `wl_surface.frame` callbacks and refreshes
/// commit/FIFO pacing cycles on every mapped surface after a GPU reset.
pub fn force_mapped_frame_callbacks(state: &mut State, manager: &WindowManager) {
    let time_mono = state.presentation_now();
    let time = Duration::from(time_mono);
    let roots = mapped_surface_roots(state, manager);
    if let Some(output) = state.primary_output() {
        for surface in &roots {
            send_frames_surface_tree(surface, &output, time, Some(Duration::ZERO), |_, _| {
                Some(output.clone())
            });
        }
        let refresh = crate::frame_timing::refresh_of(&output);
        state.refresh_cycle(&roots, time_mono, refresh);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_reset_trigger_maps_gles_status_and_errors() {
        assert_eq!(
            ResetTrigger::from_gles_status(GraphicsResetStatus::NoError),
            None
        );
        assert_eq!(
            ResetTrigger::from_gles_status(GraphicsResetStatus::Guilty),
            Some(ResetTrigger::Guilty)
        );
        assert_eq!(
            ResetTrigger::from_gles_status(GraphicsResetStatus::Innocent),
            Some(ResetTrigger::Innocent)
        );
        assert_eq!(
            ResetTrigger::from_gles_status(GraphicsResetStatus::Unknown),
            Some(ResetTrigger::Unknown)
        );

        let context_lost = GlesError::ContextActivationError(EGLError::ContextLost.into());
        assert_eq!(
            ResetTrigger::from_gles_error(&context_lost),
            Some(ResetTrigger::ContextLost)
        );
        let shader_err = GlesError::ShaderCompileError;
        assert_eq!(ResetTrigger::from_gles_error(&shader_err), None);

        let swap_lost = SwapBuffersError::ContextLost(Box::new(EGLError::ContextLost));
        assert_eq!(
            ResetTrigger::from_swap_error(&swap_lost),
            Some(ResetTrigger::ContextLost)
        );
        let swap_temp = SwapBuffersError::AlreadySwapped;
        assert_eq!(ResetTrigger::from_swap_error(&swap_temp), None);
    }

    #[test]
    fn gpu_reset_state_backoff_caps_and_bounds_failures() {
        let mut tracker = GpuResetState::new(true, true);
        let start = Instant::now();
        tracker.note_trigger(ResetTrigger::Guilty);
        assert!(tracker.is_pending());
        assert!(tracker.retry_due(start));

        let delays: Vec<u128> = (0..6)
            .map(|i| {
                tracker
                    .record_failure(start + Duration::from_secs(i))
                    .unwrap()
                    .as_millis()
            })
            .collect();
        assert_eq!(delays, vec![50, 100, 200, 400, 800, 800]);
        assert!(tracker.is_pending());
        assert!(tracker.retry_deadline().is_some());

        tracker.record_success(ResetTrigger::Guilty, true, true, true);
        assert!(!tracker.is_pending());
        assert_eq!(tracker.reset_count(), 1);
        assert!(tracker.take_force_full_repaint());
        assert!(!tracker.take_force_full_repaint());
        assert_eq!(tracker.to_json()["locked_during_last_reset"], true);
        assert_eq!(tracker.to_json()["last_status"], "guilty");

        tracker.note_trigger(ResetTrigger::ContextLost);
        for _ in 1..MAX_RECOVERY_FAILURES {
            assert!(tracker.record_failure(start).is_ok());
        }
        assert!(tracker.record_failure(start).is_err());
    }
}
