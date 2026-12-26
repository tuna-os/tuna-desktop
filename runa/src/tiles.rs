//! The toggles of quick settings in the user's order, without those they hid, and the editor that
//! changes both. It takes the place of the toggles (`org.tuna.shell.quick-settings`).

use std::borrow::Cow;
use std::sync::Arc;

use adw::shell;
use gio::prelude::*;
use rune::{El, LiveRegion, Tx, col};

use crate::core::has;
use crate::ext::{self, Item};
use crate::panel::MenuState;
use crate::quick_layout::{self as rules, QS_CATEGORIES, QsMove};
use crate::services::{mobile_name, power_mode_name, wifi_name, wired_name};
use crate::session::{Cmd, Quick, Session};
use crate::words::{tr, trs};
use crate::{caffeine, cloud_state, kbd_backlight, layout_mode, rfkill, sensors, updates};
use tuna_extension::broker::Contribution;

pub const SCHEMA: &str = "org.tuna.shell.quick-settings";
/// The button that opens the editor and closes it.
pub const EDIT: &str = "edit";

/// What the user made of the toggles. Without `editable` the other two don't count.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tiles {
    pub editable: bool,
    pub layout: Vec<String>,
    pub hidden: Vec<String>,
}

impl Tiles {
    pub fn read(settings: Option<&gio::Settings>) -> Self {
        let list = |key| {
            let there = settings.filter(|s| has(s, key));
            let ids = there.map(|s| s.strv(key).iter().map(ToString::to_string).collect());
            ids.unwrap_or_default()
        };
        Self {
            editable: settings.is_some_and(|s| has(s, "editable") && s.boolean("editable")),
            layout: list("layout"),
            hidden: list("hidden"),
        }
    }

    /// Hides a toggle, or shows it again.
    pub fn hide(&mut self, id: &str, hide: bool) {
        self.hidden.retain(|other| other != id);
        if hide {
            self.hidden.push(id.to_owned());
        }
    }

    fn after(&self, id: &str, way: QsMove, others: &ext::Shown) -> Option<Vec<String>> {
        let own = ALL.iter().map(|t| (t.id.to_owned(), t.category));
        let others = others.toggles().map(|i| (i.tile(), OTHERS));
        let known: Vec<_> = own.chain(others).collect();
        rules::quick_settings_move(&known, &self.layout, id, way)
    }

    /// Moves a toggle one place within its group, unless it is at the end of it. `others` are
    /// those of extensions.
    pub fn shift(&mut self, id: &str, way: QsMove, others: &ext::Shown) {
        if let Some(layout) = self.after(id, way, others) {
            self.layout = layout;
        }
    }

    /// Which toggle of its group it is, and how many there are.
    fn place(&self, id: &str, others: &ext::Shown) -> Option<(usize, usize)> {
        let category = |id: &str| {
            let own = ALL.iter().find(|t| t.id == id);
            own.map_or(OTHERS, |t| t.category)
        };
        let known = ids(others.toggles().map(|i| i.tile()));
        let order = rules::quick_settings_order(&known, &self.layout, &[]);
        let group = order.iter().filter(|other| category(other) == category(id));
        let group: Vec<_> = group.collect();
        let at = group.iter().position(|other| *other == id)?;
        Some((at + 1, group.len()))
    }

    pub fn write(&self, settings: &gio::Settings) -> Result<(), glib::BoolError> {
        for (key, ids) in [("layout", &self.layout), ("hidden", &self.hidden)] {
            let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
            if has(settings, key) && settings.strv(key) != ids[..] {
                settings.set_strv(key, ids.as_slice())?;
            }
        }
        Ok(())
    }
}

/// A toggle that is there: one of the shell's, or an extension's.
#[derive(Clone, Debug)]
pub enum Tile {
    Own(Box<Quick>),
    Extension(Arc<Item>),
}

