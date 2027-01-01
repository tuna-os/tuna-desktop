//! What opens over the overview: a folder of the app grid and the menu of an app. One surface has
//! both, as an app in a folder has a menu too. The dock's window previews are on it as well.

use std::sync::Arc;

use adw::shell::{self, FOLDER_CARD};
use rune::*;

use crate::app_menu::{Command, Menu, Row, Side};
use crate::direction;
use crate::dock_previews;
use crate::drag::{self, Dragging, Links, Target};
use crate::grid;
use crate::keynav::{self, Step};
use crate::launcher::{Do, Folder, Item, View};
use crate::session::{Cmd, Cmds, Session};
use crate::spot::Spot;
use crate::turning::Turning;
use crate::words::{tr, tr_or};
use crate::zoom;

pub struct Sheet {
    pub session: Arc<Session>,
    pub cmds: Cmds,
    /// False before it comes in and once it goes away.
    pub shown: bool,
    pub page: usize,
    turning: Turning,
    pub drag: Dragging,
    /// The name of the folder while it is changed.
    pub name: Option<TextEdit>,
}

/// How big an app is in an open folder, and how many a page has.
const ICON: f32 = 96.0;
const CELL: f32 = 145.0;
const SIDE: usize = 3;
const PAGE: usize = SIDE * SIDE;
/// The part of a folder with its name, and the space over the folder.
const HEAD: f32 = 75.0;
const ABOVE: f32 = 24.0;

/// Where the folder is on the screen.
fn card_at(screen: (f32, f32)) -> [f32; 4] {
    let top = crate::panel::panel_height() + ABOVE;
    let height = FOLDER_CARD.1.min(screen.1 - top - ABOVE);
    let left = ((screen.0 - FOLDER_CARD.0) / 2.0).floor();
    [left, top, FOLDER_CARD.0, height]
}

impl Sheet {
    pub fn new(cmds: Cmds, links: Links) -> Self {
        Self {
            session: Arc::default(),
            cmds,
            shown: false,
            page: 0,
            turning: Turning::default(),
            drag: Dragging::new(links),
            name: None,
        }
    }

    /// Takes a new state. What the keyboard is to go to, when something was opened.
    pub fn set(&mut self, session: Arc<Session>) -> Option<String> {
        // While it is away it holds what it showed last.
        let nothing = View::default();
        let old = match self.shown {
            true => &self.session.launcher,
            false => &nothing,
        };
        let new = &session.launcher;
        let opened = new.folder.is_some() && old.folder != new.folder;
        let menu = new.menu.as_ref().filter(|_| old.menu.is_none());
        let back = old.menu.is_some() && new.menu.is_none() && new.folder.is_some();
        let previews = new.previews.as_ref().filter(|_| old.previews.is_none());
        let focus = if let Some(previews) = previews {
            previews.at.keyboard.then(|| previews.first()).flatten()
        } else if menu.is_some() {
            // Without a ring when it was the pointer that asked.
            menu.filter(|m| m.at.keyboard).and_then(|m| first(&m.rows))
        } else if opened {
            Some("rename".to_owned())
        } else if back {
            old.menu.as_ref().map(|m| format!("app-{}", m.app))
        } else {
            None
        };
        if opened {
            (self.page, self.name) = (0, None);
        }
        self.session = session;
        let pages = self.folder().map_or(0, |f| f.apps.len().div_ceil(PAGE));
        self.page = self.page.min(pages.saturating_sub(1));
        focus
    }

    /// What assistive technology calls the surface: a menu goes by its app.
    pub fn title(&self) -> String {
        let view = &self.session.launcher;
        let app = view.menu.as_ref().map(|m| &m.app);
        let app = app.or(view.previews.as_ref().map(|p| &p.app));
        let app = app.filter(|_| view.folder.is_none());
        let app = app.and_then(|app| self.session.app(app));
        match app {
            Some(app) => app.name.clone(),
            None if view.previews.is_some() => tr("Windows"),
            None => "App Folder".into(),
        }
    }

    fn folder(&self) -> Option<&Folder> {
        self.session.launcher.open_folder()
    }

    /// The monitor it is on: a menu is where its icon is.
    pub fn on(s: &Session) -> Spot {
        let menu = s.launcher.anchor().filter(|_| s.launcher.folder.is_none());
        menu.map(|at| at.on.clone())
            .unwrap_or_else(|| Spot::primary(s.screen))
    }

