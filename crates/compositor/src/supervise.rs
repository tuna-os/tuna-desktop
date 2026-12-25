// Wave 2 stream 4 owns this file: shell supervision (restart budget,
// backoff) and recovery-affordance scope. The 001 plan (T5) additionally
// drives it from the nested runtime loop.
//
// Implements the compositor-owned side of ADR 0003 ("Nested supervision
// and recovery affordance"): the compositor spawns the shell as a child
// process, restarts it from a finite budget with capped backoff, and
// kills it on compositor exit. Uses `std` only: no async runtime, no
// extra crates. Polling is non-blocking (`Child::try_wait`) so a dead
// or looping shell can neither block nor spin the compositor.

use std::cell::Cell;
use std::io;
use std::process::{Child, Command};
use std::time::{SystemTime, UNIX_EPOCH};

/// Millisecond clock used to gate restart backoff.
///
/// Passing the time in (rather than reading it inside [`Supervisor`])
/// keeps supervision deterministic under test: production passes
/// [`SystemClock::now_ms`], tests drive a [`ManualClock`].
pub trait Clock {
    /// Current time in milliseconds since an implementation-defined epoch.
    ///
    /// Only differences between readings are meaningful.
    fn now_ms(&self) -> u64;
}

/// [`Clock`] backed by the system wall clock.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
            .try_into()
            .unwrap_or(u64::MAX)
    }
}

/// Controllable [`Clock`] for tests: time only moves when advanced.
#[derive(Debug, Default)]
pub struct ManualClock {
    now: Cell<u64>,
}

impl ManualClock {
    /// Clock fixed at `start_ms`.
    pub fn new(start_ms: u64) -> Self {
        Self {
            now: Cell::new(start_ms),
        }
    }

    /// Move the clock forward by `delta_ms`, saturating at `u64::MAX`.
    pub fn advance(&self, delta_ms: u64) {
        self.now.set(self.now.get().saturating_add(delta_ms));
    }

    /// Jump the clock to `now_ms`. May move backwards; supervision only
    /// compares against previously recorded deadlines, so a backwards
    /// jump merely delays the next restart until the deadline passes.
    pub fn set(&self, now_ms: u64) {
        self.now.set(now_ms);
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> u64 {
        self.now.get()
    }
}

/// Bounded restart policy: finite attempts, capped exponential backoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestartPolicy {
    /// Maximum number of restarts after the initial spawn.
    /// Total spawns never exceed `1 + max_attempts`.
    pub max_attempts: u32,
    /// Delay before the first restart.
    pub base_backoff_ms: u64,
    /// Upper bound for any restart delay.
    pub max_backoff_ms: u64,
}

impl RestartPolicy {
    /// Build a policy. A `max_backoff_ms` below `base_backoff_ms` is
    /// clamped up to `base_backoff_ms` so the cap never shortens the
    /// first delay.
    pub fn new(max_attempts: u32, base_backoff_ms: u64, max_backoff_ms: u64) -> Self {
        Self {
            max_attempts,
            base_backoff_ms,
            max_backoff_ms: max_backoff_ms.max(base_backoff_ms),
        }
    }

    /// Delay before restart number `attempt` (0-based: 0 is the first
    /// restart). Pure function of its inputs: `base * 2^attempt`,
    /// saturated and capped at `max_backoff_ms`.
    pub fn next_delay(&self, attempt: u32) -> u64 {
        let factor = 1u64.checked_shl(attempt.min(31)).unwrap_or(u64::MAX);
        self.base_backoff_ms
            .saturating_mul(factor)
            .min(self.max_backoff_ms)
    }
}

/// How long a shell must have run for an exit with
/// [`tuna_shell_control::SHELL_RESTART_EXIT_CODE`] to count as a
/// requested restart. A shell that asks sooner is treated as crashing,
/// so a bug that keeps asking cannot respawn it without backoff forever.
pub const REQUESTED_RESTART_MIN_UPTIME_MS: u64 = 10_000;

/// A shell that ran this long before it exited gets the whole restart
/// budget back.
pub const HEALTHY_UPTIME_MS: u64 = 10 * 60 * 1000;

impl Default for RestartPolicy {
    fn default() -> Self {
        Self::new(5, 250, 5_000)
    }
}

/// What [`Supervisor::poll`] observed since the previous call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildEvent {
    /// A child handle is held and still alive, or was (re)spawned by
    /// this call.
    Running,
    /// No live child. Carries the most recent exit code (`None` when
    /// the process was killed by a signal or no exit was observed yet),
    /// mirroring [`std::process::ExitStatus::code`].
    Exited(Option<i32>),
}

/// Supervision failures surfaced to the compositor loop.
#[derive(Debug)]
pub enum SuperviseError {
    /// The restart budget is spent and no child is held. Returned
    /// immediately; the supervisor never retries or spins to produce it.
    BudgetExhausted,
    /// A (re)spawn failed. The failure arms the normal backoff so a
    /// tight poll loop cannot churn the process table.
    SpawnFailed(io::Error),
    /// A non-blocking `try_wait` failed unexpectedly.
    WaitFailed(io::Error),
}

impl std::fmt::Display for SuperviseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BudgetExhausted => write!(f, "shell restart budget exhausted"),
            Self::SpawnFailed(e) => write!(f, "failed to spawn shell: {e}"),
            Self::WaitFailed(e) => write!(f, "failed to poll shell: {e}"),
        }
    }
}

impl std::error::Error for SuperviseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::BudgetExhausted => None,
            Self::SpawnFailed(e) | Self::WaitFailed(e) => Some(e),
        }
    }
}

/// Owns one supervised shell child: finite restarts, capped backoff,
/// kill-on-drop.
///
/// Typical loop: `spawn` (or let the first `poll` spawn), then call
/// `poll` on each compositor tick with the current time in ms. While a
/// restart backoff is pending, `poll` reports the last
/// [`ChildEvent::Exited`] without spawning; once the budget is spent it
/// returns [`SuperviseError::BudgetExhausted`] instead of spinning.
/// Dropping the supervisor kills a live child best-effort so the shell
/// never outlives the compositor (ADR 0003: kill on compositor exit).
pub struct Supervisor {
    policy: RestartPolicy,
    child: Option<Child>,
    started: bool,
    restarts_used: u32,
    next_allowed_ms: u64,
    last_exit: Option<Option<i32>>,
    /// Never reset with restart budget: even failed spawn admissions consume it.
    child_generation: Option<u64>,
    /// When the held child was spawned by `poll` (`None`: by `spawn`).
    spawned_ms: Option<u64>,
    /// The last exit asked for a restart: respawn now, budget untouched.
    requested: bool,
}

