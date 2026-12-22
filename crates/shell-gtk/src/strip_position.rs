//! The top-panel indicator for scroll mode's open-window-position
//! (`org.tuna.shell.strip`, #2008): PaperWM shows where the next window
//! will open, and Super+Shift+W cycles it. Shown only while the scrolling
//! layout (`enabled`) is on, and updated live from both keys.

use gio::prelude::*;
use gtk::prelude::*;
use gtk4 as gtk;

const KEY_ENABLED: &str = "enabled";
const KEY_POSITION: &str = "open-window-position";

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

/// Whether the indicator shows: only in the scrolling layout.
pub fn visible(scrolling: bool) -> bool {
    scrolling
}

/// What the indicator shows for `strip`: (visible, icon, tooltip).
pub fn indicator(strip: &gio::Settings) -> (bool, &'static str, &'static str) {
    let nick = strip.string(KEY_POSITION);
    (
        visible(strip.boolean(KEY_ENABLED)),
        icon(&nick),
        tooltip(&nick),
    )
}

fn refresh(image: &gtk::Image, strip: &gio::Settings) {
    let (shown, name, tip) = indicator(strip);
    image.set_icon_name(Some(name));
    image.set_tooltip_text(Some(tip));
    image.update_property(&[gtk::accessible::Property::Label(tip)]);
    image.set_visible(shown);
}

/// Drive `image` from `strip`. Without the `open-window-position` key
/// (an older installed schema) the indicator stays hidden.
pub fn wire(image: &gtk::Image, strip: Option<&gio::Settings>) {
    image.set_visible(false);
    let Some(strip) = strip else { return };
    if !strip
        .settings_schema()
        .is_some_and(|schema| schema.has_key(KEY_POSITION))
    {
        return;
    }
    refresh(image, strip);
    let image = image.downgrade();
    let handler = move |s: &gio::Settings, _: &str| {
        if let Some(image) = image.upgrade() {
            refresh(&image, s);
        }
    };
    strip.connect_changed(Some(KEY_POSITION), handler.clone());
    strip.connect_changed(Some(KEY_ENABLED), handler);
    // Greppable signal for the CI proof.
    eprintln!(
        "tuna-shell: open-window-position indicator {}",
        strip.string(KEY_POSITION)
    );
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
        assert!(visible(true));
        assert!(!visible(false));
    }

    #[test]
    fn indicator_reads_both_keys() {
        let _guard = crate::test_dispatch_guard();
        let fixture = SettingsFixture::new(
            r#"<schemalist>
  <enum id="t.Pos">
    <value nick="right" value="0"/><value nick="left" value="1"/>
    <value nick="start" value="2"/><value nick="end" value="3"/>
    <value nick="below" value="4"/><value nick="above" value="5"/>
  </enum>
  <schema id="t.strip" path="/t/strip/">
    <key name="enabled" type="b"><default>false</default></key>
    <key name="open-window-position" enum="t.Pos"><default>'right'</default></key>
  </schema>
</schemalist>"#,
        );
        let strip = fixture.settings("t.strip");
        assert!(!indicator(&strip).0);
        strip.set_boolean("enabled", true).unwrap();
        assert_eq!(indicator(&strip), (true, icon("right"), tooltip("right")));
        strip.set_string("open-window-position", "left").unwrap();
        assert_eq!(indicator(&strip), (true, icon("left"), tooltip("left")));
        strip.set_boolean("enabled", false).unwrap();
        assert!(!indicator(&strip).0);
    }
}
