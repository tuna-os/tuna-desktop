//! Which of polkit's requests the session's agent asks the user about, and
//! where, as polkitAgent.js `_onInitiate` has it: while the session is
//! locked only a parent's approval of more screen time ([`EXTEND_ACTION`])
//! shows, and every other request waits for the unlock. That approval shows
//! only once the time is up, when the lock screen has no password field:
//! nothing may take the keys of one.

use std::collections::VecDeque;

/// The one action that can be answered on the lock screen: a parent giving
/// a child more screen time (malcontent's polkit policy).
pub const EXTEND_ACTION: &str = "org.freedesktop.Malcontent.SessionLimits.Extend";

/// Where a request is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// The agent's own overlay window.
    Overlay,
    /// The lock windows, which cover every overlay.
    LockScreen,
    /// Nowhere until the unlock.
    Deferred,
}

/// How many requests may wait for the unlock.
pub(crate) const MAX_WAITING: usize = 32;

/// `limited`: the time a parent allows is up.
pub fn place(locked: bool, limited: bool, action_id: &str) -> Place {
    match (locked, limited && action_id == EXTEND_ACTION) {
        (false, _) => Place::Overlay,
        (true, true) => Place::LockScreen,
        (true, false) => Place::Deferred,
    }
}

/// A request polkit made of the agent; `T` is what it takes to ask and
/// answer it.
pub(crate) struct Asked<T> {
    pub(crate) action_id: String,
    pub(crate) cookie: String,
    pub(crate) request: T,
}

/// What became of a new request.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Begun<T> {
    Show,
    Deferred,
    /// Another request is being shown, or too many wait.
    Busy(T),
}

/// What the lock or unlock did to the request being shown.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LockChange<T> {
    Nothing,
    /// It waits for the unlock now, before every other.
    Suspended,
    /// It is still shown, on the lock screen now.
    Moved,
    /// It was asked for on the lock screen, which is gone.
    Cancelled(T),
}

/// The requests polkit waits on: at most one shown, and those that wait
/// for the unlock, oldest first.
pub(crate) struct Requests<T> {
    pub(crate) locked: bool,
    /// The time a parent allows is up.
    pub(crate) limited: bool,
    pub(crate) shown: Option<Asked<T>>,
    pub(crate) deferred: VecDeque<Asked<T>>,
}

impl<T> Requests<T> {
    pub(crate) fn new() -> Self {
        Self {
            locked: false,
            limited: false,
            shown: None,
            deferred: VecDeque::new(),
        }
    }

    pub(crate) fn begin(&mut self, asked: Asked<T>) -> Begun<T> {
        if place(self.locked, self.limited, &asked.action_id) == Place::Deferred {
            if self.deferred.len() >= MAX_WAITING {
                return Begun::Busy(asked.request);
            }
            self.deferred.push_back(asked);
            Begun::Deferred
        } else if self.shown.is_some() {
            Begun::Busy(asked.request)
        } else {
            self.shown = Some(asked);
            Begun::Show
        }
    }

    /// Where the shown request is. An approval stays when more time was given meanwhile.
    pub(crate) fn shown_place(&self) -> Option<Place> {
        let shown = self.shown.as_ref()?;
        Some(place(self.locked, true, &shown.action_id))
    }

    pub(crate) fn is_shown(&self, cookie: &str) -> bool {
        self.shown.as_ref().is_some_and(|a| a.cookie == cookie)
    }

    /// The shown request is over.
    pub(crate) fn finish(&mut self) -> Option<T> {
        self.shown.take().map(|a| a.request)
    }

    /// Drop the waiting request for `cookie`.
    pub(crate) fn cancel_deferred(&mut self, cookie: &str) -> Option<T> {
        let at = self.deferred.iter().position(|a| a.cookie == cookie)?;
        self.deferred.remove(at).map(|a| a.request)
    }

    /// Unlocked with nothing shown: the oldest waiting request is shown.
    pub(crate) fn show_next(&mut self) -> bool {
        if self.locked || self.shown.is_some() {
            return false;
        }
        self.shown = self.deferred.pop_front();
        self.shown.is_some()
    }

