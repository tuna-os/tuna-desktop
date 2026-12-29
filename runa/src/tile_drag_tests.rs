use super::*;
use crate::session::Quick;
use crate::tests::{Surface, menu as open_menu, session};

fn quick(key: &'static str, title: &'static str) -> Quick {
    Quick {
        key,
        title,
        subtitle: None,
        icon: String::new(),
        on: false,
        cmd: Cmd::Lock,
        menu: None,
    }
}

fn ids(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|id| id.to_string()).collect()
}

fn tiles(layout: &[&str], hidden: &[&str]) -> Tiles {
    Tiles {
        editable: true,
        layout: ids(layout),
        hidden: ids(hidden),
    }
}

fn open(tiles: Tiles) -> Surface<MenuState> {
    let s = Session {
        quick: vec![quick("wifi", "Wi-Fi"), quick("bluetooth", "Bluetooth")],
        tiles,
        ..session()
    };
    let mut menu = open_menu(crate::panel::system_menu, s);
    menu.settle();
    menu
}

fn arranged(layout: &[&str], hidden: &[&str]) -> Vec<Cmd> {
    vec![Cmd::ArrangeTiles(tiles(layout, hidden))]
}

impl Surface<MenuState> {
    fn centre(&self, key: &str) -> [f32; 2] {
        let [x, y, w, h] = self.drawn(key).unwrap_or_else(|| panic!("no {key}"));
        [x + w / 2.0, y + h / 2.0]
    }

    fn press_on(&mut self, key: &str) -> [f32; 2] {
        let at = self.centre(key);
        self.runtime.pointer_move(at[0], at[1]);
        self.runtime.pointer_down(at[0], at[1]);
        at
    }

    fn move_to(&mut self, from: [f32; 2], to: [f32; 2]) {
        for i in 1..=10 {
            let step = |a: f32, b: f32| a + (b - a) * i as f32 / 10.0;
            self.runtime
                .pointer_move(step(from[0], to[0]), step(from[1], to[1]));
            self.runtime.frame(1.0 / 60.0);
        }
        self.settle();
    }

    fn drag_toggle(&mut self, key: &str, to: [f32; 2]) {
        let from = self.press_on(key);
        self.move_to(from, to);
    }

    fn let_go(&mut self, at: [f32; 2]) -> Vec<Cmd> {
        self.runtime.pointer_up(at[0], at[1]);
        self.settle();
        self.commands()
    }

    fn drag_and_drop(&mut self, key: &str, to: [f32; 2]) -> Vec<Cmd> {
        self.drag_toggle(key, to);
        self.let_go(to)
    }

    fn is_drawn(&self, key: &str) -> bool {
        self.runtime.find(key).is_some()
    }
}

#[test]
fn a_click_still_toggles() {
    let mut menu = open(tiles(&[], &[]));
    assert_eq!(menu.click("dark"), [Cmd::Dark(true)]);
}

#[test]
fn a_toggle_dragged_onto_another_takes_its_place() {
    let mut menu = open(tiles(&[], &[]));
    let to = menu.centre("wifi");
    let drop = menu.drag_and_drop("dark", to);
    let layout = ["dark-style", "wifi", "bluetooth", "do-not-disturb"];
    assert_eq!(drop, arranged(&layout, &[]));
}

#[test]
fn the_others_move_aside_while_one_is_dragged() {
    let mut menu = open(tiles(&[], &[]));
    let before = menu.drawn("wifi").unwrap();
    let to = menu.centre("wifi");
    menu.drag_toggle("dark", to);
    assert!(menu.is_drawn("hidden-tray"));
    assert_ne!(menu.drawn("wifi").unwrap(), before);
    assert_eq!(menu.let_go(to).len(), 1);
}

#[test]
fn the_drag_starts_only_past_a_few_points() {
    let mut menu = open(tiles(&[], &[]));
    let from = menu.press_on("dark");
    menu.move_to(from, [from[0] + 3.0, from[1]]);
    assert!(!menu.is_drawn("hidden-tray"));
    assert_eq!(menu.let_go(from), [Cmd::Dark(true)]);
}

#[test]
fn holding_a_toggle_picks_it_up() {
    let mut menu = open(tiles(&[], &[]));
    let at = menu.press_on("dark");
    menu.runtime.frame(0.5);
    menu.settle();
    assert!(menu.is_drawn("hidden-tray"));
    assert_eq!(menu.let_go(at), []);
    assert!(!menu.is_drawn("hidden-tray"));
}

#[test]
fn dropping_on_the_tray_hides_the_toggle() {
    let mut menu = open(tiles(&[], &[]));
    let from = menu.press_on("dark");
    menu.move_to(from, [from[0], from[1] + 20.0]);
    let tray = menu.centre("hidden-tray");
    menu.move_to(from, tray);
    let hidden = arranged(&[], &["dark-style"]);
    assert_eq!(menu.let_go(tray), hidden);
}

