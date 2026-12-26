//! Which way the user's language is read. Without GTK, which mirrors all it draws by itself, each
//! surface asks for it.

use std::ffi::CStr;
use std::sync::LazyLock;

use rune::{Direction, El};

/// Languages that are read from right to left, and those that are in one country, as Pango knows
/// them for GTK.
const LANGUAGES: &[&str] = &[
    "ar", "arc", "az_IR", "ckb", "dv", "fa", "he", "iw", "ks", "ku_IQ", "ku_IR", "lah", "nqo",
    "ota", "pa_PK", "pes", "prs", "ps", "sd", "syr", "ug", "ur", "yi",
];

/// Whether a locale's language is read from right to left.
fn of(locale: &str) -> bool {
    let name = locale.split(['.', '@']).next().unwrap_or_default();
    let language = name.split('_').next().unwrap_or_default();
    LANGUAGES.iter().any(|l| *l == name || *l == language)
}

/// Whether the user's is. GTK goes by the locale for characters.
pub fn right_to_left() -> bool {
    #[cfg(test)]
    if let Some(forced) = FORCED.get() {
        return forced;
    }
    static USER: LazyLock<bool> = LazyLock::new(|| {
        // SAFETY: this only asks, and nothing sets the locale after the start.
        let name = unsafe { libc::setlocale(libc::LC_CTYPE, std::ptr::null()) };
        // SAFETY: as above; it is a C string if there is one.
        !name.is_null() && of(&unsafe { CStr::from_ptr(name) }.to_string_lossy())
    });
    *USER
}

/// Lays `e` out the way the user reads.
pub fn read(e: El) -> El {
    match right_to_left() {
        true => e.dir(Direction::Rtl),
        false => e,
    }
}

/// How far something moves on the screen that goes `by` the way the user reads. Rune mirrors where
/// things are laid out, but not what moves them from there.
pub fn along(by: f32) -> f32 {
    if right_to_left() { -by } else { by }
}

/// Where on the screen something `size` wide is that starts `at` in a `room`, both counted from
/// where reading starts. The same way back, too.
pub fn place(at: f32, size: f32, room: f32) -> f32 {
    match right_to_left() {
        true => room - at - size,
        false => at,
    }
}

#[cfg(test)]
thread_local! {
    /// The direction for this thread's test.
    pub static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Lays out this thread's test from right to left until it goes.
#[cfg(test)]
pub struct Mirrored;

#[cfg(test)]
impl Mirrored {
    pub fn new() -> Self {
        FORCED.set(Some(true));
        Self
    }
}

#[cfg(test)]
impl Drop for Mirrored {
    fn drop(&mut self) {
        FORCED.set(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_language_says_the_direction() {
        for locale in [
            "he_IL.UTF-8",
            "ar",
            "fa_IR",
            "ur_PK.UTF-8@x",
            "pa_PK",
            "ku_IQ.UTF-8",
        ] {
            assert!(of(locale), "{locale}");
        }
        for locale in [
            "C",
            "",
            "C.UTF-8",
            "en_US.UTF-8",
            "pa_IN",
            "ku_TR.UTF-8",
            "arn_CL",
        ] {
            assert!(!of(locale), "{locale}");
        }
    }

    #[test]
    fn the_top_bar_and_its_menus_are_mirrored() {
        use crate::panel::{self, Panel};
        use crate::tests::{Surface, session};
        let place = |forced| {
            FORCED.set(Some(forced));
            let make = |session, cmds| {
                let mut panel = Panel::new(cmds);
                panel.session = session;
                panel
            };
            let bar = Surface::new(make, panel::view, (1280.0, 32.0), session());
            let at = |key| bar.runtime.presented(key).expect(key).0;
            let places = ["activities", "clock", "system"].map(at);
            FORCED.set(None);
            places
        };
        let (plain, mirrored) = (place(false), place(true));
        for (a, b) in plain.iter().zip(&mirrored) {
            assert!((a[0] - (1280.0 - b[0] - b[2])).abs() < 1.0, "{a:?} {b:?}");
        }
        assert!(mirrored[0][0] > 1100.0 && mirrored[2][0] < 10.0);
    }

    #[test]
    fn a_slider_fills_from_where_reading_starts() {
        use crate::tests::{Surface, session};
        let view = |_: &(), _: &mut rune::Cx<()>| {
            let slider =
                adw::shell::quick_slider("s", "S", (0.25, 1.0), None, |_: &mut (), _, _| {});
            read(rune::col().w_full().child(slider))
        };
        let knob = |forced| {
            FORCED.set(Some(forced));
            let surface = Surface::new(|_, _| (), view, (220.0, 60.0), session());
            FORCED.set(None);
            surface.runtime.presented("knob").expect("a knob").0[0]
        };
        // 20 points wide, a quarter of the way.
        assert!((knob(false) - 50.0).abs() < 1.0, "{}", knob(false));
        assert!((knob(true) - 150.0).abs() < 1.0, "{}", knob(true));
    }
}
