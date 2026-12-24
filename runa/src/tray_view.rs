//! The buttons of the tray and the menus that open from them. See [`crate::tray`] for where they
//! come from.

use adw::shell;
use rune::edit::{Key, KeyEvent};
use rune::*;

use crate::keynav::{self, Way};
use crate::panel::{MenuState, Panel};
use crate::session::{Cmd, Session};
use crate::tray::{Mark, TrayAsk, TrayItem, TrayRow};

const PADDING: f32 = 6.0;
const NARROWEST: f32 = 210.0;
const WIDEST: f32 = 420.0;
const ICON: f32 = 16.0;

pub fn item(s: &Session, id: u64) -> Option<&TrayItem> {
    s.tray.iter().find(|i| i.id == id)
}

/// The numbers of the rows on the way to an open submenu.
pub fn steps(open: Option<&str>) -> Vec<i32> {
    let open = open.unwrap_or_default().split('/');
    open.filter_map(|id| id.parse().ok()).collect()
}

/// The submenu that is open after its row `path` was pressed: this one, or what it is in when it
/// was open.
pub fn pressed(open: Option<&str>, path: &str) -> Option<String> {
    let within = |open: &str| open == path || open.starts_with(&format!("{path}/"));
    match open.is_some_and(within) {
        true => path.rsplit_once('/').map(|(up, _)| up.to_owned()),
        false => Some(path.to_owned()),
    }
}

/// The first row that the keyboard can go to in the submenu `path`.
fn first_in(rows: &[TrayRow], path: &str) -> Option<String> {
    let mut rows = rows;
    for id in steps(Some(path)) {
        rows = rows.iter().find(|r| r.id == id)?.rows.as_deref()?;
    }
    let first = rows.iter().find(|r| r.enabled && !r.separator)?;
    Some(format!("{path}/{}", first.id))
}

/// GNOME's keys on the row `path`: Right opens its submenu and goes in, Left goes back to the row
/// of the submenu it is in, which closes.
fn key(m: &mut MenuState, path: &str, key: &KeyEvent, tx: &mut Tx) -> bool {
    let rows = m.tray.and_then(|id| item(&m.session, id));
    let rows = rows.map_or(&[][..], |i| &i.menu);
    if key.key == Key::Left {
        let Some((up, _)) = path.rsplit_once('/') else {
            return false;
        };
        m.unfold(up);
        tx.focus(row_key(up), true);
        return true;
    }
    if keynav::way(key) != Some(Way::Right) || !has_rows(rows, path) {
        return false;
    }
    let first = first_in(rows, path);
    if !steps(m.unfolded.as_deref()).starts_with(&steps(Some(path))) {
        m.unfold(path);
    }
    if let Some(first) = first {
        tx.focus_when_shown(row_key(&first), true);
    }
    true
}

fn has_rows(rows: &[TrayRow], path: &str) -> bool {
    let (up, id) = path.rsplit_once('/').unwrap_or(("", path));
    let mut rows = rows;
    for step in steps(Some(up)) {
        match rows.iter().find(|r| r.id == step) {
            Some(TrayRow {
                rows: Some(below), ..
            }) => rows = below,
            _ => return false,
        }
    }
    let row = rows.iter().find(|r| r.id.to_string() == id);
    row.is_some_and(|r| r.rows.is_some())
}

/// The key of a row's element, which has no room for the slashes of its path.
fn row_key(path: &str) -> String {
    format!("row-{}", path.replace('/', "-"))
}

struct Shown<'a> {
    row: &'a TrayRow,
    path: String,
    open: bool,
    depth: usize,
}

/// The rows to draw, with those of the open submenus below theirs.
fn shown<'a>(rows: &'a [TrayRow], open: &[i32], path: &str, depth: usize) -> Vec<Shown<'a>> {
    let mut all = Vec::new();
    for row in rows {
        let path = match path {
            "" => row.id.to_string(),
            path => format!("{path}/{}", row.id),
        };
        let unfolded = row.rows.as_ref().filter(|_| open.first() == Some(&row.id));
        let below = unfolded.map(|rows| shown(rows, &open[1..], &path, depth + 1));
        all.push(Shown {
            row,
            path,
            open: below.is_some(),
            depth,
        });
        all.extend(below.into_iter().flatten());
    }
    all
}

