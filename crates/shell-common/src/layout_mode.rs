//! The window layout (`org.tuna.shell.wm layout-mode`, #2039) as the shell
//! sees it: Quick Settings' Window Layout tile (#2016) lists the three
//! layouts, and pressing it switches between Windowed and the last other
//! one.

use gio::prelude::*;

const SCHEMA: &str = "org.tuna.shell.wm";
/// `windowed`, `mosaic` or `scrolling`.
pub const KEY: &str = "layout-mode";
/// The last layout other than `windowed`, which the shell writes.
const KEY_LAST: &str = "last-selected-layout-mode";
/// The tile's and its menu's name.
pub const TITLE: &str = "Window Layout";
/// The menu's last item, and the page of the Extensions window it opens
/// (`extension_settings::builtins`, #2017).
pub const SETTINGS_TITLE: &str = "Window Layout Settings";
pub const SETTINGS_PAGE: &str = "window-layout";
/// Starts the whole tour (`layout_tour`), from the shortcuts overlay.
pub const WHOLE_TOUR_TITLE: &str = "Take the Tuna Tour";
/// The menu's item that starts the Scrolling tour (#2015).
pub const TOUR_TITLE: &str = "Take the Scrolling Tour";
/// The one that starts the Mosaic tour.
pub const MOSAIC_TOUR_TITLE: &str = "Take the Mosaic Tour";

/// A window layout, in the tile's menu order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Windowed,
    Mosaic,
    Scrolling,
}

impl Layout {
    pub const ALL: [Self; 3] = [Self::Windowed, Self::Mosaic, Self::Scrolling];

    /// The value of `layout-mode`.
    fn nick(self) -> &'static str {
        match self {
            Self::Windowed => "windowed",
            Self::Mosaic => "mosaic",
            Self::Scrolling => "scrolling",
        }
    }

    fn from_nick(nick: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|layout| layout.nick() == nick)
            .unwrap_or(Self::Windowed)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Windowed => "Windowed",
            Self::Mosaic => "Mosaic",
            Self::Scrolling => "Scrolling",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Windowed => "focus-windows-symbolic",
            Self::Mosaic => "view-grid-symbolic",
            Self::Scrolling => "view-dual-symbolic",
        }
    }
}

const SEARCH_WORD_MIN: usize = 3;

impl Layout {
    pub fn tour_name(self) -> &'static str {
        match self {
            Self::Windowed => "Desktop Tour",
            Self::Mosaic => "Mosaic Tour",
            Self::Scrolling => "Scrolling Tour",
        }
    }

    fn tour_search_words(self) -> &'static [&'static str] {
        match self {
            Self::Windowed => &[
                "desktop", "tuna", "windowed", "tour", "layout", "help", "tutorial",
            ],
            Self::Mosaic => &["mosaic", "tiling", "tour", "layout", "help", "tutorial"],
            Self::Scrolling => &[
                "scrolling",
                "tiling",
                "paperwm",
                "niri",
                "tour",
                "layout",
                "help",
                "tutorial",
            ],
        }
    }
}

/// The tours the overview's search offers for `query`, in the order Scrolling, Mosaic, Desktop:
/// every word of the query starts one of a tour's words.
pub fn tours_found(query: &str) -> Vec<Layout> {
    let query = query.to_lowercase();
    let words: Vec<_> = query.split_whitespace().collect();
    let found = |layout: Layout| {
        words.iter().all(|word| {
            word.chars().count() >= SEARCH_WORD_MIN
                && layout
                    .tour_search_words()
                    .iter()
                    .any(|w| w.starts_with(word))
        })
    };
    [Layout::Scrolling, Layout::Mosaic, Layout::Windowed]
        .into_iter()
        .filter(|layout| !words.is_empty() && found(*layout))
        .collect()
}

/// The layout settings; `None` when an older schema without them is
/// installed.
pub fn settings() -> Option<gio::Settings> {
    crate::settings(SCHEMA).filter(|settings| {
        settings
            .settings_schema()
            .is_some_and(|schema| schema.has_key(KEY) && schema.has_key(KEY_LAST))
    })
}

