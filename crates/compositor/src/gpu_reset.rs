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
        let proof_state = std::env::var_os("TUNA_COMPOSITOR_STATE")
            .map(std::path::PathBuf::from)
            .is_some_and(|path| path.is_absolute());
        let after = if proof_state {
            std::env::var("TUNA_PROOF_INJECT_GPU_RESET")
                .ok()
                .map(|value| {
                    let seconds = value.parse::<f64>().map_err(|error| {
                        format!("invalid TUNA_PROOF_INJECT_GPU_RESET {value:?}: {error}")
                    })?;
                    if !seconds.is_finite() || seconds < 0.0 {
                        return Err(
                            "TUNA_PROOF_INJECT_GPU_RESET must be finite and nonnegative".to_owned()
                        );
                    }
                    Duration::try_from_secs_f64(seconds)
                        .map_err(|error| format!("invalid GPU reset delay: {error}"))
                })
                .transpose()?
        } else {
            None
        };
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
        self.renderer
            .with_context(|_| unsafe {
                for symbol in [
                    "glGetGraphicsResetStatus",
                    "glGetGraphicsResetStatusKHR",
                    "glGetGraphicsResetStatusEXT",
                ] {
                    let address = smithay::backend::egl::get_proc_address(symbol);
                    if address.is_null() {
                        continue;
                    }
                    let get_status: unsafe extern "system" fn() -> u32 =
                        std::mem::transmute(address);
                    return match get_status() {
                        0 => ResetStatus::None,
                        0x8253 => ResetStatus::Guilty,
                        0x8254 => ResetStatus::Innocent,
                        0x8255 => ResetStatus::Unknown,
                        _ => ResetStatus::Unknown,
                    };
                }
                ResetStatus::None
            })
            .unwrap_or(ResetStatus::Unknown)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{
        ProofResetInjection, RecoveryFrameGate, ResetMonitor, ResetStatus, ResetStatusProbe,
    };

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

    #[test]
    fn proof_injection_requires_compositor_state_publisher() {
        let injection = ProofResetInjection::from_env().unwrap();
        assert!(!injection.fired);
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
