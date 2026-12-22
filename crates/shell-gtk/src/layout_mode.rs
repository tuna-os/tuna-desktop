//! The window layout (`org.tuna.shell.wm layout-mode`, #2039) as the shell
//! sees it: Quick Settings' Scrolling tile switches between scroll mode
//! and the layout before it, as Super+Shift+T does in the compositor.

use gio::prelude::*;

const SCHEMA: &str = "org.tuna.shell.wm";
/// `windowed`, `mosaic` or `scrolling`.
pub const KEY: &str = "layout-mode";
/// The layout before scroll mode, which the compositor writes.
const KEY_PREVIOUS: &str = "previous-layout-mode";
const SCROLLING: &str = "scrolling";
const WINDOWED: &str = "windowed";

/// The layout settings; `None` when an older schema without them is
/// installed.
pub fn settings() -> Option<gio::Settings> {
    crate::settings(SCHEMA).filter(|settings| {
        settings
            .settings_schema()
            .is_some_and(|schema| schema.has_key(KEY) && schema.has_key(KEY_PREVIOUS))
    })
}

/// Whether the session is in scroll mode.
pub fn scrolling(layout: &gio::Settings) -> bool {
    layout.string(KEY) == SCROLLING
}

/// Enter scroll mode, or leave it for the layout before it.
pub fn set_scrolling(layout: &gio::Settings, on: bool) {
    if scrolling(layout) == on {
        return;
    }
    let previous = layout.string(KEY_PREVIOUS);
    let mode = match previous.as_str() {
        _ if on => SCROLLING,
        // Never a layout to go back to; the key's type allows it.
        SCROLLING => WINDOWED,
        previous => previous,
    };
    let _ = layout.set_string(KEY, mode);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_settings::SettingsFixture;

    #[test]
    fn leaving_scroll_mode_goes_back_to_the_previous_layout() {
        let _guard = crate::test_dispatch_guard();
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let layout = fixture.settings(SCHEMA);
        assert!(!scrolling(&layout));
        for (previous, back) in [
            ("windowed", "windowed"),
            ("mosaic", "mosaic"),
            ("scrolling", "windowed"),
        ] {
            layout.set_string(KEY_PREVIOUS, previous).unwrap();
            set_scrolling(&layout, true);
            assert!(scrolling(&layout));
            set_scrolling(&layout, false);
            assert_eq!(layout.string(KEY), back);
        }
        // Following the key back to where it already is changes nothing.
        layout.set_string(KEY, "mosaic").unwrap();
        layout.set_string(KEY_PREVIOUS, "windowed").unwrap();
        set_scrolling(&layout, false);
        assert_eq!(layout.string(KEY), "mosaic");
    }
}
