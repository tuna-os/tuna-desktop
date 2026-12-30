//! Overview search for the Extensions window (#1923).
//!
//! `tuna-extensions` serves `org.gnome.Shell.SearchProvider2`, like GNOME
//! Settings does for its panels, so typing an extension's name, a
//! built-in feature's name ("Dock", "Caffeine"), or one of their settings
//! ("Exit node", "Icon size") in the overview offers the page that holds
//! it. This module is the index and the matching, free of GTK and D-Bus.
//!
//! Result ids are `extension:<id>` or `builtin:<id>`, with `/<n>` for the
//! n-th settings row of that page. Every search term must occur in the
//! item's text (GNOME's rule for remote providers); items whose title
//! starts with the terms rank first.

use tuna_extension::manifest::{Manifest, SettingsRow};

/// The most results one query returns.
pub const MAX_RESULTS: usize = 20;
const EXTENSION: &str = "extension:";
const BUILTIN: &str = "builtin:";

/// Which page of the Extensions window a result opens.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Page {
    Extension(String),
    Builtin(String),
}

impl Page {
    /// The page's id in result ids and `--extension`.
    pub fn key(&self) -> String {
        match self {
            Page::Extension(id) => format!("{EXTENSION}{id}"),
            Page::Builtin(id) => format!("{BUILTIN}{id}"),
        }
    }

    /// The page a result id or a `--extension` argument names. A bare id
    /// is an installed extension's.
    pub fn parse(text: &str) -> Option<Page> {
        let page = text.split('/').next().unwrap_or(text);
        if let Some(id) = page.strip_prefix(BUILTIN) {
            return (!id.is_empty()).then(|| Page::Builtin(id.to_owned()));
        }
        let id = page.strip_prefix(EXTENSION).unwrap_or(page);
        tuna_extension::manifest::valid_id(id).then(|| Page::Extension(id.to_owned()))
    }
}

/// One searchable thing: a page, or a settings row on one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub title: String,
    pub description: String,
    pub page: Page,
    /// Lowercased text the terms are matched against.
    haystack: String,
}

/// A built-in feature as the index needs it.
pub struct BuiltinInfo<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub description: &'a str,
    pub rows: Vec<&'a SettingsRow>,
}

fn haystack(parts: &[&str]) -> String {
    parts
        .iter()
        .filter(|p| !p.is_empty())
        .map(|p| p.to_lowercase())
        .collect::<Vec<_>>()
        .join("\n")
}

fn page_items(
    out: &mut Vec<Item>,
    page: Page,
    title: &str,
    description: &str,
    extra: &[&str],
    rows: &[&SettingsRow],
) {
    let key = page.key();
    let mut parts = vec![title, description];
    parts.extend_from_slice(extra);
    out.push(Item {
        id: key.clone(),
        title: title.to_owned(),
        description: description.to_owned(),
        page: page.clone(),
        haystack: haystack(&parts),
    });
    for (n, row) in rows.iter().enumerate() {
        if row.title.trim().is_empty() {
            continue;
        }
        let where_ = if row.group.is_empty() {
            title.to_owned()
        } else {
            format!("{title} · {}", row.group)
        };
        out.push(Item {
            id: format!("{key}/{n}"),
            title: row.title.clone(),
            description: where_,
            page: page.clone(),
            haystack: haystack(&[&row.title, &row.subtitle, &row.group, title]),
        });
    }
}

/// Everything the window can open: installed extensions, then built-ins.
pub fn index(extensions: &[&Manifest], builtins: &[BuiltinInfo<'_>]) -> Vec<Item> {
    let mut out = Vec::new();
    for m in extensions {
        let rows: Vec<&SettingsRow> = m
            .settings
            .as_ref()
            .map(|s| s.rows.iter().collect())
            .unwrap_or_default();
        let mut extra: Vec<&str> = vec![&m.id];
        extra.extend(m.gnome_uuids.iter().map(String::as_str));
        page_items(
            &mut out,
            Page::Extension(m.id.clone()),
            &m.name,
            &m.description,
            &extra,
            &rows,
        );
    }
    for b in builtins {
        page_items(
            &mut out,
            Page::Builtin(b.id.to_owned()),
            b.title,
            b.description,
            &[b.id],
            &b.rows,
        );
    }
    out
}

/// GNOME's terms: lowercased, empty ones dropped.
pub fn normalize(terms: &[String]) -> Vec<String> {
    terms
        .iter()
        .map(|t| t.trim().to_lowercase())
        .filter(|t| !t.is_empty())
        .collect()
}

fn rank(item: &Item, terms: &[String]) -> Option<u8> {
    if terms.is_empty() || !terms.iter().all(|t| item.haystack.contains(t.as_str())) {
        return None;
    }
    let title = item.title.to_lowercase();
    let words: Vec<&str> = title.split(|c: char| !c.is_alphanumeric()).collect();
    Some(if title.starts_with(terms[0].as_str()) {
        0
    } else if terms
        .iter()
        .all(|t| words.iter().any(|w| w.starts_with(t.as_str())))
    {
        1
    } else if terms.iter().all(|t| title.contains(t.as_str())) {
        2
    } else {
        3
    })
}

/// Result ids for `terms`, best first, at most [`MAX_RESULTS`].
pub fn search<'a>(items: impl IntoIterator<Item = &'a Item>, terms: &[String]) -> Vec<String> {
    let terms = normalize(terms);
    let mut hits: Vec<(u8, usize, &Item)> = items
        .into_iter()
        .enumerate()
        .filter_map(|(n, item)| rank(item, &terms).map(|r| (r, n, item)))
        .collect();
    hits.sort_by_key(|(r, n, _)| (*r, *n));
    hits.into_iter()
        .take(MAX_RESULTS)
        .map(|(_, _, item)| item.id.clone())
        .collect()
}

