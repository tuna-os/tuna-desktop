//! Switch User… in the power menu. When there is one, and the way to the login screen, are the GTK
//! shell's `user_switch.rs`. The login screen comes only once the compositor says that this session
//! is locked, so that nobody who comes back to it finds it open.

use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;

use crate::user_switch::{
    Availability, KEY_USER_SWITCH_ENABLED, goto_login_session, other_user_visible,
    screensaver_settings, switch_user_visible,
};

/// How long the compositor may take to lock.
pub const PATIENCE: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct SwitchUser {
    /// `None` in a window on another desktop: what logind says there is about that one.
    known: Option<Rc<Availability>>,
    /// They allow the button of the lock screen.
    screensaver: Option<gio::Settings>,
    /// The request to lock that comes first.
    locking: Option<u64>,
}

impl SwitchUser {
    /// Follows the users and the seat of a session of its own.
    pub fn start(changed: impl Fn() + 'static) -> Self {
        let known = crate::power::hardware().then(Availability::new);
        let screensaver = screensaver_settings();
        if let Some(known) = &known {
            let changed = Rc::new(changed);
            known.connect_changed(changed.clone());
            known.start();
            if let Some(settings) = &screensaver {
                settings.connect_changed(None, move |_, _| changed());
            }
        }
        Self {
            known,
            screensaver,
            locking: None,
        }
    }

    /// Whether there is another user to switch to, and the administrator allows it.
    pub fn offered(&self, allowed: bool, locked: bool) -> bool {
        let facts = self.known.as_ref().map(|k| k.facts());
        facts.is_some_and(|facts| switch_user_visible(allowed, &facts, locked))
    }

    /// Whether the question of the lock screen, when it is up, has a button for another user.
    pub fn beside_the_question(&self, allowed: bool, up: bool) -> bool {
        let enabled = self
            .screensaver
            .as_ref()
            .is_none_or(|s| s.boolean(KEY_USER_SWITCH_ENABLED));
        let facts = self.known.as_ref().map(|k| k.facts());
        facts.is_some_and(|facts| other_user_visible(allowed, &facts, enabled, up))
    }

    /// The session is about to be locked, by this request.
    pub fn wait(&mut self, request: u64) {
        self.locking = Some(request);
    }

    /// The compositor has answered a request.
    pub fn answered(&mut self, request: u64, applied: bool) {
        if !applied && self.locking == Some(request) {
            self.give_up("the compositor refused to lock");
        }
    }

    /// Nothing comes of it.
    pub fn give_up(&mut self, why: &str) {
        if self.locking.take().is_some() {
            eprintln!("runa-tuna: switch user: {why}; not switching");
        }
    }

    /// Hears whether the session is locked. True, once, when that is what it waited for.
    pub fn ready(&mut self, locked: bool) -> bool {
        locked && self.locking.take().is_some()
    }
}

/// Shows the login screen. Whatever goes wrong, this session stays as it is.
pub fn go() {
    goto_login_session();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_goes_once_and_only_when_locked() {
        let mut switch = SwitchUser::default();
        assert!(!switch.ready(true), "somebody else locked it");
        switch.wait(7);
        assert!(!switch.ready(false));
        switch.answered(7, true);
        assert!(!switch.ready(false), "an answer is not yet a lock");
        assert!(switch.ready(true));
        assert!(!switch.ready(true));
    }

    #[test]
    fn a_refused_or_late_lock_does_not_switch() {
        let mut switch = SwitchUser::default();
        switch.wait(7);
        switch.answered(6, false);
        switch.answered(7, false);
        assert!(!switch.ready(true), "refused");
        switch.wait(8);
        switch.give_up("too late");
        assert!(!switch.ready(true), "given up");
        switch.wait(9);
        switch.answered(8, false);
        assert!(
            switch.ready(true),
            "an older request says nothing of this one"
        );
    }

    #[test]
    fn a_window_on_another_desktop_offers_nothing() {
        assert!(!SwitchUser::default().offered(true, false));
    }
}
