//! The top-panel indicator for scroll mode's open-window-position
//! (`org.tuna.shell.strip`, #2008): PaperWM shows where the next window
//! will open, and Super+Shift+W cycles it. Shown only while the scrolling
//! layout (`layout-mode`) is on, and updated live from both keys.

use gio::prelude::*;

use crate::layout_mode;
use crate::strip_choices::Choices;

pub const KEY_POSITION: &str = "open-window-position";

pub const CHOICES: Choices = Choices {
    key: KEY_POSITION,
    title: "New Windows Open",
    shortcut_hint: "Super+Shift+W cycles these",
    options: &[
        ("right", "Right"),
        ("left", "Left"),
        ("start", "Start"),
        ("end", "End"),
        ("below", "Below"),
        ("above", "Above"),
    ],
};

/// The panel icon for a position nick (`right`, `left`, `start`, `end`,
/// `below`, `above`); unknown values read as the default, `right`.
pub fn icon(nick: &str) -> &'static str {
    match nick {
        "left" => "go-previous-symbolic",
        "start" => "go-first-symbolic",
        "end" => "go-last-symbolic",
        "below" => "go-down-symbolic",
        "above" => "go-up-symbolic",
        _ => "go-next-symbolic",
    }
}

/// The tooltip naming a position.
pub fn tooltip(nick: &str) -> &'static str {
    match nick {
        "left" => "New windows open to the left",
        "start" => "New windows open at the start",
        "end" => "New windows open at the end",
        "below" => "New windows open below",
        "above" => "New windows open above",
        _ => "New windows open to the right",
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
    let nick = strip.string(KEY_POSITION);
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

    const NICKS: [&str; 6] = ["right", "left", "start", "end", "below", "above"];

    #[test]
    fn every_position_has_its_own_icon_and_tooltip() {
        let icons: std::collections::HashSet<_> = NICKS.iter().map(|n| icon(n)).collect();
        let tips: std::collections::HashSet<_> = NICKS.iter().map(|n| tooltip(n)).collect();
        assert_eq!(icons.len(), NICKS.len());
        assert_eq!(tips.len(), NICKS.len());
        assert_eq!(icon("bogus"), icon("right"));
        assert_eq!(tooltip("left"), "New windows open to the left");
    }

    #[test]
    fn indicator_shows_only_in_scroll_mode() {
        assert!(visible(true, true));
        assert!(!visible(false, true));
        assert!(!visible(true, false));
    }

    #[test]
    fn indicator_reads_both_keys() {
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
        assert_eq!(shown(), (true, icon("right"), tooltip("right")));
        strip.set_string("open-window-position", "left").unwrap();
        assert_eq!(shown(), (true, icon("left"), tooltip("left")));
        layout.set_string("layout-mode", "mosaic").unwrap();
        assert!(!shown().0);
    }
}