impl Supervisor {
    /// Supervisor with no child yet; the first `poll` spawns.
    pub fn new(policy: RestartPolicy) -> Self {
        Self {
            policy,
            child: None,
            started: false,
            restarts_used: 0,
            next_allowed_ms: 0,
            last_exit: None,
            child_generation: Some(0),
            spawned_ms: None,
            requested: false,
        }
    }

    /// Spawn the shell now, replacing any live child (killed
    /// best-effort). Does not consume restart budget; use
    /// [`Supervisor::reset_budget`] afterwards if this is an operator-
    /// requested relaunch rather than the initial start.
    pub fn spawn(&mut self, command: &mut Command) -> io::Result<()> {
        self.reserve_child_generation()?;
        self.kill_child();
        self.child = Some(command.spawn()?);
        self.started = true;
        self.spawned_ms = None;
        self.requested = false;
        self.next_allowed_ms = 0;
        Ok(())
    }

    /// Non-blocking supervision step. Reaps an exited child via
    /// `try_wait`, arms the backoff for the next restart, and respawns
    /// through `remake` once the budget allows and the backoff deadline
    /// has passed at `now_ms`.
    pub fn poll(
        &mut self,
        remake: &mut dyn FnMut() -> Command,
        now_ms: u64,
    ) -> Result<ChildEvent, SuperviseError> {
        if let Some(child) = self.child.as_mut() {
            match child.try_wait() {
                Err(e) => return Err(SuperviseError::WaitFailed(e)),
                Ok(None) => return Ok(ChildEvent::Running),
                Ok(Some(status)) => {
                    self.child = None;
                    // The budget is for a shell that can't run, not for a
                    // few crashes in a long session: spent while locked,
                    // it would leave nobody a way to unlock.
                    if self
                        .spawned_ms
                        .is_some_and(|spawned| now_ms.saturating_sub(spawned) >= HEALTHY_UPTIME_MS)
                    {
                        self.restarts_used = 0;
                    }
                    let code = status.code();
                    self.last_exit = Some(code);
                    self.requested = code == Some(tuna_shell_control::SHELL_RESTART_EXIT_CODE)
                        && self.spawned_ms.is_none_or(|spawned| {
                            now_ms.saturating_sub(spawned) >= REQUESTED_RESTART_MIN_UPTIME_MS
                        });
                    self.next_allowed_ms = if self.requested {
                        now_ms
                    } else {
                        now_ms.saturating_add(self.policy.next_delay(self.restarts_used))
                    };
                    return Ok(ChildEvent::Exited(code));
                }
            }
        }

        if self.started && !self.requested && self.restarts_used >= self.policy.max_attempts {
            return Err(SuperviseError::BudgetExhausted);
        }
        if now_ms < self.next_allowed_ms {
            return Ok(ChildEvent::Exited(self.last_exit.unwrap_or(None)));
        }
        self.reserve_child_generation()
            .map_err(SuperviseError::SpawnFailed)?;
        match remake().spawn() {
            Ok(child) => {
                self.child = Some(child);
                if self.started && !self.requested {
                    self.restarts_used = self.restarts_used.saturating_add(1);
                }
                self.started = true;
                self.requested = false;
                self.spawned_ms = Some(now_ms);
                Ok(ChildEvent::Running)
            }
            Err(e) => {
                // Gate the next retry so spawn failures cannot spin.
                self.next_allowed_ms =
                    now_ms.saturating_add(self.policy.next_delay(self.restarts_used));
                Err(SuperviseError::SpawnFailed(e))
            }
        }
    }

    fn reserve_child_generation(&mut self) -> io::Result<()> {
        self.child_generation = self
            .child_generation
            .and_then(|generation| generation.checked_add(1));
        if self.child_generation.is_none() {
            return Err(io::Error::other("shell child generation exhausted"));
        }
        Ok(())
    }
    /// Identity of the held supervised child. PID reuse and budget reset cannot
    /// re-admit a previous authentication lease. Exhaustion closes auth authority.
    pub fn child_generation(&self) -> Option<u64> {
        self.child.as_ref().and(self.child_generation)
    }

    /// Report whether supervision is exhausted: no child held and no
    /// restarts left. Pure check — never blocks, retries, or spawns.
    pub fn exhaust(&self) -> Result<(), SuperviseError> {
        if self.started && self.child.is_none() && self.restarts_used >= self.policy.max_attempts {
            return Err(SuperviseError::BudgetExhausted);
        }
        Ok(())
    }

    /// Restore the full restart budget and clear any pending backoff.
    /// Keeps a live child. Used for operator-requested relaunches (see
    /// [`RecoveryAction::RelaunchShell`).
    pub fn reset_budget(&mut self) {
        self.restarts_used = 0;
        self.next_allowed_ms = 0;
    }

    /// Policy this supervisor enforces.
    pub fn policy(&self) -> RestartPolicy {
        self.policy
    }

    /// Restarts performed so far (initial spawn excluded).
    pub fn restarts_used(&self) -> u32 {
        self.restarts_used
    }

    /// Restarts remaining before [`SuperviseError::BudgetExhausted`].
    pub fn restarts_remaining(&self) -> u32 {
        self.policy.max_attempts.saturating_sub(self.restarts_used)
    }

    /// Whether a child handle is currently held. The process may have
    /// exited but not yet been reaped by `poll`.
    /// Pid of the held child, if any.
    pub fn child_pid(&self) -> Option<u32> {
        self.child.as_ref().map(std::process::Child::id)
    }

    pub fn has_child(&self) -> bool {
        self.child.is_some()
    }

    fn kill_child(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        self.kill_child();
    }
}

impl Supervisor {
    /// Milliseconds until the next restart is allowed at `now_ms`
    /// (zero when a restart could run now). Pure check for diagnostics
    /// and the shell driver; never spawns or advances state.
    pub fn backoff_remaining_ms(&self, now_ms: u64) -> u64 {
        self.next_allowed_ms.saturating_sub(now_ms)
    }
}

