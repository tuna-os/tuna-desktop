//! Bounds on everything an extension sends. The shell enforces them in
//! [`crate::broker`]; the SDK checks them too so an honest extension
//! hears about a mistake before the shell refuses it.

/// Largest frame either side accepts. Bigger is a protocol violation
/// and the connection closes (ADR 0002's drop-on-oversize rule, at a
/// size fit for declarative UI).
pub const MAX_FRAME: usize = 64 * 1024;
/// Contribution keys (`key` in requests).
pub const MAX_KEY: usize = 64;
/// Any user-visible string: titles, labels, tooltips, bodies.
pub const MAX_TEXT: usize = 256;
/// Notification bodies.
pub const MAX_BODY: usize = 1024;
/// Themed icon names.
pub const MAX_ICON: usize = 128;
/// Live contributions (indicators, menus and toggles together).
pub const MAX_CONTRIBUTIONS: usize = 8;
/// Items in one menu.
pub const MAX_MENU_ITEMS: usize = 32;
/// Sustained requests per second before the extension is cut off.
pub const RATE_PER_SECOND: f64 = 50.0;
/// Burst of requests allowed on top of the sustained rate.
pub const RATE_BURST: f64 = 100.0;
/// Notifications: burst, then one every this many seconds.
pub const NOTIFY_BURST: f64 = 5.0;
pub const NOTIFY_EVERY_SECONDS: f64 = 2.0;
/// The shell pings this often; a missing pong by the next ping counts
/// as a hang (ADR 0012: 5 s heartbeat).
pub const HEARTBEAT_SECONDS: u64 = 5;
/// From launch to a valid hello.
pub const HELLO_TIMEOUT_SECONDS: u64 = 10;
/// Outgoing events queued for a slow extension before it is
/// disconnected (never waited for).
pub const MAX_QUEUED_EVENTS: usize = 256;

/// Themed icon names only: no paths, URIs or anything a loader could
/// read as a file. `[A-Za-z0-9._-]`, not starting with a dot.
pub fn valid_icon_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_ICON
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Contribution and menu item keys.
pub fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_KEY
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':'))
}

/// User-visible text: bounded and free of control characters (newlines
/// allowed only where `multiline`). Shown as plain text, never markup.
pub fn valid_text(text: &str, max: usize, multiline: bool) -> bool {
    text.len() <= max
        && text
            .chars()
            .all(|c| !c.is_control() || (multiline && c == '\n'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_names_are_theme_names_only() {
        assert!(valid_icon_name("network-vpn-symbolic"));
        assert!(valid_icon_name("org.gnome.Settings-symbolic"));
        for bad in [
            "",
            "/etc/passwd",
            "../icon",
            "file:///x.png",
            ".hidden",
            "a b",
            "icon\n",
            &"a".repeat(MAX_ICON + 1),
        ] {
            assert!(!valid_icon_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn text_rejects_controls_and_length() {
        assert!(valid_text("Connected", MAX_TEXT, false));
        assert!(!valid_text("a\u{1b}[31m", MAX_TEXT, false));
        assert!(!valid_text("two\nlines", MAX_TEXT, false));
        assert!(valid_text("two\nlines", MAX_BODY, true));
        assert!(!valid_text(&"x".repeat(MAX_TEXT + 1), MAX_TEXT, false));
    }

    #[test]
    fn keys_are_bounded_identifiers() {
        assert!(valid_key("toggle"));
        assert!(valid_key("exit-node:us-nyc"));
        assert!(!valid_key(""));
        assert!(!valid_key("a/b"));
        assert!(!valid_key(&"k".repeat(MAX_KEY + 1)));
    }
}
