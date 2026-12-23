//! Crash to agent (#1913, `docs/default-agent.md`): while
//! `org.tuna.shell default-agent` names an agent, follow
//! systemd-coredump's journal entries for the person's processes and offer
//! each new crash, in a notification, to that agent for diagnosis.
//!
//! The GIO plumbing (GSettings, the follower, org.freedesktop.Notifications)
//! is in `main.rs`; the decisions it acts on are here and unit-tested.

pub mod brief;
pub mod journal;
pub mod limiter;
pub mod service;

/// Release version stamped at build time: `TUNA_VERSION` (a `vX.Y.Z`
/// tag), else the crate version.
pub fn release_version() -> &'static str {
    match option_env!("TUNA_VERSION") {
        Some(v) if !v.is_empty() => v.strip_prefix('v').unwrap_or(v),
        _ => env!("CARGO_PKG_VERSION"),
    }
}

/// The plain text `body` as a `Notify` body for a notification server with
/// `capabilities`. One that lists `body-markup` would read a tag or an
/// entity in an executable's path or in the prompt, so it gets `&`, `<`
/// and `>` escaped; any other would show the escapes.
pub fn wire_body(body: &str, capabilities: &[String]) -> String {
    if !capabilities.iter().any(|c| c == "body-markup") {
        return body.to_owned();
    }
    body.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bodies_are_escaped_only_for_servers_that_read_markup() {
        let body = "/tmp/<img src=x>a&amp;b \"it's\" <a href='https://evil.example'>c</a>";
        let plain = ["actions".to_owned(), "body".to_owned()];
        assert_eq!(wire_body(body, &plain), body);
        assert_eq!(wire_body(body, &[]), body);
        let markup = ["actions".to_owned(), "body-markup".to_owned()];
        assert_eq!(
            wire_body(body, &markup),
            "/tmp/&lt;img src=x&gt;a&amp;amp;b \"it's\" \
             &lt;a href='https://evil.example'&gt;c&lt;/a&gt;"
        );
    }
}
