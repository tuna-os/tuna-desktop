//! What the shell tells malcontent-timerd about this session's use
//! (`RecordUsage`, #1637): the bookkeeping, apart from the bus.
//!
//! timerd estimates a daily limit's end as now plus the time left, so it has
//! to learn how long the user has been active. [`UsageRecorder`] gets the
//! same clock samples and active verdict as the wellbeing screen-time
//! tracker, but shares none of its state: it lives in memory only and does
//! not depend on `history-enabled`, so turning the history off does not stop
//! it.
//!
//! Deliberate deviation from GNOME: gnome-shell reports a period when it
//! ends. Tuna also reports the open one every [`CHECKPOINT_MS`] of
//! activity, so a crash or a killed shell loses at most that much.

use std::time::Duration;

use glib::prelude::*;

use crate::malcontent::next_retry;
use crate::wellbeing::{ClockJump, ClockSample};

pub const RECORD_TYPE: &str = "login-session";
const INVALID_RECORD: &str = "org.freedesktop.MalcontentTimer1.Child.Error.InvalidRecord";
/// Continuous activity is reported at least this often.
const CHECKPOINT_MS: i64 = 5 * 60 * 1000;

/// A period of activity in Unix seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsageSpan {
    start_secs: i64,
    end_secs: i64,
}

/// The `RecordUsage` argument. A login session has no identifier.
pub fn record_usage_args(spans: &[UsageSpan]) -> glib::Variant {
    let seconds = |secs: i64| u64::try_from(secs).unwrap_or(0);
    let entries: Vec<(u64, u64, &str, &str)> = spans
        .iter()
        .map(|span| {
            let (start, end) = (seconds(span.start_secs), seconds(span.end_secs));
            (start, end, RECORD_TYPE, "")
        })
        .collect();
    (entries,).to_variant()
}

/// Why an estimate is being read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EstimateTrigger {
    /// timerd sent `EstimatedTimesChanged`, as it does after each recording:
    /// recording again in answer would never end.
    Announced,
    Other,
}

/// How a `RecordUsage` call ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordReply {
    Accepted,
    /// timerd refuses this batch and always will.
    Invalid,
    Failed,
}

impl RecordReply {
    pub fn from_error(error: &glib::Error) -> Self {
        if gio::DBusError::remote_error(error).as_deref() == Some(INVALID_RECORD) {
            Self::Invalid
        } else {
            Self::Failed
        }
    }
}

/// What to do after a `RecordUsage` call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordNext {
    Nothing,
    /// A span finished during the call.
    SendMore,
    /// Try again after this long. `first` is false for later failures in a
    /// row.
    Retry {
        delay: Duration,
        first: bool,
    },
}

/// What one poll asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct UsagePoll {
    /// Activity began: the last estimate assumed it had never stopped.
    pub resumed: bool,
    /// There is usage to report now.
    pub send: bool,
}

/// The active periods timerd has not accepted yet. Time leaves here when it
/// is sent and comes back only if the call fails, so the open span always
/// starts where the last sent one ended.
#[derive(Debug, Default)]
pub struct UsageRecorder {
    limits_on: bool,
    /// Start of the open span's unsent part, while the user is active.
    open_since: Option<i64>,
    /// Finished and unsent, oldest first. Empty while limits are off.
    finished: Vec<UsageSpan>,
    /// The batch of the call in flight.
    in_flight: Option<Vec<UsageSpan>>,
    failures: u32,
    last_poll: Option<ClockSample>,
    clock_offset_ms: i64,
    /// Monotonic time of the last send, or of the open span's start.
    checkpoint_mono_ms: i64,
}

impl UsageRecorder {
    /// Follow the policy. While limits are off only the open span is kept,
    /// so turning them on reports the current period and nothing older.
    pub fn set_limits(&mut self, on: bool) {
        self.limits_on = on;
        if !on {
            self.finished.clear();
            self.failures = 0;
        }
    }

