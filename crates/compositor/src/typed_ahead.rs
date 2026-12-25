//! What is typed while the overview opens. GNOME's search entry has the keyboard at once; here the
//! shell first has to show it. Until it has the keyboard, typed keys wait, and then reach it in
//! their order. Without this the first letters of a search were lost, or went nowhere.

use std::time::{Duration, Instant};

/// How long the shell has. After that keys go where they went before.
const PATIENCE: Duration = Duration::from_secs(1);
/// More than anybody types in that time.
const MOST: usize = 64;

/// A key as the backend reports it (evdev), whether it was pressed, and when.
pub type Key = (u32, bool, u32);

#[derive(Default)]
pub struct TypedAhead {
    /// When the overview opened, until its keyboard surface has the keyboard.
    since: Option<Instant>,
    open: bool,
    keys: Vec<Key>,
    /// Keys whose press was dropped. Nobody is told of their release.
    dropped: Vec<u32>,
}

impl TypedAhead {
    /// Follows the overview. `ready` when its surface has the keyboard, or when nothing may wait, as
    /// on the lock screen. Returns the keys that have waited long enough.
    pub fn follow(&mut self, open: bool, ready: bool, now: Instant) -> Vec<Key> {
        if open != self.open {
            self.open = open;
            self.since = open.then_some(now);
        }
        if !open {
            // They were for a search that is gone, not for the window behind it.
            let pressed = self.keys.drain(..).filter(|k| k.1).map(|k| k.0);
            self.dropped.extend(pressed);
            return Vec::new();
        }
        let late = self
            .since
            .is_some_and(|since| now.saturating_duration_since(since) >= PATIENCE);
        if ready || late {
            self.since = None;
            return std::mem::take(&mut self.keys);
        }
        Vec::new()
    }

    /// Whether this key is taken, to come back from [`follow`](Self::follow) or never. `chord` while
    /// Ctrl, Alt or Super is held: shortcuts don't wait.
    pub fn take(&mut self, key: Key, chord: bool) -> bool {
        let (code, pressed, _) = key;
        if let Some(at) = self.dropped.iter().position(|d| *d == code) {
            self.dropped.swap_remove(at);
            // A release that got lost doesn't cost the next press.
            if !pressed {
                return true;
            }
        }
        // The release of a key that was pressed before isn't for the search.
        let known = pressed || self.keys.iter().any(|k| k.0 == code);
        let waits = self.since.is_some() && !chord && known && types(code);
        if waits && self.keys.len() < MOST {
            self.keys.push(key);
            return true;
        }
        false
    }
}

/// Whether a key writes, erases, or changes what others write. Not Escape, which closes the overview.
fn types(code: u32) -> bool {
    // The rows of a keyboard but for Escape, Ctrl and Alt; the space bar; the keypad; the additional
    // keys of European, Brazilian and Japanese keyboards.
    matches!(code, 2..=28 | 30..=54 | 57 | 71..=83 | 86 | 89 | 96 | 98 | 124)
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: u32 = 30;
    const B: u32 = 48;
    const SHIFT: u32 = 42;

    #[test]
    fn typed_keys_wait_for_the_entry_in_their_order() {
        let (mut ahead, start) = (TypedAhead::default(), Instant::now());
        assert!(!ahead.take((A, true, 1), false), "the overview is closed");
        assert_eq!(ahead.follow(true, false, start), []);
        assert!(
            !ahead.take((A, false, 2), false),
            "it was pressed before that"
        );
        let keys = [
            (SHIFT, true, 3),
            (A, true, 4),
            (A, false, 5),
            (SHIFT, false, 6),
        ];
        assert!(keys.iter().all(|key| ahead.take(*key, false)));
        assert_eq!(ahead.follow(true, false, start), []);
        assert_eq!(ahead.follow(true, true, start), keys);
        assert!(!ahead.take((B, true, 7), false), "nothing waits any more");
        assert_eq!(ahead.follow(true, false, start), []);
        assert!(!ahead.take((B, true, 8), false), "until it opens again");
    }

    #[test]
    fn shortcuts_and_escape_do_not_wait() {
        let mut ahead = TypedAhead::default();
        ahead.follow(true, false, Instant::now());
        assert!(!ahead.take((A, true, 1), true));
        for code in [1, 29, 56, 125, 126, 115] {
            assert!(!ahead.take((code, true, 1), false), "{code}");
        }
    }

    #[test]
    fn a_shell_that_does_not_come_gets_no_more_than_its_time() {
        let (mut ahead, start) = (TypedAhead::default(), Instant::now());
        ahead.follow(true, false, start);
        ahead.take((A, true, 1), false);
        assert_eq!(ahead.follow(true, false, start + PATIENCE), [(A, true, 1)]);
        assert!(!ahead.take((B, true, 2), false));
    }

    #[test]
    fn a_window_does_not_get_what_was_typed_for_a_search() {
        let (mut ahead, start) = (TypedAhead::default(), Instant::now());
        ahead.follow(true, false, start);
        ahead.take((A, true, 1), false);
        ahead.take((B, true, 2), false);
        assert_eq!(ahead.follow(false, true, start), []);
        assert!(ahead.take((A, false, 3), false), "nor the release alone");
        assert!(!ahead.take((B, true, 4), false), "but the next press");
        assert!(!ahead.take((B, false, 5), false));
    }
}