impl Tile {
    /// What its menu is opened by.
    pub fn key(&self) -> Cow<'static, str> {
        match self {
            Self::Own(q) => Cow::Borrowed(q.key),
            Self::Extension(item) => Cow::Owned(item.tile()),
        }
    }

    /// What the settings call it.
    fn id(&self) -> Option<Cow<'static, str>> {
        match self {
            Self::Own(q) => {
                let known = ALL.iter().find(|t| t.key == q.key)?;
                Some(Cow::Borrowed(known.id))
            }
            Self::Extension(_) => Some(self.key()),
        }
    }
}

/// A toggle quick settings can have.
struct Known {
    /// What the settings call it.
    id: &'static str,
    /// [`Quick::key`].
    key: &'static str,
    category: &'static str,
}

const fn tile(id: &'static str, key: &'static str, category: usize) -> Known {
    let category = QS_CATEGORIES[category];
    Known { id, key, category }
}

const CONNECTIVITY: usize = 0;
const DEVICE: usize = 1;
const PERSONALIZATION: usize = 2;
const PRIVACY: usize = 3;
/// Where those of extensions are, after the shell's own.
const OTHERS: &str = QS_CATEGORIES[PERSONALIZATION];

/// In the order they have until the user changes it.
const ALL: [Known; 16] = [
    tile("wifi", "wifi", CONNECTIVITY),
    tile("wired", "wired", CONNECTIVITY),
    tile("bluetooth", "bluetooth", CONNECTIVITY),
    tile("printers", "printers", DEVICE),
    tile("mobile-network", "mobile", CONNECTIVITY),
    tile("power-mode", "power-mode", DEVICE),
    tile("night-light", "night-light", PERSONALIZATION),
    tile("dark-style", "dark", PERSONALIZATION),
    tile("do-not-disturb", "dnd", PRIVACY),
    tile("keyboard-backlight", "keyboard-backlight", DEVICE),
    tile("airplane-mode", "airplane", CONNECTIVITY),
    tile("auto-rotate", "auto-rotate", DEVICE),
    tile("scrolling", "layout", DEVICE),
    tile("caffeine", "caffeine", DEVICE),
    tile("cloud-drives", "cloud-drives", CONNECTIVITY),
    tile("updates", "updates", DEVICE),
];

/// What a toggle is called, also where this computer doesn't have it now.
fn title(id: &str) -> &'static str {
    match id {
        "wifi" => wifi_name(),
        "wired" => wired_name(),
        "bluetooth" => trs("Bluetooth"),
        "printers" => "Printers",
        "mobile-network" => mobile_name(),
        "power-mode" => power_mode_name(),
        "night-light" => trs("Night Light"),
        "dark-style" => trs("Dark Style"),
        "do-not-disturb" => trs("Do Not Disturb"),
        "keyboard-backlight" => trs(kbd_backlight::TITLE),
        "airplane-mode" => trs(rfkill::TITLE),
        "auto-rotate" => sensors::rotation_name(),
        "scrolling" => layout_mode::TITLE,
        "caffeine" => caffeine::TITLE,
        "cloud-drives" => cloud_state::TITLE,
        _ => updates::TITLE,
    }
}

fn ids(others: impl Iterator<Item = String>) -> Vec<String> {
    let own = ALL.iter().map(|t| t.id.to_owned());
    own.chain(others).collect()
}

/// `all` in the order to show, without the hidden ones.
pub fn arranged(all: Vec<Tile>, tiles: &Tiles) -> Vec<Tile> {
    let others = all.iter().filter_map(|t| match t {
        Tile::Extension(item) => Some(item.tile()),
        Tile::Own(_) => None,
    });
    let ids = ids(others);
    let ids = rules::quick_settings_grid_ids(&ids, tiles.editable, &tiles.layout, &tiles.hidden);
    let place = |tile: &Tile| {
        let id = tile.id()?;
        ids.iter().position(|other| *other == id)
    };
    let mut shown: Vec<_> = all
        .into_iter()
        .filter_map(|q| Some((place(&q)?, q)))
        .collect();
    shown.sort_by_key(|(place, _)| *place);
    shown.into_iter().map(|(_, q)| q).collect()
}

