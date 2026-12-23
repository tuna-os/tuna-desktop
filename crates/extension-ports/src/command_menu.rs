//! Custom Command Menu (`custom-command-list@storageb.github.com`,
//! GPL-3.0) as a Tuna extension: a top-bar menu of shell commands
//! (docs/extension-ports.md).
//!
//! The menu is built from the upstream schema's keys, read in place
//! (`org.gnome.shell.extensions.custom-command-list`), so Dakota's dconf
//! defaults and the user's own entries carry over unchanged. The label
//! grammar follows the upstream extension's behaviour (GPL-3.0, its
//! `extension.js`), reimplemented here:
//!
//! - an entry that is hidden, or whose label, command and icon are all
//!   empty, is skipped;
//! - a label of exactly `~~~`, `---` or `───` is a separator;
//! - `---Text` or `~~~Text` is a separator followed by a section label
//!   (`───Text` is a separator only);
//! - a label starting with `*` belongs to the submenu named by the entry
//!   before it;
//! - `$(cmd)` in a label is replaced by the trimmed output of
//!   `bash -c cmd` (2 s timeout) when the menu is built;
//! - the command `##showapplications` has the shell show the app grid
//!   ([`MenuItem::show_applications`]); any other command runs as
//!   `bash -c command`.
//!
//! Separators at the start or end of the menu, or next to another one,
//! are dropped, as GNOME's popup menus hide them.
//!
//! The menu goes where the upstream extension adds it
//! (`Main.panel.addToStatusArea`): `menulocation-setting` 0 puts it in
//! the left box after the session mode's items (Activities), 1 in the
//! left box and 2 in the right box at `menuposition-setting`.

use std::collections::BTreeMap;

use tuna_extension::limits::valid_icon_name;
use tuna_extension::protocol::{MenuItem, PanelBox, PanelPlacement, Request};

pub const SCHEMA: &str = "org.gnome.shell.extensions.custom-command-list";
pub const ID: &str = "org.tuna.extensions.CommandMenu";
/// The panel menu's contribution key.
pub const KEY: &str = "menu";
/// Command slots (`command1` … `command99`).
pub const SLOTS: u32 = 99;
pub const SHOW_APPLICATIONS: &str = "##showapplications";
const FALLBACK_ICON: &str = "utilities-terminal-symbolic";
/// `Main.sessionMode.panel.left.length` in GNOME 51's user session mode
/// (`sessionMode.js`: `left: ['activities']`).
const SESSION_MODE_LEFT: u32 = 1;

/// One `commandN` value: `(label, command, icon, visible)`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Entry {
    pub label: String,
    pub command: String,
    pub icon: String,
    pub visible: bool,
}

/// Everything the menu is built from.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Config {
    /// `menuoptions-setting`: 0 "Commands", 1 `menutitle-setting`, 2 icon.
    pub options: i32,
    pub title: String,
    pub icon: String,
    /// `menulocation-setting`: 0 default, 1 left, 2 right.
    pub location: i32,
    /// `menuposition-setting`: the index in that box.
    pub position: i32,
    pub order: Vec<i32>,
    pub entries: BTreeMap<u32, Entry>,
}

impl Config {
    /// Read the upstream keys.
    pub fn read(settings: &gio::Settings) -> Self {
        use gio::prelude::*;
        let mut entries = BTreeMap::new();
        for slot in 1..=SLOTS {
            let key = format!("command{slot}");
            if let Some((label, command, icon, visible)) =
                settings.value(&key).get::<(String, String, String, bool)>()
            {
                entries.insert(
                    slot,
                    Entry {
                        label,
                        command,
                        icon,
                        visible,
                    },
                );
            }
        }
        Self {
            options: settings.int("menuoptions-setting"),
            title: settings.string("menutitle-setting").to_string(),
            icon: settings.string("menuicon-setting").to_string(),
            location: settings.int("menulocation-setting"),
            position: settings.int("menuposition-setting"),
            order: settings
                .value("command-order")
                .get::<Vec<i32>>()
                .unwrap_or_default(),
            entries,
        }
    }

    /// The command behind a menu row id (`cmdN`).
    pub fn command(&self, item: &str) -> Option<&str> {
        let slot: u32 = item.strip_prefix("cmd")?.parse().ok()?;
        self.entries.get(&slot).map(|e| e.command.as_str())
    }

