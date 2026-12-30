//! A Flatpak app: its ID, the name of the remote it came from and its branch.

use serde::{Deserialize, Serialize};

use crate::{short, Why};

/// A Flatpak app. The remote is a plain name; whether this computer has a
/// remote of that name is for the caller to look up.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct App {
    id: String,
    remote: String,
    branch: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawApp {
    id: String,
    remote: String,
    branch: String,
}

impl RawApp {
    pub(crate) fn check(&self) -> Result<App, Why> {
        App::new(&self.id, &self.remote, &self.branch)
    }
}

impl App {
    pub fn new(id: &str, remote: &str, branch: &str) -> Result<Self, Why> {
        for text in [id, remote, branch] {
            short(text)?;
        }
        if !is_app_id(id) {
            return Err(Why::AppId);
        }
        if !is_plain_name(remote) {
            return Err(Why::Remote);
        }
        if !is_plain_name(branch) {
            return Err(Why::Branch);
        }
        Ok(Self {
            id: id.to_owned(),
            remote: remote.to_owned(),
            branch: branch.to_owned(),
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn remote(&self) -> &str {
        &self.remote
    }

    pub fn branch(&self) -> &str {
        &self.branch
    }
}

/// `flatpak_is_valid_name`: at least three parts of letters, digits and `_`,
/// none starting with a digit, and `-` in the last part only. Nothing that
/// passes starts with `-`: the first part may not contain one.
fn is_app_id(id: &str) -> bool {
    let parts: Vec<&str> = id.split('.').collect();
    let last = parts.len() - 1;
    parts.len() >= 3
        && parts.iter().enumerate().all(|(i, part)| {
            !part.is_empty()
                && !part.starts_with(|c: char| c.is_ascii_digit() || c == '-')
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || (c == '-' && i == last))
        })
}

/// A remote's or a branch's name. Narrower than Flatpak's own rule: not a
/// leading `-`, which could be read as an option, or a leading `.`, and not
/// a name `flatpak install` opens as a file.
fn is_plain_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    name.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        && !lower.ends_with(".flatpakref")
        && !lower.ends_with(".flatpak")
        && !lower.ends_with(".flatpakrepo")
}
