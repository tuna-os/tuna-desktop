//! The held-modifier latch: which of Shift, Ctrl, Alt and Super the
//! key events seen so far leave held.
//!
//! The state lives here, owned by [`super::WindowManager`], which feeds it
//! every key event and passes in the seat's XKB modifier state where the
//! two must agree ([`HeldModifiers::bits`]).

use smithay::input::keyboard::ModifiersState;
use tuna_shell_control::{MOD_ALT, MOD_CTRL, MOD_LOGO, MOD_SHIFT};

use super::{
    ALT_LEFT_KEYCODE, ALT_RIGHT_KEYCODE, CTRL_LEFT_KEYCODE, CTRL_RIGHT_KEYCODE, MODIFIER_TRACE,
    SHIFT_LEFT_KEYCODE, SHIFT_RIGHT_KEYCODE, SUPER_LEFT_KEYCODE, SUPER_RIGHT_KEYCODE,
};

/// The modifiers held, either side. One of these is owned by
/// [`super::WindowManager`].
#[derive(Debug, Default)]
pub(super) struct HeldModifiers {
    /// Shift, for move-window keybindings.
    shift_held: bool,
    /// Control, for switcher chords.
    ctrl_held: bool,
    /// Alt, for the Alt-Tab switcher.
    alt_held: bool,
    /// Super, for workspace keybindings.
    super_held: bool,
}

impl HeldModifiers {
    pub(super) fn shift_held(&self) -> bool {
        self.shift_held
    }

    pub(super) fn ctrl_held(&self) -> bool {
        self.ctrl_held
    }

    pub(super) fn alt_held(&self) -> bool {
        self.alt_held
    }

    pub(super) fn super_held(&self) -> bool {
        self.super_held
    }

    /// Track Super/Shift hold state for workspace keybindings. The
    /// modifier events themselves still forward to clients. Under
    /// `TUNA_MODIFIER_TRACE` every transition is logged once: a press
    /// the harness never sent (or a release it never delivered) shows
    /// up here first. An event reaches this twice (`note_modifiers`
    /// runs before `on_input`), so only a change of state is a line.
    pub(super) fn track_workspace(&mut self, keycode: u32, pressed: bool) {
        let (name, held) = match keycode {
            SUPER_LEFT_KEYCODE | SUPER_RIGHT_KEYCODE => ("super", &mut self.super_held),
            SHIFT_LEFT_KEYCODE | SHIFT_RIGHT_KEYCODE => ("shift", &mut self.shift_held),
            _ => return,
        };
        latch(name, held, keycode, pressed);
    }

    /// Track Alt and Ctrl hold state for the switcher. The modifier
    /// events themselves still forward to clients. Transitions are
    /// logged as for Super and Shift.
    pub(super) fn track_switcher(&mut self, keycode: u32, pressed: bool) {
        let (name, held) = match keycode {
            ALT_LEFT_KEYCODE | ALT_RIGHT_KEYCODE => ("alt", &mut self.alt_held),
            CTRL_LEFT_KEYCODE | CTRL_RIGHT_KEYCODE => ("ctrl", &mut self.ctrl_held),
            _ => return,
        };
        latch(name, held, keycode, pressed);
    }

    /// The modifiers held now, as `MOD_*` bits.
    ///
    /// A latch bit only counts when the seat's XKB machine agrees it is
    /// held (with no seat yet, the latch stands alone). A press delivered
    /// without its release — a backend/XTest edge the G-CYCLE-KEYS proof
    /// watched turn Super+F1 into Super+Alt — leaves the latch set while
    /// nothing is physically held; the seat still advances on every event
    /// it sees, so the intersection clears the stale bit while a genuine
    /// hold (both sides set) keeps matching.
    pub(super) fn bits(&self, seat: Option<ModifiersState>) -> u32 {
        combine_mods(
            self.shift_held,
            self.ctrl_held,
            self.alt_held,
            self.super_held,
            seat,
        )
    }
}

/// Whether `keycode` is a modifier key (either Alt, Super, Shift or Ctrl).
pub(super) fn is_modifier(keycode: u32) -> bool {
    matches!(
        keycode,
        ALT_LEFT_KEYCODE
            | ALT_RIGHT_KEYCODE
            | SUPER_LEFT_KEYCODE
            | SUPER_RIGHT_KEYCODE
            | SHIFT_LEFT_KEYCODE
            | SHIFT_RIGHT_KEYCODE
            | CTRL_LEFT_KEYCODE
            | CTRL_RIGHT_KEYCODE
    )
}

/// The built-in switcher chords' opener: Alt when held, else Super.
pub(super) fn builtin_opener(alt_held: bool) -> u32 {
    if alt_held {
        MOD_ALT
    } else {
        MOD_LOGO
    }
}

/// Set one latch, logging the transition when tracing is on.
fn latch(name: &str, held: &mut bool, keycode: u32, pressed: bool) {
    if let Some(line) = modifier_trace_line(*MODIFIER_TRACE, name, keycode, *held, pressed) {
        eprintln!("{line}");
    }
    *held = pressed;
}

/// The trace line for a Super/Shift/Alt/Ctrl event, when tracing is on
/// and the event changes the held state.
fn modifier_trace_line(
    enabled: bool,
    name: &str,
    keycode: u32,
    held: bool,
    pressed: bool,
) -> Option<String> {
    (enabled && held != pressed)
        .then(|| format!("tuna-compositor: modifier {name} keycode={keycode} pressed={pressed}"))
}

