//! Drives for the Nextcloud accounts in GNOME Online Accounts (GOA): read once
//! ([`open`]), or followed while the service runs ([`follow`]).
//!
//! What GOA says is untrusted. The password, address and user name of an
//! account, and GOA's error texts, are in no error, reason or `Debug` output.
//! Nothing here logs.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsStr;
use std::fmt;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use url::Url;
use zbus::fdo::{ManagedObjects, ObjectManagerProxy};
use zbus::{Connection, OwnedObjectPath, OwnedVariant};
use zeroize::Zeroizing;

use crate::drive::Drive;
use crate::service::Folder;
use crate::store;
use crate::tree::RelPath;
use crate::webdav::{checked_address, WebDav};

mod follow;
pub use follow::{follow, follow_with_trash, Following, Trash, SETTLE};

const BUS_NAME: &str = "org.gnome.OnlineAccounts";
const MANAGER_PATH: &str = "/org/gnome/OnlineAccounts";
const ACCOUNT: &str = "org.gnome.OnlineAccounts.Account";
const FILES: &str = "org.gnome.OnlineAccounts.Files";
const PASSWORD_BASED: &str = "org.gnome.OnlineAccounts.PasswordBased";
/// The provider type of Nextcloud.
const NEXTCLOUD: &str = "owncloud";

/// Also the drive's name. Later ones have a number.
const FOLDER_NAME: &str = "Nextcloud";
/// In the state folder. No drive's store has this name.
const NAMES_FILE: &str = "folders.json";
const NAMES_VERSION: u32 = 1;

/// What [`open`] made of the accounts, each in the order of their object paths.
#[derive(Default)]
pub struct Accounts {
    /// For [`serve`](crate::service::serve).
    pub folders: Vec<Folder>,
    pub skipped: Vec<Skipped>,
}

/// Only counts the folders: their paths name the user.
impl fmt::Debug for Accounts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Accounts")
            .field("folders", &self.folders.len())
            .field("skipped", &self.skipped)
            .finish()
    }
}

/// A Nextcloud account with Files switched on that has no drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    /// GOA's object for it.
    pub account: OwnedObjectPath,
    pub reason: Reason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The account ID cannot be a file name, or an earlier account has it.
    InvalidId,
    /// GOA wants the user to sign in again.
    NeedsAttention,
    /// The account is set to ignore certificate errors.
    AcceptsAnyCertificate,
    /// The address or user name is missing or not safe to use.
    InvalidAddress,
    /// The account's folder is gone, or something else is in its place.
    FolderMissing,
    /// GOA gave no password.
    NoPassword,
    /// The folder could not be made, or the drive not opened.
    Local,
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidId => "the account ID is not valid",
            Self::NeedsAttention => "the account needs attention in Online Accounts",
            Self::AcceptsAnyCertificate => "the account accepts any certificate",
            Self::InvalidAddress => "the server address or user name cannot be used",
            Self::FolderMissing => "the folder of the account is missing",
            Self::NoPassword => "Online Accounts gave no password",
            Self::Local => "the folder could not be opened",
        })
    }
}

