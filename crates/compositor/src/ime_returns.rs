//! Lock-boundary ownership of keys the input-method bridge hands back.
//!
//! The supervised IBus bridge ([`crate::ime`]) holds the seat's
//! input-method keyboard grab, so every key the compositor routes reaches
//! it first. The keys IBus does not take come back as
//! `zwp_virtual_keyboard_v1` requests, asynchronously, and go to whatever
//! has keyboard focus when they arrive. For an ordinary focus change that
//! is Mutter 51's behaviour too: `clutter_input_method_notify_key_event`
//! re-injects a declined key with `clutter_event_put`, and
//! `meta_wayland_keyboard_broadcast_key` sends it to the focus current at
//! that moment.
//!
//! The lock is a security boundary. A key routed to the lock screen,
//! including a password character or the Enter that submits it, must never
//! reach a session client because PAM, fingerprint or
//! `loginctl unlock-session` ended the lock while the bridge still held it.
//! A session key must not type into the lock screen either. Each routed key
//! records the lock generation it was routed in; a return from another
//! generation is dropped.
//!
//! The bridge handles grabbed keys one at a time, in order. It returns a
//! declined key with the time it received, and stamps IBus's own
//! `ForwardKeyEvent` keys with the time of the key it processed last. A
//! return matching a routed key exactly (key, direction, time) settles the
//! keys routed before it (IBus consumed them); the matched key itself stays
//! as the one the bridge processed last. A forward is matched by time
//! alone. A return matching nothing (from before the retained window, or an
//! untimed one) belongs to whatever the bridge may still be processing: it
//! is dropped while any key from another generation is unsettled.
use std::collections::VecDeque;

/// Routed keys retained for matching. The bridge processes keys
/// synchronously (one IBus call, at most `CALL_TIMEOUT_MS`, each), so the
/// keys still in flight are a few of the most recent ones.
const RETAINED: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Routed {
    /// Evdev code, as the grab sends it and the bridge returns it.
    key: u32,
    pressed: bool,
    time: u32,
    generation: u64,
}

#[derive(Debug, Default)]
pub(crate) struct ImeReturns {
    generation: u64,
    routed: VecDeque<Routed>,
}

impl ImeReturns {
    /// The session locked or unlocked: keys routed before belong to the
    /// other side.
    pub(crate) fn boundary(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// A key entered the seat's keyboard (and so any input-method grab).
    pub(crate) fn routed(&mut self, key: u32, pressed: bool, time: u32) {
        if self.routed.len() == RETAINED {
            self.routed.pop_front();
        }
        self.routed.push_back(Routed {
            key,
            pressed,
            time,
            generation: self.generation,
        });
    }

    /// Whether a key the bridge returned may go to the current focus.
    pub(crate) fn admit(&mut self, key: u32, pressed: bool, time: u32) -> bool {
        let current = self.generation;
        if let Some(index) = self
            .routed
            .iter()
            .position(|r| r.key == key && r.pressed == pressed && r.time == time)
        {
            self.routed.drain(..index);
            return self.routed[0].generation == current;
        }
        let mut same_time = self.routed.iter().filter(|r| r.time == time).peekable();
        if same_time.peek().is_some() {
            return same_time.all(|r| r.generation == current);
        }
        // Generations only grow along the queue: the oldest unsettled key
        // tells whether any from the other side of the boundary remains.
        self.routed.front().is_none_or(|r| r.generation == current)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_return_is_admitted_only_in_the_generation_it_was_routed() {
        let mut returns = ImeReturns::default();
        returns.routed(28, true, 10);
        returns.boundary();
        returns.routed(30, true, 11);
        assert!(!returns.admit(28, true, 10), "pre-boundary key crossed");
        assert!(returns.admit(30, true, 11));
    }

    #[test]
    fn untimed_returns_wait_until_the_other_side_is_settled() {
        let mut returns = ImeReturns::default();
        // IBus consumed 20 (no return) and forwards a key of its own.
        returns.routed(20, true, 5);
        returns.boundary();
        assert!(!returns.admit(57, true, 0));
        returns.routed(30, true, 6);
        assert!(!returns.admit(57, true, 0));
        // The first post-boundary return settles everything before it.
        assert!(returns.admit(30, true, 6));
        assert!(returns.admit(57, true, 0));
        assert_eq!(returns.routed.len(), 1, "only the last processed key stays");
    }

    #[test]
    fn a_forward_stamped_with_a_lock_key_time_stays_behind_the_boundary() {
        let mut returns = ImeReturns::default();
        returns.boundary(); // locked
        returns.routed(30, true, 7);
        returns.routed(30, false, 8);
        assert!(returns.admit(30, true, 7));
        assert!(returns.admit(30, false, 8));
        returns.boundary(); // unlocked
                            // IBus forwards a key while the bridge processed the last lock key.
        assert!(!returns.admit(45, true, 8));
        assert!(!returns.admit(45, true, 0));
        returns.routed(31, true, 9);
        assert!(returns.admit(45, true, 9));
        assert!(returns.admit(31, true, 9));
        assert!(returns.admit(45, false, 0));
    }

    #[test]
    fn exact_match_survives_repeated_keys_and_retention_is_bounded() {
        let mut returns = ImeReturns::default();
        returns.routed(30, true, 1);
        returns.routed(30, false, 2);
        returns.boundary();
        returns.routed(30, true, 3);
        returns.routed(30, false, 4);
        assert!(!returns.admit(30, true, 1));
        assert!(!returns.admit(30, false, 2));
        assert!(returns.admit(30, true, 3));
        assert!(returns.admit(30, false, 4));
        for time in 0..(RETAINED as u32 + 10) {
            returns.routed(30, true, time + 100);
        }
        assert_eq!(returns.routed.len(), RETAINED);
    }
}
