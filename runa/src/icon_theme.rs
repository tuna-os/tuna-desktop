//! The user's icon theme (`org.gnome.desktop.interface icon-theme`). `adw::icon` finds the icons, and
//! draws those of one colour again by itself; pictures have to be loaded again.

use gio::prelude::*;
use tuna_shell_control::gsettings::settings;

const SCHEMA: &str = "org.gnome.desktop.interface";
const KEY: &str = "icon-theme";

/// Uses the theme now, and calls `changed` each time there is another one, for as long as what this
/// returns is kept.
#[must_use]
pub fn follow(changed: impl Fn() + 'static) -> Option<gio::Settings> {
    let settings = settings(SCHEMA).filter(|s| crate::core::has(s, KEY))?;
    let apply = |s: &gio::Settings| {
        let before = adw::icon::generation();
        adw::icon::set_theme(&s.string(KEY));
        adw::icon::generation() != before
    };
    apply(&settings);
    settings.connect_changed(Some(KEY), move |s, _| {
        if apply(s) {
            changed();
        }
    });
    Some(settings)
}
