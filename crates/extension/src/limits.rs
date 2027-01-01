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
/// Actions on one notification.
pub const MAX_NOTIFY_ACTIONS: usize = 3;
/// Keyed notifications with actions the broker remembers per extension;
/// the oldest is forgotten first.
pub const MAX_NOTIFY_KEYS: usize = 16;
/// Rows in one answer to a search.
pub const MAX_SEARCH_RESULTS: usize = 5;
/// The word in a manifest's `search-prefix`, without its space.
pub const MAX_SEARCH_PREFIX: usize = 16;
/// A secret for the clipboard ([`crate::protocol::Request::CopySecret`]).
pub const MAX_SECRET: usize = 16 * 1024;
/// How long a secret stays on the clipboard.
pub const SECRET_SECONDS: u32 = 30;
/// How long after the user's choice its secret may come: a password
/// manager first asks for a fingerprint or a master password.
pub const CHOICE_SECONDS: u64 = 180;
/// Themed icon names.
pub const MAX_ICON: usize = 128;
/// Live contributions (indicators, menus and toggles together).
pub const MAX_CONTRIBUTIONS: usize = 8;
/// Items in one menu, submenu rows included (a VPN's exit nodes by
/// country and city run to about 150).
pub const MAX_MENU_ITEMS: usize = 256;
/// Sustained requests per second before the extension is cut off.
pub const RATE_PER_SECOND: f64 = 50.0;
/// Burst of requests allowed on top of the sustained rate.
pub const RATE_BURST: f64 = 100.0;
/// Notifications: burst, then one every this many seconds.
pub const NOTIFY_BURST: f64 = 5.0;
pub const NOTIFY_EVERY_SECONDS: f64 = 2.0;
/// The shell pings this often; a missing pong by the next ping counts
/// as a hang (ADR 0012: 30 s heartbeat).
pub const HEARTBEAT_SECONDS: u64 = 30;
/// The same for an extension that nothing was sent to or came from since
/// its last pong.
pub const IDLE_HEARTBEAT_SECONDS: u64 = 300;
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

/// A manifest's `search-prefix`: one lowercase word of at least two
/// characters and the space that ends it (`ts `), so nothing typed before
/// the word is complete, or as part of a longer one, matches.
pub fn valid_search_prefix(prefix: &str) -> bool {
    prefix.strip_suffix(' ').is_some_and(|word| {
        (2..=MAX_SEARCH_PREFIX).contains(&word.len())
            && !word.starts_with('-')
            && word
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    })
}

/// Characters that are not Cc controls but still break a line or reorder
/// text: line and paragraph separators, bidi embeddings, overrides and
/// isolates (#1656).
fn is_layout_control(c: char) -> bool {
    matches!(c, '\u{2028}' | '\u{2029}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// User-visible text: bounded and free of control characters, line and
/// paragraph separators and bidi controls (newlines allowed only where
/// `multiline`). Shown as plain text, never markup.
pub fn valid_text(text: &str, max: usize, multiline: bool) -> bool {
    text.len() <= max
        && text
            .chars()
            .all(|c| !is_layout_control(c) && (!c.is_control() || (multiline && c == '\n')))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each ping wakes the shell and every extension twice (#1542).
    #[test]
    fn the_heartbeat_is_rare() {
        assert_eq!(HEARTBEAT_SECONDS, 30);
    }

    /// A hang shows at the second ping, so the heartbeat decides how far
    /// apart the failures of an extension that always hangs are. They must
    /// still all fall inside the restart budget's window.
    #[test]
    fn repeated_hangs_spend_the_restart_budget() {
        use crate::supervisor::{Decision, RestartBudget};
        use std::time::{Duration, Instant};

        // The slowest cycle: a hello at the last moment, then two pings.
        let hang = Duration::from_secs(HELLO_TIMEOUT_SECONDS + 2 * HEARTBEAT_SECONDS);
        let mut budget = RestartBudget::new();
        let mut now = Instant::now() + hang;
        let mut restarts = 0;
        while let Decision::RestartAfter(delay) = budget.failed(now) {
            restarts += 1;
            assert!(
                restarts <= crate::supervisor::MAX_RESTARTS,
                "a hung extension is restarted for ever"
            );
            now += delay + hang;
        }
    }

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
    fn text_rejects_separators_and_bidi_controls() {
        // #1656: not Cc, so `char::is_control` lets them through.
        for bad in [
            "a\u{2028}b",
            "a\u{2029}b",
            "a\u{202A}b",
            "a\u{202E}evil",
            "a\u{2066}b",
            "a\u{2069}b",
        ] {
            assert!(!valid_text(bad, MAX_TEXT, false), "{bad:?}");
            assert!(!valid_text(bad, MAX_BODY, true), "{bad:?} multiline");
        }
        assert!(valid_text("Zażółć gęślą jaźń · Ünïcode", MAX_TEXT, false));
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
