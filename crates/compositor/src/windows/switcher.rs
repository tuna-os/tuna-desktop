//! The Alt-Tab switcher's compositor half: the chords that open and step
//! it, whether it is open, and the drive events the shell's popup follows.
//!
//! [`Switcher`] knows nothing of windows, focus or the seat.
//! [`WindowManager`](super::WindowManager) tracks the held modifiers,
//! decides which keys are the switcher's, and passes both in; the runtime
//! drains the queue ([`Switcher::take_queue`]) into the hub broadcast.

use tuna_shell_control::{
    switcher_keys, SwitcherAction, SwitcherKey, SwitcherKeyKind as K, KEYSYM_ABOVE_TAB, MOD_SHIFT,
};

use super::{
    ARROW_DOWN_KEYCODE, ARROW_LEFT_KEYCODE, ARROW_RIGHT_KEYCODE, ARROW_UP_KEYCODE, ESCAPE_KEYCODE,
    F4_KEYCODE, GRAVE_KEYCODE, MODIFIER_TRACE, Q_KEYCODE, TAB_KEYCODE, W_KEYCODE,
};

/// The switcher's chords and session.
#[derive(Debug, Default)]
pub(super) struct Switcher {
    /// The modifiers of the chord that opened the switcher, Shift
    /// aside: releasing them all commits (GNOME's modifier mask).
    opener: u32,
    /// The shell's switcher chords (GNOME's `switch-applications` and
    /// `switch-group` keys); `None` until it sends them, and then the
    /// built-in Alt/Super+Tab and Above_Tab stand aside.
    keys: Option<Vec<SwitcherKey>>,
    /// Whether an Alt-Tab switcher session is open (Alt held past a
    /// Tab tap). Guards Escape-cancel consumption and Alt-release
    /// commit so plain Escape/Alt keep reaching clients.
    open: bool,
    /// Switcher drive events queued for the hub broadcast, drained by
    /// the runtime after each input event.
    queue: Vec<SwitcherAction>,
    /// Keys the compositor took: their releases stay invisible too.
    swallowed: Vec<u32>,
}

impl Switcher {
    /// Replace the chords (the shell's GNOME keybindings).
    pub(super) fn set_keys(&mut self, keys: Vec<SwitcherKey>) {
        // Fixed-shape receipt for the CI journey: count plus the
        // direct-cycle chords, so a rebound key that never arrives
        // names the applied list instead of failing silently.
        eprintln!(
            "tuna-compositor: switcher keys: {} chords, cycle-group {:?}, cycle-windows {:?}",
            keys.len(),
            keys.iter().find(|k| k.kind == K::CycleGroup),
            keys.iter().find(|k| k.kind == K::CycleWindows)
        );
        self.keys = Some(keys);
    }

    /// Whether the shell sent its chords, even an empty list: the
    /// built-in ones then stand aside.
    pub(super) fn has_shell_keys(&self) -> bool {
        self.keys.is_some()
    }

    /// Whether any key press could be one of the shell's chords.
    pub(super) fn has_chords(&self) -> bool {
        self.keys.as_ref().is_some_and(|keys| !keys.is_empty())
    }

    /// Whether a switcher session is open.
    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    /// Drive events queued since the last call.
    pub(super) fn take_queue(&mut self) -> Vec<SwitcherAction> {
        std::mem::take(&mut self.queue)
    }

    /// Hide the release of a key whose press the compositor took.
    pub(super) fn swallow(&mut self, keycode: u32) {
        self.swallowed.push(keycode);
    }

    /// Whether `keycode`'s press was taken, so its release is too;
    /// forgets the press.
    pub(super) fn take_swallowed(&mut self, keycode: u32) -> bool {
        let before = self.swallowed.len();
        self.swallowed.retain(|k| *k != keycode);
        self.swallowed.len() != before
    }