    /// The top-bar button: `(icon, label, tooltip)`.
    pub fn button(&self) -> (String, String, String) {
        let icon = if valid_icon_name(&self.icon) {
            self.icon.clone()
        } else {
            FALLBACK_ICON.to_owned()
        };
        match self.options {
            2 => (icon, String::new(), "Commands".to_owned()),
            1 => (
                FALLBACK_ICON.to_owned(),
                self.title.clone(),
                self.title.clone(),
            ),
            _ => (
                FALLBACK_ICON.to_owned(),
                "Commands".to_owned(),
                "Commands".to_owned(),
            ),
        }
    }

    /// Where the upstream extension adds the menu (`extension.js`
    /// `enable`): location 0 is the left box right after the session
    /// mode's items, whatever the position; 2 is the right box and any
    /// other value the left box, at `position`. A negative position
    /// appends, as `insert_child_at_index` does.
    pub fn placement(&self) -> PanelPlacement {
        if self.location == 0 {
            return PanelPlacement {
                panel_box: PanelBox::Left,
                position: SESSION_MODE_LEFT,
            };
        }
        PanelPlacement {
            panel_box: if self.location == 2 {
                PanelBox::Right
            } else {
                PanelBox::Left
            },
            position: u32::try_from(self.position).unwrap_or(u32::MAX),
        }
    }

    /// The whole panel menu request.
    pub fn request(&self, substitute: &dyn Fn(&str) -> String) -> Request {
        let (icon, label, tooltip) = self.button();
        Request::SetPanelMenu {
            key: KEY.to_owned(),
            icon,
            label,
            tooltip,
            items: rows(self, substitute),
            placement: Some(self.placement()),
            tone: Default::default(),
        }
    }
}

/// Slots in `command-order`, then any not listed, each once.
fn ordered_slots(config: &Config) -> Vec<u32> {
    let mut slots: Vec<u32> = Vec::new();
    for n in &config.order {
        if let Ok(n) = u32::try_from(*n) {
            if (1..=SLOTS).contains(&n) && !slots.contains(&n) {
                slots.push(n);
            }
        }
    }
    for n in 1..=SLOTS {
        if !slots.contains(&n) {
            slots.push(n);
        }
    }
    slots
}

/// Replace every `$(cmd)` in `label` with `substitute(cmd)`.
pub fn expand(label: &str, substitute: &dyn Fn(&str) -> String) -> String {
    let mut out = String::new();
    let mut rest = label;
    while let Some(start) = rest.find("$(") {
        let Some(len) = rest[start + 2..].find(')') else {
            break;
        };
        out.push_str(&rest[..start]);
        out.push_str(&substitute(&rest[start + 2..start + 2 + len]));
        rest = &rest[start + 2 + len + 1..];
    }
    out.push_str(rest);
    out
}

/// One parsed row before separators are tidied.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Row {
    Separator,
    Header(String),
    /// A submenu's title; the `child` rows after it are inside.
    Submenu {
        slot: u32,
        label: String,
        icon: String,
    },
    Item {
        child: bool,
        slot: u32,
        label: String,
        icon: String,
    },
}

fn icon_or_none(icon: &str) -> String {
    if valid_icon_name(icon) {
        icon.to_owned()
    } else {
        String::new()
    }
}

