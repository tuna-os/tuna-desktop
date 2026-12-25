//! The shell's accelerator grabs (org.gnome.Shell GrabAccelerators) and
//! the physical keys they hold.
//!
//! The state lives here, owned by [`super::WindowManager`], which routes
//! the key and decides the action mode, lock and shortcut inhibition;
//! those arrive as values. This side answers which grabs a press may
//! fire, keeps a consumed key's repeats and release from clients, and
//! queues what fired for the runtime.

use smithay::input::keyboard::ModifiersState;
use tuna_shell_control::{
    Accelerator, AcceleratorGrab, GRAB_IGNORE_AUTOREPEAT, GRAB_TRIGGER_RELEASE, MAX_ACCELERATORS,
    MODE_LOCK_SCREEN, MODE_NORMAL, MODE_OVERVIEW, MOD_ALT, MOD_CTRL, MOD_LOGO, MOD_SHIFT,
    SUPPORTED_GRAB_FLAGS,
};

/// A grab with the generation it was admitted under.
pub(super) type AdmittedGrab = (AcceleratorGrab, u64);

/// The grabs, the keys held on them and what they fired. One of these is
/// owned by [`super::WindowManager`].
#[derive(Default)]
pub(super) struct Accelerators {
    /// The grabs as plain accelerators, for the wm-key ownership check
    /// and traces.
    accelerators: Vec<Accelerator>,
    /// The same grabs with their GNOME flags and admission generation.
    accelerator_grabs: Vec<AdmittedGrab>,
    /// Last admission generation handed out (0 is never admitted).
    accelerator_generation: u64,
    /// Keys whose press fired an accelerator (or cancelled the strip
    /// pointer): their repeats and release are swallowed too.
    accel_held: Vec<HeldAccelerator>,
    /// Released GRAB_TRIGGER_RELEASE grabs `(action, time, mode)`,
    /// drained by the runtime.
    accel_released: Vec<(u32, u32, u32)>,
    /// Fired accelerators `(action, time, mode)`, drained by the runtime.
    accel_fired: Vec<(u32, u32, u32)>,
    /// Keysym and modifiers of the keys that lock the session.
    lock_keys: Vec<(u32, u32)>,
    /// A grab of one of them fired, drained by the runtime.
    lock_pressed: bool,
}

/// A physical key whose press the compositor consumed. `grab` holds the
/// accelerator grab and its admission generation it fired, or `None`
/// for a key consumed for another reason (Escape cancelling the strip
/// pointer); `mode` is the action mode at the press.
#[derive(Clone, Copy)]
struct HeldAccelerator {
    keycode: u32,
    grab: Option<AdmittedGrab>,
    mode: u32,
}

impl Accelerators {
    /// Atomic replacement (typed GrabAccelerators). Unchanged grabs keep
    /// their admission generation; removed and re-created grabs get a
    /// new one, so an earlier physical press cannot report to them.
    pub(super) fn set_grabs(&mut self, grabs: Vec<AcceleratorGrab>) {
        let previous = std::mem::take(&mut self.accelerator_grabs);
        let mut admitted = Vec::new();
        for grab in grabs
            .into_iter()
            .take(MAX_ACCELERATORS)
            .filter(|g| g.flags & !SUPPORTED_GRAB_FLAGS == 0)
        {
            let generation = match previous.iter().find(|(old, _)| *old == grab) {
                Some((_, generation)) => *generation,
                None => {
                    // u64 admissions cannot run out in a session; saturating
                    // keeps exhaustion from wrapping onto an old generation.
                    self.accelerator_generation = self.accelerator_generation.saturating_add(1);
                    self.accelerator_generation
                }
            };
            admitted.push((grab, generation));
        }
        self.accelerators = admitted.iter().map(|(g, _)| g.accelerator).collect();
        self.accelerator_grabs = admitted;
    }

    /// The installed grabs as plain accelerators.
    pub(super) fn installed(&self) -> &[Accelerator] {
        &self.accelerators
    }

    /// The grabs active in any mode of `mode_mask`. A key that locks the
    /// session and is nobody's grab, as while the shell is not up, is one
    /// too, in the modes GNOME gives it.
    pub(super) fn active_in(&self, mode_mask: u32) -> Vec<AdmittedGrab> {
        let modes = MODE_NORMAL | MODE_OVERVIEW;
        let own = self.lock_keys.iter().filter(|key| {
            let mut grabs = self.accelerators.iter();
            modes & mode_mask != 0 && !grabs.any(|a| (a.keysym, a.mods) == **key)
        });
        let own = own.map(|&(keysym, mods)| {
            let accelerator = Accelerator {
                action: 0,
                keysym,
                mods,
                modes,
            };
            let flags = GRAB_IGNORE_AUTOREPEAT;
            (AcceleratorGrab { accelerator, flags }, 0)
        });
        self.accelerator_grabs
            .iter()
            .filter(|(g, _)| g.accelerator.modes & mode_mask != 0)
            .copied()
            .chain(own)
            .collect()
    }

