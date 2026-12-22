use std::ffi::OsStr;
use std::path::Path;
use std::time::{Duration, Instant};

/// Result of `glGetGraphicsResetStatus`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResetStatus {
    None,
    Guilty,
    Innocent,
    Unknown,
}

impl ResetStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Guilty => "guilty",
            Self::Innocent => "innocent",
            Self::Unknown => "unknown",
        }
    }

    fn indicates_reset(self) -> bool {
        self != Self::None
    }
}

/// A small seam around the GL reset-status query for deterministic tests.
pub trait ResetStatusProbe {
    fn reset_status(&mut self) -> ResetStatus;
}

#[derive(Debug, Default)]
pub struct RecoveryFrameGate {
    lock_only: bool,
}

impl RecoveryFrameGate {
    pub fn recovered(&mut self, was_locked: bool) {
        self.lock_only = was_locked;
    }

    pub fn is_locked(&self, currently_locked: bool) -> bool {
        self.lock_only || currently_locked
    }

    pub fn submitted(&mut self) {
        self.lock_only = false;
    }
}

/// Polls only contexts created with EGL robustness and reports a reset once.
#[derive(Debug)]
pub struct ResetMonitor {
    robust: bool,
    reported: bool,
}

impl ResetMonitor {
    pub fn new(robust: bool) -> Self {
        Self {
            robust,
            reported: false,
        }
    }

    pub fn robust(&self) -> bool {
        self.robust
    }

    pub fn after_frame(&mut self, probe: &mut impl ResetStatusProbe) -> Option<ResetStatus> {
        if !self.robust || self.reported {
            return None;
        }
        self.report(probe.reset_status())
    }

    /// A reported context-loss error is sufficient to recover even when the
    /// context could not be queried.
    pub fn context_lost(&mut self, probe: &mut impl ResetStatusProbe) -> Option<ResetStatus> {
        if self.reported {
            return None;
        }
        let status = if self.robust {
            probe.reset_status()
        } else {
            ResetStatus::Unknown
        };
        self.report(if status == ResetStatus::None {
            ResetStatus::Unknown
        } else {
            status
        })
    }

    /// A frame or buffer swap failed. A lost context does not always name
    /// itself in the error, so a robust context is asked whatever failed.
    pub fn after_error(
        &mut self,
        context_lost: bool,
        probe: &mut impl ResetStatusProbe,
    ) -> Option<ResetStatus> {
        if context_lost {
            self.context_lost(probe)
        } else {
            self.after_frame(probe)
        }
    }

    pub fn rearm(&mut self, robust: bool) {
        self.robust = robust;
        self.reported = false;
    }

    fn report(&mut self, status: ResetStatus) -> Option<ResetStatus> {
        if status.indicates_reset() {
            self.reported = true;
            Some(status)
        } else {
            None
        }
    }
}

