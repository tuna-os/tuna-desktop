//! The delay before the confirming button works.

use std::time::{Duration, Instant};

/// How long the dialog must have been on screen with focus.
pub const CONFIRM_DELAY: Duration = Duration::from_secs(1);

/// Whether a click or key press on the confirming button counts.
#[derive(Debug, Default)]
pub struct ConfirmDelay {
    /// Since when the dialog has been on screen with focus, without a break.
    since: Option<Instant>,
}

impl ConfirmDelay {
    /// Whether the dialog is now actually on screen (not covered or hidden)
    /// and has focus. Losing either starts the delay again.
    pub fn set_shown_with_focus(&mut self, shown: bool, now: Instant) {
        self.since = shown.then(|| self.since.unwrap_or(now));
    }

    /// Whether a press that *began* at `pressed` counts.
    pub fn accepts(&self, pressed: Instant) -> bool {
        self.since
            .is_some_and(|since| pressed >= since + CONFIRM_DELAY)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_prompt_delay_counts_only_on_screen_with_focus() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut delay = ConfirmDelay::default();
        assert!(!delay.accepts(at(5000)), "never on screen");
        delay.set_shown_with_focus(true, at(0));
        assert!(!delay.accepts(at(999)), "began before the delay ended");
        assert!(delay.accepts(at(1000)));
        delay.set_shown_with_focus(true, at(1500));
        assert!(delay.accepts(at(1500)), "still shown: no restart");
        delay.set_shown_with_focus(false, at(1600));
        assert!(!delay.accepts(at(3000)), "covered, hidden or unfocused");
        delay.set_shown_with_focus(true, at(3000));
        assert!(!delay.accepts(at(3999)), "starts again");
        assert!(delay.accepts(at(4000)));
    }
}
