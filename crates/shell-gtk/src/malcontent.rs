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
//! While limits are on, the session's active time goes to timerd
//! (`RecordUsage`), which a daily limit's estimate is computed from:
//! [`crate::malcontent_usage`] decides what to report. Everything is
//! asynchronous, except that shutdown flushes the last report to the bus.

#[cfg(not(test))]
use std::cell::RefCell;
use std::collections::HashMap;
#[cfg(not(test))]
use std::rc::{Rc, Weak};
use std::time::Duration;

use gio::prelude::*;

use crate::malcontent_usage::RECORD_TYPE;
#[cfg(not(test))]
use crate::malcontent_usage::{
    record_usage_args, EstimateTrigger, RecordNext, RecordReply, UsageRecorder, UsageSpan,
};
#[cfg(not(test))]
use crate::wellbeing::ClockSample;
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
/// GDBus's own default: both services may have to be started first.
#[cfg(not(test))]
const TIMEOUT_MS: i32 = -1;
/// GDBus's "no timeout": a parent may be authenticating during the call.
#[cfg(not(test))]
const NO_TIMEOUT: i32 = i32::MAX;

/// A failed read is tried again after this long, then after twice as long
/// each time, up to [`RETRY_MAX`].
const RETRY_FIRST: Duration = Duration::from_secs(5);
const RETRY_MAX: Duration = Duration::from_secs(300);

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

/// How a policy read ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LimitsReply {
    Enabled(bool),
    /// Asking again would say the same: AccountsService or its SessionLimits
    /// interface is missing, access is denied, or `LimitType` is unreadable.
    Unsupported,
    /// The call failed in a way that may pass.
    Failed,
}

impl LimitsReply {
    fn from_error(error: &glib::Error) -> Self {
        use gio::DBusError as E;
        let unsupported = [
            E::ServiceUnknown,
            E::NameHasNoOwner,
            E::UnknownObject,
            E::UnknownInterface,
            E::UnknownMethod,
            E::InvalidArgs,
            E::AccessDenied,
        ];
        if unsupported.iter().any(|kind| error.matches(*kind)) {
            Self::Unsupported
        } else {
            Self::Failed
        }
    }
}

/// How an estimate read ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EstimateReply {
    Times(Estimate),
    /// timerd is not running and the bus cannot start it.
    Absent,
    /// timerd did not answer this call: a timeout, an exit in mid-call, a
    /// failed start, an error of its own. That says nothing about the limit.
    Failed,
}

impl EstimateReply {
    fn from_error(error: &glib::Error) -> Self {
        if error.matches(gio::DBusError::ServiceUnknown)
            || error.matches(gio::DBusError::NameHasNoOwner)
        {
            Self::Absent
        } else {
            Self::Failed
        }
    }
}

/// What a finished policy read asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LimitsChange {
    /// Limits are on: timerd has to be asked.
    FetchEstimate,
    /// Limits were turned off.
    Apply(MalcontentTimerSnapshot),
    /// Read the policy again after this long.
    Retry(Duration),
}

/// What a finished estimate read asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct EstimateChange {
    /// The snapshot to apply; `None` keeps the last one.
    apply: Option<MalcontentTimerSnapshot>,
    /// Ask timerd again after this long.
    retry: Option<Duration>,
}

/// The delay before the next try, given the failures in a row so far; counts
/// this one.
pub(crate) fn next_retry(failures: &mut u32) -> Duration {
    let delay = RETRY_FIRST.saturating_mul(2u32.saturating_pow(*failures));
    *failures = failures.saturating_add(1);
    delay.min(RETRY_MAX)
}

/// The feed's bookkeeping, apart from the bus: which replies still count and
/// when the policy or the estimate has to be read again.
#[derive(Debug, Default)]
struct FeedState {
    /// The last successful policy read; `None` before the first.
    enabled: Option<bool>,
    limits_request: u64,
    limits_failures: u32,
    estimate_request: u64,
    estimate_failures: u32,
    /// Whether the last snapshot applied carries an estimate from timerd.
    has_estimate: bool,
    next_start_secs: Option<i64>,
    asked_start_secs: Option<i64>,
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

