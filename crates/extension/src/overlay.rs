//! What an extension adds to and changes in Tuna Settings and Tuna Setup,
//! from the `settings-page`, `settings-change`, `setup-page` and
//! `setup-change` tables of its manifest (docs/extensions.md, "Settings and
//! Setup").
//!
//! Only data: the two apps draw it with their own widgets, and no code of
//! the extension runs in them.
//!
//! This file is the same in tuna-os/tuna-desktop
//! (`crates/extension/src/overlay.rs`), whose shell validates manifests, and
//! in hanthor/rune-adwaita (`apps/tuna-overlay/src/overlay.rs`), whose apps
//! draw them. Change both: `runa/overlay-in-step` compares them.

use serde::Deserialize;

/// Most pages, and most changes, one manifest may carry for each app.
pub const MAX_PAGES: usize = 16;
/// Most groups on a page or in a change.
pub const MAX_GROUPS: usize = 16;
/// Most rows in a group, rows a change places, and rows it hides.
pub const MAX_ROWS: usize = 64;
/// Most choices of one row.
pub const MAX_CHOICES: usize = 32;
/// Most words in a command.
pub const MAX_WORDS: usize = 32;

/// Pages of Settings that stay, so that an extension can be turned off.
pub const SETTINGS_KEPT: &[&str] = &["applications", "extensions"];
/// Pages of Setup that stay: they make the account, or end the run.
pub const SETUP_KEPT: &[&str] = &["account", "password", "done"];

/// The four tables. Other keys are not looked at, so the apps can read a
/// whole manifest as this.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Overlay {
    #[serde(rename = "settings-page")]
    pub settings_pages: Vec<SettingsPage>,
    #[serde(rename = "settings-change")]
    pub settings_changes: Vec<SettingsChange>,
    #[serde(rename = "setup-page")]
    pub setup_pages: Vec<SetupPage>,
    #[serde(rename = "setup-change")]
    pub setup_changes: Vec<SetupChange>,
}

/// A page Settings doesn't have.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct SettingsPage {
    /// Opens the page from the command line: `tuna-settings ID`.
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// A themed icon, for the sidebar.
    #[serde(default)]
    pub icon: String,
    /// The page it is inside, which gets a row that leads to it. Without
    /// one it is in the sidebar.
    #[serde(default)]
    pub parent: Option<String>,
    /// The page of the sidebar it comes after; the last one without it.
    #[serde(default)]
    pub after: Option<String>,
    #[serde(default, rename = "group")]
    pub groups: Vec<Group>,
}

/// A change to a page Settings has.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct SettingsChange {
    pub page: String,
    /// Takes the page out of the sidebar, the search and the page it is in.
    #[serde(default)]
    pub hide: bool,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    /// Rows to take out, by id.
    #[serde(default)]
    pub hide_rows: Vec<String>,
    /// Groups to add. One without a place goes to the end.
    #[serde(default, rename = "group")]
    pub groups: Vec<Group>,
    /// Rows to add to a group that is there. Each needs a place.
    #[serde(default, rename = "row")]
    pub rows: Vec<Row>,
}

/// Which runs of Setup show a page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum When {
    /// A person's first login, where settings are that person's.
    #[default]
    FirstLogin,
    /// A new computer, before there is an account. Settings changed then
    /// are not the new account's.
    NewComputer,
    Both,
}

/// A page Setup doesn't have.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct SetupPage {
    /// Opens the page from the command line: `tuna-setup --page ID`.
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// A themed icon, above the title.
    #[serde(default)]
    pub icon: String,
    /// The page of Setup it comes after; the last before the end without it.
    #[serde(default)]
    pub after: Option<String>,
    #[serde(default)]
    pub when: When,
    #[serde(default, rename = "group")]
    pub groups: Vec<Group>,
}

/// A change to a page Setup has.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct SetupChange {
    pub page: String,
    #[serde(default)]
    pub hide: bool,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    /// Groups to add at the end.
    #[serde(default, rename = "group")]
    pub groups: Vec<Group>,
}

/// Rows in one card.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Group {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// In a `settings-change`: goes before the group that has this row.
    #[serde(default)]
    pub before: Option<String>,
    /// In a `settings-change`: goes after the group that has this row.
    #[serde(default)]
    pub after: Option<String>,
    #[serde(default, rename = "row")]
    pub rows: Vec<Row>,
}

