//! The Alt+Tab window switcher's state and key handling.
//!
//! GNOME's switcher is a keyboard-held popup: the chord that opens it
//! records the modifiers that keep it open, releasing them commits, and
//! while it is open the compositor owns every key until it closes. The
//! shell draws the popup; this side only turns key events into
//! [`SwitcherAction`]s and queues them for the runtime.
//!
//! The state lives here, owned by [`super::WindowManager`], rather than as
//! separate fields on the manager. [`Switcher::on_key`] is the one entry
//! point for a key event: it returns whether the switcher consumed the
//! key, and the few non-switcher chords it recognises (input source,
//! Alt+F4) as a [`KeyDisposition`] for the caller.

use tuna_shell_control::{
    switcher_keys, SwitcherAction, SwitcherKey, SwitcherKeyKind, KEYSYM_ABOVE_TAB, MOD_SHIFT,
};

use super::modifiers::builtin_opener;
use super::{
    ARROW_DOWN_KEYCODE, ARROW_LEFT_KEYCODE, ARROW_RIGHT_KEYCODE, ARROW_UP_KEYCODE, ESCAPE_KEYCODE,
    F4_KEYCODE, GRAVE_KEYCODE, MODIFIER_TRACE, Q_KEYCODE, SPACE_KEYCODE, TAB_KEYCODE, W_KEYCODE,
};

/// The switcher's state: its chords, the open session and the keys it
/// took. One of these is owned by [`super::WindowManager`].
#[derive(Debug, Default)]
pub(super) struct Switcher {
    /// The modifiers of the chord that opened the switcher, Shift
    /// aside: releasing them all commits (GNOME's modifier mask).
    opener: u32,
    /// The shell's switcher chords (GNOME's `switch-applications` and
    /// `switch-group` keys); `None` until it sends them, and then the
    /// built-in Alt/Super+Tab and Above_Tab stand aside.
    keys: Option<Vec<SwitcherKey>>,
    /// Whether a switcher session is open (Alt held past a Tab tap).
    /// Guards Escape-cancel consumption and Alt-release commit so plain
    /// Escape/Alt keep reaching clients.
    open: bool,
    /// Switcher drive events queued for the hub broadcast, drained by
    /// the runtime after each input event.
    queue: Vec<SwitcherAction>,
    /// Keys the open switcher took: their releases stay invisible too.
    swallowed: Vec<u32>,
}

/// What the manager must still do with a key after [`Switcher::on_key`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum KeyDisposition {
    /// The switcher consumed the key (or its release).
    Consumed,
    /// Pass it to the workspace/window keybindings and then the client.
    Pass,
    /// Super+Space: switch the input source.
    InputSource,
    /// Alt+F4: close the focused window.
    Close,
}

/// The manager state one key event needs the switcher to see.
#[derive(Debug, Clone, Copy)]
pub(super) struct KeyContext {
    pub keycode: u32,
    pub pressed: bool,
    /// The key is a modifier (Alt/Super/Shift/Ctrl).
    pub modifier: bool,
    pub shift_held: bool,
    pub alt_held: bool,
    pub super_held: bool,
    /// The shell grabbed GNOME's wm keybindings, so built-ins stand aside.
    pub shell_owns_wm_keys: bool,
    /// The modifiers held now, as `MOD_*` bits.
    pub mods: u32,
    /// The key's base-level keysym in the active layout, when the shell
    /// sent switcher chords and this is a press.
    pub base_keysym: Option<u32>,
}

impl Switcher {
    /// Replace the switcher's chords (the shell's GNOME keybindings).
    pub(super) fn set_keys(&mut self, keys: Vec<SwitcherKey>) {
        // Fixed-shape receipt for the CI journey: count plus the
        // direct-cycle chords, so a rebound key that never arrives
        // names the applied list instead of failing silently.
        eprintln!(
            "tuna-compositor: switcher keys: {} chords, cycle-group {:?}, cycle-windows {:?}",
            keys.len(),
            keys.iter().find(|k| k.kind == SwitcherKeyKind::CycleGroup),
            keys.iter()
                .find(|k| k.kind == SwitcherKeyKind::CycleWindows)
        );
        self.keys = Some(keys);
    }

    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    pub(super) fn has_keys(&self) -> bool {
        self.keys.as_ref().is_some_and(|keys| !keys.is_empty())
    }