/// Observable supervision outcomes (001 T5): restart, resync, and
/// exhaustion surface as values carrying only codes, delays, and counts —
/// never window content or secrets — so diagnostics stay privacy-safe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupervisorEvent {
    /// The shell child exited (code mirrors `ExitStatus::code`: `None`
    /// for signal kills or unobserved exits).
    ShellExited { code: Option<i32> },
    /// A restart is armed after `delay_ms` (budget remains).
    RestartScheduled { delay_ms: u64 },
    /// The restart budget is spent; the shell stays down until an
    /// operator-requested relaunch.
    BudgetExhausted,
    /// The shell could not be started (a missing or non-executable
    /// `--shell-bin`, for one); a retry is armed. Only the error kind.
    SpawnFailed { kind: io::ErrorKind },
    /// The shell crashed soon after starting [`SAFE_MODE_AFTER`] times in
    /// a row; from now on it is started in safe mode, with no extensions
    /// (#1900).
    SafeMode,
}

/// Set on every shell started after a crash: the shell then reads the
/// extension breadcrumb its predecessor left and quarantines the
/// extensions named there (#1900).
pub const SHELL_RESTARTED_ENV: &str = "TUNA_SHELL_RESTARTED";
/// Set once the shell keeps crashing: the shell launches no extensions.
/// Also honoured when the session itself sets it.
pub const SHELL_SAFE_MODE_ENV: &str = "TUNA_SHELL_SAFE_MODE";
/// A crash this soon after the shell started counts as a fast crash.
pub const FAST_CRASH_MS: u64 = 30_000;
/// Consecutive fast crashes that switch the session to safe mode. The
/// first crash is the breadcrumb's: it quarantines only the extension
/// that was being drawn. A second means the guess was wrong, or the
/// cause is elsewhere, so every extension stays off.
pub const SAFE_MODE_AFTER: u32 = 2;

/// What [`ShellDriver::poll`] found this tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellStatus {
    /// Shell child held and alive (or freshly respawned).
    Running,
    /// No live shell; a restart is armed after the delay. The
    /// compositor-owned overlay covers the session meanwhile.
    Waiting { delay_ms: u64 },
    /// Restart budget spent; calm and observable, no spinning.
    Exhausted,
    /// Supervision itself faulted (spawn/wait error text, no content).
    /// Treated like absence: the overlay covers the session.
    Fault(String),
}

/// One supervised shell child bound to a nested session (001 T5).
///
/// Owns a [`Supervisor`] plus the remake recipe: the shell binary with
/// the session's `WAYLAND_DISPLAY` and `TUNA_CONTROL_SOCKET` set for the
/// child only. Drive with [`poll`](Self::poll) once per compositor tick
/// and drain [`events`](Self::drain_events) for redacted diagnostics.
pub struct ShellDriver {
    supervisor: Supervisor,
    bin: std::path::PathBuf,
    wayland_display: String,
    control_socket: std::path::PathBuf,
    /// Extra variables for the shell (session kind, for one).
    env: Vec<(String, String)>,
    events: Vec<SupervisorEvent>,
    /// Whether the current absence was already reported. The
    /// supervisor repeats `Exited` while a restart backoff is pending,
    /// so without this every tick would log a duplicate death.
    reported_down: bool,
    /// Whether budget exhaustion was already reported. The supervisor
    /// returns the error on every poll once exhausted, so without this
    /// every tick would log a duplicate exhaustion.
    reported_exhausted: bool,
    /// When the live shell was spawned, for the fast-crash window.
    spawned_at_ms: Option<u64>,
    /// Abnormal exits in a row, each within [`FAST_CRASH_MS`] of its spawn.
    fast_crashes: u32,
    /// Whether any shell has exited: later shells get [`SHELL_RESTARTED_ENV`].
    restarted: bool,
    /// Sticky for the session once set: later shells get [`SHELL_SAFE_MODE_ENV`].
    safe_mode: bool,
}

impl ShellDriver {
    /// Driver with no child yet; the first [`poll`](Self::poll) spawns.
    pub fn new(
        policy: RestartPolicy,
        bin: std::path::PathBuf,
        wayland_display: String,
        control_socket: std::path::PathBuf,
    ) -> Self {
        Self {
            supervisor: Supervisor::new(policy),
            bin,
            wayland_display,
            control_socket,
            env: Vec::new(),
            events: Vec::new(),
            reported_down: false,
            reported_exhausted: false,
            spawned_at_ms: None,
            fast_crashes: 0,
            restarted: false,
            safe_mode: false,
        }
    }

    /// Whether shells are now started in safe mode.
    pub fn safe_mode(&self) -> bool {
        self.safe_mode
    }

    /// Count an exit for safe mode: abnormal (a signal or a non-zero
    /// code) and within [`FAST_CRASH_MS`] of the spawn. Any other exit
    /// breaks the run.
    fn note_exit(&mut self, code: Option<i32>, now_ms: u64) {
        self.restarted = true;
        let ran_ms = self
            .spawned_at_ms
            .take()
            .map_or(u64::MAX, |at| now_ms.saturating_sub(at));
        if code != Some(0) && ran_ms < FAST_CRASH_MS {
            self.fast_crashes = self.fast_crashes.saturating_add(1);
        } else {
            self.fast_crashes = 0;
        }
        if !self.safe_mode && self.fast_crashes >= SAFE_MODE_AFTER {
            self.safe_mode = true;
            self.events.push(SupervisorEvent::SafeMode);
        }
    }

    /// Set one variable for every shell this driver spawns from now on.
    pub fn set_env(&mut self, name: &str, value: &str) {
        self.env.retain(|(k, _)| k != name);
        self.env.push((name.to_owned(), value.to_owned()));
    }

