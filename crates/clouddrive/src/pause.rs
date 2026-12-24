//! Whether syncing is paused, and why. Only the decision: `service` applies it.

/// Why syncing is paused, in the order in which one is told if several apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reason {
    User,
    Metered,
    PowerSaver,
}

/// Which automatic reasons apply, whether they are overridden or not.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Conditions {
    pub(crate) metered: bool,
    pub(crate) power_saver: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Pause {
    user: bool,
    conditions: Conditions,
    /// Those of `conditions` that a person has overridden.
    overridden: Conditions,
}

impl Pause {
    /// A person pauses or resumes. Resuming overrides the conditions there are
    /// now, each until it ends.
    pub(crate) fn set_user(&mut self, paused: bool) {
        self.user = paused;
        if !paused {
            self.overridden = self.conditions;
        }
    }

    pub(crate) fn set_conditions(&mut self, conditions: Conditions) {
        self.conditions = conditions;
        self.overridden.metered &= conditions.metered;
        self.overridden.power_saver &= conditions.power_saver;
    }

    /// `None` if syncing is not paused.
    pub(crate) fn reason(&self) -> Option<Reason> {
        if self.user {
            Some(Reason::User)
        } else if self.conditions.metered && !self.overridden.metered {
            Some(Reason::Metered)
        } else if self.conditions.power_saver && !self.overridden.power_saver {
            Some(Reason::PowerSaver)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Conditions = Conditions {
        metered: false,
        power_saver: false,
    };
    const METERED: Conditions = Conditions {
        metered: true,
        ..NONE
    };
    const POWER_SAVER: Conditions = Conditions {
        power_saver: true,
        ..NONE
    };
    const BOTH: Conditions = Conditions {
        metered: true,
        power_saver: true,
    };

    fn under(conditions: Conditions) -> Pause {
        let mut pause = Pause::default();
        pause.set_conditions(conditions);
        pause
    }

    #[test]
    fn each_pause_reason_applies_alone_and_ends() {
        let mut pause = Pause::default();
        assert_eq!(pause.reason(), None);
        pause.set_user(true);
        assert_eq!(pause.reason(), Some(Reason::User));
        pause.set_user(false);
        assert_eq!(pause.reason(), None);
        for (conditions, reason) in [
            (METERED, Reason::Metered),
            (POWER_SAVER, Reason::PowerSaver),
        ] {
            pause.set_conditions(conditions);
            assert_eq!(pause.reason(), Some(reason));
            pause.set_conditions(NONE);
            assert_eq!(pause.reason(), None);
        }
    }

    #[test]
    fn the_first_of_several_pause_reasons_is_told() {
        let mut pause = under(BOTH);
        assert_eq!(pause.reason(), Some(Reason::Metered));
        pause.set_user(true);
        assert_eq!(pause.reason(), Some(Reason::User));
        pause.set_conditions(POWER_SAVER);
        assert_eq!(pause.reason(), Some(Reason::User));
    }

    #[test]
    fn a_pause_override_ends_with_its_reason() {
        let mut pause = under(METERED);
        pause.set_user(false);
        assert_eq!(pause.reason(), None);
        pause.set_conditions(METERED);
        assert_eq!(pause.reason(), None);
        pause.set_conditions(NONE);
        pause.set_conditions(METERED);
        assert_eq!(pause.reason(), Some(Reason::Metered));

        // Of two overridden reasons, only the one that ended comes back.
        let mut pause = under(BOTH);
        pause.set_user(false);
        assert_eq!(pause.reason(), None);
        pause.set_conditions(METERED);
        pause.set_conditions(BOTH);
        assert_eq!(pause.reason(), Some(Reason::PowerSaver));
    }

    #[test]
    fn a_reason_that_starts_during_a_pause_override_pauses() {
        let mut pause = under(METERED);
        pause.set_user(false);
        pause.set_conditions(BOTH);
        assert_eq!(pause.reason(), Some(Reason::PowerSaver));
        pause.set_user(false);
        assert_eq!(pause.reason(), None);
    }

    #[test]
    fn a_user_pause_and_resume_under_a_condition() {
        let mut pause = under(METERED);
        pause.set_user(true);
        assert_eq!(pause.reason(), Some(Reason::User));
        pause.set_user(false);
        assert_eq!(pause.reason(), None);
        // The user pause also outlasts the condition.
        pause.set_user(true);
        pause.set_conditions(NONE);
        assert_eq!(pause.reason(), Some(Reason::User));
    }

    #[test]
    fn a_resume_without_a_pause_stores_nothing() {
        let mut pause = Pause::default();
        pause.set_user(false);
        assert_eq!(pause, Pause::default());
        pause.set_conditions(METERED);
        assert_eq!(pause.reason(), Some(Reason::Metered));
    }
}