    /// One poll step, with the screen-time tracker's sample and verdict.
    pub fn poll(&mut self, now: ClockSample, active: bool) -> UsagePoll {
        let mut ended = false;
        if let Some(last) = self.last_poll {
            match ClockJump::between(last, now, &mut self.clock_offset_ms) {
                ClockJump::None => {}
                ClockJump::Suspend => ended = self.finish_open(last.wall_secs()),
                ClockJump::Step(delta_secs) => self.shift(delta_secs),
            }
        } else {
            self.clock_offset_ms = now.offset_ms();
        }
        self.last_poll = Some(now);

        let resumed = active && self.open_since.is_none();
        if resumed {
            self.open_since = Some(now.wall_secs());
            self.checkpoint_mono_ms = now.mono_ms;
        } else if !active {
            ended |= self.finish_open(now.wall_secs());
        }
        let checkpoint_due =
            self.open_since.is_some() && now.mono_ms - self.checkpoint_mono_ms >= CHECKPOINT_MS;
        // After a failure, older spans wait for the retry.
        let unsent = self.failures == 0 && !self.finished.is_empty();
        UsagePoll {
            resumed,
            send: self.limits_on && (ended || unsent || checkpoint_due),
        }
    }

    /// The wellbeing clock changed between controlled and real time, which
    /// says nothing about use: end the span at the last sample. The next
    /// poll opens a new one.
    pub fn clock_switched(&mut self, now: ClockSample) {
        if let Some(last) = self.last_poll {
            self.finish_open(last.wall_secs());
        }
        self.clock_offset_ms = now.offset_ms();
        self.last_poll = Some(now);
    }

    /// The batch to send now, or `None` when there is nothing new, limits
    /// are off or a call is in flight. The caller sends it and reports the
    /// answer to [`finish_record`](Self::finish_record).
    pub fn begin_record(&mut self) -> Option<Vec<UsageSpan>> {
        if self.in_flight.is_some() {
            return None;
        }
        let batch = self.take_unsent()?;
        self.in_flight = Some(batch.clone());
        Some(batch)
    }

    /// The batch to send before reading an estimate.
    pub fn begin_record_for_estimate(
        &mut self,
        trigger: EstimateTrigger,
    ) -> Option<Vec<UsageSpan>> {
        match trigger {
            EstimateTrigger::Announced => None,
            EstimateTrigger::Other => self.begin_record(),
        }
    }

    /// The last batch, whose answer nobody will read. It does not wait for a
    /// call in flight, whose own spans are left out.
    pub fn shutdown(&mut self, now: ClockSample) -> Option<Vec<UsageSpan>> {
        self.poll(now, false);
        self.take_unsent()
    }

    pub fn finish_record(&mut self, reply: RecordReply) -> RecordNext {
        let Some(mut unsent) = self.in_flight.take() else {
            return RecordNext::Nothing;
        };
        if reply != RecordReply::Failed {
            self.failures = 0;
            return if self.finished.is_empty() {
                RecordNext::Nothing
            } else {
                RecordNext::SendMore
            };
        }
        for span in self.finished.drain(..) {
            push_joined(&mut unsent, span);
        }
        if let Some(span) = unsent.pop_if(|span| Some(span.end_secs) == self.open_since) {
            self.open_since = Some(span.start_secs);
        }
        if !self.limits_on {
            return RecordNext::Nothing;
        }
        self.finished = unsent;
        let first = self.failures == 0;
        RecordNext::Retry {
            delay: next_retry(&mut self.failures),
            first,
        }
    }

    /// Everything unsent up to the last poll, including the open span so far.
    fn take_unsent(&mut self) -> Option<Vec<UsageSpan>> {
        if !self.limits_on {
            return None;
        }
        let last = self.last_poll?;
        let now_secs = last.wall_secs();
        let mut batch = std::mem::take(&mut self.finished);
        if let Some(start_secs) = self.open_since.filter(|start| *start < now_secs) {
            let open = UsageSpan {
                start_secs,
                end_secs: now_secs,
            };
            push_joined(&mut batch, open);
            self.open_since = Some(now_secs);
        }
        self.checkpoint_mono_ms = last.mono_ms;
        // A step the baseline has not taken up yet, or a clock switch, can
        // leave the end of a span in the future.
        batch.retain_mut(|span| {
            span.end_secs = span.end_secs.min(now_secs);
            span.start_secs < span.end_secs
        });
        (!batch.is_empty()).then_some(batch)
    }