/// How a row shows its setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Widget {
    Switch,
    Combo,
    Spin,
    Slider,
    Entry,
}

/// One row. It shows a setting (`key`), starts a program (`run`), opens a
/// link (`uri`) or a page of Settings (`open`), or only says something.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct Row {
    pub title: String,
    pub subtitle: String,
    /// A themed icon before the title.
    pub icon: String,
    /// A GSettings key. The row is hidden where it isn't installed.
    pub key: Option<String>,
    /// The key's schema; the manifest's `[settings]` schema without it.
    pub schema: Option<String>,
    /// Where a relocatable schema is.
    pub path: Option<String>,
    /// By the key's type without it.
    pub widget: Option<Widget>,
    pub choices: Vec<Choice>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    /// A program and its arguments, run as the user and without a shell.
    /// The row is hidden where the program isn't installed.
    pub run: Vec<String>,
    pub uri: Option<String>,
    pub open: Option<String>,
    /// In a `settings-change`: goes before the row with this id.
    pub before: Option<String>,
    /// In a `settings-change`: goes after the row with this id.
    pub after: Option<String>,
}

/// One value of a row that offers several.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    pub value: String,
    pub label: String,
}

/// What the rest of a manifest says that the tables depend on.
#[derive(Debug, Clone, Copy, Default)]
pub struct Rules<'a> {
    /// The manifest is the system's. Only those may hide or rename what is
    /// there, and change Setup, which can run before there is an account.
    pub system: bool,
    /// The manifest has a `[sandbox]`, which `run` would be a way around.
    pub sandboxed: bool,
    /// The `[settings]` schema.
    pub schema: Option<&'a str>,
}

impl Overlay {
    /// Whether there is anything for Settings.
    pub fn for_settings(&self) -> bool {
        !(self.settings_pages.is_empty() && self.settings_changes.is_empty())
    }

    /// Whether there is anything for Setup.
    pub fn for_setup(&self) -> bool {
        !(self.setup_pages.is_empty() && self.setup_changes.is_empty())
    }

    /// Checks what the types can't say.
    pub fn validate(&self, rules: Rules<'_>) -> Result<(), String> {
        for (what, n) in [
            ("settings-page", self.settings_pages.len()),
            ("settings-change", self.settings_changes.len()),
            ("setup-page", self.setup_pages.len()),
            ("setup-change", self.setup_changes.len()),
        ] {
            at_most(what, n, MAX_PAGES)?;
        }
        if self.for_setup() && !rules.system {
            return Err("only an extension of the system can change Setup".into());
        }
        let mut ids = Vec::new();
        for page in &self.settings_pages {
            let what = format!("settings-page `{}`", page.id);
            new_page(&what, &page.id, &mut ids)?;
            text(&what, &page.title, &page.description, &page.icon)?;
            for other in page.parent.iter().chain(&page.after) {
                page_id(&what, other)?;
            }
            if page.parent.is_some() && page.after.is_some() {
                return Err(format!("{what}: `after` is for pages without a `parent`"));
            }
            groups(&what, &page.groups, rules, Place::None)?;
        }
        for change in &self.settings_changes {
            let what = format!("settings-change `{}`", change.page);
            page_id(&what, &change.page)?;
            let takes = change.hide
                || change.title.is_some()
                || change.icon.is_some()
                || !change.hide_rows.is_empty();
            if takes && !rules.system {
                return Err(format!(
                    "{what}: only an extension of the system can hide or rename"
                ));
            }
            if change.hide && SETTINGS_KEPT.contains(&change.page.as_str()) {
                return Err(format!("{what}: this page can't be hidden"));
            }
            renamed(&what, change.title.as_deref(), change.icon.as_deref())?;
            at_most(&what, change.hide_rows.len(), MAX_ROWS)?;
            for id in &change.hide_rows {
                row_id(&what, id)?;
            }
            groups(&what, &change.groups, rules, Place::May)?;
            at_most(&what, change.rows.len(), MAX_ROWS)?;
            for row in &change.rows {
                row.validate(&what, rules, Place::Must)?;
            }
        }
        ids.clear();
        for page in &self.setup_pages {
            let what = format!("setup-page `{}`", page.id);
            new_page(&what, &page.id, &mut ids)?;
            text(&what, &page.title, &page.description, &page.icon)?;
            if let Some(after) = &page.after {
                page_id(&what, after)?;
                if after == "done" {
                    return Err(format!("{what}: nothing comes after the last page"));
                }
            }
            groups(&what, &page.groups, rules, Place::None)?;
            no_open(&what, &page.groups)?;
        }
        for change in &self.setup_changes {
            let what = format!("setup-change `{}`", change.page);
            page_id(&what, &change.page)?;
            if change.hide && SETUP_KEPT.contains(&change.page.as_str()) {
                return Err(format!("{what}: this page can't be hidden"));
            }
            renamed(&what, change.title.as_deref(), change.icon.as_deref())?;
            long(
                &what,
                "description",
                change.description.as_deref().unwrap_or(""),
            )?;
            groups(&what, &change.groups, rules, Place::None)?;
            no_open(&what, &change.groups)?;
        }
        Ok(())
    }
}