/// The menu rows for `config`.
pub fn rows(config: &Config, substitute: &dyn Fn(&str) -> String) -> Vec<MenuItem> {
    let live: Vec<(u32, &Entry)> = ordered_slots(config)
        .into_iter()
        .filter_map(|slot| config.entries.get(&slot).map(|e| (slot, e)))
        .filter(|(_, e)| {
            e.visible && !(e.label.is_empty() && e.command.is_empty() && e.icon.is_empty())
        })
        .collect();
    let mut parsed: Vec<Row> = Vec::new();
    for (i, (slot, entry)) in live.iter().enumerate() {
        let label = entry.label.as_str();
        if matches!(label, "~~~" | "---" | "───") {
            parsed.push(Row::Separator);
            continue;
        }
        if let Some(text) = label
            .strip_prefix("---")
            .or_else(|| label.strip_prefix("~~~"))
        {
            parsed.push(Row::Separator);
            parsed.push(Row::Header(expand(text, substitute)));
            continue;
        }
        if label.starts_with("───") {
            parsed.push(Row::Separator);
            continue;
        }
        if let Some(child) = label.strip_prefix('*') {
            parsed.push(Row::Item {
                // Only under a title; a stray `*` row stays on top.
                child: matches!(
                    parsed.last(),
                    Some(Row::Submenu { .. } | Row::Item { child: true, .. })
                ),
                slot: *slot,
                label: expand(child, substitute),
                icon: icon_or_none(&entry.icon),
            });
            continue;
        }
        // A submenu title: the next entry is a child.
        let has_children = live
            .get(i + 1)
            .is_some_and(|(_, next)| next.label.starts_with('*'));
        if has_children {
            parsed.push(Row::Submenu {
                slot: *slot,
                label: expand(label, substitute),
                icon: icon_or_none(&entry.icon),
            });
        } else {
            parsed.push(Row::Item {
                child: false,
                slot: *slot,
                label: expand(label, substitute),
                icon: icon_or_none(&entry.icon),
            });
        }
    }
    // GNOME hides leading, trailing and doubled separators.
    let mut tidy: Vec<Row> = Vec::new();
    for row in parsed {
        if row == Row::Separator && matches!(tidy.last(), None | Some(Row::Separator)) {
            continue;
        }
        tidy.push(row);
    }
    if tidy.last() == Some(&Row::Separator) {
        tidy.pop();
    }
    let with_icon = |item: MenuItem, icon: &str| {
        if icon.is_empty() {
            item
        } else {
            item.with_icon(icon)
        }
    };
    // At most two rows a slot, so the list is within the broker's limit.
    let mut submenu = String::new();
    tidy.into_iter()
        .map(|row| match row {
            Row::Separator => MenuItem::separator(),
            Row::Header(text) => MenuItem::header(&text),
            Row::Submenu { slot, label, icon } => {
                submenu = format!("sub{slot}");
                with_icon(MenuItem::submenu(&submenu, &label), &icon)
            }
            Row::Item {
                child,
                slot,
                label,
                icon,
            } => {
                let mut item = with_icon(MenuItem::action(&format!("cmd{slot}"), &label), &icon);
                if config.command(&item.id) == Some(SHOW_APPLICATIONS) {
                    item.show_applications = true;
                }
                if child {
                    item.inside(&submenu)
                } else {
                    item
                }
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuna_extension::protocol::MenuItemKind;

    fn entry(label: &str, command: &str) -> Entry {
        Entry {
            label: label.into(),
            command: command.into(),
            icon: String::new(),
            visible: true,
        }
    }

    /// projectbluefin/common's 04-bluefin-custom-command-menu, as Ohio
    /// installs it.
    fn dakota() -> Config {
        let list = [
            ("---$(hostname)", ""),
            ("About", "gnome-control-center system about"),
            ("System Monitor", "/usr/bin/flatpak run io.missioncenter.MissionCenter"),
            ("System Settings", "gnome-control-center"),
            ("---Applications", ""),
            ("Bazaar App Store", "/usr/bin/flatpak run io.github.kolunmi.Bazaar"),
            ("Extensions", "/usr/bin/flatpak run com.mattjakeman.ExtensionManager"),
            ("Terminal", "xdg-terminal-exec"),
            ("---Help", ""),
            ("Documentation", "flatpak run --filesystem=/usr/share/doc/bluefin:ro org.gnome.Papers /usr/share/doc/bluefin/bluefin.pdf"),
            ("Ask Bluefin", "/home/linuxbrew/.linuxbrew/bin/chairlift-wrapper --ask-bluefin"),
        ];
        let mut entries: BTreeMap<u32, Entry> = list
            .iter()
            .enumerate()
            .map(|(i, (l, c))| (i as u32 + 1, entry(l, c)))
            .collect();
        for slot in 12..=SLOTS {
            entries.insert(slot, entry("", ""));
        }
        Config {
            options: 2,
            title: "Commands".into(),
            icon: "ublue-logo-symbolic".into(),
            location: 1,
            position: 0,
            order: (1..=11).collect(),
            entries,
        }
    }

    fn host(cmd: &str) -> String {
        assert_eq!(cmd, "hostname");
        "himachal".into()
    }

    fn shape(items: &[MenuItem]) -> Vec<String> {
        items
            .iter()
            .map(|i| match i.kind {
                MenuItemKind::Separator => "--".to_string(),
                MenuItemKind::Header => format!("# {}", i.label),
                _ => format!("{} {}", i.id, i.label),
            })
            .collect()
    }

    #[test]
    fn dakota_default_menu() {
        let items = rows(&dakota(), &host);
        assert_eq!(
            shape(&items),
            [
                "# himachal",
                "cmd2 About",
                "cmd3 System Monitor",
                "cmd4 System Settings",
                "--",
                "# Applications",
                "cmd6 Bazaar App Store",
                "cmd7 Extensions",
                "cmd8 Terminal",
                "--",
                "# Help",
                "cmd10 Documentation",
                "cmd11 Ask Bluefin",
            ]
        );
        let config = dakota();
        assert_eq!(config.command("cmd8"), Some("xdg-terminal-exec"));
        assert_eq!(config.command("cmd999"), None);
        assert_eq!(config.command("bogus"), None);
        assert_eq!(
            config.button(),
            (
                "ublue-logo-symbolic".into(),
                String::new(),
                "Commands".into()
            )
        );
    }

    /// Bluefin's logo menu: first in the left box, before Activities.
    #[test]
    fn dakota_puts_the_menu_first_in_the_left_box() {
        let request = dakota().request(&host);
        let Request::SetPanelMenu { placement, .. } = &request else {
            panic!("not a panel menu: {request:?}");
        };
        assert_eq!(
            *placement,
            Some(PanelPlacement {
                panel_box: PanelBox::Left,
                position: 0
            })
        );
    }

    /// `extension.js` `enable`: the default ignores the position; left
    /// and right take it; anything else is the left box.
    #[test]
    fn placement_follows_the_upstream_extension() {
        let at = |location, position| {
            Config {
                location,
                position,
                ..Config::default()
            }
            .placement()
        };
        let place = |panel_box, position| PanelPlacement {
            panel_box,
            position,
        };
        assert_eq!(at(0, 0), place(PanelBox::Left, 1));
        assert_eq!(at(0, 7), place(PanelBox::Left, 1));
        assert_eq!(at(1, 0), place(PanelBox::Left, 0));
        assert_eq!(at(1, 3), place(PanelBox::Left, 3));
        assert_eq!(at(2, 0), place(PanelBox::Right, 0));
        assert_eq!(at(2, 20), place(PanelBox::Right, 20));
        assert_eq!(at(5, 2), place(PanelBox::Left, 2));
        assert_eq!(at(1, -1), place(PanelBox::Left, u32::MAX));
        // The upstream schema's defaults.
        assert_eq!(Config::default().placement(), place(PanelBox::Left, 1));
    }

    /// The keys are read from the bundled upstream schema, so a dconf
    /// default such as common's reaches the placement.
    #[test]
    fn placement_keys_come_from_the_schema() {
        use gio::prelude::*;
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../share/tuna/extensions/schemas");
        let out = tempfile::tempdir().unwrap();
        let status = std::process::Command::new("glib-compile-schemas")
            .arg("--targetdir")
            .arg(out.path())
            .arg(&dir)
            .status()
            .expect("glib-compile-schemas");
        assert!(status.success());
        let source = gio::SettingsSchemaSource::from_directory(out.path(), None, false).unwrap();
        let schema = source.lookup(SCHEMA, false).unwrap();
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&schema, Some(&backend), None);
        assert_eq!(
            Config::read(&settings).placement().panel_box,
            PanelBox::Left
        );
        settings.set_int("menulocation-setting", 2).unwrap();
        settings.set_int("menuposition-setting", 4).unwrap();
        let config = Config::read(&settings);
        assert_eq!((config.location, config.position), (2, 4));
        assert_eq!(
            config.placement(),
            PanelPlacement {
                panel_box: PanelBox::Right,
                position: 4
            }
        );
    }

    #[test]
    fn separators_and_headers() {
        let mut c = Config::default();
        for (i, l) in ["~~~", "A", "---", "---", "───Lost", "~~~Sec", "B", "───"]
            .iter()
            .enumerate()
        {
            c.entries.insert(i as u32 + 1, entry(l, "true"));
        }
        assert_eq!(
            shape(&rows(&c, &|_| String::new())),
            ["cmd2 A", "--", "# Sec", "cmd7 B"]
        );
    }

    #[test]
    fn hidden_and_empty_entries_are_skipped() {
        let mut c = Config::default();
        c.entries.insert(
            1,
            Entry {
                visible: false,
                ..entry("Hidden", "x")
            },
        );
        c.entries.insert(2, entry("", ""));
        c.entries.insert(3, entry("Shown", "x"));
        assert_eq!(shape(&rows(&c, &|_| String::new())), ["cmd3 Shown"]);
    }

    #[test]
    fn starred_entries_go_inside_their_title() {
        let mut c = Config::default();
        for (i, (l, cmd)) in [
            ("Power", ""),
            ("*Suspend", "systemctl suspend"),
            ("*Reboot", "systemctl reboot"),
            ("Other", "x"),
        ]
        .iter()
        .enumerate()
        {
            c.entries.insert(i as u32 + 1, entry(l, cmd));
        }
        assert_eq!(
            shape(&rows(&c, &|_| String::new())),
            ["sub1 Power", "cmd2 Suspend", "cmd3 Reboot", "cmd4 Other"]
        );
    }

    #[test]
    fn substitution_and_order() {
        let mut c = Config::default();
        c.entries
            .insert(1, entry("Up $(uptime -p) and $(whoami)", "x"));
        c.entries.insert(2, entry("Second", "y"));
        c.entries.insert(3, entry("Broken $(oops", "z"));
        c.order = vec![2, 1, 0, 200, 2];
        let items = rows(&c, &|cmd| format!("<{cmd}>"));
        assert_eq!(
            shape(&items),
            [
                "cmd2 Second",
                "cmd1 Up <uptime -p> and <whoami>",
                "cmd3 Broken $(oops"
            ]
        );
    }

    /// The most a settings file can hold stays within one menu.
    #[test]
    fn every_slot_fits() {
        let mut c = Config::default();
        for slot in 1..=SLOTS {
            c.entries
                .insert(slot, entry(&format!("---Item {slot}"), "x"));
        }
        assert!(rows(&c, &|_| String::new()).len() <= tuna_extension::limits::MAX_MENU_ITEMS);
    }

    #[test]
    fn starred_entries_are_a_submenu_and_the_app_grid_is_the_shells() {
        let mut c = Config::default();
        c.entries.insert(1, entry("Tools", ""));
        c.entries.insert(2, entry("*One", "one"));
        c.entries.insert(3, entry("*Apps", SHOW_APPLICATIONS));
        c.entries.insert(4, entry("After", "after"));
        let items = rows(&c, &|_| String::new());
        let tree: Vec<(&str, &str)> = items
            .iter()
            .map(|i| (i.id.as_str(), i.parent.as_str()))
            .collect();
        assert_eq!(
            tree,
            [
                ("sub1", ""),
                ("cmd2", "sub1"),
                ("cmd3", "sub1"),
                ("cmd4", "")
            ]
        );
        assert_eq!(items[0].kind, MenuItemKind::Submenu);
        assert!(items[2].show_applications && !items[1].show_applications);
    }

    #[test]
    fn bad_icons_fall_back() {
        let mut c = dakota();
        c.icon = "/home/user/logo.png".into();
        assert_eq!(c.button().0, FALLBACK_ICON);
        c.options = 0;
        assert_eq!(c.button().1, "Commands");
        c.options = 1;
        c.title = "Mine".into();
        assert_eq!(c.button().1, "Mine");
    }

    /// The shell's broker accepts the Dakota menu as built.
    #[test]
    fn broker_accepts_the_dakota_menu() {
        use std::collections::BTreeSet;
        use std::time::Instant;
        use tuna_extension::broker::{Outcome, Session};
        use tuna_extension::protocol::write_frame;
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../share/tuna/extensions/org.tuna.extensions.CommandMenu.toml");
        let text = std::fs::read_to_string(&path).unwrap();
        let m = tuna_extension::Manifest::parse(&text, &path, true).unwrap();
        let now = Instant::now();
        let mut session = Session::new(&m, &BTreeSet::new(), now);
        let frame = |r: &Request| {
            let mut wire = Vec::new();
            write_frame(&mut wire, r).unwrap();
            wire[4..].to_vec()
        };
        let hello = Request::Hello {
            api: tuna_extension::API_VERSION,
            id: ID.into(),
        };
        assert!(matches!(
            session.handle_frame(&frame(&hello), now),
            Ok(Outcome::Welcome(_))
        ));
        assert_eq!(
            session.handle_frame(&frame(&dakota().request(&host)), now),
            Ok(Outcome::Upsert(KEY.into()))
        );
    }

    #[test]
    fn manifest_parses() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../share/tuna/extensions/org.tuna.extensions.CommandMenu.toml");
        let text = std::fs::read_to_string(&path).unwrap();
        let m = tuna_extension::Manifest::parse(&text, &path, true).unwrap();
        assert_eq!(m.id, ID);
        assert_eq!(m.gnome_uuids, ["custom-command-list@storageb.github.com"]);
    }
}