    pub fn poll(&mut self, now_ms: u64) -> ShellStatus {
        let supervisor = &mut self.supervisor;
        let bin = &self.bin;
        let wayland_display = &self.wayland_display;
        let control_socket = &self.control_socket;
        let env = &self.env;
        let restarted = self.restarted;
        let safe_mode = self.safe_mode;
        let had_child = supervisor.has_child();
        let mut remake = || {
            let mut command = Command::new(bin);
            crate::nofile::restore_in_child(&mut command);
            command.env("WAYLAND_DISPLAY", wayland_display);
            // The shell's IBus panel must discover this session's private bus,
            // rather than inherit an outer session's explicit address.
            command.env_remove("IBUS_ADDRESS");
            command.env("TUNA_CONTROL_SOCKET", control_socket);
            // Only this session's broker, never an outer session's.
            command.env_remove(crate::extension_broker::RECONNECT_SOCKET_ENV);
            command.envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
            if restarted {
                command.env(SHELL_RESTARTED_ENV, "1");
            }
            if safe_mode {
                command.env(SHELL_SAFE_MODE_ENV, "1");
            }
            command
        };
        match supervisor.poll(&mut remake, now_ms) {
            Ok(ChildEvent::Running) => {
                if !had_child {
                    self.spawned_at_ms = Some(now_ms);
                }
                self.reported_down = false;
                self.reported_exhausted = false;
                ShellStatus::Running
            }
            Ok(ChildEvent::Exited(code)) => {
                // Report the transition once; backoff-wait repeats of
                // the same absence stay silent.
                if !self.reported_down {
                    self.events.push(SupervisorEvent::ShellExited { code });
                    let delay_ms = self.supervisor.backoff_remaining_ms(now_ms);
                    self.events
                        .push(SupervisorEvent::RestartScheduled { delay_ms });
                    self.note_exit(code, now_ms);
                    self.reported_down = true;
                }
                let delay_ms = self.supervisor.backoff_remaining_ms(now_ms);
                ShellStatus::Waiting { delay_ms }
            }
            Err(SuperviseError::BudgetExhausted) => {
                // Report the transition once; the error repeats on
                // every poll until an operator relaunch resets it.
                if !self.reported_exhausted {
                    self.events.push(SupervisorEvent::BudgetExhausted);
                    self.reported_exhausted = true;
                }
                ShellStatus::Exhausted
            }
            Err(SuperviseError::SpawnFailed(e)) => {
                // Once per absence, and not as a `ShellExited`: no shell
                // ever ran, so the backoff repeats below stay silent too.
                if !self.reported_down {
                    self.events
                        .push(SupervisorEvent::SpawnFailed { kind: e.kind() });
                    let delay_ms = supervisor.backoff_remaining_ms(now_ms);
                    self.events
                        .push(SupervisorEvent::RestartScheduled { delay_ms });
                    self.reported_down = true;
                }
                ShellStatus::Fault(e.to_string())
            }
            Err(e) => ShellStatus::Fault(e.to_string()),
        }
    }

    /// Take the pending supervision events, oldest first. Events carry
    /// only codes, delays, and counts — safe to log verbatim.
    pub fn drain_events(&mut self) -> Vec<SupervisorEvent> {
        std::mem::take(&mut self.events)
    }

    /// Restore the full restart budget for an operator-requested
    /// relaunch (overlay action). Keeps a live child; the next
    /// [`poll`](Self::poll) respawns when none is held. A relaunch is
    /// a new episode, so a pending absence reports again afterwards.
    pub fn reset_budget(&mut self) {
        self.supervisor.reset_budget();
        self.reported_down = false;
        self.reported_exhausted = false;
    }

    /// Restarts performed so far (initial spawn excluded).
    pub fn restarts_used(&self) -> u32 {
        self.supervisor.restarts_used()
    }

    /// Whether a child handle is currently held.
    pub fn has_child(&self) -> bool {
        self.supervisor.has_child()
    }

    /// Pid of the live shell child, if any: the only process the
    /// control socket admits once supervision runs (#30).
    pub fn child_pid(&self) -> Option<u32> {
        self.supervisor.child_pid()
    }

    /// Nonreused authentication identity from the actual child supervisor.
    pub fn child_generation(&self) -> Option<u64> {
        self.supervisor.child_generation()
    }

    /// Policy this driver enforces.
    pub fn policy(&self) -> RestartPolicy {
        self.supervisor.policy()
    }
}

/// Redacted per-run evidence for one nested fault run (001 T5).
///
/// Built only from revisions, counts, and hashes — never titles, tokens,
/// or frame content — so retained artifacts are privacy-safe by
/// construction. The 100-run harness records one per run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunArtifact {
    /// Zero-based run index within the harness.
    pub run: u64,
    /// Fault injected this run (fixed vocabulary, e.g. `"kill"`).
    pub fault: &'static str,
    /// Compositor revision before the fault.
    pub revision_before: u64,
    /// Compositor revision after reconnect/resync.
    pub revision_after: u64,
    /// Shell restarts consumed this run.
    pub restarts_used: u32,
    /// Hash of `(revision_after, sorted window ids)`: proves the exact
    /// window set resynced without storing any content.
    pub snapshot_hash: u64,
    /// Human note built from numbers only (no titles or tokens).
    pub note: String,
}

/// Hash `(revision, sorted window ids)` for [`RunArtifact::snapshot_hash`].
/// FNV-1a over fixed integers: content-free and deterministic.
pub fn snapshot_hash(revision: u64, window_ids: &[u64]) -> u64 {
    const OFFSET: u64 = 0xcbf29ce484222325;
    const PRIME: u64 = 0x100000001b3;
    let mut hash = OFFSET;
    for word in std::iter::once(revision).chain(window_ids.iter().copied()) {
        for byte in word.to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(PRIME);
        }
    }
    hash
}

