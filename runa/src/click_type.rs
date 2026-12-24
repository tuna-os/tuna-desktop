//! Clicking by letting the pointer rest: the top bar's menu that says which click comes next.

use std::cell::OnceCell;

use adw::icon::symbolic;
use adw::shell;
use gio::prelude::*;
use rune::*;
use tuna_shell_control::gsettings::{MOUSE_A11Y_SCHEMA, settings};

use crate::input_aid_rules::{CLICK_MODES, chooser_visible};
use crate::keyboard::menu_row;
use crate::panel::MenuState;
use crate::session::Cmd;
use crate::words::tr;

const WIDTH: f32 = 206.0;
const PADDING: f32 = 6.0;

thread_local! {
    static SETTINGS: OnceCell<Option<gio::Settings>> = const { OnceCell::new() };
}

fn with<T>(f: impl FnOnce(&gio::Settings) -> T) -> Option<T> {
    SETTINGS.with(|s| {
        s.get_or_init(|| settings(MOUSE_A11Y_SCHEMA))
            .as_ref()
            .map(f)
    })
}

/// Calls `changed` whenever the settings do, as long as this thread runs.
pub fn watch(changed: impl Fn() + 'static) {
    with(|s| s.connect_changed(None, move |_, _| changed()));
}

/// Whether the user picks the click in the top bar. The other way is to move the pointer.
pub fn chosen_in_the_bar() -> bool {
    with(|s| chooser_visible(s.boolean("dwell-click-enabled"), &s.string("dwell-mode")))
        == Some(true)
}

/// How big the menu's surface is.
pub fn size() -> (f32, f32) {
    let rows = CLICK_MODES.len() as f32 * shell::window_menu_row_height();
    let width = WIDTH * shell::look().text_scale.max(1.0);
    shell::menu_size((width, rows), PADDING)
}

pub fn view(m: &MenuState, cx: &mut Cx<MenuState>) -> El {
    shell::focus_ring(cx);
    let rows = CLICK_MODES
        .iter()
        .enumerate()
        .map(|(i, (click, label, icon))| {
            let label = tr(label);
            let row = menu_row(&format!("click-{i}"), &label)
                .role("menuitem")
                .pl(12.0)
                .child(symbolic(icon, 16.0, shell::tint(1.0)))
                .child(shell::line(label, shell::body()).a11y_hidden());
            let row = if i == 0 { m.first(row) } else { row };
            m.does(row, Cmd::ClickType(*click))
        });
    let content = col()
        .w_full()
        .role("menu")
        .label(tr("Dwell Click"))
        .directional_focus()
        .children(rows);
    m.unfolding(shell::menu(20.0, PADDING, content))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{menu, session};
    use tuna_shell_control::DwellClick;

    /// GNOME 51's menu, measured.
    fn gnome() -> serde_json::Value {
        let file = include_str!("../../tests/gnome-reference/pointer-a11y-reference.json");
        serde_json::from_str(file).expect("it is JSON")
    }

    #[test]
    fn the_menu_is_gnomes() {
        let gnome = gnome();
        let rows = gnome["chooser"]["rows"].as_array().expect("it has rows");
        let theirs = rows
            .iter()
            .map(|r| (r["label"].as_str(), r["icon"].as_str()));
        let ours = CLICK_MODES
            .iter()
            .map(|(_, label, icon)| (Some(*label), Some(*icon)));
        assert!(theirs.eq(ours));
        let rect = &gnome["chooser"]["menu_rect"];
        let around = 2.0 * shell::MENU_MARGIN;
        let (width, height) = size();
        assert_eq!(rect[2].as_f64(), Some(f64::from(width - around)));
        assert_eq!(rect[3].as_f64(), Some(f64::from(height - around)));
    }

    #[test]
    fn a_row_picks_its_click() {
        let mut m = menu(view, session());
        let said = m.read();
        for name in ["Single Click", "Double Click", "Drag", "Secondary Click"] {
            assert!(said.contains(name), "{name} is not said");
        }
        assert_eq!(m.click("click-3"), [Cmd::ClickType(DwellClick::Secondary)]);
        assert_eq!(m.click("click-0"), [Cmd::ClickType(DwellClick::Primary)]);
    }
}
