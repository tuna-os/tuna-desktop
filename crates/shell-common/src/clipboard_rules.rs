//! What the clipboard history (clipboard.rs) shows, without a toolkit: its
//! settings, what each entry is called, which match a search and when the
//! indicator lights up. A sensitive entry has no preview, and nothing here
//! makes one: it is a hidden password until the user reveals it.

use gio::prelude::*;
use tuna_shell_control::{ClipItem, ClipKind};

use crate::logic::ClockFormat;

pub const FLASH_MS: f64 = 600.0;
pub const EDIT_DEBOUNCE_MS: u64 = 500;

pub const SCHEMA: &str = "org.tuna.shell.clipboard";
pub const ICON: &str = "edit-paste-symbolic";

/// `org.tuna.shell.clipboard`, when installed.
pub fn settings() -> Option<gio::Settings> {
    gio::SettingsSchemaSource::default()?.lookup(SCHEMA, true)?;
    Some(gio::Settings::new(SCHEMA))
}

/// The history settings as the compositor takes them: enabled, max
/// items, max age in seconds. GNOME 51's (none: off) without the schema.
pub fn wire_settings(settings: Option<&gio::Settings>) -> (bool, u32, u32, u32) {
    match settings {
        Some(s) => (
            s.boolean("enabled"),
            s.uint("max-items"),
            s.uint("max-age").saturating_mul(60),
            s.uint("sensitive-max-age").saturating_mul(60),
        ),
        None => (false, 25, 3 * 3600, 5 * 60),
    }
}

/// The history shortcut's accelerators, empty while the history is off
/// (the key then reaches the focused window, as in GNOME 51).
pub fn accelerators(settings: Option<&gio::Settings>) -> Vec<String> {
    let Some(settings) = settings else {
        return Vec::new();
    };
    if !settings.boolean("enabled") {
        return Vec::new();
    }
    settings
        .strv("toggle-clipboard-history")
        .iter()
        .map(|a| a.to_string())
        .filter(|a| !a.is_empty())
        .collect()
}

/// What a row shows the item as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    Text,
    Url,
    Picture,
    Password,
    Other,
}

impl Shown {
    pub fn of(item: &ClipItem) -> Self {
        match item.kind {
            ClipKind::Text if is_url(&item.preview) => Self::Url,
            ClipKind::Text => Self::Text,
            ClipKind::Image => Self::Picture,
            ClipKind::Sensitive => Self::Password,
            ClipKind::Other => Self::Other,
        }
    }

    /// The mockup's kind name ("Text · Copied 17:34").
    pub fn name(self) -> &'static str {
        match self {
            Self::Text => "Text",
            Self::Url => "URL",
            Self::Picture => "Picture",
            Self::Password => "Password",
            Self::Other => "Content",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Text => "format-justify-left-symbolic",
            Self::Url => "web-browser-symbolic",
            Self::Picture => "image-x-generic-symbolic",
            Self::Password => "dialog-password-symbolic",
            Self::Other => ICON,
        }
    }
}

/// One line of text that is a web, FTP or mail address.
pub fn is_url(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() || text.contains(char::is_whitespace) {
        return false;
    }
    ["http://", "https://", "ftp://", "mailto:"]
        .iter()
        .any(|scheme| {
            text.len() > scheme.len() && text[..scheme.len()].eq_ignore_ascii_case(scheme)
        })
}

/// The row's title: the first two non-empty lines, trimmed at the end.
pub fn title(item: &ClipItem) -> String {
    match Shown::of(item) {
        Shown::Password => "••••••••".to_owned(),
        Shown::Picture => "Picture".to_owned(),
        Shown::Other => "Copied content".to_owned(),
        Shown::Text | Shown::Url => {
            let lines: Vec<&str> = item
                .preview
                .lines()
                .map(str::trim_end)
                .skip_while(|line| line.trim().is_empty())
                .take(2)
                .collect();
            lines.join("\n")
        }
    }
}

/// "Copied 17:34", or "Copied 5:34 PM" with a 12-hour clock.
pub fn copied(copied_at: i64, clock: ClockFormat) -> String {
    let format = match clock {
        ClockFormat::TwelveHour => "%l:%M %p",
        ClockFormat::TwentyFourHour => "%H:%M",
    };
    let time = glib::DateTime::from_unix_local(copied_at)
        .ok()
        .and_then(|t| t.format(format).ok())
        .map(|t| t.trim().to_owned())
        .unwrap_or_default();
    format!("Copied {time}")
}

/// The row's accessible label: kind, time and text; a password only
/// once the user revealed it (`revealed`).
pub fn accessible_label(item: &ClipItem, clock: ClockFormat, revealed: Option<&str>) -> String {
    let shown = Shown::of(item);
    let time = copied(item.copied_at, clock).to_lowercase();
    let text = match (shown, revealed) {
        (Shown::Password, Some(text)) => text.replace('\n', " "),
        (Shown::Password, None) => "hidden".to_owned(),
        _ => title(item).replace('\n', " "),
    };
    format!("{}, {time}, {text}", shown.name())
}

/// The items whose text or kind name matches `query` (case-insensitive),
/// or every item for an empty query. Passwords never match.
pub fn filter<'a>(items: &'a [ClipItem], query: &str) -> Vec<&'a ClipItem> {
    let query = query.trim().to_lowercase();
    items
        .iter()
        .filter(|item| {
            query.is_empty()
                || (item.kind != ClipKind::Sensitive
                    && (item.preview.to_lowercase().contains(&query)
                        || Shown::of(item).name().to_lowercase().contains(&query)))
        })
        .collect()
}

