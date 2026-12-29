//! When a drive syncs by itself: the delays, and the wait between two syncs.
//! `service::start_syncing` runs it, and the file watch ([`crate::watch`]) wakes
//! it early after a local change.

use std::collections::BTreeSet;
use std::os::fd::OwnedFd;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::task::Wake;
use std::time::{Duration, Instant};

use crate::tree::RelPath;

/// A sync reads and hashes every file of the drive, so the delay is this many
/// times what the last one took: at most a twentieth of the time is spent on
/// it. A sync of the files that the watch named is not such a sync, and does
/// not wait for it: see [`Schedule::quiet_after`].
const REST: u32 = 20;

/// How long a drive waits after a sync has ended before it starts the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Schedule {
    /// How long after the last local change the file watch starts a sync.
    pub quiet: Duration,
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
            quiet: Duration::from_secs(5),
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

    /// How long after a sync the file watch may not start a sync of the whole
    /// drive: the time in proportion to what the sync took, or all of the
    /// `delay` if something `failed`.
    pub(crate) fn rest(&self, delay: Duration, took: Duration, failed: bool) -> Duration {
        if failed {
            delay
        } else {
            took.saturating_mul(REST).min(delay)
        }
    }

    /// How long after a sync the file watch may not start one of the files it
    /// named, which costs only those files: none, unless something `failed`,
    /// when it is all of the `delay`, so that a change does not make a drive
    /// that cannot be reached try again at once.
    pub(crate) fn quiet_after(&self, delay: Duration, failed: bool) -> Duration {
        if failed {
            delay
        } else {
            Duration::ZERO
        }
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
    /// A watched change may have altered the overall status.
    StatusChanged,
    /// Files changed, and the quiet period after that is over.
    /// [`Alarm::take_changes`] tells which.
    Changed,
    /// The time is over.
    Due,
}

#[derive(Default)]
struct Signals {
    stopped: bool,
    watched: bool,
    resumed: bool,
    notified: bool,
    changes: Changes,
    generation: u64,
    /// When the last change was, if there are any.
    changed_at: Option<Instant>,
    /// Written to when stopping: the file watch waits for it.
    watch: Option<Arc<OwnedFd>>,
    /// Told after a change, for the service's overall status.
    changed_callback: Option<Arc<dyn Fn() + Send + Sync>>,
}

/// The files the file watch told of.
#[derive(Debug, Default, Clone)]
pub(crate) struct Changes {
    pub(crate) files: BTreeSet<RelPath>,
    /// Which files is not known.
    pub(crate) unknown: bool,
}

/// The most files that are kept by name.
const CHANGES: usize = 1000;

fn end_watch(watch: &OwnedFd) {
    // Fails only if it was written to very often, and then it has ended.
    let _ = rustix::io::write(watch, &1_u64.to_ne_bytes());
}

