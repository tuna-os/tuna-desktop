//! The menus of scroll mode's two top-bar indicators: the values of one key as radio rows.

use adw::icon::symbolic;
use adw::shell;
use rune::*;

use crate::keyboard::menu_row;
use crate::panel::{Menu, MenuState};
use crate::session::Cmd;
use crate::strip_choices::Choices;
use crate::strip_focus_mode;
use crate::strip_position;
use crate::words::tr;

const WIDTH: f32 = 240.0;
const PADDING: f32 = 6.0;
const CAPTION_ROWS: f32 = 2.0;

pub fn key(menu: Menu) -> &'static str {
    match menu {
        Menu::NewWindows => "new-windows",
        _ => "focused-column",
    }
}

pub fn size(choices: &Choices) -> (f32, f32) {
    let rows = (choices.options.len() as f32 + CAPTION_ROWS) * shell::window_menu_row_height();
    let width = WIDTH * shell::look().text_scale.max(1.0);
    shell::menu_size((width, rows), PADDING)
}

pub fn position_view(m: &MenuState, cx: &mut Cx<MenuState>) -> El {
    view(&strip_position::CHOICES, m, cx)
}

pub fn focus_mode_view(m: &MenuState, cx: &mut Cx<MenuState>) -> El {
    view(&strip_focus_mode::CHOICES, m, cx)
}

fn caption(text: &str) -> El {
    row()
        .w_full()
        .h(shell::window_menu_row_height())
        .pl(12.0)
        .items_center()
        .child(shell::line(tr(text), shell::body()))
}

fn view(choices: &Choices, m: &MenuState, cx: &mut Cx<MenuState>) -> El {
    shell::focus_ring(cx);
    let current = m.session.strip_choices.get(choices.key);
    let rows = choices
        .options
        .iter()
        .enumerate()
        .map(|(i, (nick, label))| {
            let label = tr(label);
            let checked = current.is_some_and(|current| current == nick);
            let mark = match checked {
                true => symbolic("object-select-symbolic", 16.0, shell::tint(1.0)),
                false => el().w(16.0).h(16.0),
            };
            let item = menu_row(&format!("{}-{nick}", choices.key), &label)
                .role("menuitemradio")
                .checked(checked)
                .pl(12.0)
                .child(mark)
                .child(shell::line(label, shell::body()).a11y_hidden());
            let item = if i == 0 { m.first(item) } else { item };
            m.does(item, Cmd::StripChoice(choices.key, (*nick).into()))
        });
    let content = col()
        .w_full()
        .role("menu")
        .label(tr(choices.title))
        .directional_focus()
        .child(caption(choices.title))
        .children(rows)
        .child(caption(choices.shortcut_hint));
    m.unfolding(shell::menu(20.0, PADDING, content))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{menu, session};

    #[test]
    fn a_row_sets_its_value_of_the_key() {
        let mut s = session();
        s.strip_choices
            .insert(strip_position::KEY_POSITION, "right".into());
        let mut m = menu(position_view, s);
        let said = m.read();
        for name in [
            "New Windows Open",
            "Left",
            "Below",
            "Super+Shift+W cycles these",
        ] {
            assert!(said.contains(name), "{name} is not said");
        }
        assert_eq!(
            m.click("open-window-position-left"),
            [Cmd::StripChoice("open-window-position", "left".into())]
        );
    }

    #[test]
    fn the_focus_mode_menu_offers_its_own_values() {
        let mut m = menu(focus_mode_view, session());
        assert!(m.read().contains("Centered when too wide"));
        assert_eq!(
            m.click("center-focused-column-edge"),
            [Cmd::StripChoice("center-focused-column", "edge".into())]
        );
    }
}
