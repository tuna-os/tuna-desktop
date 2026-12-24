//! The login screen's menus open as GNOME's BoxPointer (#501): a real
//! `GtkMenuButton`'s popover fades in, rises 6 px away from its arrow and
//! grows from 96% over 150 ms; Reduced Motion keeps the fade alone and
//! animations off shows the menu at once.
//!
//! Needs a display; without one it skips, unless `TUNA_REQUIRE_DISPLAY` is
//! set, as CI does under xvfb-run.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use gtk4 as gtk;
use gtk4::prelude::*;
use tuna_osk::boxpointer;
use tuna_shell_control::{MotionLevel, MotionPolicy};

thread_local! {
    static LINES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn record(line: &str) {
    LINES.with(|l| l.borrow_mut().push(line.to_owned()));
}

fn spin_until(done: impl Fn() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(10);
    while !done() {
        if Instant::now() > end {
            return false;
        }
        if !glib::MainContext::default().iteration(false) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    true
}

fn number(line: &str, key: &str) -> f64 {
    line.split(' ')
        .find_map(|word| word.strip_prefix(key)?.strip_prefix('='))
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| panic!("no {key} in {line:?}"))
}

/// Open `button`'s menu under `level` and return its trace.
fn open(button: &gtk::MenuButton, level: MotionLevel) -> Vec<String> {
    boxpointer::set_motion(MotionPolicy::new(level, 1.0));
    LINES.with(|l| l.borrow_mut().clear());
    button.popup();
    let landed = spin_until(|| {
        LINES.with(|l| {
            l.borrow()
                .iter()
                .any(|line| line.starts_with("settled") || line == "instant")
        })
    });
    let lines = LINES.with(|l| l.borrow().clone());
    assert!(landed, "{level:?}: the menu did not animate: {lines:?}");
    let popover = button.popover().expect("popover");
    assert!(popover.is_mapped());
    assert_eq!(popover.opacity(), 1.0, "{level:?} ends opaque");
    button.popdown();
    assert!(spin_until(|| !popover.is_mapped()));
    lines
}

fn frames(lines: &[String]) -> Vec<(f64, f64, f64)> {
    lines
        .iter()
        .filter(|l| l.starts_with("frame"))
        .map(|l| (number(l, "opacity"), number(l, "dy"), number(l, "scale")))
        .collect()
}

#[test]
fn login_screen_menus_open_as_boxpointers() {
    if gtk::init().is_err() {
        assert!(
            std::env::var_os("TUNA_REQUIRE_DISPLAY").is_none(),
            "TUNA_REQUIRE_DISPLAY is set but GTK found no display"
        );
        eprintln!("no display: skipped");
        return;
    }
    boxpointer::set_trace(record);
    let button = gtk::MenuButton::new();
    button.set_halign(gtk::Align::Center);
    button.set_valign(gtk::Align::Center);
    let popover = boxpointer::new_popover();
    popover.set_child(Some(&gtk::Label::new(Some("Suspend"))));
    button.set_popover(Some(&popover));
    let window = gtk::Window::new();
    window.set_default_size(400, 300);
    window.set_child(Some(&button));
    window.present();
    assert!(spin_until(|| button.is_mapped() && button.width() > 0));

    // Below its button the menu drops from above; above it, it rises from
    // below. Asked to open above a button at the screen's top edge, GTK
    // flips it below, and the motion follows where it stands.
    for (valign, direction, start) in [
        (
            gtk::Align::Center,
            gtk::ArrowType::Down,
            -boxpointer::MENU_RISE,
        ),
        (
            gtk::Align::Center,
            gtk::ArrowType::Up,
            boxpointer::MENU_RISE,
        ),
        (
            gtk::Align::Start,
            gtk::ArrowType::Up,
            -boxpointer::MENU_RISE,
        ),
    ] {
        button.set_valign(valign);
        // The new place is laid out before the menu opens.
        let top = valign == gtk::Align::Start;
        assert!(spin_until(|| {
            button
                .compute_bounds(&window)
                .is_some_and(|b| (b.y() < 50.0) == top && b.height() < 100.0)
        }));
        button.set_direction(direction);
        let lines = open(&button, MotionLevel::Full);
        let seen = frames(&lines);
        assert_eq!(seen.first(), Some(&(0.0, start, 0.96)), "{lines:?}");
        assert_eq!(seen.last(), Some(&(1.0, 0.0, 1.0)), "{lines:?}");
        assert!(seen.len() > 2, "no frames in between: {lines:?}");
        assert!(
            seen.windows(2)
                .all(|w| w[0].0 <= w[1].0 && w[0].1.abs() >= w[1].1.abs() && w[0].2 <= w[1].2),
            "not monotonic: {lines:?}"
        );
        let settled = lines.iter().find(|l| l.starts_with("settled")).unwrap();
        assert!(number(settled, "ms") >= boxpointer::MENU_MS, "{settled}");
    }

    let reduced = frames(&open(&button, MotionLevel::FadeOnly));
    assert_eq!(reduced.first().map(|f| f.0), Some(0.0));
    assert!(reduced.len() > 2 && reduced.iter().all(|f| f.1 == 0.0 && f.2 == 1.0));

    let off = open(&button, MotionLevel::Off);
    assert_eq!(frames(&off), [(1.0, 0.0, 1.0)]);
    assert!(off.iter().any(|l| l == "instant"));
}
