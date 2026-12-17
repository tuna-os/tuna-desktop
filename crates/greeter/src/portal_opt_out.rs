//! The login screen never goes through xdg-desktop-portal. The greeter
//! session never reaches graphical-session.target, which
//! xdg-desktop-portal requires, so the portal can never activate there.
//! GTK 4.17+ and libadwaita nevertheless read settings through the
//! portal synchronously while the application starts (GTK 4.17+ also
//! checks the portal versions first), and each call blocks for the
//! whole D-Bus timeout (25 s) instead of failing fast: the Registry,
//! Settings and Inhibit version probes alone held the greeter for
//! 75 s before its first map, past tuna-greeter.service's start
//! timeout, so GDM restarted the login screen in a loop and no session
//! ever came up. Without the portal both read the same GSettings
//! directly, as the shell does (`crates/shell-gtk/src/portal_opt_out.rs`).
//!
//! The opt-out uses environment variables only, because
//! `gtk_disable_portals` needs GTK 4.18. The variables are set before
//! GTK starts and stay set for the greeter's entire lifetime; the
//! greeter launches no applications, so nothing inherits them.

use std::ffi::{OsStr, OsString};

/// Call before the application is built, while the process is
/// single-threaded.
pub fn disable() {
    let gdk_debug = std::env::var_os("GDK_DEBUG");
    std::env::set_var("GDK_DEBUG", with_no_portals(gdk_debug.as_deref()));
    std::env::set_var("ADW_DISABLE_PORTAL", "1");
}

/// `GDK_DEBUG` with `no-portals` added to any flags the user set.
fn with_no_portals(existing: Option<&OsStr>) -> OsString {
    match existing.map(OsStr::to_string_lossy) {
        Some(flags) if !flags.trim().is_empty() => format!("{flags},no-portals").into(),
        _ => "no-portals".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_portals_joins_the_users_gdk_debug_flags() {
        assert_eq!(with_no_portals(None), "no-portals");
        assert_eq!(with_no_portals(Some(OsStr::new(""))), "no-portals");
        assert_eq!(
            with_no_portals(Some(OsStr::new("events:dnd"))),
            "events:dnd,no-portals"
        );
    }
}