/// The wait of a worker for changes.
#[derive(Clone, Copy)]
pub(crate) struct Quiet {
    /// How long after the last change.
    pub(crate) period: Duration,
    /// Not before this.
    pub(crate) earliest: Instant,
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
        let mut signals = self.signals();
        signals.stopped = true;
        if let Some(watch) = signals.watch.take() {
            end_watch(&watch);
        }
        self.given.notify_all();
    }

    /// Lets [`stop`](Self::stop) end a file watch too, also one that was
    /// stopped before.
    pub(crate) fn stops(&self, watch: Arc<OwnedFd>) {
        let mut signals = self.signals();
        if signals.stopped {
            end_watch(&watch);
        } else {
            signals.watch = Some(watch);
        }
    }

    /// Calls `callback` after each change the watch reports, on its thread.
    pub(crate) fn on_change(&self, callback: impl Fn() + Send + Sync + 'static) {
        self.signals().changed_callback = Some(Arc::new(callback));
    }

    fn notify_changed(&self) {
        let callback = self.signals().changed_callback.clone();
        if let Some(callback) = callback {
            callback();
        }
    }

    /// Wakes the worker so it can signal the overall status.
    pub(crate) fn status_changed(&self) {
        self.signals().notified = true;
        self.given.notify_all();
    }

    pub(crate) fn changed(&self, files: impl IntoIterator<Item = RelPath>) {
        {
            let mut signals = self.signals();
            signals.changes.files.extend(files);
            if signals.changes.files.len() > CHANGES {
                signals.changes.files.clear();
                signals.changes.unknown = true;
            }
            signals.generation = signals.generation.wrapping_add(1);
            signals.changed_at = Some(Instant::now());
            self.given.notify_all();
        }
        self.notify_changed();
    }

    pub(crate) fn changed_unknown(&self) {
        {
            let mut signals = self.signals();
            signals.changes.unknown = true;
            signals.generation = signals.generation.wrapping_add(1);
            signals.changed_at = Some(Instant::now());
            self.given.notify_all();
        }
        self.notify_changed();
    }

    /// Starts the quiet period again, if there are changes.
    pub(crate) fn still_changing(&self) {
        if let Some(changed_at) = &mut self.signals().changed_at {
            *changed_at = Instant::now();
        }
    }

    /// The changes waiting, without taking them.
    pub(crate) fn pending(&self) -> Changes {
        self.signals().changes.clone()
    }

    /// The changes waiting, and which batch they are.
    pub(crate) fn snapshot(&self) -> (Changes, u64) {
        let signals = self.signals();
        (signals.changes.clone(), signals.generation)
    }

    #[cfg(test)]
    pub(crate) fn take_changes(&self) -> Changes {
        let mut signals = self.signals();
        signals.changed_at = None;
        std::mem::take(&mut signals.changes)
    }

    /// Takes the changes of `generation`, if no newer batch arrived.
    pub(crate) fn take_changes_at(&self, generation: u64) -> Option<Changes> {
        let mut signals = self.signals();
        if signals.generation != generation {
            return None;
        }
        signals.changed_at = None;
        Some(std::mem::take(&mut signals.changes))
    }

    pub(crate) fn resume(&self) {
        self.signals().resumed = true;
        self.given.notify_all();
    }

    /// Waits for a signal, or until `due` if there is one, or for changes if
    /// there is a `quiet`. Changes never make it wait longer than `due`.
    pub(crate) fn wait(&self, due: Option<Instant>, quiet: Option<Quiet>) -> Woken {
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
            if std::mem::take(&mut signals.notified) {
                return Woken::StatusChanged;
            }
            let settled = quiet.and_then(|quiet| {
                let settled = signals.changed_at?.checked_add(quiet.period)?;
                Some(settled.max(quiet.earliest))
            });
            let now = Instant::now();
            if due.is_some_and(|due| due <= now) {
                return Woken::Due;
            }
            if settled.is_some_and(|settled| settled <= now) {
                return Woken::Changed;
            }
            signals = match due.into_iter().chain(settled).min() {
                None => self
                    .given
                    .wait(signals)
                    .unwrap_or_else(PoisonError::into_inner),
                Some(until) => {
                    let left = until.saturating_duration_since(now);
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
        assert_eq!(alarm.wait(None, None), Woken::Resumed);
        // Once only.
        assert_eq!(alarm.wait(Some(Instant::now()), None), Woken::Due);
        alarm.resume();
        alarm.stop();
        assert_eq!(alarm.wait(None, None), Woken::Stopped);
        assert_eq!(alarm.wait(None, None), Woken::Stopped);
    }

    #[test]
    fn the_watch_may_shorten_the_shortest_delay_but_not_the_rest_or_a_backoff() {
        let schedule = Schedule::default();
        let second = Duration::from_secs(1);
        assert_eq!(schedule.rest(5 * MINUTE, second, false), 20 * second);
        assert_eq!(
            schedule.rest(60 * MINUTE, Duration::MAX, false),
            60 * MINUTE
        );
        assert_eq!(schedule.rest(10 * MINUTE, second, true), 10 * MINUTE);
    }

    #[test]
    fn the_watch_may_sync_the_files_it_named_at_once_unless_the_last_sync_failed() {
        let schedule = Schedule::default();
        assert_eq!(schedule.quiet_after(60 * MINUTE, false), Duration::ZERO);
        assert_eq!(schedule.quiet_after(10 * MINUTE, true), 10 * MINUTE);
    }

    #[test]
    fn changes_wake_after_the_quiet_period_but_not_before_the_earliest_time() {
        let alarm = Alarm::default();
        let path = || RelPath::new("a").unwrap();
        let period = Duration::from_millis(20);
        let started = Instant::now();
        let quiet = |earliest| Some(Quiet { period, earliest });
        alarm.changed([path()]);
        assert_eq!(alarm.wait(None, quiet(started)), Woken::Changed);
        assert!(started.elapsed() >= period);
        // They stay until they are taken.
        let later = started + 3 * period;
        assert_eq!(alarm.wait(None, quiet(later)), Woken::Changed);
        assert!(Instant::now() >= later);
        assert!(alarm.take_changes().files.contains(&path()));
        let soon = Instant::now() + period;
        assert_eq!(alarm.wait(Some(soon), quiet(started)), Woken::Due);
    }

    #[test]
    fn writing_puts_the_sync_off_but_not_past_the_timer() {
        let alarm = Alarm::default();
        // Nothing to put off.
        alarm.still_changing();
        let started = Instant::now();
        let quiet = Some(Quiet {
            period: MINUTE,
            earliest: started,
        });
        let due = started + Duration::from_millis(20);
        alarm.changed([RelPath::new("a").unwrap()]);
        alarm.still_changing();
        assert_eq!(alarm.wait(Some(due), quiet), Woken::Due);
        assert!(started.elapsed() < MINUTE);
    }

    #[test]
    fn many_changes_are_not_kept_by_name() {
        let alarm = Alarm::default();
        let paths = (0..=CHANGES).map(|n| RelPath::new(&n.to_string()).unwrap());
        alarm.changed(paths);
        let changes = alarm.take_changes();
        assert!(changes.unknown && changes.files.is_empty());
    }
}