/// How high the editor is.
pub fn height(s: &Session) -> f32 {
    let tiles = ALL.len() + s.extensions.toggles().count();
    shell::quick_editor_height(QS_CATEGORIES.len(), tiles)
}

/// The button in the first row of quick settings.
pub fn button(m: &MenuState) -> El {
    let (text, name) = match m.editing {
        true => (tr("Done"), "Finish editing Quick Settings"),
        false => ("Edit".into(), "Edit Quick Settings"),
    };
    m.unfolds(shell::quick_button(EDIT, name, &text), EDIT)
}

/// Shows a change at once; the settings follow.
fn change(m: &mut MenuState, cmd: Cmd, edit: impl Fn(&mut Tiles, &ext::Shown)) {
    let session = Arc::make_mut(&mut m.session);
    edit(&mut session.tiles, &session.extensions);
    m.cmds.send(cmd);
}

pub fn editor(s: &Session) -> El {
    let tiles = &s.tiles;
    let others = &s.extensions;
    let order = ids(others.toggles().map(|i| i.tile()));
    let order = rules::quick_settings_order(&order, &tiles.layout, &[]);
    let own = |id: &str| ALL.iter().find(|t| t.id == id);
    let row = |id: &String| {
        let title = match own(id) {
            Some(tile) => title(tile.id).to_owned(),
            None => match &others.toggles().find(|i| i.tile() == *id)?.shows {
                Contribution::Toggle { title, .. } => title.clone(),
                _ => return None,
            },
        };
        let shown = !tiles.hidden.contains(id);
        let hides = id.clone();
        let check = shell::quick_edit_check(&format!("show-{id}"), &title, shown).on_press(
            move |m: &mut MenuState| {
                let cmd = Cmd::HideTile(hides.clone(), shown);
                change(m, cmd, |t, _| t.hide(&hides, shown));
            },
        );
        let shift = |way, words: &str, word: &str| {
            let key = format!("{word}-{id}");
            let name = format!("Move {title} {word}");
            let there = tiles.after(id, way, others).is_some();
            let (id, title) = (id.clone(), title.clone());
            let button = shell::quick_edit_button(&key, &name, words, there);
            button.on_press(move |m: &mut MenuState, tx: &mut Tx| {
                if there {
                    let cmd = Cmd::MoveTile(id.clone(), way);
                    change(m, cmd, |t, others| t.shift(&id, way, others));
                    // It keeps the keyboard, so it stays in view.
                    tx.scroll_into_view(key.clone());
                    let s = &m.session;
                    if let Some((at, of)) = s.tiles.place(&id, &s.extensions) {
                        tx.announce(format!("{title}, {at} of {of}"), LiveRegion::Polite);
                    }
                }
            })
        };
        let up = shift(QsMove::Up, "Move up", "up");
        let down = shift(QsMove::Down, "Move down", "down");
        Some(shell::quick_edit_row(check, [up, down]).key(format!("tile-{id}")))
    };
    let groups = QS_CATEGORIES.map(|category| {
        let of = |id: &&String| own(id).map_or(OTHERS, |t| t.category) == category;
        (
            trs(category),
            order.iter().filter(of).filter_map(row).collect(),
        )
    });
    let groups: Vec<(&str, Vec<El>)> = groups.into();
    col().key("editor").child(shell::quick_editor(groups))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{menu, session};

    fn quick(key: &'static str) -> Quick {
        Quick {
            key,
            title: key,
            subtitle: None,
            icon: String::new(),
            on: false,
            cmd: Cmd::Lock,
            menu: None,
        }
    }

    fn keys(all: &[&'static str], tiles: &Tiles) -> Vec<&'static str> {
        let all = all
            .iter()
            .map(|key| Tile::Own(Box::new(quick(key))))
            .collect();
        let key = |t: Tile| match t {
            Tile::Own(q) => q.key,
            Tile::Extension(_) => panic!("there are none"),
        };
        arranged(all, tiles).into_iter().map(key).collect()
    }

    fn edited(layout: &[&str], hidden: &[&str]) -> Tiles {
        let owned = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect();
        Tiles {
            editable: true,
            layout: owned(layout),
            hidden: owned(hidden),
        }
    }

    #[test]
    fn the_users_order_counts_only_while_editing_is_on() {
        let all = ["wifi", "dark", "night-light", "layout", "mobile"];
        let gnomes = ["wifi", "mobile", "night-light", "dark", "layout"];
        assert_eq!(keys(&all, &Tiles::default()), gnomes);
        let mut tiles = edited(&["scrolling", "gone", "dark-style"], &["mobile-network"]);
        assert_eq!(
            keys(&all, &tiles),
            ["layout", "dark", "wifi", "night-light"]
        );
        tiles.editable = false;
        assert_eq!(keys(&all, &tiles), gnomes);
    }

    #[test]
    fn hiding_and_moving_keep_what_isnt_known() {
        let none = ext::Shown::default();
        let mut tiles = edited(&["extension:a:b", "wired", "wifi"], &["extension:a:b"]);
        tiles.hide("wifi", true);
        tiles.hide("wifi", true);
        assert_eq!(tiles.hidden, ["extension:a:b", "wifi"]);
        tiles.hide("wifi", false);
        assert_eq!(tiles.hidden, ["extension:a:b"]);
        tiles.shift("wifi", QsMove::Up, &none);
        assert_eq!(tiles.layout[..3], ["extension:a:b", "wifi", "wired"]);
        assert_eq!(tiles.place("wifi", &none), Some((1, 6)));
        assert_eq!(tiles.place("wired", &none), Some((2, 6)));
        let same = tiles.clone();
        tiles.shift("wifi", QsMove::Up, &none);
        assert_eq!(tiles, same, "it is the first of its group");
    }

    #[test]
    fn the_editor_takes_the_toggles_place() {
        let s = Session {
            tiles: edited(&[], &[]),
            ..session()
        };
        let mut menu = menu(crate::panel::system_menu, s);
        assert!(menu.runtime.find("dark").is_some());
        assert!(menu.runtime.find("show-dark-style").is_none());
        menu.click(EDIT);
        assert!(menu.runtime.find("dark").is_none());
        let read = menu.read();
        assert!(read.contains(&format!("Move {} down", title("wifi"))));
        for name in [
            "Finish editing Quick Settings",
            "Connectivity",
            "Accessibility",
            "Window Layout",
        ] {
            assert!(read.contains(name), "{name} is missing from {read}");
        }
        let hides = [Cmd::HideTile("wifi".into(), true)];
        assert_eq!(menu.click("show-wifi"), hides);
        let shows = [Cmd::HideTile("wifi".into(), false)];
        assert_eq!(menu.click("show-wifi"), shows);
        assert_eq!(menu.click("up-wifi"), [], "it is the first already");
        let moves = [Cmd::MoveTile("wifi".into(), QsMove::Down)];
        menu.runtime.take_announcements();
        assert_eq!(menu.click("down-wifi"), moves);
        let said = menu.runtime.take_announcements();
        assert_eq!(said[0].0, format!("{}, 2 of 6", title("wifi")));
        let back = [Cmd::MoveTile("wifi".into(), QsMove::Up)];
        assert_eq!(menu.click("up-wifi"), back);
        menu.click(EDIT);
        assert!(menu.runtime.find("dark").is_some());
    }

    #[test]
    fn without_the_setting_there_is_no_editor() {
        let menu = menu(crate::panel::system_menu, session());
        assert!(menu.runtime.find(EDIT).is_none());
    }

    #[test]
    fn every_toggle_has_a_place_of_its_own() {
        for (i, a) in ALL.iter().enumerate() {
            assert!(!title(a.id).is_empty());
            let twice = ALL[..i].iter().any(|b| b.id == a.id || b.key == a.key);
            assert!(!twice, "{}", a.id);
        }
    }
}