/// Whether something may say where it goes.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    None,
    May,
    Must,
}

fn at_most(what: &str, n: usize, most: usize) -> Result<(), String> {
    if n > most {
        return Err(format!("{what}: {n} entries, and {most} is the most"));
    }
    Ok(())
}

fn page_id(what: &str, id: &str) -> Result<(), String> {
    let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_';
    if id.is_empty() || id.len() > 64 || id.starts_with('-') || !id.bytes().all(plain) {
        return Err(format!("{what}: `{id}` is not the id of a page"));
    }
    Ok(())
}

fn new_page(what: &str, id: &str, seen: &mut Vec<String>) -> Result<(), String> {
    page_id(what, id)?;
    if seen.iter().any(|s| s == id) {
        return Err(format!("{what}: there are two"));
    }
    seen.push(id.to_owned());
    Ok(())
}

fn row_id(what: &str, id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > 256 || id.chars().any(char::is_control) {
        return Err(format!("{what}: a row's id is empty or too long"));
    }
    Ok(())
}

/// Plain text that stays on the line it is on: no control characters, line
/// separators or marks that reorder what is around them.
fn plain(text: &str) -> bool {
    !text.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                '\u{2028}' | '\u{2029}' | '\u{200e}' | '\u{200f}' | '\u{061c}'
            )
            || ('\u{202a}'..='\u{202e}').contains(&c)
            || ('\u{2066}'..='\u{2069}').contains(&c)
    })
}

fn short(what: &str, name: &str, text: &str) -> Result<(), String> {
    if text.trim().is_empty() || text.len() > 64 || !plain(text) {
        return Err(format!("{what}: {name} must be plain text of 1-64 bytes"));
    }
    Ok(())
}

fn long(what: &str, name: &str, text: &str) -> Result<(), String> {
    if text.len() > 512 || !plain(text) {
        return Err(format!(
            "{what}: {name} must be plain text, at most 512 bytes"
        ));
    }
    Ok(())
}

fn icon(what: &str, name: &str) -> Result<(), String> {
    let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+');
    if name.len() > 128 || name.starts_with('.') || !name.bytes().all(plain) {
        return Err(format!("{what}: icon must be a themed icon name"));
    }
    Ok(())
}

fn text(what: &str, title: &str, description: &str, icon_name: &str) -> Result<(), String> {
    short(what, "title", title)?;
    long(what, "description", description)?;
    icon(what, icon_name)
}

fn renamed(what: &str, title: Option<&str>, icon_name: Option<&str>) -> Result<(), String> {
    if let Some(title) = title {
        short(what, "title", title)?;
    }
    icon(what, icon_name.unwrap_or(""))
}

fn placed(
    what: &str,
    before: &Option<String>,
    after: &Option<String>,
    place: Place,
) -> Result<(), String> {
    match (before, after) {
        (Some(_), Some(_)) => Err(format!("{what}: `before` and `after` exclude each other")),
        (None, None) if place == Place::Must => {
            Err(format!("{what}: a row needs `before` or `after`"))
        }
        (None, None) => Ok(()),
        _ if place == Place::None => Err(format!(
            "{what}: `before` and `after` are for what a settings-change adds"
        )),
        (Some(id), None) | (None, Some(id)) => row_id(what, id),
    }
}

