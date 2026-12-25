//! When the shell's share confirmation prompter (ADR 0020, "The path to the
//! person") may show a dialog, and when its answer is a yes. Nothing serves
//! `org.tuna.Shell.SharePrompter1` yet.

use std::time::{Duration, Instant};

/// No dialog for this long after any dialog closes.
pub const PAUSE_AFTER_DIALOG: Duration = Duration::from_secs(10);
/// No dialog for this long after [`DIALOGS_BEFORE_LONG_PAUSE`] in a row
/// close without a confirmation.
pub const LONG_PAUSE: Duration = Duration::from_secs(10 * 60);
pub const DIALOGS_BEFORE_LONG_PAUSE: u32 = 3;
/// An unanswered dialog closes after this long, and is not a confirmation.
pub const DIALOG_TIMEOUT: Duration = Duration::from_secs(2 * 60);

/// Why `Confirm` shows no dialog.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Reply `false`: the session is not known to be unlocked and active.
    Declined,
    /// The `Busy` error: a dialog is open or a pause is running.
    Busy,
}

/// The prompter's state, in memory only. It starts unavailable (locked).
#[derive(Debug, Default)]
pub struct SharePromptGate {
    available: bool,
    /// The unique bus name whose dialog is open, and when it opened.
    dialog: Option<(String, Instant)>,
    unconfirmed: u32,
    paused_until: Option<Instant>,
}

impl SharePromptGate {
    /// Opens a dialog for `caller`, a unique bus name.
    pub fn open(&mut self, caller: &str, now: Instant) -> Result<(), Refusal> {
        if !self.available {
            return Err(Refusal::Declined);
        }
        if self.dialog.is_some() || self.paused_until.is_some_and(|until| now < until) {
            return Err(Refusal::Busy);
        }
        self.dialog = Some((caller.to_owned(), now));
        Ok(())
    }

    /// Closes the open dialog, however it ended, and starts the pause.
    /// Returns the reply to `Confirm`.
    pub fn close(&mut self, pressed_confirm: bool, now: Instant) -> bool {
        let Some((_, opened)) = self.dialog.take() else {
            return false;
        };
        let confirmed = pressed_confirm && self.available && now < opened + DIALOG_TIMEOUT;
        self.unconfirmed = if confirmed { 0 } else { self.unconfirmed + 1 };
        let pause = if self.unconfirmed >= DIALOGS_BEFORE_LONG_PAUSE {
            self.unconfirmed = 0;
            LONG_PAUSE
        } else {
            PAUSE_AFTER_DIALOG
        };
        self.paused_until = Some(now + pause);
        confirmed
    }

    /// `Cancel`, or `caller` leaving the bus. Only the connection whose
    /// dialog is open closes it; returns whether it did.
    pub fn cancel(&mut self, caller: &str, now: Instant) -> bool {
        let own = self.dialog.as_ref().is_some_and(|(open, _)| open == caller);
        if own {
            self.close(false, now);
        }
        own
    }

    /// Whether the session is known to be both unlocked and active. Returns
    /// whether an open dialog must close, with `Confirm` replying `false`.
    pub fn set_available(&mut self, available: bool, now: Instant) -> bool {
        self.available = available;
        let must_close = !available && self.dialog.is_some();
        if must_close {
            self.close(false, now);
        }
        must_close
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVICE: &str = ":1.7";

    fn at(start: Instant, secs: u64) -> Instant {
        start + Duration::from_secs(secs)
    }

    fn unlocked(start: Instant) -> SharePromptGate {
        let mut gate = SharePromptGate::default();
        gate.set_available(true, start);
        gate
    }

    /// Opens at `secs`, closes at once and returns the answer.
    fn dialog(gate: &mut SharePromptGate, start: Instant, secs: u64, yes: bool) -> bool {
        assert_eq!(gate.open(SERVICE, at(start, secs)), Ok(()), "at {secs}");
        gate.close(yes, at(start, secs))
    }

    #[test]
    fn share_prompt_declines_unless_unlocked_and_active() {
        let start = Instant::now();
        let mut gate = SharePromptGate::default();
        assert_eq!(gate.open(SERVICE, start), Err(Refusal::Declined));
        gate.set_available(true, start);
        assert_eq!(gate.open(SERVICE, start), Ok(()));
        assert!(gate.set_available(false, start), "the dialog must close");
        assert!(!gate.close(true, start), "no yes after a lock");
        gate.set_available(true, start);
        assert_eq!(gate.open(SERVICE, at(start, 9)), Err(Refusal::Busy));
    }

    #[test]
    fn share_prompt_pauses_after_every_way_of_closing() {
        let start = Instant::now();
        for way in ["yes", "no", "cancel", "lock", "timeout"] {
            let mut gate = unlocked(start);
            assert_eq!(gate.open(SERVICE, start), Ok(()));
            assert_eq!(gate.open(":1.8", start), Err(Refusal::Busy), "one dialog");
            let closed = match way {
                "cancel" => {
                    assert!(gate.cancel(SERVICE, start));
                    start
                }
                "lock" => {
                    assert!(gate.set_available(false, start));
                    gate.set_available(true, start);
                    start
                }
                "timeout" => {
                    let late = start + DIALOG_TIMEOUT;
                    assert!(!gate.close(true, late), "too late to confirm");
                    late
                }
                _ => {
                    assert_eq!(gate.close(way == "yes", start), way == "yes");
                    start
                }
            };
            assert_eq!(
                gate.open(SERVICE, at(closed, 9)),
                Err(Refusal::Busy),
                "{way}"
            );
            assert_eq!(gate.open(SERVICE, at(closed, 10)), Ok(()), "{way}");
        }
    }

    #[test]
    fn share_prompt_takes_cancel_only_from_the_dialogs_caller() {
        let start = Instant::now();
        let mut gate = unlocked(start);
        assert!(!gate.cancel(SERVICE, start), "no dialog");
        assert_eq!(gate.open(SERVICE, start), Ok(()));
        assert!(!gate.cancel(":1.8", start));
        assert!(gate.close(true, start), "the dialog stayed open");
        assert!(!gate.close(true, start), "a confirmation is used once");
    }

    #[test]
    fn share_prompt_pauses_long_after_three_dialogs_without_a_yes() {
        let start = Instant::now();
        let mut gate = unlocked(start);
        assert!(!dialog(&mut gate, start, 0, false));
        assert!(!dialog(&mut gate, start, 10, false));
        assert!(dialog(&mut gate, start, 20, true), "a yes resets the count");
        for secs in [30, 40, 50] {
            assert!(!dialog(&mut gate, start, secs, false));
        }
        assert_eq!(gate.open(SERVICE, at(start, 649)), Err(Refusal::Busy));
        // The count starts again at 0 when the pause ends.
        for secs in [650, 660, 670] {
            assert!(!dialog(&mut gate, start, secs, false));
        }
        assert_eq!(gate.open(SERVICE, at(start, 680)), Err(Refusal::Busy));
    }
}
