//! The transfer list: which accounts, apps, extensions and settings a person takes from an
//! old computer to a new one ([ADR 0036], #3569). It holds no password, token
//! or key.
//!
//! The file proves nothing about who wrote it, so [`read`] treats it as
//! hostile. [`App`], [`Extension`], [`Setting`] and [`Account`] have private fields and can
//! only be made by constructors that check every value, and the writer makes
//! its items with the same constructors. Whoever holds one holds a checked one.
//!
//! What is refused is reported by its place in the list and a fixed reason,
//! never by its text.
//!
//! This crate reads and writes bytes. It opens no file, runs nothing and
//! changes nothing.
//!
//! [ADR 0036]: ../../../docs/adr/0036-new-device-setup-threat-model.md

mod account;
mod app;
mod extension;
mod format;
mod setting;
mod xkb;

pub use account::{Account, Provider, Server};
pub use app::App;
pub use extension::{Equivalent, Extension, On, EQUIVALENTS};
pub use format::{read, write, List, Refused, RefusedItem, Unreadable, MAX_BYTES};
pub use setting::{Key, Setting, Source, Value, KEYS};
pub use xkb::Xkb;

use std::collections::BTreeSet;
use std::fmt;

/// What this computer has, for the values that must name something installed.
#[derive(Clone, Debug, Default)]
pub struct Installed {
    pub xkb: Xkb,
    /// The names of the IBus engines.
    pub ibus: BTreeSet<String>,
}

/// The longest text in any field, in bytes.
pub(crate) const MAX_TEXT: usize = 255;

/// Why an item is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// A field is missing, unknown or of the wrong type.
    Malformed,
    TooLong,
    Repeated,
    AppId,
    Remote,
    Branch,
    Extension,
    Key,
    Value,
    KeyboardLayout,
    InputMethod,
    KeyboardOption,
    Provider,
    Address,
    NotHttps,
    Server,
    ServerCredentials,
    ServerQuery,
    ServerPath,
    ServerNotUsed,
}

impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Malformed => "it is not in the expected form",
            Self::TooLong => "it is too long",
            Self::Repeated => "it is in the list twice",
            Self::AppId => "the app ID is not valid",
            Self::Remote => "the app source is not a plain name",
            Self::Branch => "the app version is not valid",
            Self::Extension => "the extension's name is not valid",
            Self::Key => "this setting can't be transferred",
            Self::Value => "the value is not allowed",
            Self::KeyboardLayout => "it uses a keyboard layout this computer doesn't have",
            Self::InputMethod => "it uses an input method this computer doesn't have",
            Self::KeyboardOption => "it uses a keyboard option this computer doesn't have",
            Self::Provider => "this kind of account isn't supported",
            Self::Address => "the address is not valid",
            Self::NotHttps => "the server doesn't use a secure (https) address",
            Self::Server => "the server address is not valid",
            Self::ServerCredentials => "the server address contains a user name or password",
            Self::ServerQuery => "the server address contains extra data",
            Self::ServerPath => "the server address contains a path that isn't allowed",
            Self::ServerNotUsed => "this kind of account has no server of its own",
        })
    }
}

/// `text`, unless it is longer than any field may be.
pub(crate) fn short(text: &str) -> Result<&str, Why> {
    if text.len() > MAX_TEXT {
        Err(Why::TooLong)
    } else {
        Ok(text)
    }
}

#[cfg(test)]
mod tests;