    /// Close the open span; true if that leaves something to report.
    fn finish_open(&mut self, end_secs: i64) -> bool {
        let Some(start_secs) = self.open_since.take() else {
            return false;
        };
        let report = self.limits_on && start_secs < end_secs;
        if report {
            let span = UsageSpan {
                start_secs,
                end_secs,
            };
            push_joined(&mut self.finished, span);
        }
        report
    }

    fn shift(&mut self, delta_secs: i64) {
        if let Some(start) = &mut self.open_since {
            *start += delta_secs;
        }
        let sent = self.in_flight.iter_mut().flatten();
        for span in self.finished.iter_mut().chain(sent) {
            span.start_secs += delta_secs;
            span.end_secs += delta_secs;
        }
    }
}

/// Append a span, as one with the previous if nothing lies between them.
fn push_joined(spans: &mut Vec<UsageSpan>, span: UsageSpan) {
    match spans.last_mut() {
        Some(last) if last.end_secs == span.start_secs => last.end_secs = span.end_secs,
        _ => spans.push(span),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wellbeing::{HistoryStore, ScreenTimeSettings, ScreenTimeTracker};

    const T0: i64 = 1_760_000_000;

    /// `secs` after the start on a clock whose wall time is `step` ahead.
    fn stepped(secs: i64, step: i64) -> ClockSample {
        ClockSample {
            wall_ms: (T0 + secs + step) * 1000,
            mono_ms: secs * 1000,
        }
    }

    fn at(secs: i64) -> ClockSample {
        stepped(secs, 0)
    }

    fn spans(of: &[(i64, i64)]) -> Option<Vec<UsageSpan>> {
        let span = |&(start, end): &(i64, i64)| UsageSpan {
            start_secs: T0 + start,
            end_secs: T0 + end,
        };
        Some(of.iter().map(span).collect())
    }

    /// Active since `at(0)`, with session limits on.
    fn recorder() -> UsageRecorder {
        let mut usage = UsageRecorder::default();
        usage.set_limits(true);
        assert!(usage.poll(at(0), true).resumed);
        usage
    }

    fn accept(usage: &mut UsageRecorder) {
        assert_eq!(
            usage.finish_record(RecordReply::Accepted),
            RecordNext::Nothing
        );
    }

    #[test]
    fn malcontent_usage_spans_follow_the_active_edges() {
        let mut usage = recorder();
        assert_eq!(usage.poll(at(30), true), UsagePoll::default());
        let ended = usage.poll(at(60), false);
        assert!(ended.send && !ended.resumed);
        assert_eq!(usage.begin_record(), spans(&[(0, 60)]));
        accept(&mut usage);
        assert_eq!(usage.poll(at(90), false), UsagePoll::default());
        assert_eq!(usage.begin_record(), None, "idle time is not use");

        let resumed = usage.poll(at(120), true);
        assert!(resumed.resumed && !resumed.send);
        assert_eq!(usage.begin_record(), None, "an empty span is not sent");
        usage.poll(at(150), false);
        assert_eq!(usage.begin_record(), spans(&[(120, 150)]));
    }

    #[test]
    fn malcontent_usage_ends_at_the_last_poll_before_a_suspend() {
        let mut usage = recorder();
        usage.poll(at(30), true);
        let woken = usage.poll(stepped(31, 3600), true);
        assert!(woken.send && woken.resumed);
        assert_eq!(usage.begin_record(), spans(&[(0, 30)]));
        accept(&mut usage);
        usage.poll(stepped(41, 3600), false);
        assert_eq!(usage.begin_record(), spans(&[(3631, 3641)]));
    }

    #[test]
    fn malcontent_usage_clock_step_shifts_unsent_spans() {
        for step in [-500, 90] {
            let mut usage = recorder();
            usage.poll(at(10), false);
            usage.poll(at(20), true);
            usage.poll(stepped(30, step), true);
            assert_eq!(
                usage.begin_record(),
                spans(&[(step, step + 10), (step + 20, step + 30)])
            );
            // The batch in flight shifts too, should it come back.
            usage.poll(stepped(40, 2 * step), true);
            usage.finish_record(RecordReply::Failed);
            assert_eq!(
                usage.begin_record(),
                spans(&[(2 * step, 2 * step + 10), (2 * step + 20, 2 * step + 40)])
            );
        }
    }

    /// Less than a whole step back must not put a span's end in the future.
    #[test]
    fn malcontent_usage_never_ends_after_the_current_sample() {
        let mut usage = recorder();
        usage.poll(at(10), false);
        let slipped = ClockSample {
            wall_ms: (T0 + 10) * 1000 - 500,
            mono_ms: 10_000,
        };
        usage.poll(slipped, true);
        assert_eq!(usage.begin_record(), spans(&[(0, 9)]));
        accept(&mut usage);
        usage.poll(slipped, false);
        assert_eq!(usage.begin_record(), None);
    }

    #[test]
    fn malcontent_usage_clock_switch_starts_a_new_span() {
        let controlled = |secs: i64| ClockSample {
            wall_ms: (T0 + secs) * 1000,
            mono_ms: (T0 + secs) * 1000,
        };
        let mut usage = recorder();
        usage.poll(at(20), true);
        usage.clock_switched(controlled(5000));
        let first = usage.poll(controlled(5000), true);
        assert!(first.resumed && first.send);
        assert_eq!(usage.begin_record(), spans(&[(0, 20)]));
        accept(&mut usage);
        usage.poll(controlled(5010), false);
        assert_eq!(usage.begin_record(), spans(&[(5000, 5010)]));
    }

    #[test]
    fn malcontent_usage_sends_nothing_while_limits_are_off() {
        let mut usage = UsageRecorder::default();
        usage.poll(at(0), true);
        assert!(!usage.poll(at(400), true).send);
        assert_eq!(usage.begin_record(), None);
        assert!(!usage.poll(at(410), false).send);
        assert_eq!(usage.shutdown(at(420)), None);

        let mut usage = recorder();
        usage.poll(at(10), false);
        usage.set_limits(false);
        assert_eq!(usage.begin_record(), None);
    }

    #[test]
    fn malcontent_usage_enabling_limits_reports_the_open_span_only() {
        let mut usage = UsageRecorder::default();
        usage.poll(at(0), true);
        usage.poll(at(10), false);
        usage.poll(at(20), true);
        usage.poll(at(50), true);
        usage.set_limits(true);
        assert_eq!(usage.begin_record(), spans(&[(20, 50)]));

        // Limits off again before the call fails: the open part is kept.
        usage.poll(at(60), true);
        usage.set_limits(false);
        assert_eq!(
            usage.finish_record(RecordReply::Failed),
            RecordNext::Nothing
        );
        usage.set_limits(true);
        assert_eq!(usage.begin_record(), spans(&[(20, 60)]));
    }

    #[test]
    fn malcontent_usage_does_not_resend_accepted_time() {
        let mut usage = recorder();
        usage.poll(at(30), true);
        assert_eq!(usage.begin_record(), spans(&[(0, 30)]));
        accept(&mut usage);
        assert_eq!(usage.begin_record(), None);
        usage.poll(at(40), false);
        assert_eq!(usage.begin_record(), spans(&[(30, 40)]));
    }

    #[test]
    fn malcontent_usage_checkpoints_every_five_minutes() {
        let mut usage = recorder();
        assert!(!usage.poll(at(299), true).send);
        assert!(usage.poll(at(300), true).send);
        assert_eq!(usage.begin_record(), spans(&[(0, 300)]));
        accept(&mut usage);
        assert!(!usage.poll(at(599), true).send);
        assert!(usage.poll(at(600), true).send);
    }

    #[test]
    fn malcontent_usage_failure_keeps_spans_and_success_clears_them() {
        let mut usage = recorder();
        usage.poll(at(300), true);
        assert_eq!(usage.begin_record(), spans(&[(0, 300)]));
        let RecordNext::Retry { delay, first: true } = usage.finish_record(RecordReply::Failed)
        else {
            panic!("the first failure is retried and logged");
        };
        // The retry sets the pace, not every poll.
        assert!(!usage.poll(at(330), true).send);
        assert_eq!(usage.begin_record(), spans(&[(0, 330)]));
        let RecordNext::Retry {
            delay: longer,
            first: false,
        } = usage.finish_record(RecordReply::Failed)
        else {
            panic!("the second failure is retried without a log line");
        };
        assert!(longer > delay);

        usage.poll(at(340), false);
        assert!(!usage.poll(at(350), false).send);
        assert_eq!(usage.begin_record(), spans(&[(0, 340)]));
        accept(&mut usage);
        assert_eq!(usage.begin_record(), None);
        assert_eq!(usage.failures, 0);
    }

    #[test]
    fn malcontent_usage_has_one_call_in_flight() {
        let mut usage = recorder();
        usage.poll(at(10), true);
        assert!(usage.begin_record().is_some());
        usage.poll(at(20), false);
        assert_eq!(usage.begin_record(), None);
        assert_eq!(
            usage.finish_record(RecordReply::Accepted),
            RecordNext::SendMore
        );
        assert_eq!(usage.begin_record(), spans(&[(10, 20)]));
    }

    #[test]
    fn malcontent_usage_invalid_record_drops_the_batch() {
        let error = |name| gio::DBusError::new_for_dbus_error(name, "no");
        let invalid = RecordReply::from_error(&error(INVALID_RECORD));
        assert_eq!(invalid, RecordReply::Invalid);
        for name in [
            "org.freedesktop.MalcontentTimer1.Child.Error.Busy",
            "org.freedesktop.DBus.Error.ServiceUnknown",
        ] {
            assert_eq!(RecordReply::from_error(&error(name)), RecordReply::Failed);
        }

        let mut usage = recorder();
        usage.poll(at(10), true);
        assert!(usage.begin_record().is_some());
        assert_eq!(usage.finish_record(invalid), RecordNext::Nothing);
        assert_eq!(usage.begin_record(), None);
        usage.poll(at(20), false);
        assert_eq!(usage.begin_record(), spans(&[(10, 20)]));
    }

    #[test]
    fn malcontent_usage_continues_with_history_disabled() {
        let dir = tempfile::tempdir().unwrap();
        let settings = ScreenTimeSettings {
            history_enabled: false,
            ..ScreenTimeSettings::default()
        };
        let path = dir.path().join("history.json");
        let mut tracker = ScreenTimeTracker::new(settings, HistoryStore::new(path.clone()));
        let mut usage = UsageRecorder::default();
        usage.set_limits(true);
        for (secs, active) in [(0, true), (30, true), (60, false)] {
            tracker.poll(at(secs), active);
            usage.poll(at(secs), active);
        }
        assert!(tracker.store().transitions().is_empty());
        assert!(!path.exists());
        assert_eq!(usage.begin_record(), spans(&[(0, 60)]));
    }

    /// timerd announces new estimates after each recording.
    #[test]
    fn malcontent_usage_announced_estimates_do_not_record() {
        let mut usage = recorder();
        usage.poll(at(10), true);
        assert_eq!(
            usage.begin_record_for_estimate(EstimateTrigger::Announced),
            None
        );
        assert_eq!(
            usage.begin_record_for_estimate(EstimateTrigger::Other),
            spans(&[(0, 10)])
        );
    }

    #[test]
    fn malcontent_usage_shutdown_sends_what_is_left() {
        let mut usage = recorder();
        usage.poll(at(10), true);
        assert!(usage.begin_record().is_some());
        assert_eq!(usage.shutdown(at(15)), spans(&[(10, 15)]));
    }

    #[test]
    fn malcontent_usage_argument_is_an_array_of_login_session_records() {
        let args = record_usage_args(&spans(&[(0, 10), (20, 30)]).unwrap());
        assert_eq!(args.type_().as_str(), "(a(ttss))");
        let start = T0 as u64;
        let records = [(start, start + 10), (start + 20, start + 30)]
            .map(|(start, end)| (start, end, "login-session".to_owned(), String::new()));
        assert_eq!(
            args.get::<(Vec<(u64, u64, String, String)>,)>().unwrap().0,
            records
        );
    }
}