fn groups(what: &str, all: &[Group], rules: Rules<'_>, place: Place) -> Result<(), String> {
    at_most(what, all.len(), MAX_GROUPS)?;
    for group in all {
        if !group.title.is_empty() {
            short(what, "the title of a group", &group.title)?;
        }
        long(what, "the description of a group", &group.description)?;
        placed(what, &group.before, &group.after, place)?;
        at_most(what, group.rows.len(), MAX_ROWS)?;
        for row in &group.rows {
            row.validate(what, rules, Place::None)?;
        }
    }
    Ok(())
}

fn no_open(what: &str, all: &[Group]) -> Result<(), String> {
    match all.iter().flat_map(|g| &g.rows).find(|r| r.open.is_some()) {
        Some(row) => Err(format!(
            "{what}: row `{}`: `open` is for Settings",
            row.title
        )),
        None => Ok(()),
    }
}

impl Row {
    fn validate(&self, page: &str, rules: Rules<'_>, place: Place) -> Result<(), String> {
        short(page, "the title of a row", &self.title)?;
        let what = &format!("{page}: row `{}`", self.title);
        long(what, "subtitle", &self.subtitle)?;
        icon(what, &self.icon)?;
        placed(what, &self.before, &self.after, place)?;
        let does = [
            self.key.is_some(),
            !self.run.is_empty(),
            self.uri.is_some(),
            self.open.is_some(),
        ];
        if does.into_iter().filter(|d| *d).count() > 1 {
            return Err(format!(
                "{what}: `key`, `run`, `uri` and `open` exclude each other"
            ));
        }
        self.validate_key(what, rules)?;
        if !self.run.is_empty() {
            if rules.sandboxed && !rules.system {
                return Err(format!("{what}: `run` would leave the sandbox"));
            }
            at_most(what, self.run.len(), MAX_WORDS)?;
            let program = &self.run[0];
            let named = program.starts_with('/') || !program.contains('/');
            if program.is_empty() || !named || program.split('/').any(|p| p == "..") {
                return Err(format!(
                    "{what}: `run` starts with a program's name or absolute path"
                ));
            }
            if self.run.iter().any(|w| w.len() > 1024 || w.contains('\0')) {
                return Err(format!("{what}: a word of `run` is too long"));
            }
        }
        if let Some(uri) = &self.uri {
            let known = ["https://", "http://", "help:", "appstream:"];
            let fits = uri.len() <= 1024 && uri.bytes().all(|b| b.is_ascii_graphic());
            if !fits || !known.iter().any(|k| uri.starts_with(k)) {
                return Err(format!(
                    "{what}: `uri` must be a web, help: or appstream: address"
                ));
            }
        }
        match &self.open {
            Some(open) => page_id(what, open),
            None => Ok(()),
        }
    }