    /// Queue one switcher drive event with a greppable trail for the
    /// CI journey (an empty switcher renders nothing, so pixels alone
    /// cannot prove the drive arrived).
    fn push(&mut self, action: SwitcherAction) {
        eprintln!("tuna-compositor: switcher {action:?}");
        self.queue.push(action);
    }

    /// Queued switcher drive events, drained by the runtime into the
    /// hub broadcast after each input event.
    pub(super) fn take_queue(&mut self) -> Vec<SwitcherAction> {
        std::mem::take(&mut self.queue)
    }

    /// Take a key whose press the switcher swallowed; its release stays
    /// invisible too. Returns whether this was such a release. Every
    /// entry goes (auto-repeat can queue the same key more than once),
    /// as the manager's `retain` did.
    pub(super) fn release_swallowed(&mut self, keycode: u32) -> bool {
        let before = self.swallowed.len();
        self.swallowed.retain(|k| *k != keycode);
        self.swallowed.len() != before
    }

    /// Keep a key's release from reaching clients.
    pub(super) fn swallow(&mut self, keycode: u32) {
        self.swallowed.push(keycode);
    }

    /// The shell's switcher chord this press makes, with the modifiers
    /// that hold the switcher open. Matched as Mutter matches: the key's
    /// base-level keysym in the active layout and the exact modifiers;
    /// Shift on a forward chord steps backward, as in GNOME's popup.
    fn chord(&self, ctx: &KeyContext) -> Option<(SwitcherKeyKind, u32)> {
        let keys = self
            .keys
            .as_ref()
            .filter(|k| ctx.pressed && !k.is_empty())?;
        let key = keys.iter().find(|k| {
            let same = if k.keysym == KEYSYM_ABOVE_TAB {
                ctx.keycode == GRAVE_KEYCODE
            } else {
                ctx.base_keysym == Some(k.keysym)
            };
            same && (k.mods == ctx.mods || k.mods | MOD_SHIFT == ctx.mods)
        });
        if key.is_none()
            && keys.iter().any(|k| {
                matches!(
                    k.kind,
                    SwitcherKeyKind::CycleGroup
                        | SwitcherKeyKind::CycleGroupBackward
                        | SwitcherKeyKind::CycleWindows
                        | SwitcherKeyKind::CycleWindowsBackward
                ) && Some(k.keysym) == ctx.base_keysym
            })
        {
            // Fixed-shape near-miss receipt for the CI journey: the
            // direct-cycle key arrived with the rebound keysym but the
            // modifiers did not match, so no Cycle action queued. Every
            // F-key tap without its chord is one, so it is a
            // `TUNA_MODIFIER_TRACE` line, not a session log line.
            if *MODIFIER_TRACE {
                eprintln!(
                    "tuna-compositor: cycle chord near-miss: sym={:?} mods={}",
                    ctx.base_keysym, ctx.mods
                );
            }
        }
        let key = key?;
        let flip = ctx.mods & MOD_SHIFT != 0 && key.mods & MOD_SHIFT == 0;
        let kind = match (key.kind, flip) {
            (SwitcherKeyKind::Applications, true) => SwitcherKeyKind::ApplicationsBackward,
            (SwitcherKeyKind::ApplicationsBackward, true) => SwitcherKeyKind::Applications,
            (SwitcherKeyKind::Group, true) => SwitcherKeyKind::GroupBackward,
            (SwitcherKeyKind::GroupBackward, true) => SwitcherKeyKind::Group,
            (SwitcherKeyKind::Windows, true) => SwitcherKeyKind::WindowsBackward,
            (SwitcherKeyKind::WindowsBackward, true) => SwitcherKeyKind::Windows,
            (SwitcherKeyKind::CycleWindows, true) => SwitcherKeyKind::CycleWindowsBackward,
            (SwitcherKeyKind::CycleWindowsBackward, true) => SwitcherKeyKind::CycleWindows,
            (SwitcherKeyKind::CycleGroup, true) => SwitcherKeyKind::CycleGroupBackward,
            (SwitcherKeyKind::CycleGroupBackward, true) => SwitcherKeyKind::CycleGroup,
            (kind, false) => kind,
        };
        Some((kind, key.mods & !MOD_SHIFT))
    }