/// Recovery affordance available while the shell is absent (ADR 0003:
/// compositor-owned emergency overlay on the existing input + GLES
/// path; a separate recovery client is deferred).
///
/// Every variant is safe without a running shell:
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryAction {
    /// Show the compositor-owned window list, served from compositor
    /// state (no shell process or IPC needed).
    ListWindows,
    /// Request an immediate shell relaunch via the [`Supervisor`]
    /// restart path (clears backoff/budget, respawns the child).
    RelaunchShell,
    /// Show or hide the compositor-owned emergency overlay itself,
    /// rendered on the existing input + GLES path with focus and input
    /// kept alive.
    ShowOverlay,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn false_cmd() -> Command {
        Command::new("/bin/false")
    }

    fn true_cmd() -> Command {
        Command::new("/bin/true")
    }

    #[test]
    fn child_generation_never_reuses_after_budget_reset_spawn_failure_or_exhaustion() {
        let mut supervisor = Supervisor::new(RestartPolicy::default());
        assert_eq!(supervisor.child_generation(), None);
        supervisor.spawn(&mut true_cmd()).unwrap();
        assert_eq!(supervisor.child_generation(), Some(1));
        supervisor.reset_budget();
        assert_eq!(supervisor.child_generation(), Some(1));
        supervisor.spawn(&mut true_cmd()).unwrap();
        assert_eq!(supervisor.child_generation(), Some(2));
        assert!(supervisor
            .spawn(&mut Command::new("/nonexistent/tuna-owned-child"))
            .is_err());
        assert_eq!(supervisor.child_generation(), None);
        supervisor.spawn(&mut true_cmd()).unwrap();
        assert_eq!(supervisor.child_generation(), Some(4));
        supervisor.kill_child();
        supervisor.poll(&mut true_cmd, 0).unwrap();
        assert_eq!(supervisor.child_generation(), Some(5));
        supervisor.child_generation = Some(u64::MAX);
        assert!(supervisor.spawn(&mut true_cmd()).is_err());
        assert_eq!(supervisor.child_generation(), None);
        supervisor.reset_budget();
        assert!(supervisor.spawn(&mut true_cmd()).is_err());
        assert_eq!(supervisor.child_generation(), None);
        supervisor.kill_child();
        assert!(matches!(
            supervisor.poll(&mut true_cmd, 0),
            Err(SuperviseError::SpawnFailed(_))
        ));
    }
    /// Poll until the held child has exited (wall-clock bounded).
    fn reap(
        supervisor: &mut Supervisor,
        remake: &mut dyn FnMut() -> Command,
        now: u64,
    ) -> ChildEvent {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let event = supervisor.poll(remake, now).unwrap();
            if event != ChildEvent::Running || std::time::Instant::now() > deadline {
                return event;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn a_long_healthy_run_gives_the_restart_budget_back() {
        let mut supervisor = Supervisor::new(RestartPolicy::new(1, 0, 0));
        supervisor.poll(&mut false_cmd, 0).unwrap();
        reap(&mut supervisor, &mut false_cmd, 1);
        supervisor.poll(&mut false_cmd, 1).unwrap();
        assert_eq!(supervisor.restarts_used(), 1);
        let later = 1 + HEALTHY_UPTIME_MS;
        reap(&mut supervisor, &mut false_cmd, later);
        assert_eq!(supervisor.restarts_used(), 0);
        supervisor.poll(&mut false_cmd, later).unwrap();
        // It ends at once this time, and the budget is spent.
        reap(&mut supervisor, &mut false_cmd, later + 1);
        assert!(matches!(
            supervisor.poll(&mut false_cmd, later + 1),
            Err(SuperviseError::BudgetExhausted)
        ));
    }

    #[test]
    fn a_requested_restart_respawns_at_once_without_spending_the_budget() {
        let code = tuna_shell_control::SHELL_RESTART_EXIT_CODE;
        let mut remake = || {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", &format!("exit {code}")]);
            command
        };
        let mut supervisor = Supervisor::new(RestartPolicy::new(1, 60_000, 60_000));
        assert_eq!(
            supervisor.poll(&mut remake, 0).unwrap(),
            ChildEvent::Running
        );
        // Asked after running long enough: no backoff, no budget spent,
        // even with a budget of one.
        let mut now = REQUESTED_RESTART_MIN_UPTIME_MS;
        for _ in 0..3 {
            assert_eq!(
                reap(&mut supervisor, &mut remake, now),
                ChildEvent::Exited(Some(code))
            );
            assert_eq!(supervisor.backoff_remaining_ms(now), 0);
            assert_eq!(
                supervisor.poll(&mut remake, now).unwrap(),
                ChildEvent::Running
            );
            assert_eq!(supervisor.restarts_used(), 0);
            now += REQUESTED_RESTART_MIN_UPTIME_MS;
        }
        // Asked too soon after starting: a crash, with backoff and budget.
        let soon = now - REQUESTED_RESTART_MIN_UPTIME_MS + 1;
        assert_eq!(
            reap(&mut supervisor, &mut remake, soon),
            ChildEvent::Exited(Some(code))
        );
        assert_eq!(supervisor.backoff_remaining_ms(soon), 60_000);
        assert_eq!(
            supervisor.poll(&mut remake, soon + 60_000).unwrap(),
            ChildEvent::Running
        );
        assert_eq!(supervisor.restarts_used(), 1);
        // Any other exit code is a crash too.
        let mut crash = || Command::new("/bin/false");
        let mut supervisor = Supervisor::new(RestartPolicy::new(1, 60_000, 60_000));
        assert_eq!(supervisor.poll(&mut crash, 0).unwrap(), ChildEvent::Running);
        assert_eq!(
            reap(&mut supervisor, &mut crash, 20_000),
            ChildEvent::Exited(Some(1))
        );
        assert_eq!(supervisor.backoff_remaining_ms(20_000), 60_000);
    }

    #[test]
    fn driver_spawns_shell_with_session_env_and_reports_running() {
        let dir = tempfile::tempdir().unwrap();
        let control = dir.path().join("control.sock");
        let mut driver = ShellDriver::new(
            RestartPolicy::new(1, 1_000, 1_000),
            std::path::PathBuf::from("/bin/true"),
            "tuna-test.sock".to_owned(),
            control,
        );
        assert_eq!(driver.poll(0), ShellStatus::Running);
        assert!(driver.has_child());
        assert!(driver.drain_events().is_empty());
        assert_eq!(driver.restarts_used(), 0);
    }

    /// A fake shell that appends its restart and safe-mode variables to
    /// `log`, then exits with `code`.
    fn env_logging_shell(dir: &std::path::Path, code: i32) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let bin = dir.join("shell.sh");
        let draft = dir.join("shell.txt");
        std::fs::write(
            &draft,
            format!(
                "#!/bin/sh\necho \"${{{SHELL_RESTARTED_ENV}:-0}} ${{{SHELL_SAFE_MODE_ENV}:-0}}\" >> {}\nexit {code}\n",
                dir.join("log").display()
            ),
        )
        .unwrap();
        // Copied by a child process: a writable descriptor on the script
        // held here could leak into a parallel test's fork and fail the
        // spawn with ETXTBSY.
        assert!(Command::new("cp")
            .arg(&draft)
            .arg(&bin)
            .status()
            .unwrap()
            .success());
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    /// Poll until the child has exited and been reported, at `now`.
    fn run_to_exit(driver: &mut ShellDriver, now: u64) {
        for _ in 0..500 {
            if matches!(driver.poll(now), ShellStatus::Waiting { .. }) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("the fake shell never exited");
    }

    /// #1900: the first restart is marked restarted; the second fast
    /// crash in a row switches later shells to safe mode, once.
    #[test]
    fn repeated_fast_crashes_start_the_shell_in_safe_mode() {
        let dir = tempfile::tempdir().unwrap();
        let mut driver = ShellDriver::new(
            RestartPolicy::new(5, 10, 10),
            env_logging_shell(dir.path(), 1),
            "tuna-test.sock".to_owned(),
            dir.path().join("control.sock"),
        );
        let mut now = 0;
        assert_eq!(driver.poll(now), ShellStatus::Running);
        run_to_exit(&mut driver, now);
        assert!(!driver.safe_mode());
        now += 100;
        assert_eq!(driver.poll(now), ShellStatus::Running);
        run_to_exit(&mut driver, now);
        assert!(driver.safe_mode());
        assert_eq!(
            driver
                .drain_events()
                .iter()
                .filter(|e| **e == SupervisorEvent::SafeMode)
                .count(),
            1
        );
        now += 100;
        assert_eq!(driver.poll(now), ShellStatus::Running);
        run_to_exit(&mut driver, now);
        assert!(driver
            .drain_events()
            .iter()
            .all(|e| *e != SupervisorEvent::SafeMode));
        let log = std::fs::read_to_string(dir.path().join("log")).unwrap();
        assert_eq!(log.lines().collect::<Vec<_>>(), ["0 0", "1 0", "1 1"]);
    }

    /// A crash long after the start, or a clean exit, breaks the run.
    #[test]
    fn slow_or_clean_exits_do_not_count_toward_safe_mode() {
        let dir = tempfile::tempdir().unwrap();
        let mut driver = ShellDriver::new(
            RestartPolicy::new(5, 10, 10),
            env_logging_shell(dir.path(), 1),
            "tuna-test.sock".to_owned(),
            dir.path().join("control.sock"),
        );
        // Fast crash, then one that ran past the window.
        assert_eq!(driver.poll(0), ShellStatus::Running);
        run_to_exit(&mut driver, 0);
        assert_eq!(driver.poll(100), ShellStatus::Running);
        run_to_exit(&mut driver, 100 + FAST_CRASH_MS);
        assert!(!driver.safe_mode());
        // A clean exit also resets the count.
        let clean = ShellDriver::new(
            RestartPolicy::new(5, 10, 10),
            env_logging_shell(dir.path(), 0),
            "tuna-test.sock".to_owned(),
            dir.path().join("control.sock"),
        );
        let mut clean = clean;
        for t in [0, 100, 200] {
            assert_eq!(clean.poll(t), ShellStatus::Running);
            run_to_exit(&mut clean, t);
        }
        assert!(!clean.safe_mode());
    }

    /// A compositor started inside another session must not hand its shell
    /// that session's extension broker (#1902).
    #[test]
    fn shell_never_inherits_an_outer_extension_broker_socket() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("shell");
        let log = dir.path().join("log");
        let name = "TUNA_EXTENSION_BROKER_SOCKET";
        let script = format!(
            "#!/bin/sh\necho \"${{{name}:-none}}\" >>{}\n",
            log.display()
        );
        std::fs::write(&bin, script).unwrap();
        std::fs::set_permissions(&bin, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let mut driver = ShellDriver::new(
            RestartPolicy::new(5, 10, 10),
            bin,
            "tuna-test.sock".to_owned(),
            dir.path().join("control.sock"),
        );
        // SAFETY: no other test reads or writes this variable.
        unsafe { std::env::set_var(name, "/outer/shell.sock") };
        assert_eq!(driver.poll(0), ShellStatus::Running);
        run_to_exit(&mut driver, 0);
        driver.set_env(name, "/own/shell.sock");
        assert_eq!(driver.poll(100), ShellStatus::Running);
        run_to_exit(&mut driver, 100);
        unsafe { std::env::remove_var(name) };
        assert_eq!(
            std::fs::read_to_string(log).unwrap(),
            "none\n/own/shell.sock\n"
        );
    }

    #[test]
    fn driver_missing_binary_faults_without_spinning() {
        let dir = tempfile::tempdir().unwrap();
        let mut driver = ShellDriver::new(
            RestartPolicy::new(1, 1_000, 1_000),
            dir.path().join("no-such-shell"),
            "tuna-test.sock".to_owned(),
            dir.path().join("control.sock"),
        );
        assert!(matches!(driver.poll(0), ShellStatus::Fault(_)));
        // The missing binary is named once, never as a shell that ran
        // and exited (CI's A11Y-PANEL cascade logged only that).
        assert_eq!(
            driver.drain_events(),
            vec![
                SupervisorEvent::SpawnFailed {
                    kind: io::ErrorKind::NotFound
                },
                SupervisorEvent::RestartScheduled { delay_ms: 1_000 },
            ]
        );
        // Spawn failure arms the backoff: same tick reports waiting,
        // never a hot respawn loop, and the repeats stay silent.
        assert!(matches!(
            driver.poll(0),
            ShellStatus::Waiting { .. } | ShellStatus::Fault(_)
        ));
        assert!(matches!(driver.poll(1_000), ShellStatus::Fault(_)));
        assert!(driver.drain_events().is_empty());
    }

    #[test]
    fn driver_reset_budget_relaunches_after_exhaustion() {
        let dir = tempfile::tempdir().unwrap();
        let mut driver = ShellDriver::new(
            RestartPolicy::new(1, 1, 1),
            std::path::PathBuf::from("/bin/false"),
            "tuna-test.sock".to_owned(),
            dir.path().join("control.sock"),
        );
        let reap_exit = |driver: &mut ShellDriver, now: u64| {
            // Wall-clock deadline, not an iteration count: on a loaded
            // machine the fresh child may wait longer than a fast spin
            // loop for its first timeslice (see live_true_spawn_observed_exiting).
            let deadline = SystemClock.now_ms().saturating_add(30_000);
            loop {
                match driver.poll(now) {
                    ShellStatus::Waiting { .. } => return,
                    ShellStatus::Running => {
                        assert!(SystemClock.now_ms() < deadline, "exit never reaped");
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    other => panic!("unexpected driver status: {other:?}"),
                }
            }
        };
        assert_eq!(driver.poll(0), ShellStatus::Running);
        reap_exit(&mut driver, 0);
        // Past the backoff: the one budgeted restart respawns.
        assert_eq!(driver.poll(100), ShellStatus::Running);
        assert_eq!(driver.restarts_used(), 1);
        reap_exit(&mut driver, 100);
        assert_eq!(driver.poll(200), ShellStatus::Exhausted);
        // Operator relaunch restores the budget and respawns.
        driver.reset_budget();
        assert_eq!(driver.poll(200), ShellStatus::Running);
    }

    #[test]
    fn driver_reports_each_absence_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut driver = ShellDriver::new(
            RestartPolicy::new(5, 10_000, 10_000),
            std::path::PathBuf::from("/bin/false"),
            "tuna-test.sock".to_owned(),
            dir.path().join("control.sock"),
        );
        assert_eq!(driver.poll(0), ShellStatus::Running);
        // Reap the instant exit: first Waiting carries the two
        // transition events.
        let waited: bool;
        // Wall-clock deadline, not an iteration count: on a loaded
        // machine the fresh child may wait longer than a fast spin
        // loop for its first timeslice.
        let deadline = SystemClock.now_ms().saturating_add(30_000);
        loop {
            match driver.poll(0) {
                ShellStatus::Waiting { .. } => {
                    waited = true;
                    break;
                }
                ShellStatus::Running => {
                    assert!(SystemClock.now_ms() < deadline, "exit never reaped");
                    std::thread::sleep(Duration::from_millis(5));
                }
                other => panic!("unexpected driver status: {other:?}"),
            }
        }
        assert!(waited);
        // Backoff-wait repeats of the same absence stay silent.
        for _ in 0..5 {
            assert!(matches!(driver.poll(0), ShellStatus::Waiting { .. }));
        }
        let events = driver.drain_events();
        assert_eq!(events.len(), 2, "one death, one report: {events:?}");
        assert!(matches!(events[0], SupervisorEvent::ShellExited { .. }));
        assert!(matches!(
            events[1],
            SupervisorEvent::RestartScheduled { .. }
        ));
    }

    #[test]
    fn driver_reports_exhaustion_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut driver = ShellDriver::new(
            RestartPolicy::new(1, 1, 1),
            std::path::PathBuf::from("/bin/false"),
            "tuna-test.sock".to_owned(),
            dir.path().join("control.sock"),
        );
        let reap_exit = |driver: &mut ShellDriver, now: u64| {
            // Wall-clock deadline, not an iteration count: on a loaded
            // machine the fresh child may wait longer than a fast spin
            // loop for its first timeslice.
            let deadline = SystemClock.now_ms().saturating_add(30_000);
            loop {
                match driver.poll(now) {
                    ShellStatus::Waiting { .. } => return,
                    ShellStatus::Running => {
                        assert!(SystemClock.now_ms() < deadline, "exit never reaped");
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    ShellStatus::Exhausted => return,
                    other => panic!("unexpected driver status: {other:?}"),
                }
            }
        };
        assert_eq!(driver.poll(0), ShellStatus::Running);
        reap_exit(&mut driver, 0);
        // Past the backoff: the one budgeted restart respawns.
        assert_eq!(driver.poll(100), ShellStatus::Running);
        reap_exit(&mut driver, 100);
        assert_eq!(driver.poll(200), ShellStatus::Exhausted);
        // Repeated exhausted polls stay silent after the first report.
        for _ in 0..5 {
            assert_eq!(driver.poll(200), ShellStatus::Exhausted);
        }
        let exhausted = driver
            .drain_events()
            .into_iter()
            .filter(|e| matches!(e, SupervisorEvent::BudgetExhausted))
            .count();
        assert_eq!(exhausted, 1);
    }

    #[test]
    fn snapshot_hash_is_deterministic_and_content_free() {
        let ids = [3u64, 1, 2];
        assert_eq!(snapshot_hash(7, &ids), snapshot_hash(7, &ids));
        assert_ne!(snapshot_hash(7, &ids), snapshot_hash(8, &ids));
        assert_ne!(snapshot_hash(7, &ids), snapshot_hash(7, &[1, 2, 4]));
    }

    #[test]
    fn diagnostics_vocabulary_carries_no_content() {
        // Planted stand-ins for sensitive content: no diagnostic
        // string may ever contain window titles or tokens.
        let title = "Secret Project Window";
        let token = "deadbeef-dead-beef-dead-beefdeadbeef";
        let rendered = [
            format!("{:?}", SupervisorEvent::ShellExited { code: Some(1) }),
            format!("{:?}", SupervisorEvent::RestartScheduled { delay_ms: 250 }),
            format!("{:?}", SupervisorEvent::BudgetExhausted),
            format!(
                "{:?}",
                SupervisorEvent::SpawnFailed {
                    kind: io::ErrorKind::NotFound
                }
            ),
            format!("{:?}", ShellStatus::Running),
            format!("{:?}", ShellStatus::Waiting { delay_ms: 250 }),
            format!("{:?}", ShellStatus::Exhausted),
            format!("{:?}", ShellStatus::Fault("spawn failed".to_owned())),
        ];
        // Exact strings lock the redaction-safe vocabulary against
        // future content-carrying additions.
        assert_eq!(rendered[0], "ShellExited { code: Some(1) }");
        assert_eq!(rendered[1], "RestartScheduled { delay_ms: 250 }");
        assert_eq!(rendered[2], "BudgetExhausted");
        assert_eq!(rendered[3], "SpawnFailed { kind: NotFound }");
        assert_eq!(rendered[4], "Running");
        assert_eq!(rendered[5], "Waiting { delay_ms: 250 }");
        assert_eq!(rendered[6], "Exhausted");
        for event in &rendered {
            assert!(!event.contains(title), "diagnostic leaked: {event}");
            assert!(!event.contains(token), "diagnostic leaked: {event}");
        }
        // Artifact notes follow the numbers-only convention (mirrors
        // the 100-run harness assertion per run).
        let note = format!(
            "run {} fault {} rev {}->{} restarts {} hash {:016x}",
            0,
            "kill",
            3,
            4,
            1,
            snapshot_hash(4, &[7])
        );
        assert!(!note.contains(title));
        assert!(!note.contains(token));
    }

    #[test]
    fn backoff_sequence_doubles() {
        let policy = RestartPolicy::new(8, 100, 10_000);
        let delays: Vec<u64> = (0..6).map(|a| policy.next_delay(a)).collect();
        assert_eq!(delays, vec![100, 200, 400, 800, 1_600, 3_200]);
    }

    #[test]
    fn backoff_caps_at_max() {
        let policy = RestartPolicy::new(8, 1_000, 2_500);
        assert_eq!(policy.next_delay(0), 1_000);
        assert_eq!(policy.next_delay(1), 2_000);
        assert_eq!(policy.next_delay(2), 2_500);
        assert_eq!(policy.next_delay(3), 2_500);
        assert_eq!(policy.next_delay(100), 2_500);
    }

    #[test]
    fn backoff_never_overflows() {
        let policy = RestartPolicy::new(u32::MAX, u64::MAX, u64::MAX);
        assert_eq!(policy.next_delay(u32::MAX), u64::MAX);
        let zero = RestartPolicy::new(3, 0, 0);
        assert_eq!(zero.next_delay(5), 0);
    }

    #[test]
    fn budget_exhaustion_uses_manual_clock_without_sleeps() {
        let policy = RestartPolicy::new(1, 1_000, 1_000);
        let clock = ManualClock::new(0);
        let mut sup = Supervisor::new(policy);
        let mut remake = || false_cmd();

        // Initial spawn is free.
        assert_eq!(
            sup.poll(&mut remake, clock.now_ms()).unwrap(),
            ChildEvent::Running
        );
        // /bin/false exits immediately; reap it (wall-clock deadline in
        // case the exit has not been scheduled yet; the fake clock does
        // not move, so the deadline uses the real clock).
        let exited: Option<Option<i32>>;
        let deadline = SystemClock.now_ms().saturating_add(30_000);
        loop {
            match sup.poll(&mut remake, clock.now_ms()).unwrap() {
                ChildEvent::Exited(code) => {
                    exited = Some(code);
                    break;
                }
                ChildEvent::Running => {
                    assert!(SystemClock.now_ms() < deadline, "exit never reaped");
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
        assert_eq!(exited, Some(Some(1)));
        assert_eq!(sup.restarts_used(), 0);
        // Backoff pending: no respawn yet, last exit reported, no spin.
        assert_eq!(
            sup.poll(&mut remake, clock.now_ms()).unwrap(),
            ChildEvent::Exited(Some(1))
        );
        assert!(!sup.has_child());
        assert!(sup.exhaust().is_ok());

        clock.advance(1_000);
        assert_eq!(
            sup.poll(&mut remake, clock.now_ms()).unwrap(),
            ChildEvent::Running
        );
        assert_eq!(sup.restarts_used(), 1);
        assert_eq!(sup.restarts_remaining(), 0);

        let exited: Option<Option<i32>>;
        let deadline = SystemClock.now_ms().saturating_add(30_000);
        loop {
            match sup.poll(&mut remake, clock.now_ms()).unwrap() {
                ChildEvent::Exited(code) => {
                    exited = Some(code);
                    break;
                }
                ChildEvent::Running => {
                    assert!(SystemClock.now_ms() < deadline, "exit never reaped");
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
        assert_eq!(exited, Some(Some(1)));
        assert!(matches!(
            sup.poll(&mut remake, clock.now_ms()),
            Err(SuperviseError::BudgetExhausted)
        ));
        assert!(matches!(
            sup.exhaust(),
            Err(SuperviseError::BudgetExhausted)
        ));
    }

    #[test]
    fn live_true_spawn_observed_exiting() {
        let mut sup = Supervisor::new(RestartPolicy::default());
        sup.spawn(&mut true_cmd()).unwrap();
        let deadline = SystemClock.now_ms().saturating_add(4_000);
        loop {
            let mut remake = || true_cmd();
            match sup.poll(&mut remake, SystemClock.now_ms()).unwrap() {
                ChildEvent::Exited(code) => {
                    assert_eq!(code, Some(0));
                    return;
                }
                ChildEvent::Running => {
                    assert!(SystemClock.now_ms() < deadline, "/bin/true never exited");
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }

    #[test]
    fn live_false_exhausts_two_attempt_budget() {
        let clock = ManualClock::new(0);
        let mut sup = Supervisor::new(RestartPolicy::new(2, 10, 10));
        let mut remake = || false_cmd();
        let start = std::time::Instant::now();

        let mut now = clock.now_ms();
        assert_eq!(sup.poll(&mut remake, now).unwrap(), ChildEvent::Running);
        // Drive: reap exits, jump the fake clock past backoff, respawn.
        // Wall-clock deadline rather than a fixed iteration count: under
        // load a fresh /bin/false may need several sleeps to exit.
        let deadline = SystemClock.now_ms().saturating_add(30_000);
        loop {
            match sup.poll(&mut remake, now).unwrap() {
                ChildEvent::Running => {}
                ChildEvent::Exited(_) => {
                    clock.set(now.saturating_add(10));
                    now = clock.now_ms();
                }
            }
            if sup.has_child() {
                // Give the fresh /bin/false a moment to exit.
                std::thread::sleep(Duration::from_millis(5));
            }
            if matches!(
                sup.poll(&mut remake, now),
                Err(SuperviseError::BudgetExhausted)
            ) {
                break;
            }
            if sup.exhaust().is_err() && !sup.has_child() {
                break;
            }
            assert!(SystemClock.now_ms() < deadline, "budget never exhausted");
        }
        assert!(matches!(
            sup.exhaust(),
            Err(SuperviseError::BudgetExhausted)
        ));
        assert_eq!(sup.restarts_used(), 2);
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