    /// Whether this exact grab (same flags, same admission generation)
    /// is still installed: a removed or re-created grab never receives
    /// a repeat or release from an earlier physical press.
    fn grab_admitted(&self, grab: &AdmittedGrab) -> bool {
        self.accelerator_grabs.contains(grab)
    }

    /// Record a press consumed without firing a grab: its release stays
    /// invisible too.
    pub(super) fn hold(&mut self, keycode: u32, mode: u32) {
        self.accel_held.push(HeldAccelerator {
            keycode,
            grab: None,
            mode,
        });
    }

    /// The keys that lock the session: [`Self::fire`] keeps them here.
    pub(super) fn set_lock_keys(&mut self, keys: Vec<(u32, u32)>) {
        self.lock_keys = keys;
    }

    /// Whether the key with these keysyms, the last one with the modifiers applied, locks the session.
    pub(super) fn locks(&self, raw: &[u32], modified: u32, mods: u32) -> bool {
        let mut keys = self.lock_keys.iter();
        keys.any(|&(keysym, of)| accelerator_matches(keysym, of, raw, modified, mods))
    }

    /// Record a press that fired `grab`, and queue its action, or that
    /// the session is to lock.
    pub(super) fn fire(&mut self, keycode: u32, grab: AdmittedGrab, time: u32, mode: u32) {
        let key = (grab.0.accelerator.keysym, grab.0.accelerator.mods);
        if mode != MODE_LOCK_SCREEN && self.lock_keys.contains(&key) {
            self.lock_pressed = true;
            // Under no admitted generation: its repeats and release are
            // swallowed and reported to nobody.
            self.accel_held.push(HeldAccelerator {
                keycode,
                grab: Some((grab.0, 0)),
                mode,
            });
            return;
        }
        self.accel_held.push(HeldAccelerator {
            keycode,
            grab: Some(grab),
            mode,
        });
        // With the shell's "accelerator" lines, names where a key that
        // did nothing was lost (#3084).
        eprintln!(
            "tuna-compositor: accelerator {} fired, mode {mode}",
            grab.0.accelerator.action
        );
        self.accel_fired
            .push((grab.0.accelerator.action, time, mode));
    }

    /// Whether this key's press was consumed and it is still down.
    pub(super) fn is_held(&self, keycode: u32) -> bool {
        self.accel_held.iter().any(|held| held.keycode == keycode)
    }

    /// Another key-down of a key held on a grab. It keeps its original
    /// identity: it is consumed, activates again only without
    /// GRAB_IGNORE_AUTOREPEAT, and never creates a second release.
    /// Returns whether this was such a key.
    pub(super) fn repeat(&mut self, keycode: u32, time: u32, mode: u32, inhibited: bool) -> bool {
        let held = self.accel_held.iter().find(|held| held.keycode == keycode);
        let Some((grab, held_mode)) = held.and_then(|held| held.grab.map(|grab| (grab, held.mode)))
        else {
            return false;
        };
        if grab.0.flags & GRAB_IGNORE_AUTOREPEAT == 0
            && held_mode == mode
            && !inhibited
            && self.grab_admitted(&grab)
        {
            self.accel_fired
                .push((grab.0.accelerator.action, time, mode));
        }
        true
    }

    /// A grabbed accelerator's release follows its press: swallowed.
    /// The original physical key is always cleared, even after a
    /// rebind or lock; modifiers are not re-resolved (they may be
    /// lifted first). Only a still-installed GRAB_TRIGGER_RELEASE grab
    /// in the press's mode reports the release. Returns whether the key
    /// was held.
    pub(super) fn release(&mut self, keycode: u32, time: u32, mode: u32, inhibited: bool) -> bool {
        let Some(i) = self
            .accel_held
            .iter()
            .position(|held| held.keycode == keycode)
        else {
            return false;
        };
        let held = self.accel_held.remove(i);
        if let Some(grab) = held.grab {
            if self.grab_admitted(&grab)
                && held.mode == mode
                && grab.0.flags & GRAB_TRIGGER_RELEASE != 0
                && !inhibited
            {
                self.accel_released
                    .push((grab.0.accelerator.action, time, mode));
            }
        }
        true
    }

