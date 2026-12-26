//! The logic of the shell's share confirmation prompter (ADR 0020, "The path
//! to the person"): when it may show a dialog, what the dialog says, when its
//! answer is a yes, and the link offer. The GTK shell serves `Confirm` and
//! `Cancel` of `org.tuna.Shell.SharePrompter1` with it (`share_prompter.rs`);
//! nothing draws the link offer or a warning yet. Whatever serves a member
//! must refuse it to a caller that [`may_call`] does not accept.

mod caller;
mod delay;
mod link;
mod request;

use std::time::{Duration, Instant};

pub use caller::{may_call, SERVICE_NAME};
pub use delay::{ConfirmDelay, CONFIRM_DELAY};
pub use link::{LinkOffer, ShowLinkError, OFFER_TIMEOUT};
pub use request::{DialogContent, Invalid, Line, Request, Values, CANCEL};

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

/// Why `Confirm` did not open a dialog.
#[derive(Debug, PartialEq, Eq)]
pub enum ConfirmError {
    /// An error other than `Busy`.
    Invalid(Invalid),
    Refused(Refusal),
}

/// The prompter's state, in memory only. It starts unavailable (locked).
#[derive(Default)]
pub struct SharePromptGate {
    available: bool,
    /// The unique bus name whose dialog is open, and when it opened.
    dialog: Option<(String, Instant)>,
    unconfirmed: u32,
    paused_until: Option<Instant>,
    /// The file and drive of the public link the open dialog would make.
    asked_link: Option<(String, String)>,
    /// The connection that may call `ShowLink` once, with those names.
    allowed_link: Option<(String, (String, String))>,
    offer: Option<LinkOffer>,
    warnings: Vec<DialogContent>,
}

impl SharePromptGate {
    /// `Confirm` from `caller`, a unique bus name: the dialog to show. Every
    /// call ends the allowance for a link offer.
    pub fn confirm(
        &mut self,
        caller: &str,
        values: &Values,
        now: Instant,
    ) -> Result<DialogContent, ConfirmError> {
        self.allowed_link = None;
        let request = Request::parse(values).map_err(ConfirmError::Invalid)?;
        self.open(caller, now).map_err(ConfirmError::Refused)?;
        self.asked_link = request.new_link();
        Ok(request.content())
    }

    fn open(&mut self, caller: &str, now: Instant) -> Result<(), Refusal> {
        if !self.available {
            return Err(Refusal::Declined);
        }
        if self.dialog.is_some()
            || self.paused_until.is_some_and(|until| now < until)
            || self.offer.as_ref().is_some_and(|o| now < o.expires)
        {
            return Err(Refusal::Busy);
        }
        self.dialog = Some((caller.to_owned(), now));
        Ok(())
    }

    /// The dialog [`confirm`](Self::confirm) just gave could not be shown:
    /// nothing opened, so no pause starts.
    pub fn not_shown(&mut self) {
        self.dialog = None;
        self.asked_link = None;
    }

    /// Closes the open dialog, however it ended, and starts the pause.
    /// Returns the reply to `Confirm`.
    pub fn close(&mut self, pressed_confirm: bool, now: Instant) -> bool {
        let asked_link = self.asked_link.take();
        let Some((caller, opened)) = self.dialog.take() else {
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
        if confirmed {
            self.allowed_link = asked_link.map(|names| (caller, names));
        }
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

    /// `caller` left the bus.
    pub fn caller_left(&mut self, caller: &str, now: Instant) {
        self.cancel(caller, now);
        if self.allowed_link.as_ref().is_some_and(|(c, _)| c == caller) {
            self.allowed_link = None;
        }
    }

    /// `ShowLink`: one try for the connection whose public link was just
    /// confirmed.
    pub fn show_link(
        &mut self,
        caller: &str,
        address: &str,
        now: Instant,
    ) -> Result<(), ShowLinkError> {
        let Some((_, (file_name, drive))) = self.allowed_link.take_if(|(c, _)| c == caller) else {
            return Err(ShowLinkError::NotAllowed);
        };
        if !self.available {
            return Err(ShowLinkError::Unavailable);
        }
        if !link::is_link_address(address) {
            return Err(ShowLinkError::Address);
        }
        self.offer = Some(LinkOffer {
            file_name,
            drive,
            address: address.to_owned(),
            expires: now + OFFER_TIMEOUT,
        });
        Ok(())
    }

    /// The offer to draw now. None while locked or inactive, though it stays
    /// open and its time runs on.
    pub fn link_offer(&self, now: Instant) -> Option<&LinkOffer> {
        self.offer
            .as_ref()
            .filter(|offer| self.available && now < offer.expires)
    }

    /// The person copied the link or closed the offer.
    pub fn close_link_offer(&mut self) {
        self.offer = None;
    }

    /// `Warn`: accepted also while locked, and held.
    pub fn warn(&mut self, values: &Values) -> Result<(), Invalid> {
        self.warnings.push(Request::warning(values)?);
        Ok(())
    }

    /// The warnings to show now; none while locked or inactive.
    pub fn take_warnings(&mut self) -> Vec<DialogContent> {
        if !self.available {
            return Vec::new();
        }
        std::mem::take(&mut self.warnings)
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
        for way in ["yes", "no", "cancel", "left", "lock", "timeout"] {
            let mut gate = unlocked(start);
            assert_eq!(gate.open(SERVICE, start), Ok(()));
            assert_eq!(gate.open(":1.8", start), Err(Refusal::Busy), "one dialog");
            let closed = match way {
                "cancel" => {
                    assert!(gate.cancel(SERVICE, start));
                    start
                }
                "left" => {
                    gate.caller_left(":1.8", start);
                    assert!(gate.dialog.is_some(), "another connection left");
                    gate.caller_left(SERVICE, start);
                    assert!(!gate.close(true, start), "the dialog closed");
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
    fn share_prompt_starts_no_pause_for_a_dialog_never_shown() {
        let start = Instant::now();
        let mut gate = unlocked(start);
        for _ in 0..=DIALOGS_BEFORE_LONG_PAUSE {
            assert_eq!(gate.open(SERVICE, start), Ok(()));
            gate.not_shown();
            assert!(!gate.close(true, start), "no dialog to confirm");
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
