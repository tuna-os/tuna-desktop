//! The toggles of quick settings in the user's order, without those they hid
//! (`org.tuna.shell.quick-settings`). Dragging them is in [`crate::tile_drag`].

use std::borrow::Cow;
use std::sync::Arc;

use gio::prelude::*;

use crate::core::has;
use crate::ext::Item;
use crate::quick_layout::{self as rules, QsMove};
use crate::session::Quick;
use tuna_extension::broker::Contribution;

pub const SCHEMA: &str = "org.tuna.shell.quick-settings";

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
        let mut hidden: Vec<String> = list("hidden");
        if !read_aloud_opted_in() {
            hidden.push(READ_ALOUD.to_owned());
        }
        Self {
            editable: settings.is_some_and(|s| has(s, "editable") && s.boolean("editable")),
            layout: list("layout"),
            hidden,
        }
    }

    pub fn with_hidden(&self, id: &str, hide: bool) -> Self {
        Self {
            hidden: rules::quick_settings_hide(&self.hidden, id, hide),
            ..self.clone()
        }
    }

    pub fn shifted(&self, registered: &[String], id: &str, way: QsMove) -> Option<Self> {
        let layout = rules::quick_settings_move(registered, &self.layout, &self.hidden, id, way)?;
        Some(Self {
            layout,
            ..self.clone()
        })
    }

    /// With `id` shown, and `slot` shown toggles before it.
    pub fn dropped(&self, registered: &[String], id: &str, slot: usize) -> Self {
        let shown = self.with_hidden(id, false);
        let layout = rules::quick_settings_drop(registered, &self.layout, &shown.hidden, id, slot);
        Self {
            layout: layout.unwrap_or_else(|| self.layout.clone()),
            ..shown
        }
    }

    pub fn write(&self, settings: &gio::Settings) -> Result<(), glib::BoolError> {
        let opted_in = !self.hidden.iter().any(|id| id == READ_ALOUD);
        if let Some(speech) = tuna_read_aloud::settings::open() {
            speech.set_boolean(tuna_read_aloud::settings::QUICK_SETTINGS_TOGGLE, opted_in)?;
        }
        let hidden: Vec<String> = self
            .hidden
            .iter()
            .filter(|id| *id != READ_ALOUD)
            .cloned()
            .collect();
        for (key, ids) in [("layout", &self.layout), ("hidden", &hidden)] {
            let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
            if has(settings, key) && settings.strv(key) != ids[..] {
                settings.set_strv(key, ids.as_slice())?;
            }
        }
        Ok(())
    }
}

/// Read Aloud's toggle is not in the default set: the editor's checkbox for it is this setting.
fn read_aloud_opted_in() -> bool {
    tuna_read_aloud::settings::open()
        .is_some_and(|s| s.boolean(tuna_read_aloud::settings::QUICK_SETTINGS_TOGGLE))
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
    pub fn id(&self) -> Option<Cow<'static, str>> {
        match self {
            Self::Own(q) => {
                let known = ALL.iter().find(|t| t.key == q.key)?;
                Some(Cow::Borrowed(known.id))
            }
            Self::Extension(_) => Some(self.key()),
        }
    }
}

impl Tile {
    pub fn title(&self) -> String {
        match self {
            Self::Own(q) => q.title.to_owned(),
            Self::Extension(item) => match &item.shows {
                Contribution::Toggle { title, .. } => title.clone(),
                _ => String::new(),
            },
        }
    }

    /// What the toggle is on the screen.
    pub fn element(&self) -> String {
        match self {
            Self::Own(q) => q.key.to_owned(),
            Self::Extension(item) => format!("extension-{}", item.n),
        }
    }
}

/// A toggle quick settings can have.
struct Known {
    /// What the settings call it.
    id: &'static str,
    /// [`Quick::key`].
    key: &'static str,
}

const fn tile(id: &'static str, key: &'static str) -> Known {
    Known { id, key }
}

pub const READ_ALOUD: &str = "read-aloud";