    /// Route one key event. Returns what the manager still owes the key.
    pub(super) fn on_key(&mut self, ctx: KeyContext) -> KeyDisposition {
        use SwitcherKeyKind as K;
        let keycode = ctx.keycode;
        let pressed = ctx.pressed;
        if !pressed && self.release_swallowed(keycode) {
            // The switcher took the press: the release too.
            return KeyDisposition::Consumed;
        }
        if let Some((kind, opener)) = self.chord(&ctx) {
            // One of the shell's switcher chords. The press and its
            // release stay invisible to apps.
            self.swallow(keycode);
            if matches!(
                kind,
                K::CycleWindows | K::CycleWindowsBackward | K::CycleGroup | K::CycleGroupBackward
            ) {
                if self.open {
                    // The open popup holds the keyboard (pushModal leaves
                    // no NORMAL action mode), so the cycle keybinding
                    // never fires: the popup's handler passes the action
                    // on and only Escape or Tab dismiss it
                    // (switcherPopup.js:211-219). GNOME's default
                    // cycle-windows, Alt+Escape, cancels.
                    if matches!(keycode, ESCAPE_KEYCODE | TAB_KEYCODE) {
                        self.open = false;
                        self.push(SwitcherAction::Cancel);
                    }
                    return KeyDisposition::Consumed;
                }
                self.push(SwitcherAction::Cycle {
                    forward: matches!(kind, K::CycleWindows | K::CycleGroup),
                    group: matches!(kind, K::CycleGroup | K::CycleGroupBackward),
                });
                return KeyDisposition::Consumed;
            }
            let reopen = !self.open;
            if reopen {
                self.opener = opener;
            }
            self.open = true;
            self.push(match kind {
                K::Applications => SwitcherAction::Step { forward: true },
                K::ApplicationsBackward => SwitcherAction::Step { forward: false },
                K::Group => SwitcherAction::StepWindow { forward: true },
                K::GroupBackward => SwitcherAction::StepWindow { forward: false },
                K::Windows => SwitcherAction::StepAllWindows { forward: true },
                K::WindowsBackward => SwitcherAction::StepAllWindows { forward: false },
                _ => unreachable!("cycle keys returned above"),
            });
            if reopen && opener == 0 {
                // No modifier to hold it open: GNOME picks at once.
                self.open = false;
                self.push(SwitcherAction::Commit);
            }
            return KeyDisposition::Consumed;
        }
        if pressed
            && keycode == GRAVE_KEYCODE
            && self.keys.is_none()
            && (self.open || ctx.alt_held || ctx.super_held)
        {
            // GNOME's switch-group (Alt+Above_Tab): the selected app's
            // windows, opening the switcher when closed.
            if !self.open {
                self.opener = builtin_opener(ctx.alt_held);
            }
            self.open = true;
            self.swallow(keycode);
            self.push(SwitcherAction::StepWindow {
                forward: !ctx.shift_held,
            });
            return KeyDisposition::Consumed;
        }
        if pressed
            && self.open
            && !ctx.modifier
            && (keycode != TAB_KEYCODE || self.keys.is_some())
            && keycode != ESCAPE_KEYCODE
        {
            // GNOME's switcher holds the keyboard: arrows, Q, W and F4
            // act on it, every other key goes nowhere.
            self.swallow(keycode);
            if let Some(keysym) = switcher_keysym(keycode) {
                self.push(SwitcherAction::Key { keysym });
            }
            return KeyDisposition::Consumed;
        }
        if keycode == SPACE_KEYCODE && ctx.super_held && !ctx.shell_owns_wm_keys {
            // GNOME's next input source; press and release stay with the
            // compositor.
            if pressed {
                self.swallow(keycode);
                return KeyDisposition::InputSource;
            }
            return KeyDisposition::Consumed;
        }
        if keycode == TAB_KEYCODE && self.keys.is_none() && (ctx.alt_held || ctx.super_held) {
            // Alt+Tab and Super+Tab (GNOME's switch-applications
            // defaults). The whole chord stays invisible to apps: taps
            // queue steps, releases are swallowed (an app that never saw
            // the press must not see the release either).
            if pressed {
                if !self.open {
                    // Released, this modifier commits.
                    self.opener = builtin_opener(ctx.alt_held);
                }
                self.open = true;
                self.push(SwitcherAction::Step {
                    forward: !ctx.shift_held,
                });
            }
            return KeyDisposition::Consumed;
        }
        if keycode == F4_KEYCODE && ctx.alt_held && !ctx.shell_owns_wm_keys {
            // Alt+F4 closes the focused window politely. An open
            // switcher took the press above. Press and release both
            // stay invisible: a client that never saw the press must not
            // see the release either.
            if pressed {
                return KeyDisposition::Close;
            }
            return KeyDisposition::Consumed;
        }
        if pressed && keycode == ESCAPE_KEYCODE && self.open {
            self.open = false;
            self.push(SwitcherAction::Cancel);
            return KeyDisposition::Consumed;
        }
        if !pressed && self.open && ctx.modifier && ctx.mods & self.opener == 0 {
            self.open = false;
            self.push(SwitcherAction::Commit);
        }
        KeyDisposition::Pass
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
    use super::super::modifiers::is_modifier;
    use super::super::{ALT_LEFT_KEYCODE, CTRL_LEFT_KEYCODE};
    use super::*;
    use tuna_shell_control::{MOD_ALT, MOD_LOGO};

    /// The context [`super::super::WindowManager`] builds for a key with
    /// `mods` held: the latches agree with the bits, and only a modifier
    /// key is flagged as one.
    fn ctx(keycode: u32, pressed: bool, mods: u32) -> KeyContext {
        KeyContext {
            keycode,
            pressed,
            modifier: is_modifier(keycode),
            shift_held: mods & MOD_SHIFT != 0,
            alt_held: mods & MOD_ALT != 0,
            super_held: mods & MOD_LOGO != 0,
            shell_owns_wm_keys: false,
            mods,
            base_keysym: None,
        }
    }

    /// A switcher the built-in Alt+Tab opened, its queue drained.
    fn opened() -> Switcher {
        let mut switcher = Switcher::default();
        assert_eq!(
            switcher.on_key(ctx(TAB_KEYCODE, true, MOD_ALT)),
            KeyDisposition::Consumed
        );
        assert!(switcher.is_open());
        assert_eq!(
            switcher.take_queue(),
            vec![SwitcherAction::Step { forward: true }]
        );
        switcher
    }

    #[test]
    fn a_fresh_switcher_is_closed_and_has_no_chords() {
        let mut switcher = Switcher::default();
        assert!(!switcher.is_open());
        assert!(!switcher.has_keys());
        assert!(switcher.take_queue().is_empty());
        assert!(!switcher.release_swallowed(TAB_KEYCODE));
    }

    #[test]
    fn builtin_alt_tab_steps_and_alt_release_commits() {
        let mut switcher = opened();

        // Another Tab steps on, and Shift+Tab steps back.
        for (mods, forward) in [(MOD_ALT, true), (MOD_ALT | MOD_SHIFT, false)] {
            assert_eq!(
                switcher.on_key(ctx(TAB_KEYCODE, false, mods)),
                KeyDisposition::Consumed
            );
            assert_eq!(
                switcher.on_key(ctx(TAB_KEYCODE, true, mods)),
                KeyDisposition::Consumed
            );
            assert_eq!(
                switcher.take_queue(),
                vec![SwitcherAction::Step { forward }]
            );
        }

        // Releasing Alt (the opener) commits; the release passes on.
        assert_eq!(
            switcher.on_key(ctx(ALT_LEFT_KEYCODE, false, 0)),
            KeyDisposition::Pass
        );
        assert!(!switcher.is_open());
        assert_eq!(switcher.take_queue(), vec![SwitcherAction::Commit]);
    }

    #[test]
    fn rebound_chords_flip_direction_with_shift_and_commit_without_a_modifier() {
        let mut switcher = Switcher::default();
        switcher.set_keys(vec![
            SwitcherKey {
                keysym: 0xff09, // Tab
                mods: MOD_ALT,
                kind: SwitcherKeyKind::Applications,
            },
            SwitcherKey {
                keysym: 0x20,
                mods: 0,
                kind: SwitcherKeyKind::Windows,
            },
        ]);
        let press = KeyContext {
            base_keysym: Some(0xff09),
            ..ctx(TAB_KEYCODE, true, MOD_ALT | MOD_SHIFT)
        };
        assert_eq!(switcher.on_key(press), KeyDisposition::Consumed);
        assert_eq!(
            switcher.take_queue(),
            vec![SwitcherAction::Step { forward: false }]
        );

        // A chord with no modifier opens and commits at once: GNOME
        // picks immediately because nothing holds the popup open.
        let mut switcher = Switcher::default();
        switcher.set_keys(vec![SwitcherKey {
            keysym: 0x20,
            mods: 0,
            kind: SwitcherKeyKind::Windows,
        }]);
        let press = KeyContext {
            base_keysym: Some(0x20),
            ..ctx(SPACE_KEYCODE, true, 0)
        };
        assert_eq!(switcher.on_key(press), KeyDisposition::Consumed);
        assert!(!switcher.is_open());
        assert_eq!(
            switcher.take_queue(),
            vec![
                SwitcherAction::StepAllWindows { forward: true },
                SwitcherAction::Commit
            ]
        );
    }

    #[test]
    fn an_open_switcher_holds_the_keyboard_until_it_closes() {
        let mut switcher = opened();

        // Arrows reach the popup; their releases stay swallowed.
        assert_eq!(
            switcher.on_key(ctx(ARROW_LEFT_KEYCODE, true, MOD_ALT)),
            KeyDisposition::Consumed
        );
        assert_eq!(
            switcher.on_key(ctx(ARROW_LEFT_KEYCODE, false, MOD_ALT)),
            KeyDisposition::Consumed
        );
        assert_eq!(
            switcher.take_queue(),
            vec![SwitcherAction::Key {
                keysym: switcher_keys::LEFT
            }]
        );

        // Escape cancels and is consumed.
        assert_eq!(
            switcher.on_key(ctx(ESCAPE_KEYCODE, true, MOD_ALT)),
            KeyDisposition::Consumed
        );
        assert!(!switcher.is_open());
        assert_eq!(switcher.take_queue(), vec![SwitcherAction::Cancel]);
    }

    #[test]
    fn alt_f4_closes_the_window_when_the_switcher_is_closed() {
        let mut switcher = Switcher::default();
        assert_eq!(
            switcher.on_key(ctx(F4_KEYCODE, true, MOD_ALT)),
            KeyDisposition::Close
        );
        assert!(!switcher.is_open());
        // The client never saw the press, so not the release either.
        assert_eq!(
            switcher.on_key(ctx(F4_KEYCODE, false, MOD_ALT)),
            KeyDisposition::Consumed
        );
        assert!(switcher.take_queue().is_empty());
    }

    #[test]
    fn alt_f4_goes_to_an_open_switcher_and_leaves_it_open() {
        let mut switcher = opened();
        assert_eq!(
            switcher.on_key(ctx(F4_KEYCODE, true, MOD_ALT)),
            KeyDisposition::Consumed
        );
        assert!(switcher.is_open());
        assert_eq!(
            switcher.take_queue(),
            vec![SwitcherAction::Key {
                keysym: switcher_keys::F4
            }]
        );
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
}