    /// Drop a key whose release was consumed elsewhere.
    pub(super) fn forget(&mut self, keycode: u32) {
        self.accel_held.retain(|held| held.keycode != keycode);
    }

    /// Crossing the lock boundary invalidates pre-lock repeats and
    /// releases; the physical keys stay owned until their real release.
    pub(super) fn invalidate_held(&mut self) {
        for held in &mut self.accel_held {
            if let Some((_, generation)) = held.grab.as_mut() {
                *generation = 0;
            }
        }
        self.accel_released.clear();
        self.accel_fired.clear();
        self.lock_pressed = false;
    }

    /// Releases of GRAB_TRIGGER_RELEASE grabs since the last call:
    /// `(action, time, mode)`.
    pub(super) fn take_released(&mut self) -> Vec<(u32, u32, u32)> {
        std::mem::take(&mut self.accel_released)
    }

    /// Whether a key that locks the session was pressed since the last call.
    pub(super) fn take_lock_pressed(&mut self) -> bool {
        std::mem::take(&mut self.lock_pressed)
    }

    /// Accelerators fired since the last call: `(action, time, mode)`.
    pub(super) fn take_fired(&mut self) -> Vec<(u32, u32, u32)> {
        std::mem::take(&mut self.accel_fired)
    }
}

/// Whether a key press with `raw` (unmodified) and `modified` keysyms
/// under `mods` fires a grab of `keysym` with `grab_mods`. A keysym the
/// key only gives on its Shift level matches with Shift held too, as
/// Mutter resolves `<Super>question` to Super+Shift and the key that
/// types `?` (keybindings.c `get_keycodes_for_keysym` adds the level's
/// modifiers), so `<Super>question` and `<Super><Shift>question` are one
/// chord.
pub(super) fn accelerator_matches(
    keysym: u32,
    grab_mods: u32,
    raw: &[u32],
    modified: u32,
    mods: u32,
) -> bool {
    if grab_mods == mods && (raw.contains(&keysym) || modified == keysym) {
        return true;
    }
    grab_mods & MOD_SHIFT == 0
        && mods == grab_mods | MOD_SHIFT
        && modified == keysym
        && !raw.contains(&keysym)
}

/// What a key says in the current layout: its keysyms without modifiers, and
/// the one with those that are held.
pub(crate) fn key_syms(
    xkb: &smithay::input::keyboard::Xkb,
    code: smithay::input::keyboard::Keycode,
) -> (Vec<u32>, u32) {
    // SAFETY: the state is borrowed no longer than `xkb`, and no reference
    // to it escapes this function.
    let state = unsafe { xkb.state() };
    let layout = smithay::input::keyboard::Layout(state.key_get_layout(code));
    let raw = xkb.raw_syms_for_key_in_layout(code, layout);
    let raw = raw.iter().map(|symbol| symbol.raw()).collect();
    (raw, state.key_get_one_sym(code).raw())
}