/// Why no account was opened.
#[derive(Debug)]
pub enum Error {
    /// Online Accounts did not list its accounts.
    OnlineAccounts,
    /// The file with the folder names is damaged or of an unknown version. It
    /// is left as it is.
    DamagedNames,
    Local(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OnlineAccounts => f.write_str("Online Accounts did not list its accounts"),
            Self::DamagedNames => f.write_str("the list of account folders is damaged"),
            Self::Local(error) => write!(f, "local file: {error}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Local(error)
    }
}

/// Opens a drive for each Nextcloud account whose Files switch is on, in a
/// folder of its own in `home`. `state`, a private folder outside the drives,
/// keeps which folder is whose, and the stores of the drives. Both must exist.
///
/// A new account gets a new folder, never one that is already there. An account
/// that is gone or switched off is not opened, and what it has on disk stays.
/// Without Online Accounts there are no drives, which is not an error.
///
/// Contacts no server. Online Accounts may wait for the user to unlock the
/// keyring, so `connection` should have a method timeout. Also works with
/// files directly, so this is for the start of the service, and only for one
/// that does not [`follow`] the accounts.
pub async fn open(connection: &Connection, home: &Path, state: &Path) -> Result<Accounts, Error> {
    let mut opened = Accounts::default();
    let accounts = list(connection).await?.unwrap_or_default();
    if accounts.is_empty() {
        return Ok(opened);
    }
    let mut names = Names::read(home, state)?;
    for (path, account) in usable(accounts) {
        let result = match account {
            Ok(account) => open_account(connection, &account, &mut names).await,
            Err(reason) => Err(reason),
        };
        match result {
            Ok(folder) => opened.folders.push(folder),
            Err(reason) => opened.skipped.push(Skipped {
                account: path,
                reason,
            }),
        }
    }
    Ok(opened)
}

/// A Nextcloud account with Files switched on, as GOA describes it. Has no
/// `Debug`, as most of it is private.
struct Account {
    path: OwnedObjectPath,
    id: Option<String>,
    identity: Option<String>,
    uri: Option<String>,
    /// These two are also set if GOA does not say.
    needs_attention: bool,
    accepts_any_certificate: bool,
}

/// `None` if there is no Online Accounts.
async fn list(connection: &Connection) -> Result<Option<Vec<Account>>, Error> {
    let manager = ObjectManagerProxy::builder(connection)
        .destination(BUS_NAME)
        .path(MANAGER_PATH)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
        .map_err(|_| Error::OnlineAccounts)?;
    match manager.get_managed_objects().await {
        Ok(objects) => Ok(Some(nextcloud_accounts(&objects))),
        Err(zbus::fdo::Error::ServiceUnknown(_) | zbus::fdo::Error::NameHasNoOwner(_)) => Ok(None),
        Err(_) => Err(Error::OnlineAccounts),
    }
}

fn nextcloud_accounts(objects: &ManagedObjects) -> Vec<Account> {
    type Properties = HashMap<String, OwnedVariant>;
    fn text(properties: &Properties, name: &str) -> Option<String> {
        let value = <&str>::try_from(&**properties.get(name)?).ok()?;
        Some(value.to_owned())
    }
    fn is_false(properties: &Properties, name: &str) -> bool {
        let value = properties.get(name).map(|value| bool::try_from(&**value));
        matches!(value, Some(Ok(false)))
    }
    let mut accounts: Vec<Account> = objects
        .iter()
        .filter_map(|(path, interfaces)| {
            let interface = |wanted: &str| {
                let mut all = interfaces.iter();
                all.find_map(|(name, properties)| (name.as_str() == wanted).then_some(properties))
            };
            let (account, files) = (interface(ACCOUNT)?, interface(FILES)?);
            let enabled =
                text(account, "ProviderType")? == NEXTCLOUD && is_false(account, "FilesDisabled");
            enabled.then(|| Account {
                path: path.clone(),
                id: text(account, "Id"),
                identity: text(account, "Identity"),
                uri: text(files, "Uri"),
                needs_attention: !is_false(account, "AttentionNeeded"),
                accepts_any_certificate: !is_false(files, "AcceptSslErrors"),
            })
        })
        .collect();
    accounts.sort_by(|a, b| a.path.as_str().cmp(b.path.as_str()));
    accounts
}

/// What a drive needs of an account that passed all checks but that of its
/// folder. Has no `Debug`, as most of it is private.
struct Usable {
    path: OwnedObjectPath,
    id: String,
    address: Url,
    user: String,
}

impl Usable {
    fn new(account: Account) -> Result<Self, Reason> {
        let id = account.id.filter(|id| is_valid_id(id));
        let id = id.ok_or(Reason::InvalidId)?;
        if account.needs_attention {
            return Err(Reason::NeedsAttention);
        }
        if account.accepts_any_certificate {
            return Err(Reason::AcceptsAnyCertificate);
        }
        let user = account.identity.ok_or(Reason::InvalidAddress)?;
        let address = account.uri.as_deref().and_then(web_address);
        let address = address.ok_or(Reason::InvalidAddress)?;
        checked_address(address.as_str(), &user).map_err(|_| Reason::InvalidAddress)?;
        Ok(Self {
            path: account.path,
            id,
            address,
            user,
        })
    }