    fn send(&self, what: Do) {
        self.cmds.send(Cmd::Launcher(what));
    }

    fn turn_to(&mut self, page: usize, tx: &mut Tx) {
        if page != self.page {
            self.turning.turned(self.page, tx.clock());
            self.page = page;
            tx.animated();
        }
    }

    fn launch(&self, cmd: Cmd, new: bool, tx: &mut Tx) {
        if let Cmd::OpenApp(id) | Cmd::LaunchApp(id) = &cmd {
            let what = zoom::What::Tile(ICON);
            let key = format!("app-{id}");
            let from = (Spot::primary(self.session.screen), [0.0; 2]);
            zoom::launch::<Sheet>(&key, from, &self.session, (id, new), what, tx);
        }
        self.cmds.send(cmd);
    }

    /// A row of the menu was picked.
    fn choose(&self, command: &Command) {
        if let Some(menu) = self
            .session
            .launcher
            .menu
            .as_ref()
            .filter(|_| command.starts())
        {
            zoom::from_menu(&self.session, &menu.app, &menu.at);
        }
        self.send(Do::Choose(command.clone()));
    }

    /// Where the open folder's icon is in the grid behind it: how far from the card, and how big
    /// compared to it.
    fn icon(&self, folder: &str) -> ([f32; 2], f32) {
        let view = &self.session.launcher;
        let screen = self.session.screen;
        let [left, top, width, _] = card_at(screen);
        let find = |page: &Vec<Item>| {
            let is = |i: &Item| matches!(i, Item::Folder(f) if f.id == folder);
            page.iter().position(is)
        };
        let Some(at) = view.pages.iter().find_map(find) else {
            return ([0.0; 2], 1.0);
        };
        let (x, y) = grid::cell_at(at, view.columns, screen.0);
        let x = direction::place(x, grid::CELL, screen.0);
        let from = [x - left, y + grid::top(screen) - top];
        (from, grid::CELL / width)
    }

    /// Starts to change the name, or is done with it.
    fn rename(&mut self, tx: &mut Tx) {
        match self.name.take() {
            None => {
                let name = self.folder().map_or("", |f| &f.name);
                let mut edit = TextEdit::new(name);
                edit.set_selection(0, name.len());
                self.name = Some(edit);
                tx.focus_when_shown("name", false);
            }
            Some(edit) => {
                if let Some(folder) = self.folder() {
                    self.send(Do::RenameFolder(folder.id.clone(), edit.text.clone()));
                }
                tx.focus_when_shown("rename", true);
            }
        }
    }

    /// As the grid's.
    fn swiped(&mut self, d: &Drag, carried: bool, tx: &mut Tx) -> bool {
        if self.drag.held.is_some() || !self.turning.takes(d, carried) {
            return false;
        }
        let pages = self.folder().map_or(0, |f| f.apps.len().div_ceil(PAGE));
        let width = card_at(self.session.screen)[2];
        let turn = self.turning.finger(d, self.page, pages, width, tx.clock());
        turn.apply(&mut self.page, tx);
        true
    }

    fn dragged(&mut self, app: &str, d: &mut Drag, tx: &mut Tx) {
        if self.swiped(d, true, tx) {
            return;
        }
        let session = self.session.clone();
        let folder = self.folder().map(|f| f.id.clone());
        let [left, top, width, height] = card_at(session.screen);
        let aim = |_: &drag::Held, [x, y]: [f32; 2]| {
            let inside = (left..left + width).contains(&x) && (top..top + height).contains(&y);
            (!inside).then_some(Target::Out)
        };
        let item = || (Item::App(app.to_owned()), folder);
        let then = self.drag.follow(&session, d, [0.0; 2], item, aim);
        if let drag::Then::Send(Do::Out(..)) = then {
            self.send(Do::CloseFolder);
        }
        drag::finish(then, &self.cmds, tx);
    }
}

fn first(rows: &[Row]) -> Option<String> {
    let at = rows.iter().position(|r| matches!(r, Row::Item(..)))?;
    Some(format!("menu-{at}"))
}