/// A narrower search within `previous` results.
pub fn subsearch(items: &[Item], previous: &[String], terms: &[String]) -> Vec<String> {
    search(items.iter().filter(|i| previous.contains(&i.id)), terms)
}

pub fn find<'a>(items: &'a [Item], id: &str) -> Option<&'a Item> {
    items.iter().find(|i| i.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn manifest(text: &str) -> Manifest {
        Manifest::parse(
            text,
            Path::new("/x/org.tuna.extensions.Tailscale.toml"),
            true,
        )
        .unwrap()
    }

    fn tailscale() -> Manifest {
        manifest(
            r#"id = "org.tuna.extensions.Tailscale"
name = "Tailscale"
description = "Connect, disconnect and choose an exit node"
exec = "/bin/true"
api = 1
gnome-uuid = ["tailscale-gnome-qs@tailscale-qs.github.io"]
[settings]
schema = "org.tuna.extensions.tailscale"
[[settings.row]]
key = "show-exit-node-icon"
title = "Show exit node icon"
subtitle = "In the top bar while one is used"
[[settings.row]]
key = "refresh"
title = "Refresh interval"
group = "Advanced"
"#,
        )
    }

    fn items() -> Vec<Item> {
        let ts = tailscale();
        let rows = [crate::extension_settings::row(
            "icon-size",
            "Icon Size",
            "",
            "Position and Size",
        )];
        index(
            &[&ts],
            &[BuiltinInfo {
                id: "dock",
                title: "Dock",
                description: "Keep the dash on screen outside the overview",
                rows: rows.iter().collect(),
            }],
        )
    }

    fn q(text: &str) -> Vec<String> {
        search(
            &items(),
            &text.split(' ').map(str::to_owned).collect::<Vec<_>>(),
        )
    }

    #[test]
    fn an_extension_is_found_by_its_name_id_and_description() {
        assert_eq!(q("tail")[0], "extension:org.tuna.extensions.Tailscale");
        assert!(
            q("tailscale-gnome-qs").contains(&"extension:org.tuna.extensions.Tailscale".to_owned())
        );
        assert!(q("disconnect").contains(&"extension:org.tuna.extensions.Tailscale".to_owned()));
    }

    #[test]
    fn a_settings_row_is_found_and_ranks_above_its_page() {
        let hits = q("exit node");
        assert_eq!(hits[0], "extension:org.tuna.extensions.Tailscale/0");
        assert!(hits.contains(&"extension:org.tuna.extensions.Tailscale".to_owned()));
        let row = find(&items(), "extension:org.tuna.extensions.Tailscale/1")
            .cloned()
            .unwrap();
        assert_eq!(row.description, "Tailscale · Advanced");
        assert_eq!(
            row.page,
            Page::Extension("org.tuna.extensions.Tailscale".into())
        );
    }

    #[test]
    fn builtins_and_their_rows_are_found() {
        assert_eq!(q("dock")[0], "builtin:dock");
        assert_eq!(q("icon size")[0], "builtin:dock/0");
        // Matching the page's name finds its rows too.
        assert!(q("dock icon").contains(&"builtin:dock/0".to_owned()));
    }

    #[test]
    fn every_term_must_match() {
        assert!(q("tailscale caffeine").is_empty());
        assert!(q("").is_empty());
        assert!(q("zzz").is_empty());
    }

    #[test]
    fn subsearch_narrows_previous_results() {
        let all = items();
        let first = search(&all, &["s".to_owned()]);
        let narrowed = subsearch(&all, &first, &["size".to_owned()]);
        assert_eq!(narrowed, ["builtin:dock/0"]);
    }

    #[test]
    fn pages_parse_from_result_ids_and_arguments() {
        assert_eq!(
            Page::parse("extension:org.a.B/3"),
            Some(Page::Extension("org.a.B".into()))
        );
        assert_eq!(
            Page::parse("org.a.B"),
            Some(Page::Extension("org.a.B".into()))
        );
        assert_eq!(
            Page::parse("builtin:dock"),
            Some(Page::Builtin("dock".into()))
        );
        assert_eq!(Page::parse("builtin:"), None);
        assert_eq!(Page::parse("not an id"), None);
        assert_eq!(Page::parse("builtin:dock").unwrap().key(), "builtin:dock");
    }
}
