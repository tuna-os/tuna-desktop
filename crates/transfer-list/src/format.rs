//! The file: JSON with a format name and a version.

use std::fmt;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use crate::account::RawAccount;
use crate::app::RawApp;
use crate::setting::{RawSetting, Written, KEYS};
use crate::{Account, App, Extension, Installed, Setting, Why};

const FORMAT: &str = "org.tunaos.TransferList";
const VERSION: u64 = 1;

/// The largest file, in bytes. Read no more than one byte past it.
pub const MAX_BYTES: usize = 256 * 1024;
const MAX_ACCOUNTS: usize = 64;
const MAX_APPS: usize = 1000;
const MAX_EXTENSIONS: usize = 128;

/// Why no part of a file is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unreadable {
    TooLarge,
    NotAList,
    /// Written by a newer version, or not by this program.
    Version,
    TooManyItems,
}

impl fmt::Display for Unreadable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::TooLarge => "This file is too large to be a transfer list.",
            Self::NotAList => "This file is not a transfer list.",
            Self::Version => {
                "This list was made by a different version. Update this computer and try again."
            }
            Self::TooManyItems => "This list has too many items.",
        })
    }
}

impl std::error::Error for Unreadable {}

/// What was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The item's place in its part of the list, from 1.
    Account(usize),
    App(usize),
    Extension(usize),
    Setting(usize),
    /// A setting that can be carried, with a value that can't. By its title.
    KnownSetting(&'static str),
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(place) => write!(f, "Account {place}"),
            Self::App(place) => write!(f, "App {place}"),
            Self::Extension(place) => write!(f, "Extension {place}"),
            Self::Setting(place) => write!(f, "Setting {place}"),
            Self::KnownSetting(title) => f.write_str(title),
        }
    }
}

/// An item that was refused, without its text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RefusedItem {
    pub what: Refused,
    pub why: Why,
}

/// A list that was read: what passed every check, and what did not.
#[derive(Clone, Default)]
pub struct List {
    pub accounts: Vec<Account>,
    pub apps: Vec<App>,
    pub extensions: Vec<Extension>,
    pub settings: Vec<Setting>,
    pub refused: Vec<RefusedItem>,
}

#[derive(Deserialize)]
struct Header {
    format: String,
    version: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    #[serde(rename = "format")]
    _format: String,
    #[serde(rename = "version")]
    _version: u64,
    #[serde(default)]
    accounts: Vec<Json>,
    #[serde(default)]
    apps: Vec<Json>,
    #[serde(default)]
    extensions: Vec<Json>,
    #[serde(default)]
    settings: Vec<Json>,
}

#[derive(Serialize)]
struct Output<'a> {
    format: &'static str,
    version: u64,
    accounts: &'a [Account],
    apps: &'a [App],
    extensions: Vec<&'a str>,
    settings: Vec<Written>,
}

/// Reads a list from an unknown author. An item that fails a check is
/// refused and the rest is kept; a file that is not a list of this version,
/// or is too large, gives nothing.
pub fn read(bytes: &[u8], installed: &Installed) -> Result<List, Unreadable> {
    if bytes.len() > MAX_BYTES {
        return Err(Unreadable::TooLarge);
    }
    let header: Header = serde_json::from_slice(bytes).map_err(|_| Unreadable::NotAList)?;
    if header.format != FORMAT {
        return Err(Unreadable::NotAList);
    }
    if header.version != VERSION {
        return Err(Unreadable::Version);
    }
    let body: Body = serde_json::from_slice(bytes).map_err(|_| Unreadable::NotAList)?;
    if body.accounts.len() > MAX_ACCOUNTS
        || body.apps.len() > MAX_APPS
        || body.extensions.len() > MAX_EXTENSIONS
        || body.settings.len() > KEYS.len()
    {
        return Err(Unreadable::TooManyItems);
    }

    let mut list = List::default();
    for (index, item) in body.accounts.into_iter().enumerate() {
        let account = raw::<RawAccount>(item).and_then(|raw| raw.check());
        match account.and_then(|account| once(!list.accounts.contains(&account), account)) {
            Ok(account) => list.accounts.push(account),
            Err(why) => list.refuse(Refused::Account(index + 1), why),
        }
    }
    for (index, item) in body.apps.into_iter().enumerate() {
        let app = raw::<RawApp>(item).and_then(|raw| raw.check());
        // The same app twice, whatever its remote or branch, is one choice too many.
        match app.and_then(|app| once(list.apps.iter().all(|a| a.id() != app.id()), app)) {
            Ok(app) => list.apps.push(app),
            Err(why) => list.refuse(Refused::App(index + 1), why),
        }
    }
    for (index, item) in body.extensions.into_iter().enumerate() {
        let extension = raw::<String>(item).and_then(|uuid| Extension::new(&uuid));
        match extension.and_then(|new| once(!list.extensions.contains(&new), new)) {
            Ok(extension) => list.extensions.push(extension),
            Err(why) => list.refuse(Refused::Extension(index + 1), why),
        }
    }
    for (index, item) in body.settings.into_iter().enumerate() {
        let raw = raw::<RawSetting>(item);
        let what = match raw.as_ref().ok().and_then(RawSetting::key) {
            Some(key) => Refused::KnownSetting(key.title),
            None => Refused::Setting(index + 1),
        };
        let setting = raw.and_then(|raw| raw.check(installed)).and_then(|new| {
            let first = list
                .settings
                .iter()
                .all(|old| !std::ptr::eq(old.key(), new.key()));
            once(first, new)
        });
        match setting {
            Ok(setting) => list.settings.push(setting),
            Err(why) => list.refuse(what, why),
        }
    }
    Ok(list)
}

/// The file for these items, which passed the checks when they were made.
/// Fails where [`read`] would refuse the whole file.
pub fn write(
    accounts: &[Account],
    apps: &[App],
    extensions: &[Extension],
    settings: &[Setting],
) -> Result<Vec<u8>, Unreadable> {
    if accounts.len() > MAX_ACCOUNTS
        || apps.len() > MAX_APPS
        || extensions.len() > MAX_EXTENSIONS
        || settings.len() > KEYS.len()
    {
        return Err(Unreadable::TooManyItems);
    }
    let output = Output {
        format: FORMAT,
        version: VERSION,
        accounts,
        apps,
        extensions: extensions.iter().map(Extension::uuid).collect(),
        settings: settings.iter().map(Setting::written).collect(),
    };
    let mut bytes = serde_json::to_vec_pretty(&output).map_err(|_| Unreadable::NotAList)?;
    bytes.push(b'\n');
    if bytes.len() > MAX_BYTES {
        return Err(Unreadable::TooLarge);
    }
    Ok(bytes)
}

impl List {
    fn refuse(&mut self, what: Refused, why: Why) {
        self.refused.push(RefusedItem { what, why });
    }
}

fn raw<T: DeserializeOwned>(item: Json) -> Result<T, Why> {
    serde_json::from_value(item).map_err(|_| Why::Malformed)
}

fn once<T>(first: bool, item: T) -> Result<T, Why> {
    if first {
        Ok(item)
    } else {
        Err(Why::Repeated)
    }
}