pub fn key(s: &mut Sheet, key: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(way) = keynav::way(key) else {
        return false;
    };
    let focused = tx
        .focused()
        .map(|k| k.rsplit('/').next().unwrap_or(k).to_owned());
    let focused = focused.unwrap_or_default();
    let view = &s.session.launcher;
    if let Some(previews) = &view.previews {
        if let Some(key) = previews.step(&focused, way) {
            tx.scroll_into_view(key.clone());
            tx.focus(key, true);
        }
        return true;
    }
    if let Some(menu) = &view.menu {
        let rows = menu.rows.iter().enumerate();
        let rows: Vec<String> = rows
            .filter(|(_, r)| matches!(r, Row::Item(..)))
            .map(|(i, _)| format!("menu-{i}"))
            .collect();
        let at = rows.iter().position(|r| *r == focused);
        let last = rows.len().saturating_sub(1);
        let to = match (way, at) {
            (keynav::Way::Down | keynav::Way::Next, Some(at)) if at < last => at + 1,
            (keynav::Way::Down | keynav::Way::Next, _) => 0,
            (keynav::Way::Up | keynav::Way::Previous, Some(at)) if at > 0 => at - 1,
            (keynav::Way::Up | keynav::Way::Previous, _) => last,
            _ => return true,
        };
        if let Some(row) = rows.get(to) {
            tx.focus(row.clone(), true);
        }
        return true;
    }
    let Some(folder) = s.folder().filter(|_| s.name.is_none()) else {
        return false;
    };
    let apps: Vec<String> = folder.apps.iter().map(|id| format!("app-{id}")).collect();
    let at = apps.iter().position(|a| *a == focused);
    let counts: Vec<usize> = apps.chunks(PAGE).map(<[_]>::len).collect();
    let to = match at {
        Some(at) => {
            let way = keynav::reading(way);
            keynav::step((at / PAGE, at % PAGE), &counts, SIDE, way)
        }
        // From the button beside the name.
        None => Step::To(s.page, 0),
    };
    match to {
        Step::To(page, at) => {
            s.turn_to(page, tx);
            if let Some(app) = apps.get(page * PAGE + at) {
                tx.focus_when_shown(app.clone(), true);
            }
        }
        Step::Before => tx.focus("rename", true),
        // The keyboard stays in the folder.
        Step::After if way == keynav::Way::Next => tx.focus("rename", true),
        Step::After | Step::Stay => {}
    }
    true
}

pub fn view(s: &Sheet, cx: &mut Cx<Sheet>) -> El {
    shell::focus_ring(cx);
    let on = Sheet::on(&s.session);
    let mut page = el().size(on.size.0, on.size.1);
    // It starts at its icon, before it is shown.
    if let Some(folder) = s.folder() {
        page = page.child(folder_view(s, folder));
    }
    if let Some(menu) = s.session.launcher.menu.as_ref().filter(|_| s.shown) {
        page = page.child(menu_view(menu));
    }
    if let Some(previews) = s.session.launcher.previews.as_ref().filter(|_| s.shown) {
        page = page.child(dock_previews::view(previews));
    }
    page
}

