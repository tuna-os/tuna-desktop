//! What the compositor hears of the settings for the keyboard, pointers, windows and the picture:
//! what the login screen sends too, and what only a desktop's shell adds, as the GTK shell does.

use gio::prelude::*;
use tuna_shell_control::InputSettings;
use tuna_shell_control::gsettings;

use crate::core::has;

const MUTTER: &str = "org.gnome.mutter";

pub struct Watched {
    /// As [`gsettings::input_schemas`] has them.
    shared: Vec<Option<gio::Settings>>,
    color_filter: Option<gio::Settings>,
    pointer: Option<gio::Settings>,
}

impl Watched {
    pub fn new() -> Self {
        Self {
            shared: gsettings::input_schemas(),
            color_filter: gsettings::settings(gsettings::COLOR_FILTER_SCHEMA),
            pointer: gsettings::settings(gsettings::POINTER_SCHEMA),
        }
    }

    pub fn all(&self) -> impl Iterator<Item = &gio::Settings> {
        let own = [&self.color_filter, &self.pointer];
        self.shared.iter().chain(own).flatten()
    }

    pub fn read(&self) -> InputSettings {
        let mut out = gsettings::input_settings(&self.shared, crate::direction::right_to_left());
        let mutter = gsettings::INPUT_SCHEMAS.iter().position(|s| *s == MUTTER);
        if let Some(mutter) = mutter.and_then(|i| self.shared[i].as_ref()) {
            // Without them GNOME's defaults stay, which are `out`'s.
            if has(mutter, "auto-maximize") {
                out.auto_maximize = mutter.boolean("auto-maximize");
            }
            if has(mutter, "overlay-key") {
                out.overlay_key = mutter.string("overlay-key").into();
            }
        }
        out.color_filter = gsettings::color_filter(self.color_filter.as_ref());
        out.shake_to_find = gsettings::shake_to_find(self.pointer.as_ref());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_settings::SettingsFixture;

    fn watched(mutter: &str, tuna: &str) -> (SettingsFixture, SettingsFixture, Watched) {
        let (mutter, tuna) = (SettingsFixture::new(mutter), SettingsFixture::new(tuna));
        let shared = gsettings::INPUT_SCHEMAS.iter();
        let watched = Watched {
            shared: shared
                .map(|s| (*s == MUTTER).then(|| mutter.settings(s)))
                .collect(),
            color_filter: Some(tuna.settings(gsettings::COLOR_FILTER_SCHEMA)),
            pointer: Some(tuna.settings(gsettings::POINTER_SCHEMA)),
        };
        (mutter, tuna, watched)
    }

    #[test]
    fn what_only_the_shell_adds_is_sent() {
        let (_mutter, _tuna, w) = watched(
            include_str!("../../tests/settings/gnome51-mutter.gschema.xml"),
            include_str!("../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"),
        );
        assert_eq!(w.all().count(), 3);
        let default = InputSettings::default();
        let read = w.read();
        assert_eq!(read.overlay_key, "Super");
        assert!(read.auto_maximize && !read.shake_to_find);
        assert_eq!(read.color_filter, default.color_filter);

        let mutter = w.shared.iter().flatten().next().unwrap();
        mutter.set_string("overlay-key", "").unwrap();
        mutter.set_boolean("auto-maximize", false).unwrap();
        let (filter, pointer) = (w.color_filter.as_ref(), w.pointer.as_ref());
        filter.unwrap().set_boolean("enabled", true).unwrap();
        pointer.unwrap().set_boolean("shake-to-find", true).unwrap();
        let read = w.read();
        assert_eq!(read.overlay_key, "");
        assert!(!read.auto_maximize && read.shake_to_find);
        assert_ne!(read.color_filter, default.color_filter);
    }

    /// An older mutter knows neither.
    #[test]
    fn a_missing_key_has_gnomes_default() {
        let (_mutter, _tuna, w) = watched(
            r#"<schemalist><schema id="org.gnome.mutter" path="/org/gnome/mutter/">
                <key name="center-new-windows" type="b"><default>false</default></key>
            </schema></schemalist>"#,
            include_str!("../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"),
        );
        let read = w.read();
        assert!(read.auto_maximize);
        assert_eq!(read.overlay_key, "Super");
    }
}