/// Whether a lost EGL context caused `error`. Its wrappers (a failed
/// activation or dmabuf binding) do not repeat the cause in their text.
pub(crate) fn error_is_context_lost(error: &(dyn std::error::Error + 'static)) -> bool {
    std::iter::successors(Some(error), |error| error.source()).any(|error| {
        matches!(
            error.downcast_ref(),
            Some(smithay::backend::egl::EGLError::ContextLost)
        )
    })
}

/// Resets one render recovers from before its result stands. A device that
/// keeps resetting must not hold the loop here.
const MAX_RECOVERIES_PER_RENDER: usize = 3;

/// Render, and after a reset recover and render again. The repaint can meet
/// a reset of its own, so its result is checked like the first one.
pub fn render_with_recovery<C, E>(
    context: &mut C,
    mut render: impl FnMut(&mut C) -> Result<(), E>,
    mut take_reset: impl FnMut(&mut C, &Result<(), E>) -> Option<ResetStatus>,
    mut recover: impl FnMut(&mut C, ResetStatus) -> Result<(), E>,
) -> Result<(), E> {
    let mut result = render(context);
    for _ in 0..MAX_RECOVERIES_PER_RENDER {
        let Some(status) = take_reset(context, &result) else {
            break;
        };
        recover(context, status)?;
        result = render(context);
    }
    result
}

/// Proof-only reset injection. It is disabled unless the compositor is
/// already publishing its private proof state file.
#[derive(Debug)]
pub struct ProofResetInjection {
    after: Option<Duration>,
    started: Instant,
    fired: bool,
}

impl ProofResetInjection {
    pub fn from_env() -> Result<Self, String> {
        Self::from_values(
            std::env::var_os("TUNA_COMPOSITOR_STATE").as_deref(),
            std::env::var_os("TUNA_PROOF_INJECT_GPU_RESET").as_deref(),
        )
    }

    /// `state` is the proof state file, `delay` the seconds to the reset.
    fn from_values(state: Option<&OsStr>, delay: Option<&OsStr>) -> Result<Self, String> {
        let publishes_state = state.is_some_and(|path| Path::new(path).is_absolute());
        let after = delay
            .filter(|_| publishes_state)
            .map(parse_delay)
            .transpose()?;
        Ok(Self::with_delay(after))
    }

    fn with_delay(after: Option<Duration>) -> Self {
        Self {
            after,
            started: Instant::now(),
            fired: false,
        }
    }

    fn take_if_due(&mut self) -> bool {
        if self.fired
            || !self
                .after
                .is_some_and(|after| self.started.elapsed() >= after)
        {
            return false;
        }
        self.fired = true;
        true
    }
}

fn parse_delay(value: &OsStr) -> Result<Duration, String> {
    let invalid = |reason: &dyn std::fmt::Display| {
        format!("invalid TUNA_PROOF_INJECT_GPU_RESET {value:?}: {reason}")
    };
    let seconds = value
        .to_str()
        .ok_or_else(|| invalid(&"not UTF-8"))?
        .parse::<f64>()
        .map_err(|error| invalid(&error))?;
    // Rejects negative, non-finite and overflowing values.
    Duration::try_from_secs_f64(seconds).map_err(|error| invalid(&error))
}

/// The actual GL query plus the proof-only synthetic status.
pub struct RendererResetProbe<'a> {
    renderer: &'a mut smithay::backend::renderer::gles::GlesRenderer,
    injection: &'a mut ProofResetInjection,
}

impl<'a> RendererResetProbe<'a> {
    pub fn new(
        renderer: &'a mut smithay::backend::renderer::gles::GlesRenderer,
        injection: &'a mut ProofResetInjection,
    ) -> Self {
        Self {
            renderer,
            injection,
        }
    }
}

