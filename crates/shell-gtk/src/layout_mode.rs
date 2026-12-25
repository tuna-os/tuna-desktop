//! The window layout (`org.tuna.shell.wm layout-mode`, #2039) as the shell
//! sees it: Quick Settings' Window Layout tile (#2016) lists the three
//! layouts, and pressing it switches between Windowed and the last other
//! one.

use gio::prelude::*;
use gtk4 as gtk;
use gtk4::prelude::{ButtonExt, WidgetExt};

use crate::services::Tile;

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

/// The layout settings; `None` when an older schema without them is
/// installed.
pub fn settings() -> Option<gio::Settings> {
    crate::settings(SCHEMA).filter(|settings| {
        settings
            .settings_schema()
            .is_some_and(|schema| schema.has_key(KEY) && schema.has_key(KEY_LAST))
    })
}

/// The layout in force.
pub fn current(settings: &gio::Settings) -> Layout {
    Layout::from_nick(&settings.string(KEY))
}

/// Whether the session is in scroll mode.
pub fn scrolling(settings: &gio::Settings) -> bool {
    current(settings) == Layout::Scrolling
}

/// Switch to `layout`; a failed write is logged.
pub fn set(settings: &gio::Settings, layout: Layout) {
    if current(settings) != layout {
        if let Err(error) = settings.set_string(KEY, layout.nick()) {
            eprintln!("tuna-shell-gtk: saving {KEY} failed: {error}");
        }
    }
}

/// Keep the layout in force as the one the tile goes back to.
fn remember(settings: &gio::Settings) {
    let layout = current(settings);
    if layout != Layout::Windowed && settings.string(KEY_LAST) != layout.nick() {
        let _ = settings.set_string(KEY_LAST, layout.nick());
    }
}

/// The layout a press of the tile switches to: Windowed, or from it the
/// last other layout.
fn after_press(settings: &gio::Settings) -> Layout {
    if current(settings) != Layout::Windowed {
        return Layout::Windowed;
    }
    match Layout::from_nick(&settings.string(KEY_LAST)) {
        // Nothing to switch to; the key's type allows it.
        Layout::Windowed => Layout::Scrolling,
        last => last,
    }
}

/// Drive the tile and its menu `items` from the key, whoever changes it
/// (Super+Shift+T in the compositor, gsettings), and the key from them.
pub fn wire(
    tile: &Tile,
    header_icon: &gtk::Image,
    items: Vec<(Layout, gtk::Button, gtk::Image)>,
    settings: Option<&gio::Settings>,
) {
    let Some(settings) = settings else {
        tile.present(false);
        return;
    };
    for (layout, button, _) in &items {
        let (settings, layout) = (settings.clone(), *layout);
        button.connect_clicked(move |_| set(&settings, layout));
    }
    let sync = {
        let (tile, header_icon) = (tile.clone(), header_icon.clone());
        move |settings: &gio::Settings| {
            let layout = current(settings);
            remember(settings);
            tile.show_state(layout != Layout::Windowed, Some(layout.label()));
            tile.icon.set_icon_name(Some(layout.icon()));
            header_icon.set_icon_name(Some(layout.icon()));
            for (item, _, ornament) in &items {
                ornament.set_visible(*item == layout);
            }
        }
    };
    sync(settings);
    {
        let (settings, sync) = (settings.clone(), sync.clone());
        tile.on_user_toggle(move |_| {
            set(&settings, after_press(&settings));
            // Also when the key could not be written: the press alone
            // must not leave the tile showing another layout.
            sync(&settings);
        });
    }
    settings.connect_changed(Some(KEY), move |settings, _| sync(settings));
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
}