/// About how wide the words are. There is no way to measure them here, and the menu's surface has
/// to have its size before anything is drawn on it.
fn width(words: &str) -> f32 {
    let wide = |c: char| if c.is_ascii() { 7.6 } else { 14.5 };
    words.chars().map(wide).sum::<f32>() * shell::look().text_scale
}

pub fn size(s: &Session, id: u64, open: Option<&str>) -> (f32, f32) {
    let rows = item(s, id).map_or(&[][..], |i| &i.menu);
    let (mut widest, mut height) = (NARROWEST, 0.0);
    for r in shown(rows, &steps(open), "", 0) {
        height += match r.row.separator {
            true => shell::WINDOW_MENU_LINE,
            false => shell::window_menu_row_height(),
        };
        let more = match (&r.row.rows, r.row.icon.is_some()) {
            (None, false) => 0.0,
            _ => ICON + 18.0,
        };
        // The room for its mark, and the paddings.
        widest = (52.0 + width(&r.row.label) + more).max(widest);
    }
    let (width, height) = shell::menu_size((widest.min(WIDEST), height), PADDING);
    (width, height.min(s.screen.1 - shell::panel_height()))
}

/// What a program hears of the wheel: whole steps, or of a touchpad 10 points for each, as from GTK.
fn wheel_steps(by: f32, precise: bool) -> i32 {
    match precise {
        true => (-by / 10.0).floor() as i32,
        false if by == 0.0 => 0,
        false => -by.signum() as i32,
    }
}

/// The buttons in the top bar.
pub fn buttons(p: &Panel) -> impl Iterator<Item = El> {
    p.session.tray.iter().map(|item| {
        let id = item.id;
        let open = p.tray_open(id);
        let mut button = shell::panel_button(&format!("tray-{id}"), &item.name, 12.0, open)
            .mr(7.0)
            .on_layout(move |p: &mut Panel, at| p.tray_moved(id, at))
            .on_press(move |p: &mut Panel, tx: &mut Tx| p.tray_pressed(id, tx))
            .on_double_press(move |p: &mut Panel, _: &mut Tx| p.tray_twice(id))
            .on_wheel(move |p: &mut Panel, wheel, _| {
                for (by, across) in [(wheel.dx, true), (wheel.dy, false)] {
                    let by = wheel_steps(by, wheel.precise);
                    if by != 0 {
                        p.cmds.send(Cmd::Tray(TrayAsk::Scroll(id, by, across)));
                    }
                }
                true
            })
            .on_middle_press(move |p: &mut Panel, _: &mut Tx| p.tray_second(id))
            .on_secondary_press_local(move |p: &mut Panel, _, tx: &mut Tx| p.tray_menu(id, tx));
        if !item.menu.is_empty() {
            button = button.role("menu").expanded(open);
        }
        if !item.tooltip.is_empty() && !open {
            button = button.help(item.tooltip.clone());
        }
        button = match &*item.icon {
            Some(icon) => button.child(el().size(ICON, ICON).pixels(icon).a11y_hidden()),
            None => button.child(shell::panel_icon("application-x-executable-symbolic").mx(0.0)),
        };
        match item.label.is_empty() {
            true => button,
            false => button.child(shell::panel_text(item.label.clone()).ml(6.0)),
        }
    })
}

/// The menu of the item that [`MenuState::tray`] names.
pub fn view(m: &MenuState, cx: &mut Cx<MenuState>) -> El {
    shell::focus_ring(cx);
    let s = &*m.session;
    let rows = m
        .tray
        .and_then(|id| item(s, id))
        .map_or(&[][..], |i| &i.menu);
    let mut first = m.keyboard;
    let open = steps(m.unfolded.as_deref());
    let rows = shown(rows, &open, "", 0).into_iter().map(|r| {
        if r.row.separator {
            return within(r.depth, shell::window_menu_line());
        }
        let line = row_view(m, &r);
        let focus = first && r.row.enabled;
        first &= !focus;
        within(r.depth, if focus { line.autofocus() } else { line })
    });
    let content = col()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .directional_focus()
        .children(rows);
    m.unfolding(shell::menu(20.0, PADDING, content))
}

