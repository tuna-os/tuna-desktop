//! When a drive syncs by itself: the delays, and the wait between two syncs.
//! `service::start_syncing` runs it.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::task::Wake;
use std::time::{Duration, Instant};

/// A sync reads and hashes every file of the drive, so the delay is this many
/// times what the last one took: at most a twentieth of the time is spent on
/// it.
const REST: u32 = 20;

/// How long a drive waits after a sync has ended before it starts the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Schedule {
    /// The delay after a short sync without failures.
    pub shortest: Duration,
    /// The longest delay, after a long sync or repeated failures.
    pub longest: Duration,
}

impl Default for Schedule {
    fn default() -> Self {
        Self {
            shortest: Duration::from_secs(5 * 60),
            longest: Duration::from_secs(60 * 60),
        }
    }
}

impl Schedule {
    /// The delay after a sync that took `took`. If something `failed`, it is
    /// twice the `previous` delay, or twice the normal one if that is longer.
    pub(crate) fn delay(&self, previous: Duration, took: Duration, failed: bool) -> Duration {
        let normal = took.saturating_mul(REST).max(self.shortest);
        let delay = if failed {
            normal.max(previous).saturating_mul(2)
        } else {
            normal
        };
        delay.min(self.longest)
    }
}

/// Why a wait ended.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Woken {
    /// No further sync may start.
    Stopped,
    /// Something that was polled with the alarm as its waker may be ready, such
    /// as the closing of the connection.
    Watched,
    /// [`Alarm::resume`]: syncing was resumed, or a drive is gone.
    Resumed,
    /// The time is over.
    Due,
}

#[derive(Default)]
struct Signals {
    stopped: bool,
    watched: bool,
    resumed: bool,
}

/// What ends the wait of a thread early: of one drive's worker, or of the one
/// that follows the accounts or the conditions for a pause. A signal given
/// while the thread is busy ends its next wait.
#[derive(Default)]
pub(crate) struct Alarm {
    signals: Mutex<Signals>,
    given: Condvar,
}

impl Alarm {
    fn signals(&self) -> MutexGuard<'_, Signals> {
        self.signals.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// For good.
    pub(crate) fn stop(&self) {
        self.signals().stopped = true;
        self.given.notify_all();
    }

    pub(crate) fn resume(&self) {
        self.signals().resumed = true;
        self.given.notify_all();
    }

    /// Waits for a signal, or until `due` if there is one.
    pub(crate) fn wait(&self, due: Option<Instant>) -> Woken {
        let mut signals = self.signals();
        loop {
            if signals.stopped {
                return Woken::Stopped;
            }
            if std::mem::take(&mut signals.watched) {
                return Woken::Watched;
            }
            if std::mem::take(&mut signals.resumed) {
                return Woken::Resumed;
            }
            signals = match due {
                None => self
                    .given
                    .wait(signals)
                    .unwrap_or_else(PoisonError::into_inner),
                Some(due) => {
                    let left = due.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Woken::Due;
                    }
                    let waited = self.given.wait_timeout(signals, left);
                    waited.unwrap_or_else(PoisonError::into_inner).0
                }
            };
        }
    }
}

/// Lets the thread watch futures while it waits, such as the `closed` one of its
/// connection.
impl Wake for Alarm {
    fn wake(self: Arc<Self>) {
        self.signals().watched = true;
        self.given.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);

    #[test]
    fn the_delay_grows_with_the_duration_of_the_sync_between_its_limits() {
        let schedule = Schedule::default();
        let delay = |took| schedule.delay(Duration::ZERO, took, false);
        assert_eq!(delay(Duration::ZERO), 5 * MINUTE);
        assert_eq!(delay(Duration::from_secs(15)), 5 * MINUTE);
        assert_eq!(delay(Duration::from_secs(30)), 10 * MINUTE);
        assert_eq!(delay(3 * MINUTE), 60 * MINUTE);
        assert_eq!(delay(4 * MINUTE), 60 * MINUTE);
        assert_eq!(delay(Duration::MAX), 60 * MINUTE);
    }

    #[test]
    fn failures_double_the_delay_up_to_the_limit_and_a_success_resets_it() {
        let schedule = Schedule::default();
        let short = Duration::from_secs(1);
        let mut delay = Duration::ZERO;
        for minutes in [10, 20, 40, 60, 60] {
            delay = schedule.delay(delay, short, true);
            assert_eq!(delay, minutes * MINUTE);
        }
        delay = schedule.delay(delay, short, false);
        assert_eq!(delay, 5 * MINUTE);
        assert_eq!(schedule.delay(delay, short, true), 10 * MINUTE);

        // A long sync that fails waits longer than one that does not, and a
        // short failure after it does not shorten the delay.
        let long = schedule.delay(Duration::ZERO, MINUTE, true);
        assert_eq!(long, 40 * MINUTE);
        assert_eq!(schedule.delay(long, short, true), 60 * MINUTE);
        assert_eq!(schedule.delay(long, Duration::MAX, true), 60 * MINUTE);
    }

    #[test]
    fn a_signal_given_before_the_wait_is_not_lost() {
        let alarm = Alarm::default();
        alarm.resume();
        assert_eq!(alarm.wait(None), Woken::Resumed);
        // Once only.
        assert_eq!(alarm.wait(Some(Instant::now())), Woken::Due);
        alarm.resume();
        alarm.stop();
        assert_eq!(alarm.wait(None), Woken::Stopped);
        assert_eq!(alarm.wait(None), Woken::Stopped);
    }
}
