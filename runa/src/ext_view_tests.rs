use super::*;
use crate::ext::tests::{drawn, indicator, panel_menu, toggle};
use crate::panel;
use crate::session::Battery;
use crate::tests::{Surface, menu as open_menu, session};
use tuna_extension::protocol::{IndicatorArea, PanelBox};

fn with(kind: MenuItemKind, id: &str, label: &str) -> MenuItem {
    MenuItem {
        kind,
        ..MenuItem::action(id, label)
    }
}

/// One of each kind of row.
fn all_rows() -> Vec<MenuItem> {
    let gauge = MenuItem {
        value: 60,
        detail: "60%".into(),
        ..with(MenuItemKind::Gauge, "left", "Left")
    };
    let within = |parent: &str, item: MenuItem| MenuItem {
        parent: parent.into(),
        ..item
    };
    let copy = MenuItem {
        copy: "100.64.0.1".into(),
        ..MenuItem::action("copy", "Copy Address")
    };
    vec![
        with(MenuItemKind::Header, "", "Devices"),
        copy,
        MenuItem {
            checked: true,
            ..with(MenuItemKind::Check, "check", "Accept Routes")
        },
        with(MenuItemKind::Radio, "radio", "None"),
        MenuItem::switch("switch", "Conversation", true).with_subtitle("Lowers the sound"),
        with(MenuItemKind::Separator, "", ""),
        MenuItem::progress("progress", "photo.jpg", Some(0.4)),
        with(MenuItemKind::Submenu, "land", "Canada"),
        within("land", with(MenuItemKind::Submenu, "town", "Toronto")),
        within("town", MenuItem::action("node", "ca-tor-1")),
        MenuItem {
            value: 30,
            ..with(MenuItemKind::Slider, "slider", "Focus")
        },
        with(MenuItemKind::Segment, "off", "Off"),
        MenuItem {
            checked: true,
            ..with(MenuItemKind::Segment, "on", "Transparency")
        },
        gauge,
        MenuItem {
            sensitive: false,
            ..MenuItem::action("grey", "Not Now")
        },
    ]
}

fn opened(items: Vec<MenuItem>) -> (u64, Surface<MenuState>) {
    let extensions = drawn(vec![("menu", panel_menu(None, items))]);
    let n = extensions.items[0].n;
    let s = Session {
        extensions,
        ..session()
    };
    let mut menu = open_menu(menu, s);
    menu.runtime.state.ext.of = Some(n);
    menu.runtime.update(|_, _| ());
    menu.settle();
    (n, menu)
}

#[test]
fn every_kind_of_row_is_there_and_says_what_it_is() {
    let (_, menu) = opened(all_rows());
    let read = menu.read();
    for part in [
        "Devices",
        "Copy Address",
        "Accept Routes",
        "Conversation",
        "Lowers the sound",
        "photo.jpg",
        "Canada",
        "Focus",
        "Transparency",
        "Left, 60%",
        "Not Now",
    ] {
        assert!(read.contains(part), "{part} is missing from {read}");
    }
    assert!(!read.contains("Toronto"), "the submenu is closed");
}

#[test]
fn rows_send_their_names_and_nothing_else_does() {
    let (n, mut menu) = opened(all_rows());
    let key = |row: &str| format!("extension-{n}-{row}");
    let row = |row: &str| [Cmd::Extension(Does::Row(n, row.into()))];
    for name in ["check", "radio", "switch", "off", "on"] {
        assert_eq!(menu.click(&key(name)), row(name));
    }
    for still in ["grey", "progress"] {
        assert_eq!(menu.click(&key(still)), []);
    }
    assert_eq!(menu.click(&key("land")), []);
    assert_eq!(menu.click(&key("town")), []);
    assert_eq!(menu.click(&key("node")), row("node"));
    assert_eq!(menu.click(&key("land")), []);
    assert!(menu.runtime.find(&key("node")).is_none());
}

#[test]
fn only_a_chosen_row_is_copied() {
    let (n, mut menu) = opened(all_rows());
    menu.click(&format!("extension-{n}-check"));
    assert!(menu.runtime.take_copy_request().is_none());
    menu.click(&format!("extension-{n}-copy"));
    let copied = menu.runtime.take_copy_request().expect("it is copied");
    assert_eq!(copied.content().text(), "100.64.0.1");
}