/// Rows of a submenu are on a lighter ground.
fn within(depth: usize, line: El) -> El {
    match depth {
        0 => line,
        _ => el().w_full().fill(shell::tint(0.1)).child(line),
    }
}

fn row_view(m: &MenuState, r: &Shown<'_>) -> El {
    let on = matches!(r.row.mark, Mark::Check(true) | Mark::Radio(true));
    let path = r.path.clone();
    let mut line = shell::window_menu_row(&row_key(&path), &r.row.label, r.row.enabled, on)
        .on_key(move |m: &mut MenuState, k, tx| key(m, &path, k, tx));
    match r.row.mark {
        Mark::None => {}
        Mark::Check(on) => line = line.role("menuitemcheckbox").checked(on),
        Mark::Radio(on) => line = line.role("menuitemradio").checked(on),
    }
    if let Some(icon) = &*r.row.icon {
        let icon = el().size(ICON, ICON).pixels(icon).a11y_hidden();
        line = line.child(el().grow(1.0)).child(icon);
    }
    if r.row.rows.is_some() {
        let arrow = match r.open {
            true => "pan-down-symbolic",
            false => "pan-end-symbolic",
        };
        let arrow = adw::icon::symbolic(arrow, ICON, shell::tint(1.0));
        if r.row.icon.is_none() {
            line = line.child(el().grow(1.0));
        }
        line = line.expanded(r.open).child(arrow);
        return match r.row.enabled {
            true => m.unfolds(line, &r.path),
            false => line,
        };
    }
    match m.tray.filter(|_| r.row.enabled) {
        Some(id) => m.does(
            line,
            crate::session::Cmd::Tray(crate::tray::TrayAsk::Pick(id, r.row.id)),
        ),
        None => line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: i32, rows: Option<Vec<TrayRow>>) -> TrayRow {
        TrayRow {
            id,
            label: format!("Row {id}"),
            enabled: true,
            rows,
            ..TrayRow::default()
        }
    }

    #[test]
    fn the_wheel_goes_in_steps() {
        assert_eq!(wheel_steps(53.0, false), -1);
        assert_eq!(wheel_steps(0.0, false), 0);
        assert_eq!(wheel_steps(-25.0, true), 2);
        assert_eq!(wheel_steps(0.0, true), 0);
    }

    #[test]
    fn one_submenu_of_each_menu_is_open() {
        assert_eq!(pressed(None, "1").as_deref(), Some("1"));
        assert_eq!(pressed(Some("1"), "1/5").as_deref(), Some("1/5"));
        assert_eq!(pressed(Some("1/5"), "2").as_deref(), Some("2"));
        assert_eq!(pressed(Some("1/5"), "1/5").as_deref(), Some("1"));
        assert_eq!(pressed(Some("1/5"), "1"), None);
        // 1 is not a part of 12.
        assert_eq!(pressed(Some("12"), "1").as_deref(), Some("1"));
        assert_eq!(steps(Some("1/5")), [1, 5]);
        assert!(steps(None).is_empty());
    }

    #[test]
    fn rows_of_open_submenus_follow_theirs() {
        let rows = [
            row(
                1,
                Some(vec![row(5, Some(vec![row(7, None)])), row(6, None)]),
            ),
            row(2, None),
        ];
        let seen = |open: &[i32]| -> Vec<(String, usize)> {
            let all = shown(&rows, open, "", 0);
            all.into_iter().map(|r| (r.path, r.depth)).collect()
        };
        assert_eq!(seen(&[]), [("1".into(), 0), ("2".into(), 0)]);
        let open = seen(&[1, 5]);
        let paths: Vec<_> = open.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(paths, ["1", "1/5", "1/5/7", "1/6", "2"]);
        assert_eq!(open[2].1, 2);
        // A submenu that went away since.
        assert_eq!(seen(&[9]).len(), 2);
    }
}
