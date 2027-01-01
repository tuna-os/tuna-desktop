//! The engine's IBus values: which keys it takes and the properties the
//! panel shows (GNOME's keyboard indicator shows `InputMode`'s symbol,
//! its menu the labels).

use crate::state::State;
use tuna_ibus::ibus_properties::{Kind, Property};

/// The engine's name in the component XML and on IBus's bus.
pub const ENGINE_NAME: &str = "tuna-dictation";
/// The component's bus name, which ibus-daemon waits for after `exec`.
pub const COMPONENT_NAME: &str = "org.freedesktop.IBus.TunaDictation";

pub const KEY_F9: u32 = 0xffc6;
pub const KEY_ESCAPE: u32 = 0xff1b;
/// IBUS_RELEASE_MASK.
pub const RELEASE_MASK: u32 = 1 << 30;
/// Shift, Control, Mod1 (Alt), Mod4 (Super), IBUS_SUPER_MASK, IBUS_META_MASK.
const MODIFIERS: u32 = 1 | (1 << 2) | (1 << 3) | (1 << 6) | (1 << 26) | (1 << 28);

pub const PROP_MODE: &str = "InputMode";
pub const PROP_TOGGLE: &str = "dictation.toggle";
pub const PROP_CANCEL: &str = "dictation.cancel";

/// A key event as the engine reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// F9 pressed: start or stop.
    Toggle,
    /// Escape pressed while dictation is busy.
    Cancel,
    /// A press or release the engine swallows (F9's release, Escape's while
    /// busy) so the application sees no half of it.
    Swallow,
    /// Everything else goes to the application untouched.
    Pass,
}

/// What a `ProcessKeyEvent(keyval, keycode, state)` means. Every key but
/// the toggle (and Escape while busy) passes through, so the input source
/// is an ordinary keyboard otherwise.
pub fn key(keyval: u32, state_mask: u32, dictation: State) -> Key {
    let released = state_mask & RELEASE_MASK != 0;
    let plain = state_mask & MODIFIERS == 0;
    match keyval {
        KEY_F9 if plain && !released => Key::Toggle,
        KEY_F9 if plain => Key::Swallow,
        KEY_ESCAPE if dictation != State::Idle && !released => Key::Cancel,
        KEY_ESCAPE if dictation != State::Idle => Key::Swallow,
        _ => Key::Pass,
    }
}

fn action(key: &str, label: &str, tooltip: &str, visible: bool) -> Property {
    Property {
        key: key.into(),
        kind: Kind::Action,
        label: label.into(),
        // libibus always sends a symbol; empty means none.
        symbol: Some(String::new()),
        tooltip: tooltip.into(),
        sensitive: true,
        visible,
        state: 0,
        children: vec![],
    }
}

/// The `InputMode` property: the indicator's symbol and the state.
pub fn mode_property(state: State) -> Property {
    let (label, symbol) = match state {
        State::Idle => ("Dictation: ready", "dic"),
        State::Starting(_) => ("Dictation: starting", "…"),
        State::Recording(_) => ("Dictation: listening", "●"),
        State::Transcribing(_) => ("Dictation: transcribing", "…"),
    };
    Property {
        symbol: Some(symbol.into()),
        sensitive: false,
        ..action(PROP_MODE, label, "Dictation state", true)
    }
}

/// Every property, for `RegisterProperties`.
pub fn properties(state: State) -> Vec<Property> {
    let (toggle, sensitive) = match state {
        State::Idle => ("Start dictation (F9)", true),
        State::Starting(_) => ("Cancel dictation (F9)", true),
        State::Recording(_) => ("Stop dictation (F9)", true),
        State::Transcribing(_) => ("Transcribing…", false),
    };
    vec![
        mode_property(state),
        Property {
            sensitive,
            ..action(
                PROP_TOGGLE,
                toggle,
                "Record speech and type what was said",
                true,
            )
        },
        action(
            PROP_CANCEL,
            "Cancel dictation (Esc)",
            "Throw away the recording",
            state != State::Idle,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuna_ibus::ibus_properties::{list_variant, parse_list};

    #[test]
    fn f9_toggles_and_its_release_is_swallowed() {
        assert_eq!(key(KEY_F9, 0, State::Idle), Key::Toggle);
        assert_eq!(key(KEY_F9, RELEASE_MASK, State::Idle), Key::Swallow);
        assert_eq!(key(KEY_F9, 0, State::Recording(1)), Key::Toggle);
        // Modified F9 (Ctrl+F9, Super+F9 …) belongs to the application.
        for modifier in [1, 1 << 2, 1 << 3, 1 << 6, 1 << 26] {
            assert_eq!(key(KEY_F9, modifier, State::Idle), Key::Pass);
        }
        // Num Lock (Mod2) and Caps Lock do not change F9.
        assert_eq!(key(KEY_F9, 1 << 4, State::Idle), Key::Toggle);
        assert_eq!(key(KEY_F9, 1 << 1, State::Idle), Key::Toggle);
    }

    #[test]
    fn escape_cancels_only_busy_dictation_and_other_keys_pass() {
        assert_eq!(key(KEY_ESCAPE, 0, State::Idle), Key::Pass);
        assert_eq!(key(KEY_ESCAPE, 0, State::Recording(1)), Key::Cancel);
        assert_eq!(key(KEY_ESCAPE, 0, State::Transcribing(1)), Key::Cancel);
        assert_eq!(
            key(KEY_ESCAPE, RELEASE_MASK, State::Recording(1)),
            Key::Swallow
        );
        for keyval in [u32::from('a'), 0xff0d, 0xffc5, 0xffc7] {
            assert_eq!(key(keyval, 0, State::Recording(1)), Key::Pass);
        }
    }

    #[test]
    fn properties_follow_the_state_and_survive_the_wire() {
        for state in [State::Idle, State::Recording(1), State::Transcribing(1)] {
            let props = properties(state);
            let parsed = parse_list(&list_variant(&props)).unwrap();
            assert_eq!(parsed, props);
            assert_eq!(parsed[0].key, PROP_MODE);
        }
        assert_eq!(properties(State::Idle)[1].label, "Start dictation (F9)");
        assert!(!properties(State::Idle)[2].visible);
        assert_eq!(
            properties(State::Recording(1))[1].label,
            "Stop dictation (F9)"
        );
        assert!(properties(State::Recording(1))[2].visible);
        assert!(!properties(State::Transcribing(1))[1].sensitive);
        assert_eq!(
            mode_property(State::Recording(1)).symbol.as_deref(),
            Some("●")
        );
    }
}
