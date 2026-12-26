//! What an input method offers in the keyboard menu, such as another way to write or its settings.
//! `ibus` keeps it, and only takes it from IBus's daemon.

use adw::icon::symbolic;
use adw::shell;
use rune::*;
use tuna_ibus::ibus_properties::{Kind, Properties, Property, Token};

use crate::input::Request;
use crate::keyboard::menu_row;
use crate::panel::MenuState;
use crate::session::Cmd;

const ICON: f32 = 16.0;

/// The rows of the input method in use.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EngineRows {
    /// Rows from before a change do nothing after it.
    epoch: u64,
    items: Vec<Property>,
}

impl EngineRows {
    pub fn of(known: &Properties) -> Self {
        let items = match known.engine {
            Some(_) => known.items.clone(),
            None => Vec::new(),
        };
        Self {
            epoch: known.epoch(),
            items,
        }
    }

    pub fn is_empty(&self) -> bool {
        !self.items.iter().any(|p| p.visible)
    }

    /// The way it writes now, which takes the place of the source's short name in the top bar.
    pub fn mode(&self) -> Option<&str> {
        let mode = self
            .items
            .iter()
            .find(|p| p.key == "InputMode" && p.visible)?;
        let mode = mode.symbol.as_deref().unwrap_or(&mode.label);
        (1..=2).contains(&mode.chars().count()).then_some(mode)
    }

    /// What is to be seen, with only this submenu open. A menu in a submenu is a part of it.
    fn shown(&self, open: Option<&str>) -> Vec<Row<'_>> {
        let mut rows = Vec::new();
        for item in self.items.iter().filter(|p| p.visible) {
            let unfolded = item.kind == Kind::Menu && open == Some(fold(item).as_str());
            rows.push(Row {
                item,
                inside: false,
                open: unfolded,
                enabled: item.sensitive,
            });
            if unfolded && item.sensitive {
                inside(&item.children, true, &mut rows);
            }
        }
        rows
    }
}

struct Row<'a> {
    item: &'a Property,
    /// It is in a submenu.
    inside: bool,
    open: bool,
    enabled: bool,
}

fn inside<'a>(items: &'a [Property], enabled: bool, rows: &mut Vec<Row<'a>>) {
    for item in items.iter().filter(|p| p.visible) {
        let enabled = enabled && item.sensitive;
        rows.push(Row {
            item,
            inside: true,
            open: true,
            enabled,
        });
        if item.kind == Kind::Menu {
            inside(&item.children, enabled, rows);
        }
    }
}

/// What opens and closes a submenu.
fn fold(item: &Property) -> String {
    format!("engine-{}", item.key)
}

/// How much higher they make the keyboard menu.
pub fn height(engine: &EngineRows, open: Option<&str>) -> f32 {
    if engine.is_empty() {
        return 0.0;
    }
    let rows = engine.shown(open).into_iter().map(|r| match r.item.kind {
        Kind::Separator => shell::WINDOW_MENU_LINE,
        _ => shell::window_menu_row_height(),
    });
    shell::WINDOW_MENU_LINE + rows.sum::<f32>()
}

/// The rows, and the line above them.
pub fn rows(m: &MenuState) -> Vec<El> {
    let engine = &m.session.input.engine;
    if engine.is_empty() {
        return Vec::new();
    }
    let rows = engine.shown(m.unfolded.as_deref()).into_iter().map(|r| {
        let line = row_of(m, engine.epoch, &r);
        match r.inside {
            true => el().w_full().fill(shell::tint(0.1)).child(line),
            false => line,
        }
    });
    std::iter::once(shell::window_menu_line())
        .chain(rows)
        .collect()
}

