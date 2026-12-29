//! What the menus of scroll mode's two top-bar indicators offer: the values of one key of
//! `org.tuna.shell.strip`, the one that is set, and the shortcut that cycles them.

use gio::prelude::*;

pub const KEY_SHOW: &str = "show-bar-indicators";

pub struct Choices {
    pub key: &'static str,
    pub title: &'static str,
    pub shortcut_hint: &'static str,
    pub options: &'static [(&'static str, &'static str)],
}

pub fn current(strip: &gio::Settings, choices: &Choices) -> String {
    strip.string(choices.key).into()
}

pub fn choose(strip: &gio::Settings, choices: &Choices, nick: &str) {
    if choices.options.iter().any(|(option, _)| *option == nick) && current(strip, choices) != nick
    {
        let _ = strip.set_string(choices.key, nick);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_settings::SettingsFixture;
    use crate::{strip_focus_mode, strip_position};

    #[test]
    fn choosing_writes_the_key_and_refuses_unknown_values() {
        let _guard = crate::test_dispatch_guard();
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let strip = fixture.settings("org.tuna.shell.strip");
        for (choices, nick) in [
            (&strip_position::CHOICES, "left"),
            (&strip_focus_mode::CHOICES, "edge"),
        ] {
            choose(&strip, choices, nick);
            assert_eq!(current(&strip, choices), nick);
            choose(&strip, choices, "bogus");
            assert_eq!(current(&strip, choices), nick);
        }
    }

    #[test]
    fn every_option_is_a_value_of_its_key() {
        let _guard = crate::test_dispatch_guard();
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let strip = fixture.settings("org.tuna.shell.strip");
        for choices in [&strip_position::CHOICES, &strip_focus_mode::CHOICES] {
            for (nick, _) in choices.options {
                assert!(strip.set_string(choices.key, nick).is_ok(), "{nick}");
            }
        }
    }
}