    /// The shell's chord that pressing `keycode` with `mods` held makes,
    /// with the modifiers that hold the switcher open. Matched as Mutter
    /// matches: the key's base-level keysym in the active layout (`sym`)
    /// and the exact modifiers; Shift on a forward chord steps backward,
    /// as in GNOME's popup.
    pub(super) fn chord(&self, keycode: u32, sym: Option<u32>, mods: u32) -> Option<(K, u32)> {
        let keys = self.keys.as_ref()?;
        let key = keys.iter().find(|k| {
            let same = if k.keysym == KEYSYM_ABOVE_TAB {
                keycode == GRAVE_KEYCODE
            } else {
                sym == Some(k.keysym)
            };
            same && (k.mods == mods || k.mods | MOD_SHIFT == mods)
        });
        if key.is_none()
            && keys.iter().any(|k| {
                matches!(
                    k.kind,
                    K::CycleGroup
                        | K::CycleGroupBackward
                        | K::CycleWindows
                        | K::CycleWindowsBackward
                ) && Some(k.keysym) == sym
            })
        {
            // Fixed-shape near-miss receipt for the CI journey: the
            // direct-cycle key arrived with the rebound keysym but the
            // modifiers did not match, so no Cycle action queued. Every
            // F-key tap without its chord is one, so it is a
            // `TUNA_MODIFIER_TRACE` line, not a session log line.
            if *MODIFIER_TRACE {
                eprintln!("tuna-compositor: cycle chord near-miss: sym={sym:?} mods={mods}");
            }
        }
        let key = key?;
        let flip = mods & MOD_SHIFT != 0 && key.mods & MOD_SHIFT == 0;
        let kind = match (key.kind, flip) {
            (K::Applications, true) => K::ApplicationsBackward,
            (K::ApplicationsBackward, true) => K::Applications,
            (K::Group, true) => K::GroupBackward,
            (K::GroupBackward, true) => K::Group,
            (K::Windows, true) => K::WindowsBackward,
            (K::WindowsBackward, true) => K::Windows,
            (K::CycleWindows, true) => K::CycleWindowsBackward,
            (K::CycleWindowsBackward, true) => K::CycleWindows,
            (K::CycleGroup, true) => K::CycleGroupBackward,
            (K::CycleGroupBackward, true) => K::CycleGroup,
            (kind, false) => kind,
        };
        Some((kind, key.mods & !MOD_SHIFT))
    }

    /// Act on a chord [`Self::chord`] matched. The press and its release
    /// stay invisible to apps.
    pub(super) fn press_chord(&mut self, keycode: u32, kind: K, opener: u32) {
        self.swallow(keycode);
        let action = match kind {
            K::Applications => SwitcherAction::Step { forward: true },
            K::ApplicationsBackward => SwitcherAction::Step { forward: false },
            K::Group => SwitcherAction::StepWindow { forward: true },
            K::GroupBackward => SwitcherAction::StepWindow { forward: false },
            K::Windows => SwitcherAction::StepAllWindows { forward: true },
            K::WindowsBackward => SwitcherAction::StepAllWindows { forward: false },
            K::CycleWindows | K::CycleWindowsBackward | K::CycleGroup | K::CycleGroupBackward => {
                if !self.open {
                    self.push(SwitcherAction::Cycle {
                        forward: matches!(kind, K::CycleWindows | K::CycleGroup),
                        group: matches!(kind, K::CycleGroup | K::CycleGroupBackward),
                    });
                } else if matches!(keycode, ESCAPE_KEYCODE | TAB_KEYCODE) {
                    // The open popup holds the keyboard (pushModal
                    // leaves no NORMAL action mode), so the cycle
                    // keybinding never fires: the popup's handler
                    // passes the action on and only Escape or Tab
                    // dismiss it (switcherPopup.js:211-219). GNOME's
                    // default cycle-windows, Alt+Escape, cancels.
                    self.cancel();
                }
                return;
            }
        };
        let reopen = !self.open;
        self.open_with(opener, action);
        if reopen && opener == 0 {
            // No modifier to hold it open: GNOME picks at once.
            self.commit();
        }
    }

    /// Step through the apps, opening the switcher when closed.
    pub(super) fn step(&mut self, opener: u32, forward: bool) {
        self.open_with(opener, SwitcherAction::Step { forward });
    }