#[test]
fn what_cant_be_reached_cant_be_pressed() {
    let (n, mut menu) = opened(all_rows());
    let mut s = (*menu.runtime.state.session).clone();
    let mut item = (*s.extensions.items[0]).clone();
    item.sensitive = false;
    s.extensions = crate::session::Same::new(crate::ext::Shown {
        items: vec![Arc::new(item)],
        power: None,
    });
    menu.runtime.state.session = Arc::new(s);
    menu.runtime.update(|_, _| ());
    menu.settle();
    for row in ["check", "switch", "on", "land"] {
        assert_eq!(menu.click(&format!("extension-{n}-{row}")), []);
    }
}

#[test]
fn a_menu_is_as_high_as_its_rows() {
    let extensions = drawn(vec![("menu", panel_menu(None, all_rows()))]);
    let n = extensions.items[0].n;
    let s = Session {
        extensions,
        ..session()
    };
    let closed = size(&s, n, &Open::new());
    let open = Open::from([(n, "land".into())]);
    let row = shell::quick_row_height();
    assert_eq!(size(&s, n, &open).1, closed.1 + row);
    // Inside of one that is closed nothing shows.
    let inner = Open::from([(n, "town".into())]);
    assert_eq!(size(&s, n, &inner), closed);
    let low = Session {
        screen: (1280.0, 200.0),
        ..s
    };
    assert_eq!(size(&low, n, &open).1, 200.0 - shell::panel_height());
}

#[test]
fn the_top_bar_has_their_buttons() {
    let extensions = drawn(vec![
        ("press", indicator(IndicatorArea::Panel, "a", "3 files")),
        ("menu", panel_menu(Some((PanelBox::Left, 0)), all_rows())),
    ]);
    let (press, menu) = (extensions.items[0].n, extensions.items[1].n);
    let s = Session {
        extensions,
        ..session()
    };
    let make = |session, cmds| {
        let mut panel = Panel::new(cmds);
        panel.session = session;
        panel
    };
    let mut bar = Surface::new(make, panel::view, (1280.0, 32.0), s);
    let read = bar.read();
    assert!(read.contains("3 files") && read.contains("Commands"));
    let told = bar.all_commands();
    let told = told.iter().find_map(|c| match c {
        Cmd::ActivitiesAt(start, width) => Some((*start, *width)),
        _ => None,
    });
    let (start, width) = told.expect("the compositor hears where Activities is");
    assert!(start > 20 && width > 20, "it is after the menu: {start}");
    let at = |key: &str| bar.runtime.find(key).map(|(x, _)| x).unwrap();
    assert!(at(&format!("extension-{menu}")) < at("activities"));
    assert!(at(&format!("extension-{press}")) < at("system"));
    let key = format!("extension-{press}");
    assert_eq!(bar.click(&key), [Cmd::Extension(Does::Press(press, false))]);
}

#[test]
fn a_toggle_and_its_menu_are_in_quick_settings() {
    let extensions = drawn(vec![
        ("vpn", toggle("Tailscale", true, all_rows())),
        ("plain", toggle("Plain", false, vec![])),
    ]);
    let (vpn, plain) = (extensions.items[0].n, extensions.items[1].n);
    let s = Session {
        extensions,
        ..session()
    };
    let mut menu = open_menu(panel::system_menu, s);
    let press = |n, on| [Cmd::Extension(Does::Press(n, on))];
    assert_eq!(menu.click(&format!("extension-{vpn}")), press(vpn, false));
    assert_eq!(
        menu.click(&format!("extension-{plain}")),
        press(plain, true)
    );
    assert!(!menu.read().contains("Accept Routes"));
    menu.click(&format!("extension-{vpn}-menu"));
    let row = format!("extension-{vpn}-check");
    let chosen = [Cmd::Extension(Does::Row(vpn, "check".into()))];
    assert_eq!(menu.click(&row), chosen);
    assert!(menu.runtime.find(&row).is_some(), "it stays open");
}