fn row_of(m: &MenuState, epoch: u64, r: &Row<'_>) -> El {
    let p = r.item;
    if p.kind == Kind::Separator {
        return shell::window_menu_line();
    }
    let key = fold(p);
    let mark = match (p.kind, p.state) {
        (Kind::Toggle, 1) => Some("object-select-symbolic"),
        (Kind::Radio, 1) => Some("ornament-dot-checked-symbolic"),
        _ => None,
    };
    let mark = match mark {
        Some(icon) => symbolic(icon, ICON, shell::tint(1.0)),
        None => el().size(ICON, ICON),
    };
    let name = shell::line(&p.label, shell::body());
    let row = menu_row(&key, &p.label)
        .description(p.tooltip.clone())
        .child(mark)
        .child(name.grow(1.0).min_w(0.0).a11y_hidden());
    let row = match p.kind {
        Kind::Toggle => row.role("menuitemcheckbox").checked(p.state == 1),
        Kind::Radio => row.role("menuitemradio").checked(p.state == 1),
        // Its rows are below already.
        Kind::Menu if r.inside => return row.role("text").focusable(false),
        Kind::Menu => {
            let arrow = match r.open {
                true => "pan-down-symbolic",
                false => "pan-end-symbolic",
            };
            row.role("menuitem")
                .expanded(r.open)
                .child(symbolic(arrow, ICON, shell::tint(1.0)))
        }
        _ => row.role("menuitem"),
    };
    if !r.enabled {
        return shell::dimmed(row.disabled(true));
    }
    if p.kind == Kind::Menu {
        return m.unfolds(row, &key);
    }
    let token = Token {
        epoch,
        key: p.key.clone(),
    };
    m.does(row, Cmd::Input(Request::Property(token)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::InputState;
    use crate::input_menu;
    use crate::session::Session;
    use crate::tests::{menu, session};

    fn item(key: &str, kind: Kind, state: u32, children: Vec<Property>) -> Property {
        Property {
            key: key.into(),
            kind,
            label: format!("The {key}"),
            symbol: None,
            tooltip: String::new(),
            sensitive: true,
            visible: true,
            state,
            children,
        }
    }

    fn known() -> Properties {
        let mut known = Properties::default();
        known.engine(Some("pinyin".into()));
        known.focus_in("/context/1".into());
        let mode = Property {
            symbol: Some("中".into()),
            ..item("InputMode", Kind::Toggle, 1, vec![])
        };
        let deep = item(
            "deep",
            Kind::Menu,
            0,
            vec![item("setup", Kind::Action, 0, vec![])],
        );
        let styles = vec![
            item("full", Kind::Radio, 1, vec![]),
            item("half", Kind::Radio, 0, vec![]),
            deep,
        ];
        let hidden = Property {
            visible: false,
            ..item("hidden", Kind::Action, 0, vec![])
        };
        let off = Property {
            sensitive: false,
            ..item("off", Kind::Action, 0, vec![])
        };
        let line = item("line", Kind::Separator, 0, vec![]);
        known.register(vec![
            mode,
            item("style", Kind::Menu, 0, styles),
            line,
            hidden,
            off,
        ]);
        known
    }

    fn with(known: &Properties) -> Session {
        let input = InputState {
            engine: EngineRows::of(known),
            ..Default::default()
        };
        Session { input, ..session() }
    }

    #[test]
    fn the_rows_ask_for_what_they_are() {
        let known = known();
        let mut m = menu(input_menu::view, with(&known));
        let asked = |key: &str| [Cmd::Input(Request::Property(known.token(key)))];
        assert_eq!(m.click("engine-InputMode"), asked("InputMode"));
        assert!(m.runtime.find("engine-half").is_none());
        assert!(m.runtime.find("engine-hidden").is_none());
        assert_eq!(m.click("engine-off"), []);
        assert_eq!(m.click("engine-style"), []);
        assert_eq!(m.click("engine-half"), asked("half"));
        assert_eq!(m.click("engine-setup"), asked("setup"));
        assert!(m.read().contains("The half"));
    }

    #[test]
    fn the_menu_has_room_for_them() {
        let (s, row) = (with(&known()), shell::window_menu_row_height());
        let engine = &s.input.engine;
        let folded = 3.0 * row + 2.0 * shell::WINDOW_MENU_LINE;
        assert_eq!(height(engine, None), folded);
        assert_eq!(height(engine, Some("engine-style")), folded + 4.0 * row);
        assert_eq!(height(&EngineRows::default(), None), 0.0);
    }

    #[test]
    fn the_bar_shows_the_way_it_writes() {
        let mut known = known();
        assert_eq!(with(&known).input.current(), Some("中"));
        known.engine(None);
        assert_eq!(with(&known).input.current(), None);
        let long = item("InputMode", Kind::Toggle, 1, vec![]);
        let engine = EngineRows {
            epoch: 0,
            items: vec![long],
        };
        assert_eq!(engine.mode(), None);
    }
}