fn folder_view(s: &Sheet, folder: &Folder) -> El {
    let (width, height) = s.session.screen;
    let [left, top, card_width, card_height] = card_at(s.session.screen);
    let (name, label, icon) = match &s.name {
        None => {
            let name = shell::line(&*folder.name, shell::folder_name());
            let name = name
                .color(shell::overview_text())
                .max_w(500.0)
                .role("heading");
            (
                name,
                tr_or("Edit folder name", "Rename Folder"),
                "document-edit-symbolic",
            )
        }
        Some(edit) => {
            let field = text_input(edit, shell::folder_name())
                .key("name")
                .label(tr_or("Folder name", "Folder Name"))
                .single_line()
                .grow(1.0)
                .color(shell::overview_text())
                .on_edit(|s: &mut Sheet| s.name.get_or_insert_default())
                .on_submit(|s: &mut Sheet, tx| s.rename(tx))
                .on_key_preview(|s: &mut Sheet, key, tx| {
                    let leave = key.key == Key::Escape;
                    if leave {
                        s.name = None;
                        tx.focus_when_shown("rename", true);
                    }
                    leave
                });
            (
                shell::folder_entry().child(field),
                "Save Name".to_owned(),
                "object-select-symbolic",
            )
        }
    };
    let button = shell::folder_button("rename", &label, icon)
        .on_press(|s: &mut Sheet, tx: &mut Tx| s.rename(tx));
    let head = row()
        .size(card_width, HEAD)
        .pt(24.0)
        .items_center()
        .justify_center()
        .child(name)
        .child(button.absolute(card_width - 36.0 - 40.0, 24.0 + 5.5));
    let (_, body) = (0.0, card_height - HEAD);
    let count = folder.apps.len().div_ceil(PAGE);
    let below = if count > 1 {
        shell::PAGE_DOT + 12.0
    } else {
        0.0
    };
    let side = SIDE as f32 * (CELL + grid::GAP) - grid::GAP;
    let (x, y) = ((card_width - side) / 2.0, (body - below - side) / 2.0);
    let near = folder.apps.chunks(PAGE).enumerate();
    let pages = near
        .filter(|(i, _)| i.abs_diff(s.page) <= 1)
        .map(|(i, apps)| {
            let cells = apps.iter().enumerate().map(|(n, id)| {
                let place = |n: usize| n as f32 * (CELL + grid::GAP);
                app(s, id).absolute((x + place(n % SIDE)).floor(), (y + place(n / SIDE)).floor())
            });
            (i, el().children(cells))
        });
    let card = shell::folder_card(&folder.name)
        .h(card_height)
        .child(head)
        .child(grid::strip(
            (card_width, body - below),
            s.page,
            &s.turning,
            pages,
        ))
        .child(grid::dots(count, s.page, &s.turning, Sheet::turn_to))
        .on_wheel(move |s: &mut Sheet, w, tx| {
            let turn = s.turning.wheel(&w, s.page, count, card_width, tx.clock());
            turn.apply(&mut s.page, tx);
            true
        });
    // A finger in the name selects.
    let card = match s.name {
        Some(_) => card,
        None => card
            .on_drag(|s: &mut Sheet, d, tx| _ = s.swiped(d, false, tx))
            .claims_drag_axis(true)
            .drag_threshold(grid::FINGERS_ONLY),
    };
    let close = |s: &mut Sheet| s.send(Do::CloseFolder);
    let shade = el()
        .absolute(0.0, crate::panel::panel_height())
        .size(width, height - crate::panel::panel_height())
        .fill(Color::BLACK.alpha(0.8));
    // The wheel and the keys are for it only while it is open.
    let card = if s.shown {
        card.modal(true, close)
    } else {
        card
    };
    let card = direction::read(el().key("card").absolute(left, top)).child(card);
    el().absolute(0.0, 0.0)
        .size(width, height)
        .children(s.shown.then(|| shell::folder_shade(shade.key("shade"))))
        .child(shell::folder_zoom(card, s.shown, s.icon(&folder.id)))
}

fn app(s: &Sheet, id: &str) -> El {
    let item = Item::App(id.to_owned());
    let mut tile = grid::tile(&s.session, &item, ICON);
    if s.drag.held.as_ref().is_some_and(|h| h.item == item) {
        tile = tile.opacity(0.3);
    }
    let (open, new) = (Cmd::OpenApp(id.to_owned()), Cmd::LaunchApp(id.to_owned()));
    let app = id.to_owned();
    let place = |s: &Sheet| {
        let on = Spot::primary(s.session.screen);
        (on, [0.0; 2], Side::Beside, zoom::What::Tile(ICON))
    };
    grid::menu(tile, id, place, |s| &s.cmds)
        .click_slop(drag::FAR)
        .on_drag(move |s: &mut Sheet, d, tx| s.dragged(&app, d, tx))
        .on_press(move |s: &mut Sheet, tx: &mut Tx| {
            s.launch(open.clone(), false, tx);
        })
        .on_middle_press(move |s: &mut Sheet, tx: &mut Tx| {
            s.launch(new.clone(), true, tx);
        })
}

/// The menu is as wide as GNOME's, and its rows no wider than 40 letters.
const MENU_WIDTH: f32 = 234.0;
const MENU_MAX: f32 = 380.0;
/// The border and padding of the menu, and the space beside the icon.
const MENU_AROUND: f32 = 7.0;
const MENU_AWAY: f32 = 6.0;

fn menu_height(rows: &[Row]) -> f32 {
    let height = |row: &Row| match row {
        Row::Item(..) => shell::window_menu_row_height(),
        _ => shell::WINDOW_MENU_LINE,
    };
    rows.iter().map(height).sum::<f32>() + 2.0 * MENU_AROUND
}

