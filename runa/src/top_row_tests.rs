use super::*;
use crate::session::{Battery, PowerAction};
use crate::tests::{Surface, app, session, sized_menu};
use adw::shell::Look;

const BUTTONS: [&str; 5] = ["battery", "screenshot", "settings", "lock", "power"];

fn with_battery(battery: Option<Battery>) -> Session {
    Session {
        battery,
        power: vec![PowerAction::Suspend],
        screen: (1920.0, 1080.0),
        apps: crate::session::Same::new(vec![app(GNOME_SETTINGS, "Settings")]),
        ..session()
    }
}

fn menu_with(battery: Option<Battery>) -> Surface<MenuState> {
    let s = with_battery(battery);
    let size = system_size(&s, None, &Default::default(), false);
    let mut menu = sized_menu(system_menu, s, size);
    menu.settle();
    menu
}

fn battery(title: &str) -> Battery {
    Battery {
        percent: 92,
        icon: "battery-full-symbolic".into(),
        title: title.into(),
        ..Battery::default()
    }
}

fn outside(menu: &Surface<MenuState>, width: f32, keys: &[&str]) -> Vec<String> {
    let edge = shell::MENU_MARGIN + shell::QUICK_PADDING + 1.0;
    let mut clipped = Vec::new();
    for key in keys {
        let [x, _, w, _] = menu.drawn(key).unwrap_or_else(|| panic!("no {key}"));
        if x < edge - 0.5 || x + w > width - edge + 0.5 {
            clipped.push(format!("{key} at {x}+{w} of {width}"));
        }
    }
    clipped
}

#[test]
fn every_button_of_the_top_row_is_inside_the_menu() {
    let long = "92% — Charging, 1 hour 23 minutes until full";
    for scale in [1.0, 1.5] {
        shell::set_look(Look {
            text_scale: scale,
            ..Look::default()
        });
        set_text_scaling(scale);
        for title in ["92%", long] {
            let s = with_battery(Some(battery(title)));
            let width = system_size(&s, None, &Default::default(), false).0;
            let menu = menu_with(s.battery.clone());
            let clipped = outside(&menu, width, &BUTTONS);
            assert!(clipped.is_empty(), "{title:?} at {scale}: {clipped:?}");
        }
        let width = system_size(&with_battery(None), None, &Default::default(), false).0;
        let menu = menu_with(None);
        let clipped = outside(&menu, width, &BUTTONS[1..]);
        assert!(clipped.is_empty(), "no battery at {scale}: {clipped:?}");
    }
    shell::set_look(Look::default());
    set_text_scaling(1.0);
}