    fn validate_key(&self, what: &str, rules: Rules<'_>) -> Result<(), String> {
        let Some(key) = &self.key else {
            let set = self.schema.is_some()
                || self.path.is_some()
                || self.widget.is_some()
                || !self.choices.is_empty()
                || [self.min, self.max, self.step].iter().any(Option::is_some);
            return if set {
                Err(format!(
                    "{what}: says how to show a setting, without a `key`"
                ))
            } else {
                Ok(())
            };
        };
        let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
        if key.is_empty() || key.len() > 64 || !key.bytes().all(plain) {
            return Err(format!("{what}: `{key}` is not a key name"));
        }
        let Some(schema) = self.schema.as_deref().or(rules.schema) else {
            return Err(format!("{what}: needs a `schema`"));
        };
        let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_');
        if !schema.contains('.') || schema.len() > 128 || !schema.bytes().all(plain) {
            return Err(format!("{what}: `{schema}` is not a schema id"));
        }
        if let Some(path) = &self.path {
            // GIO aborts a program that opens a schema at any other path.
            let fits = path.starts_with('/') && path.ends_with('/') && !path.contains("//");
            if !fits || path.len() > 256 || path.chars().any(char::is_control) {
                return Err(format!(
                    "{what}: path must start and end with `/`, without `//`"
                ));
            }
        }
        at_most(what, self.choices.len(), MAX_CHOICES)?;
        for choice in &self.choices {
            short(what, "the label of a choice", &choice.label)?;
            if choice.value.len() > 64 {
                return Err(format!("{what}: the value of a choice is too long"));
            }
        }
        let numbers = [self.min, self.max, self.step];
        if numbers.into_iter().flatten().any(|n| !n.is_finite()) {
            return Err(format!("{what}: min, max and step must be finite"));
        }
        if matches!((self.min, self.max), (Some(min), Some(max)) if min > max) {
            return Err(format!("{what}: min is above max"));
        }
        if self.step.is_some_and(|s| s <= 0.0) {
            return Err(format!("{what}: step must be positive"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SYSTEM: Rules<'_> = Rules {
        system: true,
        sandboxed: false,
        schema: None,
    };
    const USER: Rules<'_> = Rules {
        system: false,
        ..SYSTEM
    };

    fn check(text: &str, rules: Rules<'_>) -> Result<Overlay, String> {
        let overlay: Overlay = toml::from_str(text).map_err(|e| e.to_string())?;
        overlay.validate(rules)?;
        Ok(overlay)
    }

    /// One row on a page of its own.
    fn row(text: &str, rules: Rules<'_>) -> Result<Overlay, String> {
        let page = "[[settings-page]]\nid = \"p\"\ntitle = \"P\"\n[[settings-page.group]]\n";
        check(
            &format!("{page}[[settings-page.group.row]]\ntitle = \"R\"\n{text}"),
            rules,
        )
    }

    #[test]
    fn a_whole_overlay_is_read_from_among_other_keys() {
        let all = check(
            r#"
id = "org.example.Look"
capabilities = ["extend-settings"]

[[settings-page]]
id = "look"
title = "Look"
icon = "starred-symbolic"
after = "power"

[[settings-page.group]]
title = "Size"

[[settings-page.group.row]]
title = "Icons"
schema = "org.example.look"
key = "icon-size"
widget = "slider"
min = 16
max = 64

[[settings-change]]
page = "appearance"
hide-rows = ["org.gnome.desktop.interface.accent-color"]

[[settings-change.row]]
title = "More"
open = "look"
after = "open-dock"

[[setup-page]]
id = "look"
title = "Look"
after = "privacy"
when = "both"

[[setup-change]]
page = "phone"
hide = true
"#,
            SYSTEM,
        )
        .unwrap();
        assert!(all.for_settings() && all.for_setup());
        let size = &all.settings_pages[0].groups[0].rows[0];
        assert_eq!((size.widget, size.max), (Some(Widget::Slider), Some(64.0)));
        assert_eq!(
            all.settings_changes[0].rows[0].open.as_deref(),
            Some("look")
        );
        assert_eq!(all.setup_pages[0].when, When::Both);
        assert!(all.setup_changes[0].hide);
        let none = check("id = \"org.example.None\"", USER).unwrap();
        assert!(!none.for_settings() && !none.for_setup());
    }

    #[test]
    fn only_the_systems_extensions_take_away_or_change_setup() {
        for text in [
            "[[settings-change]]\npage = \"power\"\nhide = true\n",
            "[[settings-change]]\npage = \"power\"\ntitle = \"Energy\"\n",
            "[[settings-change]]\npage = \"power\"\nicon = \"a\"\n",
            "[[settings-change]]\npage = \"power\"\nhide-rows = [\"a\"]\n",
            "[[setup-page]]\nid = \"p\"\ntitle = \"P\"\n",
            "[[setup-change]]\npage = \"privacy\"\nhide = true\n",
        ] {
            assert!(check(text, SYSTEM).is_ok(), "{text}");
            assert!(check(text, USER).unwrap_err().contains("system"), "{text}");
        }
        let adds = "[[settings-change]]\npage = \"power\"\n[[settings-change.group]]\n";
        assert!(check(adds, USER).is_ok());
    }

    #[test]
    fn what_turns_extensions_off_and_makes_accounts_stays() {
        for page in SETTINGS_KEPT {
            let text = format!("[[settings-change]]\npage = \"{page}\"\nhide = true\n");
            assert!(check(&text, SYSTEM).is_err(), "{page}");
        }
        for page in SETUP_KEPT {
            let text = format!("[[setup-change]]\npage = \"{page}\"\nhide = true\n");
            assert!(check(&text, SYSTEM).is_err(), "{page}");
        }
    }

    #[test]
    fn a_row_does_one_thing() {
        let key = "schema = \"org.example.a\"\nkey = \"b\"\n";
        for good in [
            "",
            key,
            "run = [\"bazaar\", \"--new\"]",
            "run = [\"/usr/bin/bazaar\"]",
            "uri = \"https://example.org/a?b=c\"",
            "open = \"dock\"",
        ] {
            assert!(row(good, USER).is_ok(), "{good}");
        }
        for bad in [
            "key = \"b\"",
            "schema = \"org.example.a\"",
            "widget = \"switch\"",
            "schema = \"org.example.a\"\nkey = \"Not A Key\"",
            "schema = \"nodots\"\nkey = \"b\"",
            "schema = \"org.example.a\"\nkey = \"b\"\npath = \"/a\"",
            "schema = \"org.example.a\"\nkey = \"b\"\npath = \"/a//b/\"",
            "schema = \"org.example.a\"\nkey = \"b\"\nrun = [\"c\"]",
            "schema = \"org.example.a\"\nkey = \"b\"\nmin = 2\nmax = 1",
            "schema = \"org.example.a\"\nkey = \"b\"\nmin = nan",
            "schema = \"org.example.a\"\nkey = \"b\"\nstep = 0",
            "schema = \"org.example.a\"\nkey = \"b\"\nwidget = \"dial\"",
            "run = [\"\"]",
            "run = [\"bin/a\"]",
            "run = [\"/usr/../a\"]",
            "uri = \"file:///etc/passwd\"",
            "uri = \"javascript:a\"",
            "open = \"Not A Page\"",
            "after = \"a\"",
            "typo = true",
        ] {
            assert!(row(bad, SYSTEM).is_err(), "{bad}");
        }
        let with_schema = Rules {
            schema: Some("org.example.a"),
            ..USER
        };
        assert!(row("key = \"b\"", with_schema).is_ok());
    }

    #[test]
    fn a_sandboxed_extension_of_the_user_starts_no_program() {
        let sandboxed = |system| Rules {
            system,
            sandboxed: true,
            schema: None,
        };
        let run = "run = [\"true\"]";
        assert!(row(run, sandboxed(false)).unwrap_err().contains("sandbox"));
        assert!(row(run, sandboxed(true)).is_ok());
    }

    #[test]
    fn rows_of_a_change_say_where_they_go() {
        let change = "[[settings-change]]\npage = \"power\"\n[[settings-change.row]]\n";
        let with = |place: &str| check(&format!("{change}title = \"R\"\n{place}"), USER);
        assert!(with("").is_err());
        assert!(with("after = \"a\"").is_ok());
        assert!(with("before = \"org.gnome.desktop.session.idle-delay\"").is_ok());
        assert!(with("before = \"a\"\nafter = \"b\"").is_err());
    }

    #[test]
    fn text_is_plain_and_bounded() {
        let page = |title: &str, icon: &str| {
            let text =
                format!("[[settings-page]]\nid = \"p\"\ntitle = \"{title}\"\nicon = \"{icon}\"");
            check(&text, USER)
        };
        assert!(page("Ünïcode", "a-b_c.d-symbolic").is_ok());
        for (title, icon) in [
            ("", "a"),
            ("a\\nb", "a"),
            ("a\\u202Eb", "a"),
            (&"x".repeat(65) as &str, "a"),
            ("a", "/etc/a.svg"),
            ("a", "../a"),
        ] {
            assert!(page(title, icon).is_err(), "{title:?} {icon:?}");
        }
        let one = "[[settings-page]]\nid = \"p\"\ntitle = \"P\"\n";
        assert!(check(&one.repeat(2), USER).is_err(), "two with one id");
        let many: String = (0..=MAX_PAGES)
            .map(|i| format!("[[settings-page]]\nid = \"p{i}\"\ntitle = \"P\"\n"))
            .collect();
        assert!(check(&many, USER).is_err());
    }
}