    /// Take a policy read's answer. A failure changes nothing: limits stay
    /// off before the first success, and a reached limit is not released by
    /// losing AccountsService.
    ///
    /// Every read that finds limits on asks timerd again, also when they were
    /// on before: the daily limit, the schedule or an extension may be what
    /// changed, and a timerd that has exited idle does not announce it.
    fn finish_limits(&mut self, request: u64, reply: LimitsReply) -> Option<LimitsChange> {
        if request != self.limits_request {
            return None;
        }
        let enabled = match reply {
            LimitsReply::Enabled(enabled) => enabled,
            LimitsReply::Unsupported => return None,
            LimitsReply::Failed => {
                return Some(LimitsChange::Retry(next_retry(&mut self.limits_failures)));
            }
        };
        self.limits_failures = 0;
        let before = self.enabled.replace(enabled);
        if enabled {
            return Some(LimitsChange::FetchEstimate);
        }
        if before == Some(false) {
            return None;
        }
        // An estimate still on its way was asked for under the old policy.
        self.estimate_request += 1;
        self.estimate_failures = 0;
        self.has_estimate = false;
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

    /// Take an estimate read's answer. Only an absent timerd takes a known
    /// estimate away; any other failure keeps it. Both are tried again, so
    /// neither a lifted limit nor one kept past its reset lasts.
    fn finish_estimate(&mut self, request: u64, reply: EstimateReply) -> EstimateChange {
        if request != self.estimate_request || !self.enabled() {
            return EstimateChange::default();
        }
        let snapshot = |timerd_available, limit_at_secs| MalcontentTimerSnapshot {
            timerd_available,
            session_limits_enabled: true,
            limit_at_secs,
        };
        if let EstimateReply::Times(estimate) = reply {
            self.estimate_failures = 0;
            self.has_estimate = true;
            self.next_start_secs = estimate.next_start_secs;
            return EstimateChange {
                apply: Some(snapshot(true, estimate.limit_at_secs)),
                retry: None,
            };
        }
        if reply == EstimateReply::Absent {
            self.has_estimate = false;
        }
        EstimateChange {
            // With no estimate to keep, timerd is as good as absent.
            apply: (!self.has_estimate).then(|| snapshot(false, None)),
            retry: Some(next_retry(&mut self.estimate_failures)),
        }
    }

    /// The next session start that timerd has not been asked about.
    fn pending_start(&self) -> Option<i64> {
        self.next_start_secs
            .filter(|_| self.enabled())
            .filter(|start| self.asked_start_secs != Some(*start))
    }

    /// Whether the clock has reached the next session start: true once for
    /// each distinct start. If the read this asks for fails, its retries
    /// carry on until one succeeds, not the clock.
    fn take_due_start(&mut self, now_secs: i64) -> bool {
        let due = self.pending_start().filter(|start| now_secs >= *start);
        if due.is_some() {
            self.asked_start_secs = due;
        }
        due.is_some()
    }
}

/// The body of `RequestExtension`: more time for the login session as a whole.
/// A duration of zero lets the parent choose it.
fn extension_args() -> glib::Variant {
    let extra_data = HashMap::<String, glib::Variant>::new();
    (RECORD_TYPE, "", 0u64, extra_data).to_variant()
}

/// Whether an `ExtensionResponse` signal grants the request, and that
/// request's cookie; `None` is a signal of another type.
fn decode_extension_response(parameters: &glib::Variant) -> Option<(bool, String)> {
    type Response = (
        bool,
        glib::variant::ObjectPath,
        HashMap<String, glib::Variant>,
    );
    let (granted, cookie, _extra_data) = parameters.get::<Response>()?;
    Some((granted, cookie.as_str().to_owned()))
}

/// The request for more time the lock screen's Ignore sends to a parent, one
/// at a time. A parent's answer only ends it: the limit is released by the
/// new estimate, never from here.
#[derive(Debug, Default)]
struct ExtensionRequest {
    state: ExtensionState,
    /// Numbers the calls, so a late reply to an ended request does not count.
    call: u64,
}

#[derive(Debug, Default, PartialEq, Eq)]
enum ExtensionState {
    #[default]
    Idle,
    /// `RequestExtension` has not returned.
    Calling,
    /// Waiting for the `ExtensionResponse` with this cookie.
    Waiting(String),
}

impl ExtensionRequest {
    /// Number a new request, or `None` while one is under way.
    fn begin(&mut self) -> Option<u64> {
        if self.state != ExtensionState::Idle {
            return None;
        }
        self.state = ExtensionState::Calling;
        self.call += 1;
        Some(self.call)
    }

