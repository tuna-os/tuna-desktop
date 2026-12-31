//! GNOME's idle and lock settings drive the compositor's idle lock (#63), in both shells.
//! Free of GTK, and of the shell's own types.

use std::rc::Rc;

use gio::prelude::*;
use tuna_shell_control::gsettings::{motion_policy, settings};

use super::logic;

/// Calls `send` with the idle time after which the session locks, in milliseconds and 0 for
/// never: now, and again on every change of the settings it comes from. It also writes the file
/// the compositor reads the blanking from.
pub fn follow(send: impl Fn(u64) + 'static) {
    let session = settings("org.gnome.desktop.session");
    let screensaver = settings("org.gnome.desktop.screensaver");
    let interface = settings("org.gnome.desktop.interface");
    let a11y = settings("org.gnome.desktop.a11y.interface");
    let lockdown = settings("org.gnome.desktop.lockdown");
    let all = [&session, &screensaver, &interface, &a11y, &lockdown].map(Clone::clone);
    let send: Rc<dyn Fn()> = Rc::new(move || {
        let idle = session.as_ref().map_or(300, |s| s.uint("idle-delay"));
        let (enabled, delay) = screensaver.as_ref().map_or((true, 0), |s| {
            (s.boolean("lock-enabled"), s.uint("lock-delay"))
        });
        // GNOME's idle shield is a fade: reduced motion keeps it,
        // and the slow-down factor stretches it (screenShield.js).
        let fade_ms = motion_policy(interface.as_ref(), a11y.as_ref())
            .adjust_ms(logic::IDLE_FADE_MS as f64)
            .round() as u64;
        // Administrative lockdown (#357): a disabled lock screen
        // never locks on idle (the compositor backstops this
        // mapping by denying `Lock` and idle engagement itself).
        let denied = lockdown.as_ref().is_some_and(|s| {
            let key = "disable-lock-screen";
            s.settings_schema()
                .is_some_and(|schema| schema.has_key(key))
                && s.boolean(key)
        });
        let ms = match denied {
            true => 0,
            false => logic::idle_lock_ms(idle, enabled, delay, fade_ms),
        };
        if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
            let dir = std::path::PathBuf::from(dir);
            let temporary = dir.join(".tuna-idle-blank.tmp");
            let policy = format!("{}\n{}\n", u64::from(idle) * 1000, fade_ms);
            if std::fs::write(&temporary, policy).is_ok() {
                let _ = std::fs::rename(temporary, dir.join("tuna-idle-blank"));
            }
        }
        send(ms);
    });
    send();
    for settings in all.into_iter().flatten() {
        let send = send.clone();
        settings.connect_changed(None, move |_, _| send());
        // Keep the settings object (and its signal) alive.
        std::mem::forget(settings);
    }
}
