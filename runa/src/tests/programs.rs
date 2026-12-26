use rune::Mods;

use super::*;
use crate::keyboard_shortcuts::{self, KeyboardShortcuts};
use crate::launcher::Do;
use crate::layout_mode::Layout;
use crate::session::Osd;
use crate::shortcuts_overlay::{self, Sources};
use crate::{keybindings, labels};

fn osd(level: Option<f32>, limit: f32, label: &str) -> Surface<Popup> {
    let s = Session {
        osd: Some(Osd {
            icon: "audio-volume-high-symbolic".into(),
            label: label.into(),
            spoken: "Volume".into(),
            level,
            limit,
            monitor: None,
        }),
        ..session()
    };
    popup(popups::osd_view, s)
}

#[test]
fn the_osd_says_what_it_is_about() {
    let read = osd(Some(0.5), 1.0, "").read();
    assert!(read.contains("Volume") && read.contains("status"), "{read}");
    // A label is drawn above the level, and one alone in the middle.
    osd(Some(1.25), 1.5, "Speakers").read();
    osd(None, 1.0, "English (US)").read();
}

#[test]
fn a_monitor_shows_its_number() {
    let make = |_, _| labels::label("2");
    let read = Surface::new(make, labels::view, (400.0, 160.0), session()).read();
    assert!(read.contains("\"2\""), "{read}");
}

/// GNOME's defaults, without any settings installed.
pub(super) fn shortcuts() -> Surface<KeyboardShortcuts> {
    let mut bindings = keybindings::bindings(None, None, None, None, false, &[]);
    bindings.extend(shortcuts_overlay::own_bindings(None));
    let all = shortcuts_overlay::entries(&Sources {
        bindings,
        ..Default::default()
    });
    let s = Session {
        shortcuts: Some(Same::new(all)),
        tours: true,
        ..session()
    };
    let make = |session, cmds| {
        let mut list = KeyboardShortcuts::new(cmds);
        list.set(session);
        list.shown = true;
        list
    };
    let mut list = Surface::new(make, keyboard_shortcuts::view, (1280.0, 800.0), s);
    list.runtime.update(KeyboardShortcuts::open);
    list.settle();
    list
}

#[test]
fn the_shortcuts_are_listed_by_category_with_their_keys() {
    let mut list = shortcuts();
    let read = list.read();
    for part in [
        "Keyboard Shortcuts",
        "Search shortcuts",
        "Categories",
        "tab",
    ] {
        assert!(read.contains(part), "{part} is missing from {read}");
    }
    assert!(!read.contains("Super+Shift+Page Up"));
    assert!(list.click("category-Workspaces").is_empty());
    let read = list.read();
    assert!(read.contains("Super+Shift+Page Up"), "{read}");
    // The arrows go through the categories while nothing is searched for.
    list.press(Key::Down);
    assert!(list.read().contains("Overview"));
}

#[test]
fn a_shortcut_is_found_by_its_keys() {
    let mut list = shortcuts();
    list.runtime
        .update(|k: &mut KeyboardShortcuts, _| k.edit = rune::TextEdit::new("alt f2"));
    list.settle();
    let read = list.read();
    assert!(
        read.contains("Alt+F2") && !read.contains("Alt+F4"),
        "{read}"
    );
    list.runtime
        .update(|k: &mut KeyboardShortcuts, _| k.edit = rune::TextEdit::new("zzzz"));
    list.settle();
    assert!(list.read().contains("No Results Found"));
}

#[test]
fn the_tours_are_below_the_shortcuts_and_a_search_finds_them() {
    let mut list = shortcuts();
    for (key, layout) in [
        ("tour-Windowed", Layout::Windowed),
        ("tour-Mosaic", Layout::Mosaic),
        ("tour-Scrolling", Layout::Scrolling),
    ] {
        let [_, y, _, height] = list.drawn(key).expect("a button");
        assert!(y + height <= 800.0, "{key} is cut off");
        assert_eq!(list.click(key), [Cmd::TourFromShortcuts(layout)]);
    }
    list.runtime
        .update(|k: &mut KeyboardShortcuts, _| k.edit = rune::TextEdit::new("mosaic tour"));
    list.settle();
    let read = list.read();
    assert!(read.contains("Mosaic Tour"), "{read}");
    assert!(read.contains("Choose Take the Mosaic Tour below"), "{read}");
}

#[test]
fn a_modifier_can_be_chosen_and_the_list_closed() {
    let mut list = shortcuts();
    assert!(list.click("modifier-Alt").is_empty());
    assert!(list.read().contains("Show shortcuts using Alt"));
    assert_eq!(list.click("close"), [Cmd::CloseShortcuts]);
    assert_eq!(list.press(Key::Escape), [Cmd::CloseShortcuts]);
}

#[test]
fn the_key_that_opens_the_list_closes_it() {
    let mut list = shortcuts();
    let mut press = |character: &str, mods| {
        let key = Key::Text(character.into());
        list.runtime.key(KeyEvent { key, mods });
        list.settle();
        list.commands()
    };
    let shift = Mods::SHIFT;
    assert_eq!(press("?", shift), []);
    assert_eq!(press("/", Mods::LOGO), []);
    let all = Mods {
        logo: true,
        ..shift
    };
    assert_eq!(press("?", all), [Cmd::CloseShortcuts]);
}

#[test]
fn a_program_can_empty_the_search() {
    let mut search = search();
    search
        .runtime
        .update(|s: &mut Search, _| s.edit = rune::TextEdit::new("calc"));
    let cleared = Arc::new(Session {
        search_clears: 1,
        ..session()
    });
    search
        .runtime
        .update(move |s: &mut Search, _| _ = s.set(cleared));
    search.settle();
    // What other programs look for ends with it.
    let stop = Cmd::Launcher(Do::Find(String::new()));
    assert_eq!(search.commands(), [Cmd::Searching(false), stop]);
}
