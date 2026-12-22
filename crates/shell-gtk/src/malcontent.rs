//! Malcontent's session limits on the system bus: the feed behind
//! [`crate::wellbeing::ParentalLimitSource`] (P-ST-15, #1637).
//!
//! Two services answer, as for gnome-shell's `ParentalControlsManager` and
//! `TimeLimitsManager`:
//!
//! - AccountsService holds the policy: `LimitType` of
//!   `com.endlessm.ParentalControls.SessionLimits` on this user's object is
//!   non-zero while a parent has set session limits.
//! - malcontent-timerd holds the estimate: `GetEstimatedTimes('login-session')`
//!   and `EstimatedTimesChanged`. It is asked only while limits are enabled,
//!   so a session without them never activates it.
//!
//! Everything is asynchronous and read only. Usage is not recorded here
//! (`RecordUsage`), so what a daily limit's estimate says depends on what
//! timerd already knows.

#[cfg(not(test))]
use std::cell::RefCell;
use std::collections::HashMap;
#[cfg(not(test))]
use std::rc::{Rc, Weak};

#[cfg(not(test))]
use gio::prelude::*;

use crate::wellbeing::MalcontentTimerSnapshot;

#[cfg(not(test))]
const ACCOUNTS: &str = "org.freedesktop.Accounts";
#[cfg(not(test))]
const SESSION_LIMITS: &str = "com.endlessm.ParentalControls.SessionLimits";
#[cfg(not(test))]
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
#[cfg(not(test))]
const TIMER: &str = "org.freedesktop.MalcontentTimer1";
#[cfg(not(test))]
const TIMER_PATH: &str = "/org/freedesktop/MalcontentTimer1";
#[cfg(not(test))]
const TIMER_CHILD: &str = "org.freedesktop.MalcontentTimer1.Child";
#[cfg(not(test))]
const RECORD_TYPE: &str = "login-session";
/// GDBus's own default: both services may have to be started first.
#[cfg(not(test))]
const TIMEOUT_MS: i32 = -1;

/// The signature of a `GetEstimatedTimes` reply: timerd's current time, and
/// for each identifier (limit reached, current session start and estimated
/// end, next session start and estimated end), all in Unix seconds.
const ESTIMATE_REPLY: &str = "(ta{s(btttt)})";

/// What `GetEstimatedTimes` says about the login session as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Estimate {
    limit_at_secs: Option<i64>,
    next_start_secs: Option<i64>,
}

/// Whether a `GetAll` reply (`(a{sv})`) for the SessionLimits interface
/// enables limits. No `LimitType` means none are set; `None` is a reply that
/// cannot be read.
fn decode_limits_enabled(reply: &glib::Variant) -> Option<bool> {
    let (properties,) = reply.get::<(HashMap<String, glib::Variant>,)>()?;
    match properties.get("LimitType") {
        Some(limit_type) => limit_type.get::<u32>().map(|kind| kind != 0),
        None => Some(false),
    }
}

/// The login session's entry (the empty identifier) of a
/// `GetEstimatedTimes` reply; `None` is a reply of another type.
fn decode_estimate(reply: &glib::Variant) -> Option<Estimate> {
    type Times = (bool, u64, u64, u64, u64);
    if reply.type_().as_str() != ESTIMATE_REPLY {
        return None;
    }
    let (_now, times) = reply.get::<(u64, HashMap<String, Times>)>()?;
    let Some(&(reached, _start, end, next_start, _next_end)) = times.get("") else {
        return Some(Estimate::default());
    };
    let seconds = |secs: u64| i64::try_from(secs).unwrap_or(i64::MAX);
    Some(Estimate {
        // Zero is "no such time": with the limit reached it is a deadline
        // already passed, otherwise there is no deadline to enforce.
        limit_at_secs: (reached || end != 0).then(|| seconds(end)),
        next_start_secs: (next_start != 0).then(|| seconds(next_start)),
    })
}

/// What a finished policy read asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LimitsChange {
    /// Limits became enabled: timerd has to be asked.
    FetchEstimate,
    /// Limits are off.
    Apply(MalcontentTimerSnapshot),
}

/// The feed's bookkeeping, apart from the bus: which replies still count and
/// when the estimate has to be read again.
#[derive(Debug, Default)]
struct FeedState {
    /// The last successful policy read; `None` before the first.
    enabled: Option<bool>,
    limits_request: u64,
    estimate_request: u64,
    next_start_secs: Option<i64>,
    refetched_start_secs: Option<i64>,
}

