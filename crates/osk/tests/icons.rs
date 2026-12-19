//! A keyboard brings its own icons: in a process that never registers the
//! shell's icon resource (the greeter, GNOME Initial Setup's session),
//! creating a keyboard makes every icon its keys name resolve. The greeter
//! used to draw Shift, Backspace, Enter, Hide, Emoji and Language as
//! missing images.
//!
//! Needs a display; without one it skips, unless `TUNA_REQUIRE_DISPLAY` is
//! set, as CI does under xvfb-run.

use std::rc::Rc;

use gtk4 as gtk;
use tuna_osk::layout::Purpose;
use tuna_osk::model::Keyboard;
use tuna_osk::view::KeyboardView;

#[test]
fn a_keyboard_resolves_its_own_key_icons_without_the_shell() {
    if gtk::init().is_err() {
        assert!(
            std::env::var_os("TUNA_REQUIRE_DISPLAY").is_none(),
            "TUNA_REQUIRE_DISPLAY is set but GTK found no display"
        );
        eprintln!("no display: skipped");
        return;
    }
    tuna_osk::register_layouts();
    let display = gtk::gdk::Display::default().expect("display");
    let theme = gtk::IconTheme::for_display(&display);
    let ours = [
        "osk-shift-symbolic",
        "osk-caps-lock-symbolic",
        "osk-delete-symbolic",
        "osk-enter-symbolic",
        "osk-hide-symbolic",
        "osk-emoji-picker-symbolic",
        "osk-layout-symbolic",
        "ornament-dot-checked-symbolic",
    ];
    // Nothing else in this process adds them: they are not in the theme yet.
    assert!(
        !theme.has_icon("osk-shift-symbolic"),
        "the test's display already had the keyboard's icons"
    );
    let model = Keyboard::new("us", Purpose::Normal, 0).expect("us layout");
    let _view = KeyboardView::new(model, Rc::new(|_| {}), Rc::new(|| {}), None);
    let missing: Vec<_> = ours.iter().filter(|n| !theme.has_icon(n)).collect();
    assert!(missing.is_empty(), "unresolved keyboard icons: {missing:?}");
    // A second keyboard does not add the path twice.
    let model = Keyboard::new("us", Purpose::Normal, 0).expect("us layout");
    let _again = KeyboardView::new(model, Rc::new(|_| {}), Rc::new(|| {}), None);
    let paths = theme.resource_path();
    assert_eq!(
        paths
            .iter()
            .filter(|p| p.as_str() == "/org/tuna/Osk/icons")
            .count(),
        1
    );
}
