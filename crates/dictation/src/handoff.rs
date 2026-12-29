use crate::wire::ENGINE_NAME;

pub const FALLBACK_ENGINE: &str = "xkb:us::eng";

#[derive(Debug, PartialEq, Eq)]
pub enum Plan {
    Nothing,
    Toggle,
    SwitchThenToggle { previous: String },
}

/// What the dictation key does, given IBus's global engine and whether a text
/// field has focus. Without a field there is nowhere to type, so nothing
/// changes, least of all the person's input source.
pub fn plan(global_engine: Option<&str>, field_focused: bool) -> Plan {
    match (field_focused, global_engine) {
        (false, _) => Plan::Nothing,
        (true, Some(ENGINE_NAME)) => Plan::Toggle,
        (true, other) => Plan::SwitchThenToggle {
            previous: other.unwrap_or(FALLBACK_ENGINE).to_owned(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_focused_field_changes_nothing() {
        assert_eq!(plan(Some("xkb:de::ger"), false), Plan::Nothing);
        assert_eq!(plan(Some(ENGINE_NAME), false), Plan::Nothing);
        assert_eq!(plan(None, false), Plan::Nothing);
    }

    #[test]
    fn the_dictation_source_is_toggled_in_place() {
        assert_eq!(plan(Some(ENGINE_NAME), true), Plan::Toggle);
    }

    #[test]
    fn another_source_is_remembered_for_the_way_back() {
        assert_eq!(
            plan(Some("xkb:de::ger"), true),
            Plan::SwitchThenToggle {
                previous: "xkb:de::ger".into()
            }
        );
        assert_eq!(
            plan(None, true),
            Plan::SwitchThenToggle {
                previous: FALLBACK_ENGINE.into()
            }
        );
    }
}