    /// Take the reply to `call`: the cookie, or `None` for a failed call.
    /// Returns whether the request was still under way.
    fn called(&mut self, call: u64, cookie: Option<String>) -> bool {
        if self.state != ExtensionState::Calling || call != self.call {
            return false;
        }
        self.state = cookie.map_or(ExtensionState::Idle, ExtensionState::Waiting);
        true
    }

    /// Take an `ExtensionResponse`, returning whether it answers this request.
    fn answered(&mut self, cookie: &str) -> bool {
        matches!(&self.state, ExtensionState::Waiting(ours) if ours == cookie) && self.end()
    }

    /// Nobody will answer any more, or nobody has to. Returns whether a
    /// request was under way.
    fn end(&mut self) -> bool {
        std::mem::take(&mut self.state) != ExtensionState::Idle
    }
}

/// The live client. It reports each new snapshot to `apply`, always from the
/// main loop and never from inside a call into the feed.
#[cfg(not(test))]
pub struct MalcontentFeed {
    state: RefCell<FeedState>,
    usage: RefCell<UsageRecorder>,
    /// Counts `RecordUsage` calls, so a retry can tell it is outdated.
    record_calls: std::cell::Cell<u64>,
    extension: RefCell<ExtensionRequest>,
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
            usage: RefCell::default(),
            record_calls: std::cell::Cell::default(),
            extension: RefCell::default(),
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
        type React = fn(&Rc<MalcontentFeed>, &glib::Variant);
        let on_signal = |name, interface, member, path: &str, arg0, react: React| {
            let weak = Rc::downgrade(self);
            let subscription = bus.subscribe_to_signal(
                Some(name),
                Some(interface),
                Some(member),
                Some(path),
                arg0,
                gio::DBusSignalFlags::NONE,
                move |signal| {
                    if let Some(me) = weak.upgrade() {
                        react(&me, signal.parameters);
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
            |me, _| me.read_limits(),
        );
        on_signal(
            TIMER,
            TIMER_CHILD,
            "EstimatedTimesChanged",
            TIMER_PATH,
            None,
            |me, _| me.read_estimate_for(EstimateTrigger::Announced),
        );
        on_signal(
            TIMER,
            TIMER_CHILD,
            "ExtensionResponse",
            TIMER_PATH,
            None,
            Self::extension_answered,
        );
        let weak = Rc::downgrade(self);
        crate::services::watch_name(bus, ACCOUNTS, move |owned| {
            // With limits on, this asks timerd again too.
            if let Some(me) = weak.upgrade().filter(|_| owned) {
                me.read_limits();
            }
        });
        let weak = Rc::downgrade(self);
        crate::services::watch_name(bus, TIMER, move |owned| {
            if let Some(me) = weak.upgrade() {
                if owned {
                    me.read_estimate();
                } else {
                    if me.extension.borrow_mut().end() {
                        eprintln!("tuna-shell-gtk: wellbeing: malcontent-timerd left before a parent answered the request for more screen time");
                    }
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
            let reply = match reply {
                Ok(reply) => match decode_limits_enabled(&reply) {
                    Some(enabled) => LimitsReply::Enabled(enabled),
                    None => {
                        me.log_unreadable("LimitType has an unexpected type");
                        LimitsReply::Unsupported
                    }
                },
                Err(e) => {
                    me.log_unreadable(&e.to_string());
                    LimitsReply::from_error(&e)
                }
            };
            let change = me.state.borrow_mut().finish_limits(request, reply);
            let enabled = me.state.borrow().enabled();
            me.usage.borrow_mut().set_limits(enabled);
            match change {
                Some(LimitsChange::FetchEstimate) => me.read_estimate(),
                Some(LimitsChange::Apply(snapshot)) => (me.apply)(snapshot),
                Some(LimitsChange::Retry(delay)) => {
                    drop(me);
                    glib::timeout_future(delay).await;
                    // A read started meanwhile has taken over.
                    let current = |me: &Rc<Self>| me.state.borrow().limits_request == request;
                    if let Some(me) = weak.upgrade().filter(current) {
                        me.read_limits();
                    }
                }
                None => {}
            }
        });
    }

    fn read_estimate(self: &Rc<Self>) {
        self.read_estimate_for(EstimateTrigger::Other);
    }

    fn read_estimate_for(self: &Rc<Self>, trigger: EstimateTrigger) {
        let Some(bus) = self.bus.borrow().clone() else {
            return;
        };
        let Some(request) = self.state.borrow_mut().begin_estimate() else {
            return;
        };
        // Sent first, so timerd has it before the question. The answer is
        // not waited for: a failed record must not hold up the estimate.
        let batch = self.usage.borrow_mut().begin_record_for_estimate(trigger);
        if let Some(batch) = batch {
            self.record_usage(&bus, &batch);
        }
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
            let reply = match reply {
                Ok(reply) => decode_estimate(&reply)
                    .map(EstimateReply::Times)
                    .ok_or_else(|| "the reply has an unexpected type".to_owned()),
                Err(e) => match EstimateReply::from_error(&e) {
                    EstimateReply::Failed => Err(e.to_string()),
                    absent => Ok(absent),
                },
            };
            Self::estimate_read(&weak, request, reply).await;
        });
    }

    /// Apply an estimate read's answer (`Err` is why it failed), and ask
    /// again later if it was not an estimate.
    async fn estimate_read(weak: &Weak<Self>, request: u64, reply: Result<EstimateReply, String>) {
        let Some(me) = weak.upgrade() else {
            return;
        };
        let first_failure = me.state.borrow().estimate_failures == 0;
        let change = me
            .state
            .borrow_mut()
            .finish_estimate(request, *reply.as_ref().unwrap_or(&EstimateReply::Failed));
        if let (Err(reason), Some(_), true) = (&reply, change.retry, first_failure) {
            eprintln!(
                "tuna-shell-gtk: wellbeing: malcontent-timerd did not give an estimate; keeping the last one and asking again: {reason}"
            );
        }
        if let Some(snapshot) = change.apply {
            (me.apply)(snapshot);
        }
        let Some(delay) = change.retry else {
            return;
        };
        drop(me);
        glib::timeout_future(delay).await;
        // A read started meanwhile has taken over.
        let current = |me: &Rc<Self>| me.state.borrow().estimate_request == request;
        if let Some(me) = weak.upgrade().filter(current) {
            me.read_estimate();
        }
    }

    /// Take the wellbeing runtime's poll: report usage that is due, and ask
    /// for the estimate again when the user is back.
    pub fn usage_polled(self: &Rc<Self>, now: ClockSample, active: bool) {
        let poll = self.usage.borrow_mut().poll(now, active);
        if poll.resumed {
            // Reports what is due first.
            self.read_estimate();
        } else if poll.send {
            self.send_usage();
        }
    }

    pub fn clock_switched(&self, now: ClockSample) {
        self.usage.borrow_mut().clock_switched(now);
    }

    /// Queue the last report and flush it to the bus. timerd's answer is not
    /// waited for.
    pub fn shutdown(&self, now: ClockSample) {
        let batch = self.usage.borrow_mut().shutdown(now);
        let (Some(bus), Some(batch)) = (self.bus.borrow().clone(), batch) else {
            return;
        };
        Self::call_record_usage(&bus, &batch, |_| {});
        if let Err(e) = bus.flush_sync(gio::Cancellable::NONE) {
            eprintln!("tuna-shell-gtk: wellbeing: the last usage record was not sent: {e}");
        }
    }

    fn send_usage(self: &Rc<Self>) {
        let Some(bus) = self.bus.borrow().clone() else {
            return;
        };
        let batch = self.usage.borrow_mut().begin_record();
        if let Some(batch) = batch {
            self.record_usage(&bus, &batch);
        }
    }

    /// Send a batch the recorder has just begun.
    fn record_usage(self: &Rc<Self>, bus: &gio::DBusConnection, batch: &[UsageSpan]) {
        let call = self.record_calls.get() + 1;
        self.record_calls.set(call);
        let weak = Rc::downgrade(self);
        Self::call_record_usage(bus, batch, move |reply| {
            if let Some(me) = weak.upgrade() {
                me.usage_recorded(call, reply);
            }
        });
    }

    /// `call` rather than `call_future`: the message is queued at once, ahead
    /// of whatever is sent next.
    fn call_record_usage(
        bus: &gio::DBusConnection,
        batch: &[UsageSpan],
        done: impl FnOnce(Result<glib::Variant, glib::Error>) + 'static,
    ) {
        bus.call(
            Some(TIMER),
            TIMER_PATH,
            TIMER_CHILD,
            "RecordUsage",
            Some(&record_usage_args(batch)),
            None,
            gio::DBusCallFlags::NONE,
            TIMEOUT_MS,
            gio::Cancellable::NONE,
            done,
        );
    }

    fn usage_recorded(self: &Rc<Self>, call: u64, reply: Result<glib::Variant, glib::Error>) {
        let outcome = match &reply {
            Ok(_) => RecordReply::Accepted,
            Err(e) => RecordReply::from_error(e),
        };
        let next = self.usage.borrow_mut().finish_record(outcome);
        if let (Err(e), RecordReply::Invalid) = (&reply, outcome) {
            eprintln!(
                "tuna-shell-gtk: wellbeing: malcontent-timerd refused a usage record; dropping it: {e}"
            );
        }
        match next {
            RecordNext::Nothing => {}
            RecordNext::SendMore => self.send_usage(),
            RecordNext::Retry { delay, first } => {
                if let (Err(e), true) = (&reply, first) {
                    eprintln!(
                        "tuna-shell-gtk: wellbeing: malcontent-timerd did not record usage; keeping it and trying again: {e}"
                    );
                }
                let weak = Rc::downgrade(self);
                glib::timeout_add_local_once(delay, move || {
                    // A call made meanwhile has taken over.
                    let current = |me: &Rc<Self>| me.record_calls.get() == call;
                    if let Some(me) = weak.upgrade().filter(current) {
                        me.send_usage();
                    }
                });
            }
        }
    }

    /// Whether a parent has set session limits, by the last policy read.
    /// Losing AccountsService or timerd does not change the answer.
    pub fn session_limits_enabled(&self) -> bool {
        self.state.borrow().enabled()
    }

    /// Ask a parent for more time, unless they are being asked already.
    pub fn request_extension(self: &Rc<Self>) {
        let Some(bus) = self.bus.borrow().clone() else {
            eprintln!(
                "tuna-shell-gtk: wellbeing: no system bus to ask a parent for more screen time"
            );
            return;
        };
        let Some(call) = self.extension.borrow_mut().begin() else {
            return;
        };
        let weak = Rc::downgrade(self);
        // `call` rather than `call_future`: the cookie is known before the
        // signal behind it on the bus is handled.
        bus.call(
            Some(TIMER),
            TIMER_PATH,
            TIMER_CHILD,
            "RequestExtension",
            Some(&extension_args()),
            glib::VariantTy::new("(o)").ok(),
            gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION,
            NO_TIMEOUT,
            gio::Cancellable::NONE,
            move |reply| {
                let Some(me) = weak.upgrade() else {
                    return;
                };
                let cookie = reply.as_ref().ok().and_then(|reply| {
                    let (cookie,) = reply.get::<(glib::variant::ObjectPath,)>()?;
                    Some(cookie.as_str().to_owned())
                });
                let current = me.extension.borrow_mut().called(call, cookie);
                if let (true, Err(e)) = (current, &reply) {
                    eprintln!(
                        "tuna-shell-gtk: wellbeing: the request for more screen time failed: {e}"
                    );
                }
            },
        );
    }

    /// A parent answered. Granted or not, only the estimate timerd announces
    /// with it moves the limit.
    fn extension_answered(self: &Rc<Self>, parameters: &glib::Variant) {
        let Some((granted, cookie)) = decode_extension_response(parameters) else {
            return;
        };
        let ours = self.extension.borrow_mut().answered(&cookie);
        if ours && !granted {
            eprintln!("tuna-shell-gtk: wellbeing: the request for more screen time was refused");
        }
    }

    /// The limit is not reached (any more): nothing is left to ask for.
    pub fn limit_released(&self) {
        self.extension.borrow_mut().end();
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
                .await;
            let reply = match activatable {
                Ok(reply) => match reply.get::<(Vec<String>,)>() {
                    Some((names,)) if names.iter().any(|name| name == TIMER) => return,
                    _ => Ok(EstimateReply::Absent),
                },
                Err(e) => Err(e.to_string()),
            };
            // Dropped if timerd came back and was asked meanwhile.
            Self::estimate_read(&weak, request, reply).await;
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

    fn times(limit_at_secs: i64, next_start_secs: Option<i64>) -> EstimateReply {
        EstimateReply::Times(until(limit_at_secs, next_start_secs).unwrap())
    }

    /// Ask timerd and take `reply` as its answer.
    fn answer(feed: &mut FeedState, reply: EstimateReply) -> EstimateChange {
        let request = feed.begin_estimate().unwrap();
        feed.finish_estimate(request, reply)
    }

    const NO_TIMERD: MalcontentTimerSnapshot = MalcontentTimerSnapshot {
        timerd_available: false,
        session_limits_enabled: true,
        limit_at_secs: None,
    };

    /// A feed that has read an enabled policy.
    fn enabled_feed() -> FeedState {
        let mut feed = FeedState::default();
        let request = feed.begin_limits();
        assert_eq!(
            feed.finish_limits(request, LimitsReply::Enabled(true)),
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
        assert_eq!(feed.finish_limits(old, LimitsReply::Enabled(true)), None);
        assert!(!feed.enabled());
        assert!(feed
            .finish_limits(new, LimitsReply::Enabled(true))
            .is_some());

        let old = feed.begin_estimate().unwrap();
        let new = feed.begin_estimate().unwrap();
        assert_eq!(
            feed.finish_estimate(old, times(10, None)),
            EstimateChange::default()
        );
        let snapshot = feed.finish_estimate(new, times(20, None)).apply.unwrap();
        assert_eq!(snapshot.limit_at_secs, Some(20));

        // An estimate asked for before the parent turned limits off.
        let pending = feed.begin_estimate().unwrap();
        let request = feed.begin_limits();
        assert!(feed
            .finish_limits(request, LimitsReply::Enabled(false))
            .is_some());
        assert_eq!(
            feed.finish_estimate(pending, times(30, None)),
            EstimateChange::default()
        );
    }

    #[test]
    fn malcontent_feed_asks_timerd_only_while_limits_are_enabled() {
        let mut feed = FeedState::default();
        assert_eq!(feed.begin_estimate(), None);
        let request = feed.begin_limits();
        assert_eq!(feed.finish_limits(request, LimitsReply::Unsupported), None);
        assert_eq!(feed.begin_estimate(), None, "a failed first read is off");

        let mut feed = enabled_feed();
        assert!(feed.begin_estimate().is_some());
        let request = feed.begin_limits();
        assert_eq!(
            feed.finish_limits(request, LimitsReply::Enabled(false)),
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
        assert_eq!(feed.finish_limits(request, LimitsReply::Unsupported), None);
        assert!(feed.enabled());
        let request = feed.begin_limits();
        feed.finish_limits(request, LimitsReply::Failed);
        assert!(feed.enabled());
    }

    /// What the run dialog's internal commands follow: off before the first
    /// read, and neither a failed read nor a lost timerd turns limits off.
    #[test]
    fn malcontent_session_limits_stay_on_until_a_read_finds_them_off() {
        let mut feed = FeedState::default();
        let request = feed.begin_limits();
        feed.finish_limits(request, LimitsReply::Failed);
        assert!(!feed.enabled(), "no policy has been read");
        let request = feed.begin_limits();
        feed.finish_limits(request, LimitsReply::Enabled(true));
        answer(&mut feed, EstimateReply::Absent);
        assert!(feed.enabled(), "timerd is gone");
        let request = feed.begin_limits();
        feed.finish_limits(request, LimitsReply::Failed);
        assert!(feed.enabled(), "a later read failed");
        let request = feed.begin_limits();
        feed.finish_limits(request, LimitsReply::Enabled(false));
        assert!(!feed.enabled(), "a parent turned them off");
    }

    /// A daily limit, a schedule or an extension changes without `LimitType`
    /// becoming zero in between.
    #[test]
    fn malcontent_feed_refetches_when_the_policy_changes_with_limits_on() {
        let mut feed = enabled_feed();
        answer(&mut feed, times(100, None));
        let request = feed.begin_limits();
        assert_eq!(
            feed.finish_limits(request, LimitsReply::Enabled(true)),
            Some(LimitsChange::FetchEstimate)
        );
        let change = answer(&mut feed, times(200, None));
        assert_eq!(change.apply.unwrap().limit_at_secs, Some(200));
    }

    #[test]
    fn malcontent_feed_retries_a_policy_read_that_may_succeed_later() {
        let mut feed = FeedState::default();
        let request = feed.begin_limits();
        assert_eq!(
            feed.finish_limits(request, LimitsReply::Failed),
            Some(LimitsChange::Retry(RETRY_FIRST))
        );
        let old = feed.begin_limits();
        let request = feed.begin_limits();
        assert_eq!(feed.finish_limits(old, LimitsReply::Failed), None);
        assert_eq!(
            feed.finish_limits(request, LimitsReply::Enabled(true)),
            Some(LimitsChange::FetchEstimate)
        );
        let request = feed.begin_limits();
        assert_eq!(
            feed.finish_limits(request, LimitsReply::Failed),
            Some(LimitsChange::Retry(RETRY_FIRST)),
            "a success starts the delays again"
        );
    }

    #[test]
    fn malcontent_errors_tell_a_missing_service_from_a_failed_call() {
        use gio::DBusError as E;
        for kind in [E::ServiceUnknown, E::NameHasNoOwner] {
            let error = glib::Error::new(kind, "");
            assert_eq!(EstimateReply::from_error(&error), EstimateReply::Absent);
            assert_eq!(LimitsReply::from_error(&error), LimitsReply::Unsupported);
        }
        for kind in [E::NoReply, E::Timeout, E::SpawnFailed, E::Failed] {
            let error = glib::Error::new(kind, "");
            assert_eq!(EstimateReply::from_error(&error), EstimateReply::Failed);
            assert_eq!(LimitsReply::from_error(&error), LimitsReply::Failed);
        }
        let timed_out = glib::Error::new(gio::IOErrorEnum::TimedOut, "");
        assert_eq!(EstimateReply::from_error(&timed_out), EstimateReply::Failed);
        assert_eq!(LimitsReply::from_error(&timed_out), LimitsReply::Failed);
        for kind in [E::UnknownInterface, E::InvalidArgs, E::AccessDenied] {
            let error = glib::Error::new(kind, "");
            assert_eq!(LimitsReply::from_error(&error), LimitsReply::Unsupported);
            assert_eq!(EstimateReply::from_error(&error), EstimateReply::Failed);
        }
    }

    #[test]
    fn malcontent_feed_reports_an_absent_timerd_and_asks_again() {
        let mut feed = enabled_feed();
        answer(&mut feed, times(100, None));
        let absent = answer(&mut feed, EstimateReply::Absent);
        assert_eq!(absent.apply, Some(NO_TIMERD));
        assert_eq!(absent.retry, Some(RETRY_FIRST));
        // The estimate is gone, so a failed call has none to keep.
        assert_eq!(
            answer(&mut feed, EstimateReply::Failed).apply,
            Some(NO_TIMERD)
        );
    }

    #[test]
    fn malcontent_feed_keeps_the_estimate_when_a_read_before_the_deadline_fails() {
        let mut feed = enabled_feed();
        assert_eq!(
            answer(&mut feed, EstimateReply::Failed).apply,
            Some(NO_TIMERD),
            "nothing to keep yet"
        );
        answer(&mut feed, times(100, Some(500)));
        assert_eq!(
            answer(&mut feed, EstimateReply::Failed),
            EstimateChange {
                apply: None,
                retry: Some(RETRY_FIRST),
            }
        );
        assert_eq!(feed.pending_start(), Some(500));
    }

    #[test]
    fn malcontent_feed_retries_a_failed_read_at_the_next_session_start() {
        let mut feed = enabled_feed();
        answer(&mut feed, times(100, Some(500)));
        assert!(feed.take_due_start(500));
        for reply in [EstimateReply::Failed, EstimateReply::Absent] {
            assert!(answer(&mut feed, reply).retry.is_some(), "{reply:?}");
            // The retry's delay paces the next read, not the clock.
            assert_eq!(feed.pending_start(), None);
            assert!(!feed.take_due_start(501));
        }
        let change = answer(&mut feed, times(700, Some(900)));
        assert_eq!(change.apply.unwrap().limit_at_secs, Some(700));
        assert_eq!(change.retry, None);
        assert_eq!(feed.pending_start(), Some(900));
    }

    #[test]
    fn malcontent_feed_retry_delays_grow_to_a_bound() {
        let mut feed = enabled_feed();
        let delays: Vec<u64> = (0..40)
            .map(|_| {
                answer(&mut feed, EstimateReply::Failed)
                    .retry
                    .unwrap()
                    .as_secs()
            })
            .collect();
        assert_eq!(delays[..8], [5, 10, 20, 40, 80, 160, 300, 300]);
        assert_eq!(delays[39], 300);
        answer(&mut feed, times(100, None));
        assert_eq!(
            answer(&mut feed, EstimateReply::Failed).retry,
            Some(RETRY_FIRST)
        );
    }

    #[test]
    fn malcontent_extension_is_requested_for_the_login_session() {
        let args = extension_args();
        assert_eq!(args.type_().as_str(), "(ssta{sv})");
        assert_eq!(args.print(false), "('login-session', '', 0, {})");
    }

    #[test]
    fn malcontent_extension_response_carries_the_answer_and_the_cookie() {
        let cookie = || glib::variant::ObjectPath::try_from("/request/1").unwrap();
        let extra = || HashMap::from([("k".to_owned(), 1u32.to_variant())]);
        for granted in [true, false] {
            assert_eq!(
                decode_extension_response(&(granted, cookie(), extra()).to_variant()),
                Some((granted, "/request/1".to_owned()))
            );
        }
        let other = (true, "/request/1", extra()).to_variant();
        assert_eq!(decode_extension_response(&other), None, "not a path");
    }

    #[test]
    fn malcontent_extension_has_one_request_under_way() {
        let mut request = ExtensionRequest::default();
        let call = request.begin().expect("idle: the first press asks");
        assert_eq!(request.begin(), None, "the call is in flight");
        assert!(request.called(call, Some("/request/1".into())));
        assert_eq!(request.begin(), None, "waiting for the parent");
        assert!(!request.answered("/request/2"), "somebody else's answer");
        assert_eq!(request.begin(), None);
        assert!(request.answered("/request/1"));
        assert!(!request.answered("/request/1"), "answered once");
        assert!(request.begin().is_some(), "the button works again");
    }

    #[test]
    fn malcontent_extension_can_be_asked_for_again_after_a_failure() {
        let mut request = ExtensionRequest::default();
        let call = request.begin().unwrap();
        assert!(request.called(call, None), "a failed call is reported");
        assert!(!request.called(call, None), "once");
        // timerd left, or the limit was released: in the call, or after it.
        let call = request.begin().unwrap();
        assert!(request.end());
        assert!(!request.end());
        let next = request.begin().expect("the button works again");
        assert!(!request.called(call, Some("/request/1".into())), "stale");
        assert!(!request.called(call, None), "stale");
        assert_eq!(request.begin(), None, "a stale reply ended the new call");
        assert!(request.called(next, Some("/request/2".into())));
        assert!(!request.answered("/request/1"));
        assert!(request.end());
        assert!(!request.answered("/request/2"));
        assert!(request.begin().is_some());
    }

    #[test]
    fn malcontent_feed_refetches_once_at_each_next_session_start() {
        let mut feed = enabled_feed();
        answer(&mut feed, times(100, Some(500)));
        assert_eq!(feed.pending_start(), Some(500));
        assert!(!feed.take_due_start(499));
        assert!(feed.take_due_start(500));
        assert!(!feed.take_due_start(501));
        assert_eq!(feed.pending_start(), None, "no wakeup is left behind");

        // timerd answers with the same start: no loop.
        answer(&mut feed, times(100, Some(500)));
        assert!(!feed.take_due_start(502));

        answer(&mut feed, times(700, Some(900)));
        assert!(!feed.take_due_start(899));
        assert!(feed.take_due_start(905));
        assert!(!feed.take_due_start(906));
    }
}