/// In the order they have until the user changes it.
const ALL: [Known; 17] = [
    tile("wifi", "wifi"),
    tile("wired", "wired"),
    tile("bluetooth", "bluetooth"),
    tile("printers", "printers"),
    tile("mobile-network", "mobile"),
    tile("power-mode", "power-mode"),
    tile("night-light", "night-light"),
    tile("dark-style", "dark"),
    tile("do-not-disturb", "dnd"),
    tile("keyboard-backlight", "keyboard-backlight"),
    tile("airplane-mode", "airplane"),
    tile("auto-rotate", "auto-rotate"),
    tile("scrolling", "layout"),
    tile("caffeine", "caffeine"),
    tile("cloud-drives", "cloud-drives"),
    tile("updates", "updates"),
    tile(READ_ALOUD, READ_ALOUD),
];

/// The ids of the toggles this computer has, those of the shell in their usual order first.
pub fn registered(all: &[Tile]) -> Vec<String> {
    let there = |id: &&str| all.iter().any(|t| t.id().as_deref() == Some(*id));
    let own = ALL.iter().map(|t| t.id).filter(there).map(str::to_owned);
    let others = all.iter().filter_map(|t| match t {
        Tile::Extension(item) => Some(item.tile()),
        Tile::Own(_) => None,
    });
    own.chain(others).collect()
}

/// `all` in the order to show, without the hidden ones.
pub fn arranged(all: Vec<Tile>, tiles: &Tiles) -> Vec<Tile> {
    let ids = registered(&all);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Cmd;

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

    fn all(keys: &[&'static str]) -> Vec<Tile> {
        let own = |key| Tile::Own(Box::new(quick(key)));
        keys.iter().copied().map(own).collect()
    }

    fn keys(all: &[&'static str], tiles: &Tiles) -> Vec<&'static str> {
        let key = |t: Tile| match t {
            Tile::Own(q) => q.key,
            Tile::Extension(_) => panic!("there are none"),
        };
        let shown = arranged(self::all(all), tiles);
        shown.into_iter().map(key).collect()
    }

    fn edited(layout: &[&str], hidden: &[&str]) -> Tiles {
        Tiles {
            editable: true,
            layout: ids(layout),
            hidden: ids(hidden),
        }
    }

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| id.to_string()).collect()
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
    fn every_toggle_has_a_place_of_its_own() {
        for (i, a) in ALL.iter().enumerate() {
            let twice = ALL[..i].iter().any(|b| b.id == a.id || b.key == a.key);
            assert!(!twice, "{}", a.id);
        }
    }

    #[test]
    fn only_the_toggles_this_computer_has_are_registered() {
        let present = all(&["dark", "wifi"]);
        assert_eq!(registered(&present), ids(&["wifi", "dark-style"]));
    }

    #[test]
    fn hiding_dropping_and_moving_keep_what_isnt_known() {
        let registered = ids(&["wifi", "wired", "bluetooth"]);
        let tiles = edited(&["extension:a:b", "wired", "wifi"], &["extension:a:b"]);
        let hidden = tiles.with_hidden("wifi", true).with_hidden("wifi", true);
        assert_eq!(hidden.hidden, ["extension:a:b", "wifi"]);
        assert_eq!(hidden.with_hidden("wifi", false), tiles);
        let moved = tiles.shifted(&registered, "wifi", QsMove::Earlier).unwrap();
        assert_eq!(moved.layout[..3], ["extension:a:b", "wifi", "wired"]);
        assert!(
            moved
                .shifted(&registered, "wifi", QsMove::Earlier)
                .is_none()
        );
        let last = tiles.dropped(&registered, "wifi", 5);
        assert_eq!(last.layout, ["extension:a:b", "wired", "bluetooth", "wifi"]);
    }

    #[test]
    fn dropping_a_hidden_toggle_shows_it_where_it_lands() {
        let registered = ids(&["wifi", "wired", "bluetooth"]);
        let tiles = edited(&["wifi", "wired", "bluetooth"], &["bluetooth"]);
        let shown = tiles.dropped(&registered, "bluetooth", 0);
        assert_eq!(shown.layout, ["bluetooth", "wifi", "wired"]);
        assert!(shown.hidden.is_empty());
    }
}
