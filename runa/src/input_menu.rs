//! The menu of the bar's keyboard button: the input sources, one of which is in use.

use adw::shell;
use rune::*;

use crate::engine_menu;
use crate::input::Request;
use crate::keyboard::{plain_row, source_row};
use crate::panel::MenuState;
use crate::services::Ask;
use crate::session::{Cmd, Session};
use crate::words::tr;

const WIDTH: f32 = 280.0;
const PADDING: f32 = 6.0;

pub fn size(s: &Session, open: Option<&str>) -> (f32, f32) {
    let rows = s.input.sources.len() + 2;
    let height = rows as f32 * shell::window_menu_row_height()
        + shell::WINDOW_MENU_LINE
        + engine_menu::height(&s.input.engine, open);
    shell::menu_size((WIDTH, height), PADDING)
}

pub fn view(m: &MenuState, cx: &mut Cx<MenuState>) -> El {
    shell::focus_ring(cx);
    let sources = m.session.input.sources.iter().enumerate();
    let rows = sources.map(|(i, source)| {
        let key = format!("source-{i}");
        let row = source_row(&key, &source.name, Some(&source.short), source.current);
        m.does(row, Cmd::Input(Request::Choose(i)))
    });
    let layout = plain_row("show-layout", &tr("Show Keyboard Layout"));
    let settings = plain_row("keyboard-settings", &tr("Keyboard Settings"));
    let content = col()
        .w_full()
        .role("menu")
        .label(tr("Keyboard"))
        .children(rows)
        .children(engine_menu::rows(m))
        .child(shell::window_menu_line())
        .child(m.does(layout, Cmd::Input(Request::ShowLayout)))
        .child(m.does(settings, Cmd::Ask(Ask::Settings("keyboard"))));
    m.unfolding(shell::menu(20.0, PADDING, content))
}