    /// Step through the selected app's windows, opening the switcher when
    /// closed.
    pub(super) fn step_group(&mut self, opener: u32, forward: bool) {
        self.open_with(opener, SwitcherAction::StepWindow { forward });
    }

    /// A key the open switcher takes: the popup hears the ones it acts on.
    pub(super) fn press_key(&mut self, keycode: u32) {
        self.swallow(keycode);
        if let Some(keysym) = switcher_keysym(keycode) {
            self.push(SwitcherAction::Key { keysym });
        }
    }

    /// Close an open switcher without activating anything.
    pub(super) fn cancel(&mut self) {
        if self.open {
            self.open = false;
            self.push(SwitcherAction::Cancel);
        }
    }

    /// A modifier went up, leaving `mods` held: an open switcher commits
    /// once none of its opener's modifiers remain.
    pub(super) fn modifiers_released(&mut self, mods: u32) {
        if self.open && mods & self.opener == 0 {
            self.commit();
        }
    }

    /// Queue `action`; if that opens the switcher, `opener` holds it open.
    fn open_with(&mut self, opener: u32, action: SwitcherAction) {
        if !self.open {
            self.opener = opener;
        }
        self.open = true;
        self.push(action);
    }

    fn commit(&mut self) {
        self.open = false;
        self.push(SwitcherAction::Commit);
    }

    /// Queue one switcher drive event with a greppable trail for the
    /// CI journey (an empty switcher renders nothing, so pixels alone
    /// cannot prove the drive arrived).
    fn push(&mut self, action: SwitcherAction) {
        eprintln!("tuna-compositor: switcher {action:?}");
        self.queue.push(action);
    }
}