/// Intersect the press/release latch with the seat's XKB modifier
/// state, as `MOD_*` bits. With no seat yet the latch stands alone;
/// once the seat exists both sides must agree, so a stale bit on
/// either side clears instead of matching a chord it should not.
fn combine_mods(
    shift: bool,
    ctrl: bool,
    alt: bool,
    logo: bool,
    seat: Option<ModifiersState>,
) -> u32 {
    let (shift, ctrl, alt, logo) = match seat {
        None => (shift, ctrl, alt, logo),
        Some(state) => (
            shift && state.shift,
            ctrl && state.ctrl,
            alt && state.alt,
            logo && state.logo,
        ),
    };
    [
        (shift, MOD_SHIFT),
        (ctrl, MOD_CTRL),
        (alt, MOD_ALT),
        (logo, MOD_LOGO),
    ]
    .into_iter()
    .filter(|(held, _)| *held)
    .fold(0, |bits, (_, bit)| bits | bit)
}

#[cfg(test)]
mod tests {
    use super::super::TAB_KEYCODE;
    use super::*;

    #[test]
    fn each_tracker_latches_only_its_own_modifiers_from_either_side() {
        for (keycode, bit, workspace) in [
            (SUPER_LEFT_KEYCODE, MOD_LOGO, true),
            (SUPER_RIGHT_KEYCODE, MOD_LOGO, true),
            (SHIFT_LEFT_KEYCODE, MOD_SHIFT, true),
            (SHIFT_RIGHT_KEYCODE, MOD_SHIFT, true),
            (ALT_LEFT_KEYCODE, MOD_ALT, false),
            (ALT_RIGHT_KEYCODE, MOD_ALT, false),
            (CTRL_LEFT_KEYCODE, MOD_CTRL, false),
            (CTRL_RIGHT_KEYCODE, MOD_CTRL, false),
            (TAB_KEYCODE, 0, true),
            (TAB_KEYCODE, 0, false),
        ] {
            assert_eq!(is_modifier(keycode), bit != 0);
            let (mut own, mut other) = (HeldModifiers::default(), HeldModifiers::default());
            if workspace {
                own.track_workspace(keycode, true);
                other.track_switcher(keycode, true);
            } else {
                own.track_switcher(keycode, true);
                other.track_workspace(keycode, true);
            }
            assert_eq!(own.bits(None), bit, "keycode {keycode}");
            assert_eq!(other.bits(None), 0, "keycode {keycode}");
            assert_eq!(own.shift_held(), bit == MOD_SHIFT);
            assert_eq!(own.ctrl_held(), bit == MOD_CTRL);
            assert_eq!(own.alt_held(), bit == MOD_ALT);
            assert_eq!(own.super_held(), bit == MOD_LOGO);
            if workspace {
                own.track_workspace(keycode, false);
            } else {
                own.track_switcher(keycode, false);
            }
            assert_eq!(own.bits(None), 0, "keycode {keycode}");
        }
    }

    #[test]
    fn a_latched_bit_the_seat_denies_is_dropped_and_kept_without_a_seat() {
        let mut held = HeldModifiers::default();
        held.track_workspace(SUPER_LEFT_KEYCODE, true);
        held.track_switcher(ALT_LEFT_KEYCODE, true);
        assert_eq!(held.bits(None), MOD_ALT | MOD_LOGO);
        let seat = ModifiersState {
            logo: true,
            ..ModifiersState::default()
        };
        assert_eq!(held.bits(Some(seat)), MOD_LOGO);
        // Only the answer drops the bit: the latch waits for the release.
        assert!(held.alt_held());
    }

    #[test]
    fn the_builtin_opener_is_alt_when_held_else_super() {
        assert_eq!(builtin_opener(true), MOD_ALT);
        assert_eq!(builtin_opener(false), MOD_LOGO);
    }

    #[test]
    fn modifier_trace_is_opt_in_and_one_line_per_transition() {
        // Off by default: no per-keypress line reaches the journal.
        assert_eq!(modifier_trace_line(false, "super", 125, false, true), None);
        // On: a press and a release are one line each; the second
        // sighting of the same event (note_modifiers, then on_input) is
        // not a transition.
        assert_eq!(
            modifier_trace_line(true, "super", 125, false, true).as_deref(),
            Some("tuna-compositor: modifier super keycode=125 pressed=true")
        );
        assert_eq!(modifier_trace_line(true, "super", 125, true, true), None);
        assert_eq!(
            modifier_trace_line(true, "shift", 42, true, false).as_deref(),
            Some("tuna-compositor: modifier shift keycode=42 pressed=false")
        );
        assert_eq!(modifier_trace_line(true, "shift", 42, false, false), None);
    }

    #[test]
    fn stale_latch_bits_clear_against_the_seat_while_genuine_holds_match() {
        // No seat yet: the latch stands alone.
        assert_eq!(
            combine_mods(false, false, true, true, None),
            MOD_ALT | MOD_LOGO
        );
        let seat = |shift: bool, ctrl: bool, alt: bool, logo: bool| {
            Some(ModifiersState {
                shift,
                ctrl,
                alt,
                logo,
                ..ModifiersState::default()
            })
        };
        // Both sides agree: genuine holds keep matching.
        assert_eq!(
            combine_mods(true, true, true, true, seat(true, true, true, true)),
            MOD_SHIFT | MOD_CTRL | MOD_ALT | MOD_LOGO
        );
        // The G-CYCLE-KEYS failure: Alt released (seat free) but the
        // latch stuck, so Super+F1 arrived as Super+Alt.
        assert_eq!(
            combine_mods(false, false, true, true, seat(false, false, false, true)),
            MOD_LOGO
        );
        // A latch the seat never saw clears the same way.
        assert_eq!(
            combine_mods(true, false, false, false, seat(false, false, false, false)),
            0
        );
    }
}