impl FeedState {
    fn enabled(&self) -> bool {
        self.enabled == Some(true)
    }

    /// Number a new policy read; replies to older ones no longer count.
    fn begin_limits(&mut self) -> u64 {
        self.limits_request += 1;
        self.limits_request
    }

    /// Take a policy read's answer, `None` for a failed read. A failure
    /// changes nothing: limits stay off before the first success, and a
    /// reached limit is not released by losing AccountsService.
    fn finish_limits(&mut self, request: u64, enabled: Option<bool>) -> Option<LimitsChange> {
        if request != self.limits_request {
            return None;
        }
        let enabled = enabled?;
        if self.enabled.replace(enabled) == Some(enabled) {
            return None;
        }
        if enabled {
            return Some(LimitsChange::FetchEstimate);
        }
        // An estimate still on its way was asked for under the old policy.
        self.estimate_request += 1;
        self.next_start_secs = None;
        // timerd has no say in limits a parent has turned off, so its
        // absence must not hold the lock.
        Some(LimitsChange::Apply(MalcontentTimerSnapshot {
            timerd_available: true,
            session_limits_enabled: false,
            limit_at_secs: None,
        }))
    }

    /// Number a new estimate read, or `None` while limits are off.
    fn begin_estimate(&mut self) -> Option<u64> {
        if !self.enabled() {
            return None;
        }
        self.estimate_request += 1;
        Some(self.estimate_request)
    }

    /// Take an estimate read's answer, `None` when timerd is absent or the
    /// call failed.
    fn finish_estimate(
        &mut self,
        request: u64,
        estimate: Option<Estimate>,
    ) -> Option<MalcontentTimerSnapshot> {
        if request != self.estimate_request || !self.enabled() {
            return None;
        }
        if let Some(estimate) = estimate {
            self.next_start_secs = estimate.next_start_secs;
        }
        Some(MalcontentTimerSnapshot {
            timerd_available: estimate.is_some(),
            session_limits_enabled: true,
            limit_at_secs: estimate.and_then(|estimate| estimate.limit_at_secs),
        })
    }

    /// The next session start that has not been answered with a new read.
    fn pending_start(&self) -> Option<i64> {
        self.next_start_secs
            .filter(|_| self.enabled())
            .filter(|start| self.refetched_start_secs != Some(*start))
    }

    /// Whether the clock has reached the next session start: true once for
    /// each distinct start.
    fn take_due_start(&mut self, now_secs: i64) -> bool {
        let due = self.pending_start().filter(|start| now_secs >= *start);
        if due.is_some() {
            self.refetched_start_secs = due;
        }
        due.is_some()
    }
}

/// The live client. It reports each new snapshot to `apply`, always from the
/// main loop and never from inside a call into the feed.
#[cfg(not(test))]
pub struct MalcontentFeed {
    state: RefCell<FeedState>,
    bus: RefCell<Option<gio::DBusConnection>>,
    user_path: String,
    failure_logged: std::cell::Cell<bool>,
    apply: Box<dyn Fn(MalcontentTimerSnapshot)>,
}

#[cfg(not(test))]
impl MalcontentFeed {
    pub fn start(apply: impl Fn(MalcontentTimerSnapshot) + 'static) -> Rc<Self> {
        let me = Rc::new(Self {
            state: RefCell::default(),
            bus: RefCell::default(),
            user_path: format!(
                "/org/freedesktop/Accounts/User{}",
                rustix::process::getuid().as_raw()
            ),
            failure_logged: std::cell::Cell::new(false),
            apply: Box::new(apply),
        });
        let weak = Rc::downgrade(&me);
        glib::spawn_future_local(async move {
            let bus = gio::bus_get_future(gio::BusType::System).await;
            let Some(me) = weak.upgrade() else {
                return;
            };
            match bus {
                Ok(bus) => {
                    // Subscribe first: a change during the first read then
                    // starts a newer one.
                    me.subscribe(&bus);
                    *me.bus.borrow_mut() = Some(bus);
                    me.read_limits();
                }
                Err(e) => me.log_unreadable(&e.to_string()),
            }
        });
        me
    }

