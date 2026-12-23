//! The top-panel indicator for how scroll mode positions the focused column
//! (`org.tuna.shell.strip center-focused-column`, #2009): PaperWM's
//! focus-mode icon. Super+Shift+C cycles the mode. Shown only while the
//! scrolling layout (`layout-mode`) is on, and updated live from both keys.

use gio::prelude::*;
use gtk::prelude::*;
use gtk4 as gtk;

use crate::layout_mode;

const KEY_FOCUS_MODE: &str = "center-focused-column";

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

/// Whether the indicator shows: only in the scrolling layout.
pub fn visible(scrolling: bool) -> bool {
    scrolling
}

/// What the indicator shows for `strip` in `layout`: (visible, icon,
/// tooltip).
pub fn indicator(
    strip: &gio::Settings,
    layout: &gio::Settings,
) -> (bool, &'static str, &'static str) {
    let nick = strip.string(KEY_FOCUS_MODE);
    (
        visible(layout_mode::scrolling(layout)),
        icon(&nick),
        tooltip(&nick),
    )
}

fn refresh(image: &gtk::Image, strip: &gio::Settings, layout: &gio::Settings) {
    let (shown, name, tip) = indicator(strip, layout);
    image.set_icon_name(Some(name));
    image.set_tooltip_text(Some(tip));
    image.update_property(&[gtk::accessible::Property::Label(tip)]);
    image.set_visible(shown);
}

/// Drive `image` from `strip` and `layout`. Without their keys (an older
/// installed schema) the indicator stays hidden.
pub fn wire(image: &gtk::Image, strip: Option<&gio::Settings>, layout: Option<&gio::Settings>) {
    image.set_visible(false);
    let (Some(strip), Some(layout)) = (strip, layout) else {
        return;
    };
    if !strip
        .settings_schema()
        .is_some_and(|schema| schema.has_key(KEY_FOCUS_MODE))
    {
        return;
    }
    refresh(image, strip, layout);
    {
        let (image, layout) = (image.downgrade(), layout.clone());
        strip.connect_changed(Some(KEY_FOCUS_MODE), move |strip, _| {
            if let Some(image) = image.upgrade() {
                refresh(&image, strip, &layout);
            }
        });
    }
    {
        let (image, strip) = (image.downgrade(), strip.clone());
        layout.connect_changed(Some(layout_mode::KEY), move |layout, _| {
            if let Some(image) = image.upgrade() {
                refresh(&image, &strip, layout);
            }
        });
    }
    // Greppable signal for the CI proof.
    eprintln!(
        "tuna-shell: center-focused-column indicator {}",
        strip.string(KEY_FOCUS_MODE)
    );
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
        assert!(visible(true));
        assert!(!visible(false));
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
        assert_eq!(shown(), (true, icon("never"), tooltip("never")));
        for nick in ["always", "on-overflow", "edge"] {
            strip.set_string("center-focused-column", nick).unwrap();
            assert_eq!(shown(), (true, icon(nick), tooltip(nick)));
        }
        layout.set_string("layout-mode", "mosaic").unwrap();
        assert!(!shown().0);
    }
}
