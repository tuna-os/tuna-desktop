//! What GNOME's pointer and keyboard accessibility shows and when, without
//! GTK: the click types and pie timer of hover click (dwellClick.js,
//! pointerA11yTimeout.js) and the wording of the keyboard aids' dialog
//! (kbdA11yDialog.js). `pointer_a11y` and `kbd_a11y` draw it, and Runa
//! includes this file too.

use std::time::Duration;

use tuna_shell_control::{DwellClick, KeyboardAid};

/// GNOME's pie timer is 60 px across.
pub const PIE_SIZE: i32 = 60;
/// The border around it.
pub const PIE_BORDER: f64 = 3.0;
/// Its success zoom-out.
pub const PIE_DONE_MS: u64 = 150;

/// GNOME's chooser entries: label and icon, in its menu order.
pub const CLICK_MODES: [(DwellClick, &str, &str); 4] = [
    (
        DwellClick::Primary,
        "Single Click",
        "pointer-primary-click-symbolic",
    ),
    (
        DwellClick::Double,
        "Double Click",
        "pointer-double-click-symbolic",
    ),
    (DwellClick::Drag, "Drag", "pointer-drag-symbolic"),
    (
        DwellClick::Secondary,
        "Secondary Click",
        "pointer-secondary-click-symbolic",
    ),
];

pub fn icon_of(click: DwellClick) -> &'static str {
    CLICK_MODES
        .iter()
        .find(|(c, _, _)| *c == click)
        .map(|(_, _, icon)| *icon)
        .unwrap_or("pointer-primary-click-symbolic")
}

/// The chooser shows only while hover click is on in `window` mode.
pub fn chooser_visible(enabled: bool, mode: &str) -> bool {
    enabled && mode == "window"
}

/// The pie's angle (0 to a full turn) `elapsed` into `duration`.
pub fn pie_angle(elapsed: Duration, duration: Duration) -> f64 {
    if duration.is_zero() {
        return std::f64::consts::TAU;
    }
    (elapsed.as_secs_f64() / duration.as_secs_f64()).clamp(0.0, 1.0) * std::f64::consts::TAU
}

/// The pie's opacity `elapsed` into `duration`: GNOME fades it in over
/// the first quarter (ease-in-quad).
pub fn pie_fade_in(elapsed: Duration, duration: Duration) -> f64 {
    let quarter = duration.as_secs_f64() / 4.0;
    if quarter <= 0.0 {
        return 1.0;
    }
    (elapsed.as_secs_f64() / quarter).min(1.0).powi(2)
}

/// The scale and opacity `elapsed` into the success zoom: the pie grows
/// to twice its size while it fades out (ease-out-quad).
pub fn pie_zoom(elapsed: Duration) -> (f64, f64) {
    let t = (elapsed.as_secs_f64() * 1000.0 / PIE_DONE_MS as f64).min(1.0);
    let eased = 1.0 - (1.0 - t) * (1.0 - t);
    (1.0 + eased, 1.0 - eased)
}

/// Along one axis, the margin of the surface (twice the pie) and the
/// pie's centre in it for a pointer at `at` on the output. The surface
/// never leaves the output's top or left edge, so near one the centre
/// moves in the surface instead and the edge clips the pie, as in GNOME.
pub fn pie_place(at: i32) -> (i32, f64) {
    ((at - PIE_SIZE).max(0), f64::from(at.min(PIE_SIZE)))
}

/// The setting an aid lives in.
pub fn key_of(aid: KeyboardAid) -> &'static str {
    match aid {
        KeyboardAid::StickyKeys => "stickykeys-enable",
        KeyboardAid::SlowKeys => "slowkeys-enable",
    }
}

/// GNOME's dialog wording: title, description, and the labels of the
/// keep-on and keep-off buttons.
pub fn dialog_text(
    aid: KeyboardAid,
    enabled: bool,
) -> (&'static str, &'static str, &'static str, &'static str) {
    let (on, off) = if enabled {
        ("Leave On", "Turn Off")
    } else {
        ("Turn On", "Leave Off")
    };
    let (title, description) = match (aid, enabled) {
        (KeyboardAid::SlowKeys, true) => (
            "Slow Keys Turned On",
            "You just held down the Shift key for 8 seconds. This is the shortcut for the Slow Keys feature, which affects the way your keyboard works.",
        ),
        (KeyboardAid::SlowKeys, false) => (
            "Slow Keys Turned Off",
            "You just held down the Shift key for 8 seconds. This is the shortcut for the Slow Keys feature, which affects the way your keyboard works.",
        ),
        (KeyboardAid::StickyKeys, true) => (
            "Sticky Keys Turned On",
            "You just pressed the Shift key 5 times in a row. This is the shortcut for the Sticky Keys feature, which affects the way your keyboard works.",
        ),
        (KeyboardAid::StickyKeys, false) => (
            "Sticky Keys Turned Off",
            "You just pressed two keys at once, or pressed the Shift key 5 times in a row. This turns off the Sticky Keys feature, which affects the way your keyboard works.",
        ),
    };
    (title, description, on, off)
}
