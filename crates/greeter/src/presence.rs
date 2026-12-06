//! gnome-session's presence going idle, as gnome-shell 51's screen shield
//! follows it at the login screen (`screenShield.js` `_onStatusChanged`):
//! every `StatusChanged` to idle first cancels the login dialog
//! (`_maybeCancelDialog` → `LoginDialog.cancel` → `AuthPrompt.cancel`).
//! The compositor draws the shield's fade itself (`login_screen_saver.rs`).

/// gnome-session (`gsm-presence.c`).
pub const NAME: &str = "org.gnome.SessionManager";
pub const PATH: &str = "/org/gnome/SessionManager/Presence";
pub const INTERFACE: &str = "org.gnome.SessionManager.Presence";
/// `GSM_PRESENCE_STATUS_IDLE` (`GnomeSession.PresenceStatus.IDLE`).
const IDLE: u32 = 3;

/// Whether a `StatusChanged` body says idle.
fn is_idle(parameters: &glib::Variant) -> bool {
    parameters.get::<(u32,)>() == Some((IDLE,))
}

/// Call `idle()` on every `StatusChanged` to idle while the
/// subscription lives.
pub fn watch(session: &gio::DBusConnection, idle: impl Fn() + 'static) -> gio::SignalSubscription {
    session.subscribe_to_signal(
        Some(NAME),
        Some(INTERFACE),
        Some("StatusChanged"),
        Some(PATH),
        None,
        gio::DBusSignalFlags::NONE,
        move |signal| {
            if is_idle(signal.parameters) {
                idle();
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use glib::prelude::*;

    #[test]
    fn only_the_idle_status_counts() {
        assert!(is_idle(&(3u32,).to_variant()));
        for status in [0u32, 1, 2] {
            assert!(!is_idle(&(status,).to_variant()), "status {status}");
        }
        assert!(
            !is_idle(&(3i32,).to_variant()),
            "not gnome-session's signature"
        );
    }
}
