//! Parental-controls session limits (P-ST-02, #1637): the headless state
//! machine behind GNOME 50/51's `timeLimitsManager.js` parental branch.
//!
//! Inputs are the `org.freedesktop.MalcontentTimer1.Child` estimate for the
//! `login-session` limit (seconds left, `None` when no limit applies) and
//! the wall clock. Outputs are events for the shell: the 60 s warning
//! ([!3977]), the hard lock at the limit ([!3841]) and the release when a
//! parent extends the time ([!3980], [!3999]).
//!
//! The module owns no D-Bus, widgets or compositor state. The
//! `MalcontentTimer1` client, the lock-screen state that renders
//! [`LockScreenMode`] and the compositor-side flag read by
//! [`logind_unlock_permitted`] are separate wiring steps tracked on #1637.
//!
//! Deviations from GNOME, recorded here:
//!
//! - GNOME only enforces when `ParentalControlsManager.sessionLimitsEnabled()`
//!   is true; the caller passes that as `enabled`.
//! - When malcontent-timerd is absent (`timerd_present == false`) GNOME logs
//!   and keeps wellbeing behaviour; here the machine stays `Disabled`.
//!
//! [!3977]: https://gitlab.gnome.org/GNOME/gnome-shell/-/merge_requests/3977
//! [!3841]: https://gitlab.gnome.org/GNOME/gnome-shell/-/merge_requests/3841
//! [!3980]: https://gitlab.gnome.org/GNOME/gnome-shell/-/merge_requests/3980
//! [!3999]: https://gitlab.gnome.org/GNOME/gnome-shell/-/merge_requests/3999

/// Warn this long before the limit (GNOME `LIMIT_UPCOMING_NOTIFICATION_TIME_SECONDS`
/// for the parental source; the wellbeing limit warns at 10 min).
pub const PARENTAL_WARNING_SECONDS: i64 = 60;

/// Bus name, object path and interfaces of malcontent-timerd.
pub const TIMERD_BUS_NAME: &str = "org.freedesktop.MalcontentTimer1";
pub const TIMERD_PATH: &str = "/org/freedesktop/MalcontentTimer1";
pub const TIMERD_CHILD_INTERFACE: &str = "org.freedesktop.MalcontentTimer1.Child";
/// Limit type the shell follows (`GetEstimatedTimes('login-session')`).
pub const LOGIN_SESSION_LIMIT: &str = "login-session";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParentalState {
    /// No parental limit applies (disabled, no timerd, or no limit set).
    Disabled,
    /// A limit applies and time remains.
    Active,
    /// The limit is reached; the session is hard-locked.
    Locked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParentalEvent {
    /// Post the "time is almost up" notification.
    Warning { remaining_secs: i64 },
    /// Lock the screen in the refusing mode.
    HardLock,
    /// A parent extended the time: leave the refusing mode and unlock.
    Extended { remaining_secs: i64 },
    /// Limits switched off or removed: clear notices and any hard lock.
    Cleared,
}

/// Snapshot of what the shell knows each time it polls or timerd signals
/// `EstimatedTimesChanged`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParentalInput {
    /// `ParentalControlsManager.sessionLimitsEnabled()`.
    pub enabled: bool,
    /// Whether `org.freedesktop.MalcontentTimer1` is on the system bus.
    pub timerd_present: bool,
    /// Seconds left of the `login-session` limit, rounded up; `None` for no
    /// limit. A value at or below zero means the limit is reached.
    pub remaining_secs: Option<i64>,
}

#[derive(Debug)]
pub struct ParentalLimits {
    state: ParentalState,
    warned: bool,
}

impl Default for ParentalLimits {
    fn default() -> Self {
        Self::new()
    }
}

impl ParentalLimits {
    pub fn new() -> Self {
        Self {
            state: ParentalState::Disabled,
            warned: false,
        }
    }

    pub fn state(&self) -> ParentalState {
        self.state
    }

    /// Whether the session must currently refuse unlocking.
    pub fn hard_locked(&self) -> bool {
        self.state == ParentalState::Locked
    }