impl ResetStatusProbe for RendererResetProbe<'_> {
    fn reset_status(&mut self) -> ResetStatus {
        if self.injection.take_if_due() {
            return ResetStatus::Innocent;
        }
        match self.renderer.graphics_reset_status() {
            Ok(Some(0)) => ResetStatus::None,
            Ok(Some(0x8253)) => ResetStatus::Guilty,
            Ok(Some(0x8254)) => ResetStatus::Innocent,
            Ok(Some(0x8255)) => ResetStatus::Unknown,
            Ok(Some(_)) => ResetStatus::Unknown,
            Ok(None) => ResetStatus::None,
            Err(_) => ResetStatus::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeProbe {
        status: ResetStatus,
        calls: usize,
    }

    impl ResetStatusProbe for FakeProbe {
        fn reset_status(&mut self) -> ResetStatus {
            self.calls += 1;
            self.status
        }
    }

    #[test]
    fn robust_reset_triggers_exactly_one_recovery() {
        let mut monitor = ResetMonitor::new(true);
        let mut probe = FakeProbe {
            status: ResetStatus::Innocent,
            calls: 0,
        };
        let recoveries = (0..3)
            .filter(|_| monitor.after_frame(&mut probe).is_some())
            .count();

        assert_eq!(recoveries, 1);
        assert_eq!(probe.calls, 1);
    }

    #[test]
    fn non_robust_context_never_probes() {
        let mut monitor = ResetMonitor::new(false);
        let mut probe = FakeProbe {
            status: ResetStatus::Guilty,
            calls: 0,
        };

        assert_eq!(monitor.after_frame(&mut probe), None);
        assert_eq!(probe.calls, 0);
    }

    #[test]
    fn non_robust_context_loss_recovers_without_a_gl_probe() {
        let mut monitor = ResetMonitor::new(false);
        let mut probe = FakeProbe {
            status: ResetStatus::Guilty,
            calls: 0,
        };

        assert_eq!(monitor.context_lost(&mut probe), Some(ResetStatus::Unknown));
        assert_eq!(monitor.context_lost(&mut probe), None);
        assert_eq!(probe.calls, 0);
    }

    /// What the DRM runtime wires together, with `Err("generic")` standing for
    /// an error that does not name the lost context.
    struct FakeSession {
        monitor: ResetMonitor,
        probe: FakeProbe,
        frames: Vec<Result<(), &'static str>>,
        recoveries: usize,
    }

    impl FakeSession {
        /// Renders `frames` in order, then succeeds.
        fn new(robust: bool, status: ResetStatus, frames: &[Result<(), &'static str>]) -> Self {
            Self {
                monitor: ResetMonitor::new(robust),
                probe: FakeProbe { status, calls: 0 },
                frames: frames.iter().rev().copied().collect(),
                recoveries: 0,
            }
        }

        fn render(&mut self) -> Result<(), &'static str> {
            render_with_recovery(
                self,
                |session| session.frames.pop().unwrap_or(Ok(())),
                |session, result| match result {
                    Ok(()) => None,
                    Err(_) => session.monitor.after_error(false, &mut session.probe),
                },
                |session, _| {
                    session.recoveries += 1;
                    session.monitor.rearm(true);
                    Ok(())
                },
            )
        }
    }

    #[test]
    fn a_generic_render_error_with_a_reset_status_recovers() {
        let mut session = FakeSession::new(true, ResetStatus::Guilty, &[Err("generic")]);

        assert_eq!(session.render(), Ok(()));
        assert_eq!(session.recoveries, 1);
    }

    #[test]
    fn a_reset_during_the_recovery_repaint_is_recovered_too() {
        let mut session = FakeSession::new(
            true,
            ResetStatus::Innocent,
            &[Err("generic"), Err("generic")],
        );

        assert_eq!(session.render(), Ok(()));
        assert_eq!(session.recoveries, 2);
    }

    #[test]
    fn a_device_that_keeps_resetting_ends_the_render_with_its_error() {
        let mut session = FakeSession::new(true, ResetStatus::Innocent, &[Err("generic"); 10]);

        assert_eq!(session.render(), Err("generic"));
        assert_eq!(session.recoveries, MAX_RECOVERIES_PER_RENDER);
    }

    #[test]
    fn a_render_error_without_a_reset_is_returned() {
        let mut healthy = FakeSession::new(true, ResetStatus::None, &[Err("generic")]);
        assert_eq!(healthy.render(), Err("generic"));
        assert_eq!((healthy.recoveries, healthy.probe.calls), (0, 1));

        // Without robustness there is no status to ask for.
        let mut plain = FakeSession::new(false, ResetStatus::Guilty, &[Err("generic")]);
        assert_eq!(plain.render(), Err("generic"));
        assert_eq!((plain.recoveries, plain.probe.calls), (0, 0));
    }

    fn injection(state: Option<&str>, delay: &str) -> Result<Option<Duration>, String> {
        ProofResetInjection::from_values(state.map(OsStr::new), Some(OsStr::new(delay)))
            .map(|injection| injection.after)
    }

    #[test]
    fn proof_injection_requires_compositor_state_publisher() {
        assert_eq!(injection(None, "15"), Ok(None));
        assert_eq!(injection(Some(""), "15"), Ok(None));
        assert_eq!(injection(Some("relative/state.json"), "15"), Ok(None));
        assert_eq!(
            injection(Some("/run/state.json"), "1.5"),
            Ok(Some(Duration::from_millis(1500)))
        );
        let unset = ProofResetInjection::from_values(Some(OsStr::new("/run/state.json")), None);
        assert_eq!(unset.map(|injection| injection.after), Ok(None));
    }

    #[test]
    fn proof_injection_rejects_an_invalid_delay() {
        for delay in ["-1", "NaN", "inf", "1e300", "soon", ""] {
            assert!(
                injection(Some("/run/state.json"), delay).is_err(),
                "{delay:?}"
            );
        }
    }

    #[test]
    fn proof_injection_fires_once_when_due() {
        let mut injection = ProofResetInjection::with_delay(Some(Duration::ZERO));
        assert!(injection.take_if_due());
        assert!(!injection.take_if_due());
    }

    #[test]
    fn recovery_first_frame_stays_lock_only() {
        let mut gate = RecoveryFrameGate::default();
        gate.recovered(true);

        assert!(gate.is_locked(false));
        assert!(gate.is_locked(true));
        gate.submitted();
        assert!(gate.is_locked(true));
        assert!(!gate.is_locked(false));
    }
}