    pub(crate) fn set_locked(&mut self, locked: bool) -> LockChange<T> {
        if std::mem::replace(&mut self.locked, locked) == locked {
            return LockChange::Nothing;
        }
        let Some(shown) = self.shown.take() else {
            return LockChange::Nothing;
        };
        if !locked {
            return LockChange::Cancelled(shown.request);
        }
        if place(locked, self.limited, &shown.action_id) == Place::Deferred {
            self.deferred.push_front(shown);
            return LockChange::Suspended;
        }
        self.shown = Some(shown);
        LockChange::Moved
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(action_id: &str, cookie: &'static str) -> Asked<&'static str> {
        Asked {
            action_id: action_id.to_owned(),
            cookie: cookie.to_owned(),
            request: cookie,
        }
    }

    fn locked() -> Requests<&'static str> {
        let mut requests = Requests::new();
        requests.limited = true;
        assert_eq!(requests.set_locked(true), LockChange::Nothing);
        requests
    }

    const OTHER: &str = "org.tuna.proof";

    #[test]
    fn polkit_lock_screen_shows_only_the_extend_action() {
        assert_eq!(place(false, true, OTHER), Place::Overlay);
        assert_eq!(place(false, true, EXTEND_ACTION), Place::Overlay);
        assert_eq!(place(true, true, EXTEND_ACTION), Place::LockScreen);
        assert_eq!(place(true, true, OTHER), Place::Deferred);
        assert_eq!(place(true, true, ""), Place::Deferred);
        for near in [
            "org.freedesktop.Malcontent.SessionLimits.Extend.Other",
            "org.freedesktop.Malcontent.SessionLimits.Extended",
            "org.freedesktop.Malcontent.SessionLimits",
        ] {
            assert_eq!(place(true, true, near), Place::Deferred, "{near}");
        }
    }

    #[test]
    fn polkit_deferred_requests_are_shown_oldest_first_after_the_unlock() {
        let mut requests = locked();
        for cookie in ["a", "b", "c"] {
            assert_eq!(requests.begin(asked(OTHER, cookie)), Begun::Deferred);
        }
        assert!(!requests.show_next(), "shown while locked");
        assert_eq!(requests.shown_place(), None);
        assert_eq!(requests.set_locked(false), LockChange::Nothing);
        for cookie in ["a", "b", "c"] {
            assert!(requests.show_next());
            assert!(requests.is_shown(cookie));
            assert_eq!(requests.shown_place(), Some(Place::Overlay));
            assert!(!requests.show_next(), "two at a time");
            assert_eq!(requests.finish(), Some(cookie));
        }
        assert!(!requests.show_next());
    }

    #[test]
    fn polkit_cancelling_a_deferred_cookie_drops_only_that_request() {
        let mut requests = locked();
        requests.begin(asked(OTHER, "a"));
        requests.begin(asked(OTHER, "b"));
        assert_eq!(requests.cancel_deferred("b"), Some("b"));
        assert_eq!(requests.cancel_deferred("b"), None);
        requests.set_locked(false);
        assert!(requests.show_next());
        assert!(requests.is_shown("a"));
        assert_eq!(requests.cancel_deferred("a"), None, "shown, not waiting");
        assert_eq!(requests.finish(), Some("a"));
        assert!(!requests.show_next());
    }

    #[test]
    fn polkit_deferred_request_does_not_block_extend() {
        let mut requests = locked();
        assert_eq!(requests.begin(asked(OTHER, "a")), Begun::Deferred);
        assert_eq!(requests.begin(asked(EXTEND_ACTION, "x")), Begun::Show);
        assert_eq!(requests.shown_place(), Some(Place::LockScreen));
        // One dialog at a time, and the rest still wait.
        assert_eq!(requests.begin(asked(EXTEND_ACTION, "y")), Begun::Busy("y"));
        assert_eq!(requests.begin(asked(OTHER, "b")), Begun::Deferred);
        assert_eq!(requests.finish(), Some("x"));
        assert!(!requests.show_next(), "the session is still locked");
        requests.set_locked(false);
        assert!(requests.show_next());
        assert!(requests.is_shown("a"));
        assert_eq!(requests.begin(asked(OTHER, "c")), Begun::Busy("c"));
    }

    #[test]
    fn polkit_open_dialog_waits_first_in_line_when_the_session_locks() {
        let mut requests = Requests::new();
        requests.limited = true;
        assert_eq!(requests.begin(asked(OTHER, "open")), Begun::Show);
        assert_eq!(requests.set_locked(true), LockChange::Suspended);
        assert_eq!(requests.shown_place(), None);
        assert_eq!(requests.set_locked(true), LockChange::Nothing);
        requests.begin(asked(OTHER, "later"));
        requests.set_locked(false);
        assert!(requests.show_next());
        assert!(requests.is_shown("open"));
        // Locked again before it was answered: still the first.
        assert_eq!(requests.set_locked(true), LockChange::Suspended);
        requests.set_locked(false);
        assert!(requests.show_next());
        assert!(requests.is_shown("open"));
    }

    #[test]
    fn polkit_extend_dialog_follows_the_lock_and_ends_with_it() {
        let mut requests = Requests::new();
        requests.limited = true;
        requests.begin(asked(EXTEND_ACTION, "x"));
        assert_eq!(requests.shown_place(), Some(Place::Overlay));
        assert_eq!(requests.set_locked(true), LockChange::Moved);
        assert_eq!(requests.shown_place(), Some(Place::LockScreen));
        requests.begin(asked(OTHER, "a"));
        assert_eq!(requests.set_locked(false), LockChange::Cancelled("x"));
        assert!(requests.show_next());
        assert!(requests.is_shown("a"));
    }

    #[test]
    fn an_approval_never_covers_a_password_field() {
        assert_eq!(place(true, false, EXTEND_ACTION), Place::Deferred);
        assert_eq!(place(false, false, EXTEND_ACTION), Place::Overlay);
        let mut requests = Requests::new();
        requests.set_locked(true);
        let extend = |cookie: &str| Asked {
            action_id: EXTEND_ACTION.into(),
            cookie: cookie.into(),
            request: (),
        };
        assert_eq!(requests.begin(extend("early")), Begun::Deferred);
        assert_eq!(requests.shown_place(), None);
        requests.limited = true;
        assert_eq!(requests.begin(extend("due")), Begun::Show);
        requests.limited = false;
        assert_eq!(requests.shown_place(), Some(Place::LockScreen));
    }

    #[test]
    fn only_so_many_requests_wait() {
        let mut requests = Requests::new();
        requests.set_locked(true);
        let ask = |n: usize| Asked {
            action_id: OTHER.into(),
            cookie: n.to_string(),
            request: n,
        };
        for n in 0..MAX_WAITING {
            assert_eq!(requests.begin(ask(n)), Begun::Deferred);
        }
        assert_eq!(requests.begin(ask(99)), Begun::Busy(99));
    }
}