    fn subscribe(self: &Rc<Self>, bus: &gio::DBusConnection) {
        let on_signal = |name, interface, member, path: &str, arg0, react: fn(&Rc<Self>)| {
            let weak = Rc::downgrade(self);
            let subscription = bus.subscribe_to_signal(
                Some(name),
                Some(interface),
                Some(member),
                Some(path),
                arg0,
                gio::DBusSignalFlags::NONE,
                move |_| {
                    if let Some(me) = weak.upgrade() {
                        react(&me);
                    }
                },
            );
            // The subscription lives as long as the shell.
            std::mem::forget(subscription);
        };
        on_signal(
            ACCOUNTS,
            PROPERTIES,
            "PropertiesChanged",
            &self.user_path,
            Some(SESSION_LIMITS),
            Self::read_limits,
        );
        on_signal(
            TIMER,
            TIMER_CHILD,
            "EstimatedTimesChanged",
            TIMER_PATH,
            None,
            Self::read_estimate,
        );
        let weak = Rc::downgrade(self);
        crate::services::watch_name(bus, ACCOUNTS, move |owned| {
            if let Some(me) = weak.upgrade().filter(|_| owned) {
                me.read_limits();
                me.read_estimate();
            }
        });
        let weak = Rc::downgrade(self);
        crate::services::watch_name(bus, TIMER, move |owned| {
            if let Some(me) = weak.upgrade() {
                if owned {
                    me.read_estimate();
                } else {
                    me.timerd_left();
                }
            }
        });
    }