/// The keysym the open switcher hears for an evdev key it acts on
/// (GNOME's AppSwitcherPopup: arrows, Q, W, F4).
fn switcher_keysym(keycode: u32) -> Option<u32> {
    Some(match keycode {
        ARROW_LEFT_KEYCODE => switcher_keys::LEFT,
        ARROW_UP_KEYCODE => switcher_keys::UP,
        ARROW_RIGHT_KEYCODE => switcher_keys::RIGHT,
        ARROW_DOWN_KEYCODE => switcher_keys::DOWN,
        F4_KEYCODE => switcher_keys::F4,
        Q_KEYCODE => switcher_keys::Q,
        W_KEYCODE => switcher_keys::W,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use tuna_shell_control::{MOD_ALT, MOD_CTRL};

    use super::super::{CTRL_LEFT_KEYCODE, PAGE_UP_KEYCODE};
    use super::*;

    const TAB_KEYSYM: u32 = 0xff09;

    fn key(kind: K, keysym: u32, mods: u32) -> SwitcherKey {
        SwitcherKey { kind, keysym, mods }
    }

    #[test]
    fn evdev_switcher_wire_mapping_uses_shared_keys_and_refuses_unmapped_input() {
        for (code, keysym) in [
            (ARROW_LEFT_KEYCODE, 0xff51),
            (ARROW_UP_KEYCODE, 0xff52),
            (ARROW_RIGHT_KEYCODE, 0xff53),
            (ARROW_DOWN_KEYCODE, 0xff54),
            (F4_KEYCODE, 0xffc1),
            (Q_KEYCODE, 0x71),
            (W_KEYCODE, 0x77),
        ] {
            assert_eq!(switcher_keysym(code), Some(keysym));
        }
        for code in [0, TAB_KEYCODE, GRAVE_KEYCODE, CTRL_LEFT_KEYCODE, u32::MAX] {
            assert_eq!(switcher_keysym(code), None);
        }
    }

    #[test]
    fn releasing_every_opener_modifier_commits_once() {
        let mut switcher = Switcher::default();
        switcher.step(MOD_ALT, true);
        // Already open: a later step does not change the opener.
        switcher.step(MOD_CTRL, false);
        switcher.modifiers_released(MOD_ALT);
        assert!(switcher.is_open());
        switcher.modifiers_released(MOD_CTRL);
        assert!(!switcher.is_open());
        switcher.modifiers_released(0);
        assert_eq!(
            switcher.take_queue(),
            [
                SwitcherAction::Step { forward: true },
                SwitcherAction::Step { forward: false },
                SwitcherAction::Commit,
            ]
        );
        assert!(switcher.take_queue().is_empty());
    }

    #[test]
    fn cancel_only_reports_an_open_switcher() {
        let mut switcher = Switcher::default();
        switcher.cancel();
        assert!(switcher.take_queue().is_empty());
        switcher.step(MOD_ALT, true);
        switcher.cancel();
        assert!(!switcher.is_open());
        assert_eq!(switcher.take_queue().last(), Some(&SwitcherAction::Cancel));
    }

    #[test]
    fn a_swallowed_press_swallows_one_release() {
        let mut switcher = Switcher::default();
        assert!(!switcher.take_swallowed(Q_KEYCODE));
        // An open switcher takes every key; only the mapped ones act.
        switcher.press_key(Q_KEYCODE);
        switcher.press_key(PAGE_UP_KEYCODE);
        assert!(switcher.take_swallowed(Q_KEYCODE));
        assert!(!switcher.take_swallowed(Q_KEYCODE));
        assert!(switcher.take_swallowed(PAGE_UP_KEYCODE));
        assert_eq!(
            switcher.take_queue(),
            [SwitcherAction::Key {
                keysym: switcher_keys::Q
            }]
        );
    }

    #[test]
    fn chords_match_exact_modifiers_and_shift_flips_direction() {
        let mut switcher = Switcher::default();
        assert!(!switcher.has_shell_keys());
        assert!(!switcher.has_chords());
        switcher.set_keys(Vec::new());
        // An empty list still retires the built-in chords.
        assert!(switcher.has_shell_keys());
        assert!(!switcher.has_chords());
        switcher.set_keys(vec![
            key(K::Applications, TAB_KEYSYM, MOD_ALT),
            key(K::GroupBackward, KEYSYM_ABOVE_TAB, MOD_ALT | MOD_SHIFT),
        ]);
        assert!(switcher.has_chords());
        let tab = |mods| switcher.chord(TAB_KEYCODE, Some(TAB_KEYSYM), mods);
        assert_eq!(tab(MOD_ALT), Some((K::Applications, MOD_ALT)));
        assert_eq!(
            tab(MOD_ALT | MOD_SHIFT),
            Some((K::ApplicationsBackward, MOD_ALT))
        );
        assert_eq!(tab(MOD_ALT | MOD_CTRL), None);
        assert_eq!(tab(0), None);
        // Above_Tab is the physical key, and Shift is never the opener.
        assert_eq!(
            switcher.chord(GRAVE_KEYCODE, None, MOD_ALT | MOD_SHIFT),
            Some((K::GroupBackward, MOD_ALT))
        );
    }

    #[test]
    fn a_chord_without_modifiers_commits_at_once() {
        let mut switcher = Switcher::default();
        switcher.press_chord(TAB_KEYCODE, K::Windows, 0);
        assert!(!switcher.is_open());
        assert!(switcher.take_swallowed(TAB_KEYCODE));
        assert_eq!(
            switcher.take_queue(),
            [
                SwitcherAction::StepAllWindows { forward: true },
                SwitcherAction::Commit,
            ]
        );
    }

    #[test]
    fn a_cycle_chord_never_opens_and_only_escape_or_tab_dismiss_an_open_switcher() {
        let mut switcher = Switcher::default();
        switcher.press_chord(ESCAPE_KEYCODE, K::CycleWindows, MOD_ALT);
        assert!(!switcher.is_open());
        assert_eq!(
            switcher.take_queue(),
            [SwitcherAction::Cycle {
                forward: true,
                group: false
            }]
        );
        switcher.press_chord(TAB_KEYCODE, K::Applications, MOD_ALT);
        switcher.take_queue();
        switcher.press_chord(F4_KEYCODE, K::CycleGroup, MOD_ALT);
        assert!(switcher.is_open());
        assert!(switcher.take_queue().is_empty());
        switcher.press_chord(ESCAPE_KEYCODE, K::CycleWindows, MOD_ALT);
        assert!(!switcher.is_open());
        assert_eq!(switcher.take_queue(), [SwitcherAction::Cancel]);
    }
}