pub fn current(settings: &gio::Settings) -> Layout {
    Layout::from_nick(&settings.string(KEY))
}

/// Whether the session is in scroll mode.
pub fn scrolling(settings: &gio::Settings) -> bool {
    current(settings) == Layout::Scrolling
}

pub fn set(settings: &gio::Settings, layout: Layout) {
    if current(settings) != layout {
        if let Err(error) = settings.set_string(KEY, layout.nick()) {
            eprintln!("tuna-shell-gtk: saving {KEY} failed: {error}");
        }
    }
}

/// Keep the layout in force as the one the tile goes back to.
pub fn remember(settings: &gio::Settings) {
    let layout = current(settings);
    if layout != Layout::Windowed && settings.string(KEY_LAST) != layout.nick() {
        let _ = settings.set_string(KEY_LAST, layout.nick());
    }
}

/// The layout a press of the tile switches to: Windowed, or from it the
/// last other layout.
pub fn after_press(settings: &gio::Settings) -> Layout {
    if current(settings) != Layout::Windowed {
        return Layout::Windowed;
    }
    match Layout::from_nick(&settings.string(KEY_LAST)) {
        // Nothing to switch to; the key's type allows it.
        Layout::Windowed => Layout::Scrolling,
        last => last,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_settings::SettingsFixture;

    fn fixture() -> SettingsFixture {
        SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ))
    }

    #[test]
    fn window_layouts_map_to_the_layout_mode_values() {
        let _guard = crate::test_dispatch_guard();
        let fixture = fixture();
        let settings = fixture.settings(SCHEMA);
        for (layout, nick, label) in [
            (Layout::Scrolling, "scrolling", "Scrolling"),
            (Layout::Mosaic, "mosaic", "Mosaic"),
            (Layout::Windowed, "windowed", "Windowed"),
        ] {
            set(&settings, layout);
            assert_eq!(settings.string(KEY), nick);
            assert_eq!(current(&settings), layout);
            assert_eq!(scrolling(&settings), layout == Layout::Scrolling);
            assert_eq!(layout.label(), label);
        }
        assert_eq!(Layout::from_nick("bogus"), Layout::Windowed);
    }

    #[test]
    fn window_layout_press_goes_back_to_the_last_other_layout() {
        let _guard = crate::test_dispatch_guard();
        let fixture = fixture();
        let settings = fixture.settings(SCHEMA);
        // Nothing remembered yet: the tile enters scroll mode.
        assert_eq!(after_press(&settings), Layout::Scrolling);
        for layout in [Layout::Mosaic, Layout::Scrolling] {
            set(&settings, layout);
            remember(&settings);
            assert_eq!(after_press(&settings), Layout::Windowed);
            set(&settings, Layout::Windowed);
            remember(&settings);
            assert_eq!(after_press(&settings), layout);
            // A new login reads the same choice.
            assert_eq!(after_press(&fixture.settings(SCHEMA)), layout);
        }
        // Never a layout to go to from itself; the key's type allows it.
        settings.set_string(KEY_LAST, "windowed").unwrap();
        assert_eq!(after_press(&settings), Layout::Scrolling);
    }

    #[test]
    fn the_search_finds_tours_by_their_words() {
        use Layout::{Mosaic, Scrolling, Windowed};
        for (query, found) in [
            ("scrolling tour", vec![Scrolling]),
            ("Mosaic", vec![Mosaic]),
            ("tour", vec![Scrolling, Mosaic, Windowed]),
            ("tiling", vec![Scrolling, Mosaic]),
            ("paperwm", vec![Scrolling]),
            ("niri", vec![Scrolling]),
            ("nir", vec![Scrolling]),
            ("desktop tour", vec![Windowed]),
            ("tutor", vec![Scrolling, Mosaic, Windowed]),
            ("scrolling mosaic", vec![]),
            ("to", vec![]),
            ("  ", vec![]),
            ("firefox", vec![]),
        ] {
            assert_eq!(tours_found(query), found, "{query}");
        }
    }
}
