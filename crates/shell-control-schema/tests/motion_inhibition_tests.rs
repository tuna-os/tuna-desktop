//! The shell and the login screen animate by `motion_policy`, which must
//! honour the compositor's `TUNA_INHIBIT_ANIMATIONS` (#1542). One test in a
//! process of its own: it writes the environment.
#![cfg(feature = "gio")]

use tuna_shell_control::gsettings::motion_policy;
use tuna_shell_control::motion::inhibits_blur;
use tuna_shell_control::motion::{INHIBIT_ANIMATIONS_ENV, SLOWDOWN_ENV};
use tuna_shell_control::MotionLevel;

#[test]
fn the_compositors_inhibition_turns_the_clients_motion_off() {
    std::env::remove_var(SLOWDOWN_ENV);
    // No schema objects: GNOME's defaults, which animate.
    for (value, level) in [
        (None, MotionLevel::Full),
        (Some("0"), MotionLevel::Full),
        (Some("1"), MotionLevel::Off),
    ] {
        match value {
            Some(value) => std::env::set_var(INHIBIT_ANIMATIONS_ENV, value),
            None => std::env::remove_var(INHIBIT_ANIMATIONS_ENV),
        }
        assert_eq!(motion_policy(None, None).level, level, "{value:?}");
    }
}

#[test]
fn only_software_rendering_inhibits_blur_unless_forced() {
    for (software, force, inhibited) in [
        (false, None, false),
        (true, None, true),
        (true, Some("0"), true),
        (true, Some("1"), false),
    ] {
        assert_eq!(
            inhibits_blur(software, force),
            inhibited,
            "{software} {force:?}"
        );
    }
}
