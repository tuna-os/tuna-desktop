//! Supervising the `tuna-extension-broker` process (ADR 0014). The
//! compositor runs one when `TUNA_EXTENSION_BROKER=1` is set.
//!
//! [`BrokerProcess`] belongs to whoever outlives the shell. It starts the
//! broker and restarts it after a crash with the budget extensions have
//! ([`RestartBudget`]); once that is spent the broker stays off for the
//! session. The shell needs no word from here: its link closes with the
//! broker, and [`crate::link::ShellView`] spends a budget of its own
//! before it shows the extensions unavailable.

use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Instant;

use rustix::process::{getppid, set_parent_process_death_signal, Pid, Signal};

use crate::supervisor::{Decision, RestartBudget};

/// Names the socket the broker accepts shells on.
pub const RECONNECT_SOCKET_ENV: &str = "TUNA_EXTENSION_BROKER_SOCKET";
/// Names the process the broker must not outlive ([`follow_owner`]).
pub const OWNER_PID_ENV: &str = "TUNA_EXTENSION_BROKER_OWNER_PID";

/// In the broker: have the kernel kill this process when its owner dies.
/// An owner that is killed never drops its [`BrokerProcess`], and a broker
/// left behind would hold the socket the next session needs. Does nothing
/// without [`OWNER_PID_ENV`].
pub fn follow_owner() -> Result<(), String> {
    let Some(owner) = std::env::var_os(OWNER_PID_ENV) else {
        return Ok(());
    };
    let owner = owner
        .to_str()
        .and_then(|pid| pid.parse().ok())
        .and_then(Pid::from_raw)
        .ok_or_else(|| format!("{OWNER_PID_ENV} must be a process id"))?;
    set_parent_process_death_signal(Some(Signal::KILL))
        .map_err(|e| format!("cannot follow the owner's exit: {e}"))?;
    // It may have died before the signal was set.
    if getppid() != Some(owner) {
        return Err("the owner has exited".into());
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrokerStatus {
    Running,
    /// Down; a [`BrokerProcess::poll`] at or after `at` starts it again.
    Restarting {
        at: Instant,
    },
    /// The budget is spent: off for the session.
    Unavailable,
}

/// One supervised broker, killed when this is dropped.
#[derive(Debug)]
pub struct BrokerProcess {
    program: PathBuf,
    socket: PathBuf,
    child: Option<Child>,
    budget: RestartBudget,
    /// When to start it again, while `child` is `None`.
    restart_at: Option<Instant>,
}

impl BrokerProcess {
    /// Start `program`, which accepts shells on `socket`. A failure to
    /// start counts as a crash.
    pub fn start(program: impl Into<PathBuf>, socket: impl Into<PathBuf>, now: Instant) -> Self {
        let mut broker = Self {
            program: program.into(),
            socket: socket.into(),
            child: None,
            budget: RestartBudget::new(),
            restart_at: None,
        };
        broker.spawn(now);
        broker
    }

    /// Notice an exit and restart the broker when that is due. Never
    /// blocks; call it regularly.
    pub fn poll(&mut self, now: Instant) -> BrokerStatus {
        if let Some(child) = &mut self.child {
            match child.try_wait() {
                Ok(None) => {}
                Ok(Some(status)) => self.failed(format_args!("exited with {status}"), now),
                Err(error) => {
                    self.kill();
                    self.failed(format_args!("wait failed: {error}"), now);
                }
            }
        } else if self.restart_at.is_some_and(|at| now >= at) {
            self.spawn(now);
        }
        match (&self.child, self.restart_at) {
            (Some(_), _) => BrokerStatus::Running,
            (None, Some(at)) => BrokerStatus::Restarting { at },
            (None, None) => BrokerStatus::Unavailable,
        }
    }

    /// The running broker's process id.
    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    fn spawn(&mut self, now: Instant) {
        self.restart_at = None;
        match self.try_spawn() {
            Ok(child) => self.child = Some(child),
            Err(error) => self.failed(format_args!("cannot start: {error}"), now),
        }
    }

    fn try_spawn(&self) -> io::Result<Child> {
        // The broker wants a shell link on stdin. This one is closed at
        // once, so every shell connects through the socket.
        let (link, _) = UnixStream::pair()?;
        Command::new(&self.program)
            .env(RECONNECT_SOCKET_ENV, &self.socket)
            .env(OWNER_PID_ENV, std::process::id().to_string())
            .stdin(Stdio::from(OwnedFd::from(link)))
            .spawn()
    }

    fn failed(&mut self, reason: std::fmt::Arguments<'_>, now: Instant) {
        self.child = None;
        match self.budget.failed(now) {
            Decision::RestartAfter(delay) => {
                self.restart_at = Some(now + delay);
                eprintln!(
                    "tuna-extension-broker: {reason}; restarting in {}s",
                    delay.as_secs()
                );
            }
            Decision::Disable => {
                self.restart_at = None;
                eprintln!("tuna-extension-broker: unavailable for this session: {reason}");
            }
        }
    }

    fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for BrokerProcess {
    fn drop(&mut self) {
        self.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supervisor::BACKOFF;
    use std::time::Duration;

    #[test]
    fn a_broker_that_cannot_start_spends_the_budget() {
        let mut now = Instant::now();
        let mut broker = BrokerProcess::start("/nonexistent/broker", "/nonexistent/socket", now);
        for delay in BACKOFF {
            let waiting = BrokerStatus::Restarting { at: now + delay };
            assert_eq!(broker.poll(now), waiting);
            // Polling early neither restarts it nor costs budget.
            assert_eq!(broker.poll(now + delay - Duration::from_millis(1)), waiting);
            now += delay;
            broker.poll(now);
        }
        assert_eq!(broker.poll(now), BrokerStatus::Unavailable);
        assert_eq!(
            broker.poll(now + Duration::from_secs(3600)),
            BrokerStatus::Unavailable
        );
    }
}