#[test]
fn a_hidden_toggle_dragged_back_is_shown_where_it_lands() {
    let mut menu = open(tiles(&[], &["bluetooth"]));
    assert!(!menu.is_drawn("bluetooth"));
    let to = menu.centre("wifi");
    let drop = menu.drag_and_drop("hidden-bluetooth", to);
    let layout = ["bluetooth", "wifi", "dark-style", "do-not-disturb"];
    assert_eq!(drop, arranged(&layout, &[]));
}

#[test]
fn pressing_a_hidden_toggle_shows_it() {
    let mut menu = open(tiles(&[], &["bluetooth"]));
    assert_eq!(menu.click("hidden-bluetooth"), arranged(&[], &[]));
}

#[test]
fn escape_puts_everything_back() {
    let mut menu = open(tiles(&[], &[]));
    let to = menu.centre("wifi");
    menu.drag_toggle("dark", to);
    menu.press(rune::edit::Key::Escape);
    assert_eq!(menu.let_go(to), []);
    assert!(!menu.is_drawn("hidden-tray"));
}

#[test]
fn nothing_is_dragged_without_the_setting() {
    let mut menu = open(Tiles::default());
    let to = menu.centre("wifi");
    assert_eq!(menu.drag_and_drop("dark", to), []);
    assert!(!menu.is_drawn("hidden-tray"));
}

fn context_menu(menu: &mut Surface<MenuState>, key: &str) {
    open_with(menu, key, rune::edit::Key::ContextMenu, Default::default());
}

fn open_with(
    menu: &mut Surface<MenuState>,
    key: &str,
    pressed: rune::edit::Key,
    mods: rune::edit::Mods,
) {
    menu.runtime.update(|_, tx| tx.focus(key, true));
    menu.runtime
        .key(rune::edit::KeyEvent { key: pressed, mods });
    menu.settle();
}

#[test]
fn shift_f10_opens_the_menu_of_a_toggle() {
    let mut menu = open(tiles(&[], &[]));
    let shift = rune::edit::Mods {
        shift: true,
        ..Default::default()
    };
    open_with(&mut menu, "wifi", rune::edit::Key::Function(10), shift);
    assert!(menu.is_drawn("move-later"));
}

#[test]
fn the_opened_menu_is_a_menu_with_its_first_item_focused() {
    let mut menu = open(tiles(&[], &[]));
    context_menu(&mut menu, "bluetooth");
    assert_eq!(menu.runtime.presented_focus_key(), Some("move-earlier"));
    let said = menu.read();
    assert!(
        said.contains(r#""name":"Toggle Menu","role":"menu""#),
        "{said}"
    );
    assert!(
        said.contains(
            r#""key":"move-earlier","name":"Move Earlier","role":"menu-item","states":["focused"]"#
        ),
        "{said}"
    );
}

#[test]
fn the_menu_of_a_toggle_moves_it_and_says_where_it_is() {
    let mut menu = open(tiles(&[], &[]));
    context_menu(&mut menu, "wifi");
    assert!(menu.is_drawn("move-later"));
    assert!(menu.drawn("move-earlier").is_some());
    menu.runtime.take_announcements();
    let layout = ["bluetooth", "wifi", "dark-style", "do-not-disturb"];
    assert_eq!(menu.click("move-later"), arranged(&layout, &[]));
    let said = menu.runtime.take_announcements();
    assert_eq!(said[0].0, "Wi-Fi, 2 of 4");
    assert!(!menu.is_drawn("move-later"));
}

#[test]
fn the_menu_of_a_toggle_hides_it_and_a_hidden_one_is_shown_by_its_menu() {
    let mut menu = open(tiles(&[], &[]));
    context_menu(&mut menu, "wifi");
    let hidden = arranged(&[], &["wifi"]);
    assert_eq!(menu.click("hide-tile"), hidden);
    let mut menu = open(tiles(&[], &["bluetooth"]));
    context_menu(&mut menu, "hidden-bluetooth");
    assert_eq!(menu.click("show-tile"), arranged(&[], &[]));
}

#[test]
fn the_first_toggle_cannot_move_earlier() {
    let mut menu = open(tiles(&[], &[]));
    context_menu(&mut menu, "wifi");
    assert_eq!(menu.click("move-earlier"), []);
}

#[test]
fn there_is_no_menu_without_the_setting() {
    let mut menu = open(Tiles::default());
    context_menu(&mut menu, "wifi");
    assert!(!menu.is_drawn("hide-tile"));
}