#[test]
fn toggles_of_extensions_can_be_hidden_and_moved() {
    let extensions = drawn(vec![("vpn", toggle("Tailscale", true, vec![]))]);
    let n = extensions.items[0].n;
    let mut s = Session {
        extensions,
        ..session()
    };
    s.tiles.editable = true;
    let mut menu = open_menu(panel::system_menu, s);
    assert!(menu.runtime.find(&format!("extension-{n}")).is_some());
    let tile = format!("extension-{n}");
    menu.runtime.update(|_, tx| tx.focus(tile, true));
    menu.runtime.key(rune::edit::KeyEvent {
        key: rune::edit::Key::ContextMenu,
        mods: Default::default(),
    });
    menu.settle();
    let mut hidden = s_tiles();
    hidden.hidden = vec!["extension:a:vpn".into()];
    assert_eq!(menu.click("hide-tile"), [Cmd::ArrangeTiles(hidden)]);
    assert!(menu.runtime.find(&format!("extension-{n}")).is_none());
}

fn s_tiles() -> crate::tiles::Tiles {
    crate::tiles::Tiles {
        editable: true,
        ..Default::default()
    }
}

fn quick_settings(badge: Option<Badge>, battery: Option<Battery>) -> Surface<MenuState> {
    let power = Some(Claim {
        extension_id: "a".into(),
        extension_name: "Charge Limit".into(),
        enabled_seq: 1,
        tone: Tone::Warning,
        badge,
    });
    let extensions = crate::ext::Shown {
        items: Vec::new(),
        power,
    };
    let s = Session {
        extensions: crate::session::Same::new(extensions),
        battery,
        power: vec![crate::session::PowerAction::Suspend],
        ..session()
    };
    open_menu(panel::system_menu, s)
}

#[test]
fn a_mark_says_whose_it_is() {
    for battery in [None, Some(Battery::default())] {
        let read = quick_settings(Some(Badge::Count(3)), battery).read();
        let marks = read.matches("marked by Charge Limit, count 3").count();
        assert_eq!(marks, 1, "{read}");
    }
}

#[test]
fn a_number_has_room_of_its_own() {
    let lock = |badge| {
        let menu = quick_settings(badge, None);
        menu.runtime.find("lock").expect("it is there").0
    };
    let plain = lock(None);
    assert_eq!(lock(Some(Badge::Dot)), plain);
    assert!(lock(Some(Badge::Count(3))) < plain - 10.0);
    assert!(lock(Some(Badge::Count(42))) < lock(Some(Badge::Count(3))));
}

#[test]
fn rings_are_as_full_as_the_batteries() {
    assert_eq!(arc_path(25), "M24 3A21 21 0 0 1 45.000 24.000");
    assert_eq!(arc_path(75), "M24 3A21 21 0 1 1 3.000 24.000");
}

#[test]
fn a_tone_is_said_too() {
    let mut toggle = toggle("Updates", true, vec![]);
    let mut button = panel_menu(None, all_rows());
    if let Contribution::Toggle { tone, .. } | Contribution::PanelMenu { tone, .. } = &mut toggle {
        *tone = IconTone::Error;
    }
    if let Contribution::Toggle { tone, .. } | Contribution::PanelMenu { tone, .. } = &mut button {
        *tone = IconTone::Warning;
    }
    let s = Session {
        extensions: drawn(vec![("t", toggle), ("b", button)]),
        ..session()
    };
    let read = open_menu(panel::system_menu, s.clone()).read();
    assert!(read.contains("Connected, error"), "{read}");
    let make = |session, cmds| {
        let mut panel = Panel::new(cmds);
        panel.session = session;
        panel
    };
    let read = Surface::new(make, panel::view, (1280.0, 32.0), s).read();
    assert!(read.contains("warning"), "{read}");
}

#[test]
fn a_menu_is_mirrored_for_languages_read_from_the_right() {
    let places = || {
        let (n, menu) = opened(all_rows());
        let at = |row: &str| {
            let key = format!("extension-{n}-{row}");
            menu.runtime.presented(&key).expect("a row").0
        };
        ["off", "on", "land"].map(at)
    };
    let plain = places();
    let _mirrored = crate::direction::Mirrored::new();
    let mirrored = places();
    let width = 2.0 * plain[2][0] + plain[2][2];
    for (a, b) in plain.iter().zip(&mirrored) {
        assert!((a[0] - (width - b[0] - b[2])).abs() < 1.0, "{a:?} {b:?}");
    }
    assert!(plain[0][0] < plain[1][0]);
}