    fn read_limits(self: &Rc<Self>) {
        let Some(bus) = self.bus.borrow().clone() else {
            return;
        };
        let request = self.state.borrow_mut().begin_limits();
        let user_path = self.user_path.clone();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let reply = bus
                .call_future(
                    Some(ACCOUNTS),
                    &user_path,
                    PROPERTIES,
                    "GetAll",
                    Some(&(SESSION_LIMITS,).to_variant()),
                    glib::VariantTy::new("(a{sv})").ok(),
                    gio::DBusCallFlags::NONE,
                    TIMEOUT_MS,
                )
                .await;
            let Some(me) = weak.upgrade() else {
                return;
            };
            let enabled = match &reply {
                Ok(reply) => decode_limits_enabled(reply),
                Err(_) => None,
            };
            if enabled.is_none() {
                me.log_unreadable(&match reply {
                    Ok(_) => "LimitType has an unexpected type".to_owned(),
                    Err(e) => e.to_string(),
                });
            }
            let change = me.state.borrow_mut().finish_limits(request, enabled);
            match change {
                Some(LimitsChange::FetchEstimate) => me.read_estimate(),
                Some(LimitsChange::Apply(snapshot)) => (me.apply)(snapshot),
                None => {}
            }
        });
    }

    fn read_estimate(self: &Rc<Self>) {
        let Some(bus) = self.bus.borrow().clone() else {
            return;
        };
        let Some(request) = self.state.borrow_mut().begin_estimate() else {
            return;
        };
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let reply = bus
                .call_future(
                    Some(TIMER),
                    TIMER_PATH,
                    TIMER_CHILD,
                    "GetEstimatedTimes",
                    Some(&(RECORD_TYPE,).to_variant()),
                    glib::VariantTy::new(ESTIMATE_REPLY).ok(),
                    gio::DBusCallFlags::NONE,
                    TIMEOUT_MS,
                )
                .await;
            let estimate = reply.ok().as_ref().and_then(decode_estimate);
            Self::estimate_read(&weak, request, estimate);
        });
    }

    fn estimate_read(weak: &Weak<Self>, request: u64, estimate: Option<Estimate>) {
        let Some(me) = weak.upgrade() else {
            return;
        };
        let snapshot = me.state.borrow_mut().finish_estimate(request, estimate);
        if let Some(snapshot) = snapshot {
            (me.apply)(snapshot);
        }
    }

    /// timerd has no owner. A service the bus can start again may only have
    /// exited idle: its last estimate stands, and asking it now would keep
    /// it running for good. One the bus cannot start is gone.
    fn timerd_left(self: &Rc<Self>) {
        let Some(bus) = self.bus.borrow().clone() else {
            return;
        };
        let request = {
            let state = self.state.borrow();
            if !state.enabled() {
                return;
            }
            state.estimate_request
        };
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let activatable = bus
                .call_future(
                    Some("org.freedesktop.DBus"),
                    "/org/freedesktop/DBus",
                    "org.freedesktop.DBus",
                    "ListActivatableNames",
                    None,
                    glib::VariantTy::new("(as)").ok(),
                    gio::DBusCallFlags::NONE,
                    TIMEOUT_MS,
                )
                .await
                .ok()
                .and_then(|reply| reply.get::<(Vec<String>,)>())
                .is_some_and(|(names,)| names.iter().any(|name| name == TIMER));
            if !activatable {
                // Dropped if timerd came back and was asked meanwhile.
                Self::estimate_read(&weak, request, None);
            }
        });
    }

    /// Read the estimate again when `now_secs` has reached the next session
    /// start, once for each start.
    pub fn clock_reached(self: &Rc<Self>, now_secs: i64) {
        let due = self.state.borrow_mut().take_due_start(now_secs);
        if due {
            self.read_estimate();
        }
    }

    /// When [`clock_reached`](Self::clock_reached) next has something to do.
    pub fn next_wakeup_secs(&self) -> Option<i64> {
        self.state.borrow().pending_start()
    }

    fn log_unreadable(&self, reason: &str) {
        if !self.failure_logged.replace(true) {
            eprintln!(
                "tuna-shell-gtk: wellbeing: parental session limits could not be read; keeping the last known policy (off until one is read): {reason}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glib::prelude::*;

    const NOW: u64 = 1_760_000_000;

    type Times = (bool, u64, u64, u64, u64);

    fn limits(properties: &[(&str, glib::Variant)]) -> glib::Variant {
        let properties: HashMap<String, glib::Variant> = properties
            .iter()
            .map(|(key, value)| ((*key).to_owned(), value.clone()))
            .collect();
        (properties,).to_variant()
    }

    fn estimate(entries: &[(&str, Times)]) -> glib::Variant {
        let times: HashMap<String, Times> = entries
            .iter()
            .map(|(key, times)| ((*key).to_owned(), *times))
            .collect();
        (NOW, times).to_variant()
    }

    fn until(limit_at_secs: i64, next_start_secs: Option<i64>) -> Option<Estimate> {
        Some(Estimate {
            limit_at_secs: Some(limit_at_secs),
            next_start_secs,
        })
    }

    /// A feed that has read an enabled policy.
    fn enabled_feed() -> FeedState {
        let mut feed = FeedState::default();
        let request = feed.begin_limits();
        assert_eq!(
            feed.finish_limits(request, Some(true)),
            Some(LimitsChange::FetchEstimate)
        );
        feed
    }

    #[test]
    fn malcontent_limit_type_enables_session_limits() {
        for kind in [1u32, 2, 3] {
            let reply = limits(&[("LimitType", kind.to_variant())]);
            assert_eq!(decode_limits_enabled(&reply), Some(true), "{kind}");
        }
        let off = limits(&[("LimitType", 0u32.to_variant())]);
        assert_eq!(decode_limits_enabled(&off), Some(false));
        let missing = limits(&[("DailyLimit", 3600u32.to_variant())]);
        assert_eq!(decode_limits_enabled(&missing), Some(false));
        assert_eq!(decode_limits_enabled(&limits(&[])), Some(false));
    }

    #[test]
    fn malcontent_limit_type_of_another_type_is_unreadable() {
        let reply = limits(&[("LimitType", "1".to_variant())]);
        assert_eq!(decode_limits_enabled(&reply), None);
        assert_eq!(decode_limits_enabled(&(1u32,).to_variant()), None);
    }

    #[test]
    fn malcontent_estimate_is_the_login_sessions_end() {
        let reply = estimate(&[
            ("", (false, NOW - 60, NOW + 600, NOW + 9000, NOW + 9900)),
            ("other", (true, 1, 2, 3, 4)),
        ]);
        assert_eq!(
            decode_estimate(&reply),
            until(NOW as i64 + 600, Some(NOW as i64 + 9000))
        );
    }

    #[test]
    fn malcontent_estimate_without_a_login_session_entry_has_no_limit() {
        assert_eq!(decode_estimate(&estimate(&[])), Some(Estimate::default()));
        let other = estimate(&[("other", (true, 1, 2, 3, 4))]);
        assert_eq!(decode_estimate(&other), Some(Estimate::default()));
    }

    #[test]
    fn malcontent_estimate_zero_end_is_passed_only_when_reached() {
        let reached = estimate(&[("", (true, 0, 0, 0, 0))]);
        assert_eq!(decode_estimate(&reached), until(0, None));
        let unset = estimate(&[("", (false, 0, 0, 0, 0))]);
        assert_eq!(decode_estimate(&unset), Some(Estimate::default()));
    }

    #[test]
    fn malcontent_estimate_of_another_type_is_unreadable() {
        for reply in [
            (NOW,).to_variant(),
            (NOW, "").to_variant(),
            (NOW as i64, HashMap::<String, Times>::new()).to_variant(),
        ] {
            assert_eq!(decode_estimate(&reply), None, "{reply}");
        }
    }

    #[test]
    fn malcontent_estimate_out_of_range_times_saturate() {
        let max = u64::MAX;
        let reply = estimate(&[("", (false, max, max, i64::MAX as u64 + 1, max))]);
        assert_eq!(decode_estimate(&reply), until(i64::MAX, Some(i64::MAX)));
    }

    #[test]
    fn malcontent_feed_drops_stale_replies() {
        let mut feed = FeedState::default();
        let old = feed.begin_limits();
        let new = feed.begin_limits();
        assert_eq!(feed.finish_limits(old, Some(true)), None);
        assert!(!feed.enabled());
        assert!(feed.finish_limits(new, Some(true)).is_some());

        let old = feed.begin_estimate().unwrap();
        let new = feed.begin_estimate().unwrap();
        assert_eq!(feed.finish_estimate(old, until(10, None)), None);
        let snapshot = feed.finish_estimate(new, until(20, None)).unwrap();
        assert_eq!(snapshot.limit_at_secs, Some(20));

        // An estimate asked for before the parent turned limits off.
        let pending = feed.begin_estimate().unwrap();
        let request = feed.begin_limits();
        assert!(feed.finish_limits(request, Some(false)).is_some());
        assert_eq!(feed.finish_estimate(pending, until(30, None)), None);
    }

    #[test]
    fn malcontent_feed_asks_timerd_only_while_limits_are_enabled() {
        let mut feed = FeedState::default();
        assert_eq!(feed.begin_estimate(), None);
        let request = feed.begin_limits();
        assert_eq!(feed.finish_limits(request, None), None);
        assert_eq!(feed.begin_estimate(), None, "a failed first read is off");

        let mut feed = enabled_feed();
        assert!(feed.begin_estimate().is_some());
        let request = feed.begin_limits();
        assert_eq!(
            feed.finish_limits(request, Some(false)),
            Some(LimitsChange::Apply(MalcontentTimerSnapshot {
                timerd_available: true,
                session_limits_enabled: false,
                limit_at_secs: None,
            }))
        );
        assert_eq!(feed.begin_estimate(), None);
    }

    #[test]
    fn malcontent_feed_keeps_the_policy_when_a_later_read_fails() {
        let mut feed = enabled_feed();
        let request = feed.begin_limits();
        assert_eq!(feed.finish_limits(request, None), None);
        assert!(feed.enabled());
    }

    #[test]
    fn malcontent_feed_reports_a_failed_estimate_as_no_timerd() {
        let mut feed = enabled_feed();
        let request = feed.begin_estimate().unwrap();
        assert_eq!(
            feed.finish_estimate(request, None),
            Some(MalcontentTimerSnapshot {
                timerd_available: false,
                session_limits_enabled: true,
                limit_at_secs: None,
            })
        );
    }

    #[test]
    fn malcontent_feed_refetches_once_at_each_next_session_start() {
        let mut feed = enabled_feed();
        let request = feed.begin_estimate().unwrap();
        feed.finish_estimate(request, until(100, Some(500)));
        assert_eq!(feed.pending_start(), Some(500));
        assert!(!feed.take_due_start(499));
        assert!(feed.take_due_start(500));
        assert!(!feed.take_due_start(501));
        assert_eq!(feed.pending_start(), None, "no wakeup is left behind");

        // timerd answers with the same start: no loop.
        let request = feed.begin_estimate().unwrap();
        feed.finish_estimate(request, until(100, Some(500)));
        assert!(!feed.take_due_start(502));

        let request = feed.begin_estimate().unwrap();
        feed.finish_estimate(request, until(700, Some(900)));
        assert!(!feed.take_due_start(899));
        assert!(feed.take_due_start(905));
        assert!(!feed.take_due_start(906));
    }
}