/// About as wide as its longest row, and wider as the text grows.
fn menu_width(rows: &[Row]) -> f32 {
    let letters = rows.iter().map(|row| match row {
        Row::Item(label, _) => label.chars().count(),
        _ => 0,
    });
    let longest = letters.max().unwrap_or(0) as f32;
    let scale = shell::look().text_scale.max(1.0);
    let text = |wide: f32| (wide * scale).round();
    let wide = longest * 8.0;
    let around = 2.0 * (MENU_AROUND + 12.0);
    (text(wide) + around).clamp(text(MENU_WIDTH), text(MENU_MAX))
}

/// Where the menu goes: over the icon or after it, or before it when there is no room.
fn menu_at(menu: &Menu) -> (f32, f32) {
    let screen = menu.at.on.size;
    let (width, height) = (menu_width(&menu.rows), menu_height(&menu.rows));
    let [x, y, w, h] = menu.at.icon;
    let at_left = x - width - MENU_AWAY;
    let (middle, center) = (x + (w - width) / 2.0, y + (h - height) / 2.0);
    let at_right = x + w + MENU_AWAY;
    let room = (at_left >= 0.0, at_right + width <= screen.0);
    let (left, up) = match menu.at.side {
        Side::Above => (middle, y - height - MENU_AWAY),
        Side::Below => (middle, y + h + MENU_AWAY),
        Side::Beside if room.1 && !(room.0 && direction::right_to_left()) => (at_right, center),
        Side::Beside | Side::Left => (at_left, center),
    };
    let fit = |at: f32, size: f32, from: f32, to: f32| at.min(to - size).max(from).floor();
    (
        fit(left, width, 0.0, screen.0),
        fit(up, height, menu.at.on.top(), screen.1),
    )
}

fn menu_view(menu: &Menu) -> El {
    let rows = menu.rows.iter().enumerate().map(|(i, row)| match row {
        Row::Line => shell::window_menu_line(),
        Row::Heading(name) => shell::app_menu_heading(name),
        Row::Item(label, command) => {
            let command = command.clone();
            shell::app_menu_row(&format!("menu-{i}"), label)
                .on_press(move |s: &mut Sheet| s.choose(&command))
        }
    });
    let (x, y) = menu_at(menu);
    let card = direction::read(shell::app_menu("App Menu"))
        .absolute(x, y)
        .w(menu_width(&menu.rows))
        .children(rows);
    let close = |s: &mut Sheet| s.send(Do::CloseMenu);
    shell::unfolding(card).modal(true, close)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_menu::Anchor;

    #[test]
    fn the_menu_stays_on_the_screen() {
        let menu = |icon, side| Menu {
            app: "a".into(),
            rows: vec![Row::Item("Quit".into(), Command::Quit)],
            at: Anchor {
                on: Spot::primary((1280.0, 800.0)),
                icon,
                what: zoom::What::Icon(64.0),
                side,
                keyboard: false,
            },
        };
        let at = |icon, side| menu_at(&menu(icon, side));
        // Above the dash, in its middle.
        assert_eq!(at([600.0, 700.0, 76.0, 76.0], Side::Above), (521.0, 643.0));
        // Under a dock at the top, and beside one at the right.
        assert_eq!(at([600.0, 40.0, 60.0, 60.0], Side::Below), (513.0, 106.0));
        assert_eq!(at([1200.0, 300.0, 60.0, 60.0], Side::Left).0, 960.0);
        // Beside an app of the grid, on the side with room.
        assert_eq!(at([200.0, 300.0, 113.0, 113.0], Side::Beside).0, 319.0);
        assert_eq!(at([1100.0, 300.0, 113.0, 113.0], Side::Beside).0, 860.0);
        assert_eq!(at([0.0, 700.0, 76.0, 76.0], Side::Above).0, 0.0);
        // Another monitor has its own size, and no top bar.
        let mut there = menu([1500.0, 0.0, 60.0, 60.0], Side::Left);
        there.at.on = Spot {
            bare: true,
            ..Spot::primary((1600.0, 900.0))
        };
        assert_eq!(menu_at(&there).0, 1260.0);
        there.at.side = Side::Above;
        assert_eq!(menu_at(&there), (1366.0, 0.0));
    }
}