    pub fn update(&mut self, input: ParentalInput) -> Vec<ParentalEvent> {
        let remaining = match (input.enabled && input.timerd_present, input.remaining_secs) {
            (true, Some(r)) => Some(r),
            _ => None,
        };
        let mut events = Vec::new();
        match (self.state, remaining) {
            (ParentalState::Disabled, None) => {}
            (_, None) => {
                self.state = ParentalState::Disabled;
                self.warned = false;
                events.push(ParentalEvent::Cleared);
            }
            (ParentalState::Locked, Some(r)) if r <= 0 => {}
            (ParentalState::Locked, Some(r)) => {
                // Extension: more time than none.
                self.state = ParentalState::Active;
                self.warned = r <= PARENTAL_WARNING_SECONDS;
                events.push(ParentalEvent::Extended { remaining_secs: r });
            }
            (_, Some(r)) if r <= 0 => {
                self.state = ParentalState::Locked;
                self.warned = true;
                events.push(ParentalEvent::HardLock);
            }
            (_, Some(r)) => {
                self.state = ParentalState::Active;
                if r <= PARENTAL_WARNING_SECONDS {
                    if !self.warned {
                        self.warned = true;
                        events.push(ParentalEvent::Warning { remaining_secs: r });
                    }
                } else {
                    // Time was added before the limit hit: re-arm the warning.
                    self.warned = false;
                }
            }
        }
        events
    }
}

/// What the lock screen shows (!3980, !3999).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockScreenMode {
    /// Normal unlock dialog.
    Normal,
    /// Authentication is refused; only the parent-extension flow is offered.
    ParentalLimit,
}

pub fn lock_screen_mode(hard_locked: bool) -> LockScreenMode {
    if hard_locked {
        LockScreenMode::ParentalLimit
    } else {
        LockScreenMode::Normal
    }
}

/// Whether password/fingerprint authentication may start. 51.rc (!4321):
/// only the *parental* limit blocks it; the wellbeing limit never does.
pub fn auth_permitted(parental_hard_locked: bool) -> bool {
    !parental_hard_locked
}

/// Whether a logind `Unlock` on the session may release the lock.
/// Refused while hard-locked so `loginctl unlock-session` is no bypass.
pub fn logind_unlock_permitted(parental_hard_locked: bool) -> bool {
    !parental_hard_locked
}

/// "Time is almost up" strings (!3977).
pub fn warning_title() -> &'static str {
    "Screen Time Limit in 1 Minute"
}
pub fn warning_body() -> &'static str {
    "Your screen time limit is approaching"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(remaining: Option<i64>) -> ParentalInput {
        ParentalInput {
            enabled: true,
            timerd_present: true,
            remaining_secs: remaining,
        }
    }

    #[test]
    fn warns_once_at_sixty_seconds_then_locks_at_the_limit() {
        let mut p = ParentalLimits::new();
        assert!(p.update(input(Some(600))).is_empty());
        assert_eq!(
            p.update(input(Some(60))),
            vec![ParentalEvent::Warning { remaining_secs: 60 }]
        );
        assert!(p.update(input(Some(30))).is_empty());
        assert_eq!(p.update(input(Some(0))), vec![ParentalEvent::HardLock]);
        assert!(p.hard_locked());
        assert!(p.update(input(Some(0))).is_empty());
    }

    #[test]
    fn extension_releases_the_lock_and_rearms_the_warning() {
        let mut p = ParentalLimits::new();
        p.update(input(Some(0)));
        assert_eq!(
            p.update(input(Some(900))),
            vec![ParentalEvent::Extended {
                remaining_secs: 900
            }]
        );
        assert!(!p.hard_locked());
        assert_eq!(
            p.update(input(Some(59))),
            vec![ParentalEvent::Warning { remaining_secs: 59 }]
        );
    }

    #[test]
    fn extending_inside_the_warning_window_does_not_rewarn() {
        let mut p = ParentalLimits::new();
        p.update(input(Some(0)));
        p.update(input(Some(30)));
        assert!(p.update(input(Some(20))).is_empty());
    }

    #[test]
    fn absent_timerd_or_disabled_limits_never_lock() {
        let mut p = ParentalLimits::new();
        let mut i = input(Some(0));
        i.timerd_present = false;
        assert!(p.update(i).is_empty());
        i.timerd_present = true;
        i.enabled = false;
        assert!(p.update(i).is_empty());
        assert_eq!(p.state(), ParentalState::Disabled);
    }

    #[test]
    fn removing_the_limit_clears_a_hard_lock() {
        let mut p = ParentalLimits::new();
        p.update(input(Some(0)));
        assert_eq!(p.update(input(None)), vec![ParentalEvent::Cleared]);
        assert!(!p.hard_locked());
    }

    #[test]
    fn locked_state_refuses_auth_and_logind_unlock() {
        assert_eq!(lock_screen_mode(true), LockScreenMode::ParentalLimit);
        assert!(!auth_permitted(true));
        assert!(!logind_unlock_permitted(true));
        assert_eq!(lock_screen_mode(false), LockScreenMode::Normal);
        assert!(auth_permitted(false));
        assert!(logind_unlock_permitted(false));
    }
}
