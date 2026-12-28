//! Scratch overlay window rules (`org.tuna.shell.scratch overlay-windows`).
//!
//! Matched windows stay floating, Always on Top (`above`), and on every
//! workspace (`sticky`), and are kept out of the scrolling strip and
//! Mosaic layouts. By default this includes Quickcast's floating webcam
//! bubble (`org.tunaos.Quickcast:Quickcast Webcam`).

use crate::xwayland_grab::pattern_matches;

/// Built-in default when `org.tuna.shell.scratch` is not installed.
pub const DEFAULT_OVERLAY_WINDOWS: &[&str] = &["org.tunaos.Quickcast:Quickcast Webcam"];

/// One parsed entry from `org.tuna.shell.scratch overlay-windows`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OverlayRule {
    app_id: Option<String>,
    title: Option<String>,
}

impl OverlayRule {
    fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        match trimmed.split_once(':') {
            Some((app_pat, title_pat)) => {
                let app_id = (!app_pat.trim().is_empty()).then(|| app_pat.trim().to_owned());
                let title = (!title_pat.trim().is_empty()).then(|| title_pat.trim().to_owned());
                if app_id.is_none() && title.is_none() {
                    None
                } else {
                    Some(Self { app_id, title })
                }
            }
            None => Some(Self {
                app_id: Some(trimmed.to_owned()),
                title: None,
            }),
        }
    }

    fn matches(&self, app_id: Option<&str>, title: Option<&str>) -> bool {
        let app_ok = match &self.app_id {
            Some(pat) => app_id.is_some_and(|actual| pattern_matches(pat, actual)),
            None => true,
        };
        let title_ok = match &self.title {
            Some(pat) => title.is_some_and(|actual| pattern_matches(pat, actual)),
            None => true,
        };
        app_ok && title_ok
    }
}

/// Set of scratch overlay rules active in the window manager.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayRules {
    rules: Vec<OverlayRule>,
}

impl Default for OverlayRules {
    fn default() -> Self {
        Self::from_entries(DEFAULT_OVERLAY_WINDOWS.iter().copied())
    }
}

impl OverlayRules {
    /// Build rules from the GSettings `overlay-windows` array, or the
    /// built-in default when the schema is absent.
    pub fn from_settings(entries: Option<&[String]>) -> Self {
        match entries {
            Some(entries) => Self::from_entries(entries.iter().map(String::as_str)),
            None => Self::default(),
        }
    }

    /// Build rules from raw `"app-id"` or `"app-id:title"` strings.
    pub fn from_entries<'a>(entries: impl IntoIterator<Item = &'a str>) -> Self {
        Self {
            rules: entries.into_iter().filter_map(OverlayRule::parse).collect(),
        }
    }

    /// Whether a window with `app_id` and `title` matches any overlay rule.
    pub fn matches(&self, app_id: Option<&str>, title: Option<&str>) -> bool {
        self.rules.iter().any(|rule| rule.matches(app_id, title))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_matches_only_quickcast_webcam_bubble() {
        let rules = OverlayRules::default();
        assert!(rules.matches(Some("org.tunaos.Quickcast"), Some("Quickcast Webcam")));
        assert!(!rules.matches(Some("org.tunaos.Quickcast"), Some("Quickcast")));
        assert!(!rules.matches(Some("org.gnome.TextEditor"), Some("Quickcast Webcam")));
        assert!(!rules.matches(None, Some("Quickcast Webcam")));
    }

    #[test]
    fn empty_settings_disables_all_overlays() {
        let rules = OverlayRules::from_settings(Some(&[]));
        assert!(!rules.matches(Some("org.tunaos.Quickcast"), Some("Quickcast Webcam")));
    }

    #[test]
    fn app_id_title_and_glob_rules_match_as_documented() {
        let rules = OverlayRules::from_entries([
            "org.example.PiP",
            ":Picture-in-Picture",
            "org.tunaos.Quickcast:Quickcast *",
            "   ",
            ":",
        ]);
        assert!(rules.matches(Some("org.example.PiP"), Some("Anything")));
        assert!(rules.matches(Some("org.example.PiP"), None));
        assert!(rules.matches(Some("firefox"), Some("Picture-in-Picture")));
        assert!(rules.matches(None, Some("Picture-in-Picture")));
        assert!(rules.matches(Some("org.tunaos.Quickcast"), Some("Quickcast Webcam")));
        assert!(!rules.matches(Some("org.tunaos.Quickcast"), Some("Quickcast")));
    }
}