/// The control schema's modifier bits for xkb's current modifiers.
pub(super) fn accelerator_mods(m: &ModifiersState) -> u32 {
    let mut bits = 0;
    if m.shift {
        bits |= MOD_SHIFT;
    }
    if m.ctrl {
        bits |= MOD_CTRL;
    }
    if m.alt {
        bits |= MOD_ALT;
    }
    if m.logo {
        bits |= MOD_LOGO;
    }
    bits
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: u32 = 30;

    fn grab(action: u32, flags: u32) -> AcceleratorGrab {
        AcceleratorGrab {
            accelerator: Accelerator {
                action,
                keysym: 0x60 + action,
                mods: MOD_LOGO,
                modes: MODE_NORMAL,
            },
            flags,
        }
    }

    /// Install `grabs` and fire the first one with [`KEY`] at time 1.
    fn fired(grabs: Vec<AcceleratorGrab>) -> Accelerators {
        let mut accelerators = Accelerators::default();
        accelerators.set_grabs(grabs);
        let first = accelerators.active_in(MODE_NORMAL)[0];
        accelerators.fire(KEY, first, 1, MODE_NORMAL);
        accelerators
    }

    #[test]
    fn an_unchanged_grab_keeps_its_generation_and_a_re_added_one_gets_a_new_one() {
        let (a, b) = (grab(1, 0), grab(2, 0));
        let mut accelerators = Accelerators::default();
        accelerators.set_grabs(vec![a, b]);
        assert_eq!(accelerators.active_in(MODE_NORMAL), vec![(a, 1), (b, 2)]);
        accelerators.set_grabs(vec![a]);
        assert_eq!(accelerators.active_in(MODE_NORMAL), vec![(a, 1)]);
        accelerators.set_grabs(vec![a, b]);
        assert_eq!(accelerators.active_in(MODE_NORMAL), vec![(a, 1), (b, 3)]);
    }

    #[test]
    fn only_supported_grabs_in_the_asked_mode_are_offered() {
        let unsupported = grab(1, !SUPPORTED_GRAB_FLAGS);
        let mut overview = grab(2, 0);
        overview.accelerator.modes = MODE_OVERVIEW;
        let mut accelerators = Accelerators::default();
        assert!(accelerators.installed().is_empty());
        accelerators.set_grabs(vec![unsupported, overview]);
        assert_eq!(accelerators.installed(), [overview.accelerator]);
        assert!(accelerators.active_in(MODE_NORMAL).is_empty());
        assert_eq!(
            accelerators.active_in(MODE_NORMAL | MODE_OVERVIEW),
            vec![(overview, 1)]
        );
    }

    #[test]
    fn invalidation_clears_both_queues_but_holds_the_key_until_its_release() {
        let mut accelerators = fired(vec![grab(1, GRAB_TRIGGER_RELEASE)]);
        // A second key leaves a release queued.
        let first = accelerators.active_in(MODE_NORMAL)[0];
        accelerators.fire(KEY + 1, first, 2, MODE_NORMAL);
        assert!(accelerators.release(KEY + 1, 3, MODE_NORMAL, false));

        accelerators.invalidate_held();
        assert!(accelerators.take_fired().is_empty());
        assert!(accelerators.take_released().is_empty());
        assert!(accelerators.is_held(KEY));

        // Its repeat and release are still swallowed, but report nothing.
        assert!(accelerators.repeat(KEY, 4, MODE_NORMAL, false));
        assert!(accelerators.release(KEY, 5, MODE_NORMAL, false));
        assert!(accelerators.take_fired().is_empty());
        assert!(accelerators.take_released().is_empty());
        assert!(!accelerators.is_held(KEY));
        assert!(!accelerators.release(KEY, 6, MODE_NORMAL, false));
    }

    #[test]
    fn a_repeat_fires_again_only_when_the_grab_still_allows_it() {
        for (flags, mode, inhibited, fires) in [
            (0, MODE_NORMAL, false, true),
            (GRAB_IGNORE_AUTOREPEAT, MODE_NORMAL, false, false),
            (0, MODE_OVERVIEW, false, false),
            (0, MODE_NORMAL, true, false),
        ] {
            let mut accelerators = fired(vec![grab(1, flags)]);
            assert_eq!(accelerators.take_fired(), vec![(1, 1, MODE_NORMAL)]);
            assert!(accelerators.repeat(KEY, 2, mode, inhibited));
            let expected = if fires { vec![(1, 2, mode)] } else { vec![] };
            assert_eq!(accelerators.take_fired(), expected);
        }
    }

    #[test]
    fn a_release_reports_only_a_trigger_release_grab_in_the_same_mode() {
        for (flags, mode, inhibited, reports) in [
            (GRAB_TRIGGER_RELEASE, MODE_NORMAL, false, true),
            (0, MODE_NORMAL, false, false),
            (GRAB_TRIGGER_RELEASE, MODE_OVERVIEW, false, false),
            (GRAB_TRIGGER_RELEASE, MODE_NORMAL, true, false),
        ] {
            let mut accelerators = fired(vec![grab(1, flags)]);
            assert!(accelerators.release(KEY, 2, mode, inhibited));
            let expected = if reports { vec![(1, 2, mode)] } else { vec![] };
            assert_eq!(accelerators.take_released(), expected);
            assert!(!accelerators.is_held(KEY));
        }
    }

    #[test]
    fn a_key_that_locks_asks_once_and_is_reported_to_nobody() {
        let g = grab(1, GRAB_TRIGGER_RELEASE);
        let mut accelerators = Accelerators::default();
        accelerators.set_lock_keys(vec![(g.accelerator.keysym, MOD_LOGO)]);
        accelerators.set_grabs(vec![g, grab(2, 0)]);
        let grabs = accelerators.active_in(MODE_NORMAL);
        accelerators.fire(KEY, grabs[0], 1, MODE_NORMAL);
        assert!(accelerators.take_lock_pressed());
        assert!(!accelerators.take_lock_pressed());
        assert!(accelerators.repeat(KEY, 2, MODE_NORMAL, false));
        assert!(accelerators.release(KEY, 3, MODE_NORMAL, false));
        assert!(!accelerators.take_lock_pressed());
        assert!(accelerators.take_fired().is_empty());
        assert!(accelerators.take_released().is_empty());
        // Another grab, and the same one on the lock screen, are the shell's.
        accelerators.fire(KEY, grabs[1], 4, MODE_NORMAL);
        accelerators.fire(KEY + 1, grabs[0], 5, MODE_LOCK_SCREEN);
        assert!(!accelerators.take_lock_pressed());
        assert_eq!(accelerators.take_fired().len(), 2);
    }

    #[test]
    fn a_lock_key_nobody_grabbed_locks_all_the_same() {
        let g = grab(1, 0);
        let mut accelerators = Accelerators::default();
        accelerators.set_grabs(vec![grab(2, 0)]);
        accelerators.set_lock_keys(vec![(g.accelerator.keysym, MOD_LOGO)]);
        assert!(accelerators.active_in(MODE_LOCK_SCREEN).is_empty());
        let own = accelerators.active_in(MODE_OVERVIEW)[0];
        accelerators.fire(KEY, own, 1, MODE_OVERVIEW);
        assert!(accelerators.take_lock_pressed());
        // Its grab decides where it applies.
        accelerators.set_grabs(vec![g]);
        assert_eq!(accelerators.active_in(MODE_NORMAL), vec![(g, 2)]);
        assert!(accelerators.active_in(MODE_OVERVIEW).is_empty());
    }

    #[test]
    fn a_re_added_grab_hears_nothing_from_an_earlier_press() {
        let g = grab(1, GRAB_TRIGGER_RELEASE);
        let mut accelerators = fired(vec![g]);
        accelerators.take_fired();
        accelerators.set_grabs(Vec::new());
        accelerators.set_grabs(vec![g]);
        assert!(accelerators.repeat(KEY, 2, MODE_NORMAL, false));
        assert!(accelerators.release(KEY, 3, MODE_NORMAL, false));
        assert!(accelerators.take_fired().is_empty());
        assert!(accelerators.take_released().is_empty());
    }

    #[test]
    fn a_key_held_without_a_grab_swallows_its_release_but_not_a_repeat() {
        let mut accelerators = Accelerators::default();
        accelerators.hold(KEY, 0);
        assert!(!accelerators.repeat(KEY, 1, MODE_NORMAL, false));
        assert!(accelerators.release(KEY, 2, MODE_NORMAL, false));
        assert!(accelerators.take_released().is_empty());

        accelerators.hold(KEY, 0);
        accelerators.forget(KEY);
        assert!(!accelerators.release(KEY, 3, MODE_NORMAL, false));
    }

    #[test]
    fn shifted_keysyms_grab_with_shift_held_like_mutter() {
        let (slash, question, a, upper_a, one, bang) = (0x2f, 0x3f, 0x61, 0x41, 0x31, 0x21);
        // <Super>question fires on Super+Shift+/ (the key that types ?).
        assert!(accelerator_matches(
            question,
            MOD_LOGO,
            &[slash],
            question,
            MOD_LOGO | MOD_SHIFT
        ));
        // <Super><Shift>question is the same chord.
        assert!(accelerator_matches(
            question,
            MOD_LOGO | MOD_SHIFT,
            &[slash],
            question,
            MOD_LOGO | MOD_SHIFT
        ));
        // Super alone on / is not Super+?.
        assert!(!accelerator_matches(
            question,
            MOD_LOGO,
            &[slash],
            slash,
            MOD_LOGO
        ));
        // Letters and digits keep their exact modifiers: Shift is not
        // swallowed when the grab's keysym is the key's own.
        assert!(accelerator_matches(a, MOD_LOGO, &[a], a, MOD_LOGO));
        assert!(!accelerator_matches(
            a,
            MOD_LOGO,
            &[a],
            upper_a,
            MOD_LOGO | MOD_SHIFT
        ));
        assert!(!accelerator_matches(
            one,
            MOD_LOGO,
            &[one],
            bang,
            MOD_LOGO | MOD_SHIFT
        ));
        // Extra modifiers never match.
        assert!(!accelerator_matches(
            question,
            MOD_LOGO,
            &[slash],
            question,
            MOD_SHIFT
        ));
    }
}