    /// That of its store. Neither an ID nor an address has a space, so no two
    /// accounts share it.
    fn identity(&self) -> String {
        format!("{} {} {}", self.id, self.address, self.user)
    }
}

/// Checks the accounts. Only the first with an ID can be used.
fn usable(accounts: Vec<Account>) -> Vec<(OwnedObjectPath, Result<Usable, Reason>)> {
    let mut seen = BTreeSet::new();
    let checked = accounts.into_iter().map(|account| {
        let path = account.path.clone();
        if account.id.is_some() && !seen.insert(account.id.clone()) {
            return (path, Err(Reason::InvalidId));
        }
        (path, Usable::new(account))
    });
    checked.collect()
}

async fn open_account(
    connection: &Connection,
    account: &Usable,
    names: &mut Names,
) -> Result<Folder, Reason> {
    names.existing(&account.id)?;
    let password = password(connection, &account.path).await;
    open_drive(account, password, names)
}

/// The last step, with the answer of GOA.
fn open_drive(
    account: &Usable,
    password: Option<Zeroizing<String>>,
    names: &mut Names,
) -> Result<Folder, Reason> {
    let password = password.ok_or(Reason::NoPassword)?;
    let engine = WebDav::new(account.address.as_str(), &account.user, &password);
    let engine = engine.map_err(|_| Reason::InvalidAddress)?;
    drop(password);
    // Looked up again: the user may have taken long to unlock the keyring.
    let id = &account.id;
    let name = match names.existing(id)? {
        Some(name) => name,
        None => names.make_folder(id).map_err(|_| Reason::Local)?,
    };
    let (root, identity) = (names.home.join(&name), account.identity());
    let store = names.state.join(store_name(id));
    let drive = Drive::with_store(&root, Arc::new(engine), &store, &identity);
    let folder = Folder::new(name, drive.map_err(|_| Reason::Local)?);
    Ok(folder.with_location(account.address.as_str(), &account.user))
}

/// The file in the state folder with the store of the account's drive.
fn store_name(id: &str) -> String {
    format!("drive-{id}.json")
}

/// It becomes part of a file name.
fn is_valid_id(id: &str) -> bool {
    let valid = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-');
    (1..=128).contains(&id.len()) && id.bytes().all(valid)
}

/// The web address for a GVfs one, such as `davs://user@host/path`, without
/// the user. `None` if it is not WebDAV or has a password.
fn web_address(uri: &str) -> Option<Url> {
    // Replaced in the text: `Url` cannot change such a scheme.
    let (scheme, rest) = uri.split_once("://")?;
    let scheme = match scheme {
        "davs" => "https",
        "dav" => "http",
        _ => return None,
    };
    let mut url = Url::parse(&format!("{scheme}://{rest}")).ok()?;
    if url.password().is_some() {
        return None;
    }
    url.set_username("").ok()?;
    Some(url)
}

async fn password(connection: &Connection, account: &OwnedObjectPath) -> Option<Zeroizing<String>> {
    let reply = connection
        .call_method(
            Some(BUS_NAME),
            account.as_str(),
            Some(PASSWORD_BASED),
            "GetPassword",
            // GOA ignores it for this provider.
            &("password",),
        )
        .await
        .ok()?;
    reply.body().deserialize().ok().map(Zeroizing::new)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Contents<F> {
    version: u32,
    /// Folder names by account ID.
    folders: F,
}

/// Which folder is whose, as in [`NAMES_FILE`].
struct Names {
    /// Without symlinks.
    home: PathBuf,
    state: PathBuf,
    folders: BTreeMap<String, String>,
}

impl Names {
    fn read(home: &Path, state: &Path) -> Result<Self, Error> {
        let home = home.canonicalize()?;
        let folders = match store::read(&state.join(NAMES_FILE))? {
            Some(bytes) => parse(&bytes).ok_or(Error::DamagedNames)?,
            None => BTreeMap::new(),
        };
        Ok(Self {
            home,
            state: state.to_owned(),
            folders,
        })
    }

    /// The folder the account had before, if any, which must still be there.
    fn existing(&self, id: &str) -> Result<Option<String>, Reason> {
        let Some(name) = self.folders.get(id) else {
            return Ok(None);
        };
        match self.home.join(name).symlink_metadata() {
            Ok(found) if found.is_dir() => Ok(Some(name.clone())),
            _ => Err(Reason::FolderMissing),
        }
    }

    /// Makes a new folder for the account and remembers its name.
    fn make_folder(&mut self, id: &str) -> io::Result<String> {
        let mut numbers = 1_u32..;
        let (name, path) = loop {
            let name = match numbers.next() {
                Some(1) => FOLDER_NAME.to_owned(),
                Some(number) => format!("{FOLDER_NAME} {number}"),
                None => return Err(io::ErrorKind::AlreadyExists.into()),
            };
            // Another account's folder may only be missing for now.
            if self.folders.values().any(|taken| *taken == name) {
                continue;
            }
            let path = self.home.join(&name);
            match std::fs::create_dir(&path) {
                Ok(()) => break (name, path),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        };
        self.folders.insert(id.to_owned(), name.clone());
        // On disk before its name is, or a power failure could leave a name
        // without a folder.
        let saved = File::open(&self.home)
            .and_then(|home| home.sync_all())
            .and_then(|()| self.save());
        if let Err(error) = saved {
            self.folders.remove(id);
            // The save may have failed only after the new file was in place.
            // Then the name is taken, and the folder stays for the next start.
            let stored = store::read(&self.state.join(NAMES_FILE))?;
            let stored = stored.map_or_else(|| Some(BTreeMap::new()), |bytes| parse(&bytes));
            match stored {
                Some(stored) if !stored.contains_key(id) => std::fs::remove_dir(&path)?,
                Some(stored) => self.folders = stored,
                None => {}
            }
            return Err(error);
        }
        Ok(name)
    }

    /// Drops the store of the account's drive and forgets its folder, so that
    /// the account gets a new one. In this order: a kept name without a folder
    /// opens nothing, but a kept store would be trusted for a new folder.
    fn forget(&mut self, id: &str) -> io::Result<()> {
        match std::fs::remove_file(self.state.join(store_name(id))) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        self.folders.remove(id);
        self.save()
    }

    fn save(&self) -> io::Result<()> {
        let bytes = serde_json::to_vec(&Contents {
            version: NAMES_VERSION,
            folders: &self.folders,
        })?;
        store::replace(&self.state, OsStr::new(NAMES_FILE), &bytes)
    }
}

/// The folder names; `None` unless all of them are valid and different.
fn parse(bytes: &[u8]) -> Option<BTreeMap<String, String>> {
    let contents: Contents<BTreeMap<String, String>> = serde_json::from_slice(bytes).ok()?;
    let folders = contents.folders;
    let different: BTreeSet<&String> = folders.values().collect();
    let valid = contents.version == NAMES_VERSION
        && different.len() == folders.len()
        && folders
            .iter()
            .all(|(id, name)| is_valid_id(id) && RelPath::child(None, name).is_some());
    valid.then_some(folders)
}