/// Whether receiving `next` as the current clipboard after `prev` should
/// light up the indicator (`clipboard-flash` CSS class).
pub fn should_flash(
    prev: Option<&ClipItem>,
    next: Option<&ClipItem>,
    enabled: bool,
    editing: bool,
) -> bool {
    if !enabled || editing {
        return false;
    }
    let Some(next) = next else {
        return false;
    };
    let Some(prev) = prev else {
        return true;
    };
    // An entry ageing out of history while still on the clipboard drops
    // its id to 0 without a new copy.
    let aged_out = prev.id != 0
        && next.id == 0
        && prev.copied_at == next.copied_at
        && prev.preview == next.preview
        && prev.thumbnail == next.thumbnail;
    if aged_out {
        return false;
    }
    prev.id != next.id
        || prev.kind != next.kind
        || prev.copied_at != next.copied_at
        || prev.preview != next.preview
        || prev.thumbnail != next.thumbnail
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: ClipKind, preview: &str) -> ClipItem {
        ClipItem {
            id: 1,
            kind,
            preview: preview.into(),
            copied_at: 0,
            thumbnail: None,
        }
    }

    #[test]
    fn urls_are_single_line_addresses() {
        assert!(is_url("https://en.wikipedia.org/wiki/GNOME"));
        assert!(is_url("  HTTP://example.org\n"));
        assert!(is_url("mailto:someone@example.org"));
        assert!(!is_url("https://"));
        assert!(!is_url("see https://example.org"));
        assert!(!is_url("example.org"));
        assert_eq!(Shown::of(&item(ClipKind::Text, "https://a.b")), Shown::Url);
        assert_eq!(Shown::of(&item(ClipKind::Text, "IBAN: DE34")), Shown::Text);
    }

    #[test]
    fn titles_show_two_lines_and_never_a_password() {
        let list = item(
            ClipKind::Text,
            "\n\nShopping list:\n - 2kg carrots  \n - leeks",
        );
        assert_eq!(title(&list), "Shopping list:\n - 2kg carrots");
        let secret = item(ClipKind::Sensitive, "");
        assert_eq!(title(&secret), "••••••••");
        let label = |revealed| accessible_label(&secret, ClockFormat::TwentyFourHour, revealed);
        assert!(label(None).starts_with("Password, copied "));
        assert!(label(None).ends_with(", hidden"));
        assert!(label(Some("hunter2")).ends_with(", hunter2"));
        assert_eq!(Shown::of(&secret).name(), "Password");
    }

    #[test]
    fn copied_follows_the_clock_format() {
        let at = glib::DateTime::from_local(2026, 12, 9, 17, 34, 0.0)
            .unwrap()
            .to_unix();
        assert_eq!(copied(at, ClockFormat::TwentyFourHour), "Copied 17:34");
        assert_eq!(copied(at, ClockFormat::TwelveHour), "Copied 5:34 PM");
    }

    #[test]
    fn search_matches_text_case_insensitively_and_never_passwords() {
        let items = vec![
            ClipItem {
                id: 1,
                ..item(ClipKind::Text, "Alpha")
            },
            ClipItem {
                id: 2,
                ..item(ClipKind::Text, "beta")
            },
            ClipItem {
                id: 3,
                ..item(ClipKind::Sensitive, "")
            },
        ];
        let ids = |query: &str| {
            filter(&items, query)
                .iter()
                .map(|i| i.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(""), [1, 2, 3]);
        assert_eq!(ids("alp"), [1]);
        assert_eq!(ids(" BET "), [2]);
        assert!(ids("zzz").is_empty());
    }

    #[test]
    fn without_the_schema_the_history_is_off_and_unbound() {
        assert!(!wire_settings(None).0);
        assert!(accelerators(None).is_empty());
    }

    #[test]
    fn search_also_matches_picture_kind_name() {
        let items = vec![
            ClipItem {
                id: 1,
                ..item(ClipKind::Text, "hello")
            },
            ClipItem {
                id: 2,
                ..item(ClipKind::Image, "")
            },
            ClipItem {
                id: 3,
                ..item(ClipKind::Sensitive, "")
            },
        ];
        let ids = |query: &str| {
            filter(&items, query)
                .iter()
                .map(|i| i.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids("pic"), [2]);
        assert!(ids("pass").is_empty());
    }

    #[test]
    fn indicator_flash_only_fires_for_new_copies_while_enabled() {
        let a = ClipItem {
            id: 1,
            copied_at: 100,
            ..item(ClipKind::Text, "alpha")
        };
        let b = ClipItem {
            id: 2,
            copied_at: 101,
            ..item(ClipKind::Text, "beta")
        };
        let aged = ClipItem {
            id: 0,
            copied_at: 100,
            ..item(ClipKind::Text, "alpha")
        };
        assert!(!should_flash(None, None, true, false));
        assert!(!should_flash(None, Some(&a), false, false));
        assert!(!should_flash(None, Some(&a), true, true));
        assert!(should_flash(None, Some(&a), true, false));
        assert!(!should_flash(Some(&a), Some(&a), true, false));
        assert!(!should_flash(Some(&a), Some(&aged), true, false));
        assert!(should_flash(Some(&a), Some(&b), true, false));
        assert!(!should_flash(Some(&a), None, true, false));
    }
}
