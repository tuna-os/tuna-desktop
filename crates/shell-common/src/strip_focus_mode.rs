//! The top-panel indicator for how scroll mode positions the focused column
//! (`org.tuna.shell.strip center-focused-column`, #2009): PaperWM's
//! focus-mode icon. Super+Shift+C cycles the mode. Shown only while the
//! scrolling layout (`layout-mode`) is on, and updated live from both keys.

use gio::prelude::*;

use crate::layout_mode;
use crate::strip_choices::Choices;

pub const KEY_FOCUS_MODE: &str = "center-focused-column";

pub const CHOICES: Choices = Choices {
    key: KEY_FOCUS_MODE,
    title: "Focused Column",
    shortcut_hint: "Super+Shift+C cycles these",
    options: &[
        ("never", "Scroll only as needed"),
        ("always", "Centered"),
        ("on-overflow", "Centered when too wide"),
        ("edge", "At the nearest edge"),
    ],
};

/// The panel icon for a mode nick (`never`, `always`, `on-overflow`, `edge`);
/// unknown values read as the default, `never`.
pub fn icon(nick: &str) -> &'static str {
    match nick {
        "always" => "format-justify-center-symbolic",
        "on-overflow" => "format-justify-fill-symbolic",
        "edge" => "format-justify-right-symbolic",
        _ => "format-justify-left-symbolic",
    }
}

/// The tooltip naming a mode.
pub fn tooltip(nick: &str) -> &'static str {
    match nick {
        "always" => "Focused column: centered",
        "on-overflow" => "Focused column: centered when too wide",
        "edge" => "Focused column: at the nearest edge",
        _ => "Focused column: scroll only as needed",
    }
}

/// Whether the indicator shows: in the scrolling layout, when the user turned the indicators on.
pub fn visible(scrolling: bool, enabled: bool) -> bool {
    scrolling && enabled
}

/// What the indicator shows for `strip` in `layout`: (visible, icon,
/// tooltip).
pub fn indicator(
    strip: &gio::Settings,
    layout: &gio::Settings,
) -> (bool, &'static str, &'static str) {
    let nick = strip.string(KEY_FOCUS_MODE);
    (
        visible(
            layout_mode::scrolling(layout),
            strip.boolean(crate::strip_choices::KEY_SHOW),
        ),
        icon(&nick),
        tooltip(&nick),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_settings::SettingsFixture;

    const NICKS: [&str; 4] = ["never", "always", "on-overflow", "edge"];

    #[test]
    fn every_focus_mode_has_its_own_icon_and_tooltip() {
        let icons: std::collections::HashSet<_> = NICKS.iter().map(|n| icon(n)).collect();
        let tips: std::collections::HashSet<_> = NICKS.iter().map(|n| tooltip(n)).collect();
        assert_eq!(icons.len(), NICKS.len());
        assert_eq!(tips.len(), NICKS.len());
        assert_eq!(icon("bogus"), icon("never"));
        assert_eq!(tooltip("always"), "Focused column: centered");
        assert_eq!(tooltip("edge"), "Focused column: at the nearest edge");
    }

    #[test]
    fn focus_mode_indicator_shows_only_in_scroll_mode() {
        assert!(visible(true, true));
        assert!(!visible(false, true));
        assert!(!visible(true, false));
    }

    #[test]
    fn focus_mode_indicator_reads_both_keys() {
        let _guard = crate::test_dispatch_guard();
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let strip = fixture.settings("org.tuna.shell.strip");
        let layout = fixture.settings("org.tuna.shell.wm");
        let shown = || indicator(&strip, &layout);
        assert!(!shown().0);
        layout.set_string("layout-mode", "scrolling").unwrap();
        assert!(!shown().0);
        strip.set_boolean("show-bar-indicators", true).unwrap();
        assert_eq!(shown(), (true, icon("never"), tooltip("never")));
        for nick in ["always", "on-overflow", "edge"] {
            strip.set_string("center-focused-column", nick).unwrap();
            assert_eq!(shown(), (true, icon(nick), tooltip(nick)));
        }
        layout.set_string("layout-mode", "mosaic").unwrap();
        assert!(!shown().0);
    }
}
