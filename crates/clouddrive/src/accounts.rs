//! Drives for the Nextcloud and Microsoft 365 accounts in GNOME Online Accounts
//! (GOA): read once ([`open`]), or followed while the service runs
//! ([`follow`]).
//!
//! A Microsoft 365 account with its Files switch on gets a read-only OneDrive
//! drive (ADR 0020, slice 5). Its engine asks GOA's
//! `OAuth2Based.GetAccessToken` for a token at each request and holds it only
//! in [`Zeroizing`] memory, so no token is stored, logged or in an error. It
//! has not been tried against a real Microsoft account.
//!
//! With placeholders, a newly made folder is a mount point, and its files are
//! in a content folder below the data folder (ADR 0020, sub-slice 3a-2b). An
//! existing real folder is entered by moving it there (3e-2b). Without them,
//! [`leave_placeholders`] moves such a folder back, and a service that follows
//! the accounts does so for each one that has no drive.
//!
//! What GOA says is untrusted. The password, token, address and user name of an
//! account, and GOA's error texts, are in no error, reason or `Debug` output.
//! What is written to stderr are fixed texts about mounts.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsStr;
use std::fmt;
use std::fs::{File, OpenOptions, Permissions};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_io::Timer;
use futures_lite::future;
use rustix::fs::{renameat_with, OFlags, RenameFlags, CWD};
use serde::{Deserialize, Serialize};
use url::Url;
use zbus::fdo::{ManagedObjects, ObjectManagerProxy};
use zbus::{Connection, OwnedObjectPath, OwnedVariant};
use zeroize::Zeroizing;

use crate::catalogue::catalogue_file;
use crate::drive::Drive;
use crate::engine::Engine;
use crate::mount::{detach_dead, mount, Mounted};
use crate::onedrive::{OneDrive, TokenSource};
use crate::process::prepare_state;
use crate::service::Folder;
use crate::store;
use crate::tree::RelPath;
use crate::webdav::{checked_address, WebDav};

mod follow;
pub use follow::{
    follow, follow_with_graph, follow_with_placeholders, follow_with_placeholders_and_trash,
    follow_with_trash, Following, Trash, SETTLE,
};

pub(crate) const BUS_NAME: &str = "org.gnome.OnlineAccounts";
pub(crate) const MANAGER_PATH: &str = "/org/gnome/OnlineAccounts";
pub(crate) const ACCOUNT: &str = "org.gnome.OnlineAccounts.Account";
const FILES: &str = "org.gnome.OnlineAccounts.Files";
const PASSWORD_BASED: &str = "org.gnome.OnlineAccounts.PasswordBased";
pub(crate) const OAUTH2_BASED: &str = "org.gnome.OnlineAccounts.OAuth2Based";
/// The provider type of Nextcloud.
const NEXTCLOUD: &str = "owncloud";
/// The provider types of Microsoft 365: `ms365`, and `ms_graph`, which is what
/// GOA's Microsoft provider names itself.
const MICROSOFT: [&str; 2] = ["ms365", "ms_graph"];
/// Where a OneDrive is, for [`open`] and [`follow`].
const GRAPH: &str = "https://graph.microsoft.com/v1.0";
/// The longest that a request of a OneDrive waits for GOA's token.
const TOKEN_TIMEOUT: Duration = Duration::from_secs(60);
/// The longest access token taken. They are about 2 KiB.
const MAX_TOKEN: usize = 16 * 1024;
/// The longest user name of a OneDrive account taken.
const MAX_IDENTITY: usize = 256;

/// Also the drive's name, with a number for a later one.
const FOLDER_NAME: &str = "Nextcloud";
/// The same, of a OneDrive.
const ONEDRIVE_FOLDER_NAME: &str = "OneDrive";
/// In the state folder. No drive's store has this name.
const NAMES_FILE: &str = "folders.json";
const NAMES_VERSION: u32 = 1;
/// That of a file which records a folder that is not a real one. A service that
/// knows only [`NAMES_VERSION`] refuses it.
const LAYOUTS_VERSION: u32 = 2;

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

/// A Nextcloud or Microsoft 365 account with Files switched on that has no
/// drive.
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
    /// GOA gave no access token, or one that cannot be used.
    NoToken,
    /// The folder could not be made, or the drive not opened.
    Local,
    /// The folder is a mount point, and it cannot be mounted: placeholders
    /// are off, the mount failed, or a folder is not as recorded.
    NotMounted,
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
            Self::NoToken => "Online Accounts gave no access token",
            Self::Local => "the folder could not be opened",
            Self::NotMounted => "the folder of the account cannot be mounted",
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
    open_all(connection, home, state, None).await
}

/// [`open`], with placeholders: a newly made folder is mounted, with its
/// content folder below `data`, and so is one that was mounted before.
pub async fn open_with_placeholders(
    connection: &Connection,
    home: &Path,
    state: &Path,
    data: &Path,
) -> Result<Accounts, Error> {
    leave(home, state, data, false);
    open_all(connection, home, state, Some(data)).await
}

/// For a start without placeholders, before [`open`] or [`follow`]: makes each
/// mounted folder a real one again, by moving its content folder below `data`
/// to its place. A folder that is not as recorded stays recorded, and gets no
/// drive. Uploads and deletes nothing, and removes only an empty mount point.
pub fn leave_placeholders(home: &Path, state: &Path, data: &Path) {
    leave(home, state, data, true);
}

/// Detaches the dead mounts at the folders recorded as `mounted`, `entering` or
/// `leaving`, which a service that was killed left. Then moves back the folders
/// recorded as `leaving` or `entering`, which a start that stopped half way
/// left, and with `all` also the `mounted` ones. Does nothing with a damaged names file: opening the
/// drives reports it.
fn leave(home: &Path, state: &Path, data: &Path, all: bool) {
    let Ok(mut names) = Names::read(home, state) else {
        return;
    };
    // One that stays is not moved or mounted below.
    for name in names.layouts.keys().filter_map(|id| names.folders.get(id)) {
        detach_dead(&names.home.join(name));
    }
    let layouts = names.layouts.iter();
    let ids: Vec<String> = layouts
        .filter(|(_, record)| all || record.layout != Layout::Mounted)
        .map(|(id, _)| id.clone())
        .collect();
    for id in ids {
        if names.move_back(&id, data).is_err() {
            not_mounted();
        }
    }
}

async fn open_all(
    connection: &Connection,
    home: &Path,
    state: &Path,
    data: Option<&Path>,
) -> Result<Accounts, Error> {
    let mut opened = Accounts::default();
    let accounts = list(connection).await?.unwrap_or_default();
    if accounts.is_empty() {
        return Ok(opened);
    }
    let mut names = Names::read(home, state)?;
    for (path, account) in usable(accounts) {
        let result = match account {
            Ok(account) => {
                let tell: &dyn Fn(Unmounted, &str) = &|_, _| {};
                open_account(connection, &account, &mut names, data, GRAPH, tell).await
            }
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

/// What an account is, by its provider.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Nextcloud,
    /// Microsoft 365, with its OneDrive.
    OneDrive,
}

/// A Nextcloud or Microsoft 365 account with Files switched on, as GOA
/// describes it. Has no `Debug`, as most of it is private.
struct Account {
    kind: Kind,
    path: OwnedObjectPath,
    id: Option<String>,
    identity: Option<String>,
    /// Only of a Nextcloud account.
    uri: Option<String>,
    /// These two are also set if GOA does not say. The second is never set for
    /// Microsoft 365, which has no such setting.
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
        Ok(objects) => Ok(Some(files_accounts(&objects))),
        Err(zbus::fdo::Error::ServiceUnknown(_) | zbus::fdo::Error::NameHasNoOwner(_)) => Ok(None),
        Err(_) => Err(Error::OnlineAccounts),
    }
}

fn files_accounts(objects: &ManagedObjects) -> Vec<Account> {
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
            let account = interface(ACCOUNT)?;
            let provider = text(account, "ProviderType")?;
            if !is_false(account, "FilesDisabled") {
                return None;
            }
            // Only an account that can give a token has a OneDrive.
            let (kind, uri, accepts_any_certificate) = if provider == NEXTCLOUD {
                let files = interface(FILES)?;
                let accepts = !is_false(files, "AcceptSslErrors");
                (Kind::Nextcloud, text(files, "Uri"), accepts)
            } else if MICROSOFT.contains(&provider.as_str()) {
                interface(OAUTH2_BASED)?;
                (Kind::OneDrive, None, false)
            } else {
                return None;
            };
            Some(Account {
                kind,
                path: path.clone(),
                id: text(account, "Id"),
                identity: text(account, "Identity"),
                uri,
                needs_attention: !is_false(account, "AttentionNeeded"),
                accepts_any_certificate,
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
    source: Source,
}

enum Source {
    Nextcloud {
        address: Url,
        user: String,
    },
    /// Only the user name, which tells a change of the account.
    OneDrive {
        user: String,
    },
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
        let source = match account.kind {
            Kind::Nextcloud => {
                let address = account.uri.as_deref().and_then(web_address);
                let address = address.ok_or(Reason::InvalidAddress)?;
                checked_address(address.as_str(), &user).map_err(|_| Reason::InvalidAddress)?;
                Source::Nextcloud { address, user }
            }
            Kind::OneDrive => {
                let valid =
                    (1..=MAX_IDENTITY).contains(&user.len()) && !user.contains(char::is_control);
                if !valid {
                    return Err(Reason::InvalidAddress);
                }
                Source::OneDrive { user }
            }
        };
        Ok(Self {
            path: account.path,
            id,
            source,
        })
    }

    /// That of its store. Neither an ID nor an address has a space, so no two
    /// accounts share it, and a OneDrive has a word where an address is.
    fn identity(&self) -> String {
        match &self.source {
            Source::Nextcloud { address, user } => format!("{} {address} {user}", self.id),
            Source::OneDrive { user } => format!("{} onedrive {user}", self.id),
        }
    }

    fn is_onedrive(&self) -> bool {
        matches!(self.source, Source::OneDrive { .. })
    }

    /// The name of its folder, if it is a new one.
    fn folder_name(&self) -> &'static str {
        match self.source {
            Source::Nextcloud { .. } => FOLDER_NAME,
            Source::OneDrive { .. } => ONEDRIVE_FOLDER_NAME,
        }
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
    data: Option<&Path>,
    graph: &str,
    tell: &dyn Fn(Unmounted, &str),
) -> Result<Folder, Reason> {
    names.mountable(&account.id, data)?;
    names.existing(&account.id)?;
    let secret = secret(connection, account.is_onedrive(), &account.path).await;
    let engine = engine(connection, account, secret, graph);
    open_drive(account, engine, names, data, tell)
}

/// The engine of the account, given the answer of GOA: the password of a
/// Nextcloud account, or an access token of a OneDrive. The token only shows
/// that GOA gives one: the engine asks for a new one at each request.
fn engine(
    connection: &Connection,
    account: &Usable,
    secret: Option<Zeroizing<String>>,
    graph: &str,
) -> Result<Arc<dyn Engine>, Reason> {
    match &account.source {
        Source::Nextcloud { address, user } => {
            let password = secret.ok_or(Reason::NoPassword)?;
            let engine = WebDav::new(address.as_str(), user, &password);
            Ok(Arc::new(engine.map_err(|_| Reason::InvalidAddress)?))
        }
        Source::OneDrive { .. } => {
            drop(secret.ok_or(Reason::NoToken)?);
            let tokens = token_source(connection.clone(), account.path.clone());
            let engine = OneDrive::new(graph, tokens).map_err(|_| Reason::InvalidAddress)?;
            Ok(Arc::new(engine))
        }
    }
}

/// How the folder of an account could not be mounted.
#[derive(Clone, Copy)]
pub(crate) enum Unmounted {
    /// It stays a real folder, and the drive is opened.
    Kept,
    /// It was mounted before, and the drive is not opened.
    Closed,
}

/// The last step, with the [`engine`] made from the answer of GOA. `tell` gets
/// the name of a folder that could not be mounted, and how.
fn open_drive(
    account: &Usable,
    engine: Result<Arc<dyn Engine>, Reason>,
    names: &mut Names,
    data: Option<&Path>,
    tell: &dyn Fn(Unmounted, &str),
) -> Result<Folder, Reason> {
    let engine = engine?;
    // Looked up again: the user may have taken long to unlock the keyring.
    let id = &account.id;
    names.mountable(id, data)?;
    let (name, made) = match names.existing(id)? {
        Some(name) => (name, false),
        None => {
            let name = names.make_folder(id, account.folder_name());
            (name.map_err(|_| Reason::Local)?, true)
        }
    };
    let (root, identity) = (names.home.join(&name), account.identity());
    let store = names.state.join(store_name(id));
    let open = |content: &Path| {
        Drive::with_content_folder(&root, content, engine.clone(), &store, &identity).map(Arc::new)
    };
    let (drive, mounted) = match (names.layouts.get(id), data) {
        // `mountable` checked the folders.
        (Some(_), Some(data)) => {
            let drive = content_path(data, id)
                .canonicalize()
                .and_then(|content| open(&content));
            let mounted = drive.and_then(|drive| Ok((mount_at(drive.clone())?, drive)));
            let Ok((mounted, drive)) = mounted else {
                tell(Unmounted::Closed, &name);
                return Err(not_mounted());
            };
            (drive, Some(mounted))
        }
        (None, Some(data)) if made => match names.mount_new(id, &root, data, open)? {
            Some((drive, mounted)) => (drive, Some(mounted)),
            None => {
                eprintln!("tuna-clouddrive: cannot mount a new folder, it stays a real one");
                // Told only once the real folder is open.
                let drive = open(&root).map_err(|_| Reason::Local)?;
                tell(Unmounted::Kept, &name);
                (drive, None)
            }
        },
        (None, Some(data)) => match names.enter(id, &root, data, open)? {
            Some((drive, mounted)) => (drive, Some(mounted)),
            None => {
                eprintln!("tuna-clouddrive: cannot mount an existing folder, it stays a real one");
                // Told only once the real folder is open.
                let drive = open(&root).map_err(|_| Reason::Local)?;
                tell(Unmounted::Kept, &name);
                (drive, None)
            }
        },
        _ => (open(&root).map_err(|_| Reason::Local)?, None),
    };
    let folder = Folder::shared(name, drive, mounted);
    Ok(match &account.source {
        Source::Nextcloud { address, user } => folder.with_location(address.as_str(), user),
        // GOA has no GVfs mount of it that Files shows.
        Source::OneDrive { .. } => folder,
    })
}

fn not_mounted() -> Reason {
    eprintln!("tuna-clouddrive: cannot mount the folder of an account, it is not opened");
    Reason::NotMounted
}

/// The content folder of the account `id` below `data`.
fn content_path(data: &Path, id: &str) -> PathBuf {
    data.join(id).join("files")
}

/// Makes the content folder, private up to that of the account.
fn make_content(data: &Path, id: &str) -> io::Result<PathBuf> {
    let content = content_path(data, id);
    for folder in [data, &data.join(id), &content] {
        prepare_state(folder)?;
    }
    content.canonicalize()
}

/// The folder at `path`, which is not a symlink, if it is empty. Fails for a
/// dead mount.
fn empty_folder(path: &Path) -> io::Result<File> {
    let folder = OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::DIRECTORY).bits() as i32)
        .open(path)?;
    if std::fs::read_dir(path)?.next().is_some() {
        return Err(io::ErrorKind::DirectoryNotEmpty.into());
    }
    Ok(folder)
}

/// Mounts `drive` at its root, which is 0700 only meanwhile: `fusermount3`
/// needs to write there, and nothing else is to.
fn mount_at(drive: Arc<Drive>) -> io::Result<Mounted> {
    // Opened before the mount, so it stays the folder below it.
    let below = empty_folder(drive.root())?;
    below.set_permissions(Permissions::from_mode(0o700))?;
    let mounted = mount(drive);
    let closed = below.set_permissions(Permissions::from_mode(0o500));
    let mounted = mounted?;
    closed?;
    Ok(mounted)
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

/// What GOA gives for the account: its password, or for a OneDrive an access
/// token.
async fn secret(
    connection: &Connection,
    onedrive: bool,
    account: &OwnedObjectPath,
) -> Option<Zeroizing<String>> {
    if onedrive {
        access_token(connection, account).await
    } else {
        password(connection, account).await
    }
}

/// A token for the next request, asked of GOA at each one. `None` after
/// [`TOKEN_TIMEOUT`], so that a locked keyring holds up no sync for long.
pub(crate) fn token_source(connection: Connection, account: OwnedObjectPath) -> TokenSource {
    Box::new(move || {
        let token = access_token(&connection, &account);
        let late = async {
            Timer::after(TOKEN_TIMEOUT).await;
            None
        };
        zbus::block_on(future::or(token, late))
    })
}

/// `None` if GOA gives none, or one that is not a plain header value: it is
/// untrusted. The lifetime is not used.
async fn access_token(
    connection: &Connection,
    account: &OwnedObjectPath,
) -> Option<Zeroizing<String>> {
    let reply = connection
        .call_method(
            Some(BUS_NAME),
            account.as_str(),
            Some(OAUTH2_BASED),
            "GetAccessToken",
            &(),
        )
        .await
        .ok()?;
    let (token, _): (String, i32) = reply.body().deserialize().ok()?;
    let token = Zeroizing::new(token);
    let plain = token.bytes().all(|byte| byte.is_ascii_graphic());
    (plain && (1..=MAX_TOKEN).contains(&token.len())).then_some(token)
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
struct Contents<F, L> {
    version: u32,
    /// Folder names by account ID.
    folders: F,
    /// Only in [`LAYOUTS_VERSION`], by account ID. An account that is not here
    /// has a real folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    layouts: Option<L>,
}

/// What the folder of an account is. Other states are refused.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Layout {
    Folder,
    /// Being moved from a real folder to the content folder, and mounted.
    Entering,
    Mounted,
    /// Being moved from the content folder back to a real one.
    Leaving,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    layout: Layout,
    /// That of the folder with the files.
    inode: u64,
}

/// What [`NAMES_FILE`] says.
#[derive(Default)]
struct Stored {
    folders: BTreeMap<String, String>,
    /// Of the accounts whose folder is not a real one.
    layouts: BTreeMap<String, Record>,
}

/// Which folder is whose, as in [`NAMES_FILE`].
struct Names {
    /// Without symlinks.
    home: PathBuf,
    state: PathBuf,
    folders: BTreeMap<String, String>,
    layouts: BTreeMap<String, Record>,
}

impl Names {
    fn read(home: &Path, state: &Path) -> Result<Self, Error> {
        let home = home.canonicalize()?;
        let stored = match store::read(&state.join(NAMES_FILE))? {
            Some(bytes) => parse(&bytes).ok_or(Error::DamagedNames)?,
            None => Stored::default(),
        };
        Ok(Self {
            home,
            state: state.to_owned(),
            folders: stored.folders,
            layouts: stored.layouts,
        })
    }

    /// The roots that are mount points, or are not moved back yet.
    fn mounted_roots(&self) -> impl Iterator<Item = String> + '_ {
        self.layouts.keys().filter_map(|id| self.root_of(id))
    }

    /// The public root of the account `id`, if it has a folder.
    fn root_of(&self, id: &str) -> Option<String> {
        let name = self.folders.get(id)?;
        Some(self.home.join(name).to_string_lossy().into_owned())
    }

    /// Fails if the folder of the account is a mount point that cannot be
    /// mounted now: without `data`, while it is being moved back, or if a
    /// folder is not as recorded. Changes nothing.
    fn mountable(&self, id: &str, data: Option<&Path>) -> Result<(), Reason> {
        let Some(&Record { layout, inode }) = self.layouts.get(id) else {
            return Ok(());
        };
        let name = self.folders.get(id);
        let as_recorded = data.zip(name).is_some_and(|(data, name)| {
            let content = content_path(data, id).symlink_metadata();
            content.is_ok_and(|found| found.is_dir() && found.ino() == inode)
                && empty_folder(&self.home.join(name)).is_ok()
        });
        if as_recorded && layout == Layout::Mounted {
            Ok(())
        } else {
            Err(not_mounted())
        }
    }

    /// Mounts the folder just made at `root`, and records that before. `None`
    /// if it cannot be: it is then recorded as a real folder, and is one.
    fn mount_new(
        &mut self,
        id: &str,
        root: &Path,
        data: &Path,
        open: impl FnOnce(&Path) -> io::Result<Arc<Drive>>,
    ) -> Result<Option<(Arc<Drive>, Mounted)>, Reason> {
        let Ok((content, inode, mode)) = (|| {
            let content = make_content(data, id)?;
            let (public, found) = (root.symlink_metadata()?, content.metadata()?);
            // Later the folder is moved between the two by a rename.
            if public.dev() != found.dev() || empty_folder(&content).is_err() {
                return Err(io::Error::from(io::ErrorKind::Unsupported));
            }
            Ok((content, found.ino(), public.permissions()))
        })() else {
            return Ok(None);
        };
        let layout = Layout::Mounted;
        self.layouts.insert(id.to_owned(), Record { layout, inode });
        if self.save().is_ok() {
            let drive = open(&content);
            if let Ok(found) = drive.and_then(|drive| Ok((drive.clone(), mount_at(drive)?))) {
                return Ok(Some(found));
            }
        }
        // First: once the record says it is a real folder, nothing would
        // restore its mode.
        std::fs::set_permissions(root, mode).map_err(|_| Reason::Local)?;
        // Without this on disk, the folder must not be used as a real one.
        self.layouts.remove(id);
        self.save().map_err(|_| Reason::Local)?;
        Ok(None)
    }

    /// Enters the real folder at `root` of the account `id`: moves it to the
    /// content folder by one rename, makes an empty mount point in its place and
    /// mounts the drive there. The record says `entering` on disk before
    /// anything moves, and the recorded inode tells how far a start that
    /// stopped got. `None` if it cannot be entered, and then nothing is moved:
    /// the folder stays a real one. If the mount fails after the move, the
    /// folder is moved back, so the user keeps every file; an error then means
    /// that this failed too, and the record stays.
    fn enter(
        &mut self,
        id: &str,
        root: &Path,
        data: &Path,
        open: impl Fn(&Path) -> io::Result<Arc<Drive>>,
    ) -> Result<Option<(Arc<Drive>, Mounted)>, Reason> {
        let content = content_path(data, id);
        let Ok(inode) = (|| {
            let account = data.join(id);
            for folder in [data, &account] {
                prepare_state(folder)?;
            }
            // Another content folder is never replaced or taken for this one.
            match content.symlink_metadata() {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                _ => return Err(io::Error::from(io::ErrorKind::AlreadyExists)),
            }
            let (found, apart) = (root.symlink_metadata()?, account.metadata()?);
            // The folder is moved by a rename, and moved back by one.
            if !found.is_dir() || found.dev() != apart.dev() {
                return Err(io::Error::from(io::ErrorKind::Unsupported));
            }
            Ok(found.ino())
        })() else {
            return Ok(None);
        };
        let entering = Record {
            layout: Layout::Entering,
            inode,
        };
        self.layouts.insert(id.to_owned(), entering);
        if self.save().is_err() {
            // What is on disk, if anything, is undone at the next start.
            self.layouts.remove(id);
            return Ok(None);
        }
        if renameat_with(CWD, root, CWD, &content, RenameFlags::NOREPLACE).is_err() {
            self.layouts.remove(id);
            self.save().map_err(|_| Reason::Local)?;
            return Ok(None);
        }
        let entered = (|| {
            std::fs::create_dir(root)?;
            // Both renames are on disk before the record says more.
            for folder in [Some(self.home.as_path()), content.parent()]
                .into_iter()
                .flatten()
            {
                File::open(folder)?.sync_all()?;
            }
            let drive = open(&content.canonicalize()?)?;
            Ok::<_, io::Error>((drive.clone(), mount_at(drive)?))
        })();
        let mounted = Record {
            layout: Layout::Mounted,
            inode,
        };
        self.layouts.insert(id.to_owned(), mounted);
        // On an error here the mount is dropped, which unmounts it.
        let entered = entered.and_then(|entered| self.save().map(|()| entered));
        if let Ok(entered) = entered {
            return Ok(Some(entered));
        }
        eprintln!("tuna-clouddrive: cannot mount an existing folder, it is moved back");
        self.layouts.insert(id.to_owned(), entering);
        self.move_back(id, data).map_err(|_| not_mounted())?;
        Ok(None)
    }

    /// Moves the content folder of the account `id` to the place of its mount
    /// point by one rename, and records a real folder. The record says
    /// `leaving` on disk before anything moves, and the recorded inode tells
    /// how far an earlier try got. Also for `entering`, which stopped before the
    /// rename (the real folder is still there), or after it, when the mount
    /// point is missing, empty or a dead mount. On an error nothing more is
    /// changed.
    fn move_back(&mut self, id: &str, data: &Path) -> io::Result<()> {
        let (Some(name), Some(&record)) = (self.folders.get(id), self.layouts.get(id)) else {
            return Ok(());
        };
        let (root, content) = (self.home.join(name), content_path(data, id));
        // That of a mount differs, and no rename goes from one to another.
        let device = self.home.metadata()?.dev();
        let is_recorded = |path: &Path| match path.symlink_metadata() {
            Ok(found) => Ok(found.is_dir() && found.ino() == record.inode && found.dev() == device),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        };
        let leaving = record.layout == Layout::Leaving;
        let entering = record.layout == Layout::Entering;
        if is_recorded(&content)? {
            let mount_point = match root.symlink_metadata() {
                Ok(found) if found.dev() == device => {
                    empty_folder(&root)?;
                    true
                }
                Ok(_) => return Err(io::ErrorKind::ResourceBusy.into()),
                // Removed by an earlier try, or not made yet.
                Err(error) if (leaving || entering) && error.kind() == io::ErrorKind::NotFound => {
                    false
                }
                Err(error) => return Err(error),
            };
            let layout = Layout::Leaving;
            self.layouts
                .insert(id.to_owned(), Record { layout, ..record });
            if let Err(error) = self.save() {
                self.layouts.insert(id.to_owned(), record);
                return Err(error);
            }
            // Fails for a folder with anything in it, and for a mount point.
            if mount_point {
                std::fs::remove_dir(&root)?;
            }
            renameat_with(CWD, &content, CWD, &root, RenameFlags::NOREPLACE)?;
        } else {
            // `leaving`: the rename was made. `entering`: it was not, and
            // nothing is at the place of the content folder.
            let nothing_there = || {
                matches!(
                    content.symlink_metadata(),
                    Err(error) if error.kind() == io::ErrorKind::NotFound
                )
            };
            let moved = (leaving || entering) && is_recorded(&root)?;
            if !moved || (entering && !nothing_there()) {
                return Err(io::ErrorKind::NotFound.into());
            }
        }
        // The rename is on disk before the record says that it was made.
        for folder in [Some(self.home.as_path()), content.parent()]
            .into_iter()
            .flatten()
        {
            File::open(folder)?.sync_all()?;
        }
        let left = self.layouts.remove(id);
        let saved = self.save();
        if saved.is_err() {
            self.layouts.extend(left.map(|left| (id.to_owned(), left)));
        }
        saved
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
    fn make_folder(&mut self, id: &str, base: &str) -> io::Result<String> {
        let mut numbers = 1_u32..;
        let (name, path) = loop {
            let name = match numbers.next() {
                Some(1) => base.to_owned(),
                Some(number) => format!("{base} {number}"),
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
            let stored = stored.map_or_else(|| Some(Stored::default()), |bytes| parse(&bytes));
            match stored {
                Some(stored) if !stored.folders.contains_key(id) => std::fs::remove_dir(&path)?,
                Some(stored) => {
                    (self.folders, self.layouts) = (stored.folders, stored.layouts);
                }
                None => {}
            }
            return Err(error);
        }
        Ok(name)
    }

    /// Drops the store and catalogue of the account's drive and forgets its
    /// folder, so that the account gets a new one. In this order: a kept name without a folder
    /// opens nothing, but a kept store would be trusted for a new folder.
    fn forget(&mut self, id: &str) -> io::Result<()> {
        let store = self.state.join(store_name(id));
        for file in [catalogue_file(&store), store] {
            match std::fs::remove_file(file) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        self.folders.remove(id);
        self.layouts.remove(id);
        self.save()
    }

    fn save(&self) -> io::Result<()> {
        let (version, layouts) = if self.layouts.is_empty() {
            (NAMES_VERSION, None)
        } else {
            (LAYOUTS_VERSION, Some(&self.layouts))
        };
        let bytes = serde_json::to_vec(&Contents {
            version,
            folders: &self.folders,
            layouts,
        })?;
        store::replace(&self.state, OsStr::new(NAMES_FILE), &bytes)
    }
}

/// The folder names and layouts; `None` unless all of them are valid and the
/// names different.
fn parse(bytes: &[u8]) -> Option<Stored> {
    type Read = Contents<BTreeMap<String, String>, BTreeMap<String, Record>>;
    let contents: Read = serde_json::from_slice(bytes).ok()?;
    let folders = contents.folders;
    let version = match contents.layouts {
        None => NAMES_VERSION,
        Some(_) => LAYOUTS_VERSION,
    };
    let layouts = contents.layouts.unwrap_or_default();
    let different: BTreeSet<&String> = folders.values().collect();
    let valid = contents.version == version
        && different.len() == folders.len()
        && layouts.keys().all(|id| folders.contains_key(id))
        && folders
            .iter()
            .all(|(id, name)| is_valid_id(id) && RelPath::child(None, name).is_some());
    let layouts = layouts
        .into_iter()
        .filter(|(_, record)| record.layout != Layout::Folder)
        .collect();
    valid.then_some(Stored { folders, layouts })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_forgotten_account_leaves_no_store_or_catalogue() {
        let dir = tempfile::tempdir().unwrap();
        let mut names = Names::read(dir.path(), dir.path()).unwrap();
        let store = dir.path().join(store_name("a"));
        for file in [&store, &catalogue_file(&store)] {
            std::fs::write(file, "{}").unwrap();
        }
        names.forget("a").unwrap();
        assert!(!store.exists() && !catalogue_file(&store).exists());
    }

    /// A home with account `a`'s real folder, which has `kept.txt`.
    fn real_folder() -> (tempfile::TempDir, Names, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let (home, state, data) = (base.join("home"), base.join("state"), base.join("data"));
        for folder in [&home, &state] {
            std::fs::create_dir(folder).unwrap();
        }
        let mut names = Names::read(&home, &state).unwrap();
        let root = names.make_folder("a", FOLDER_NAME).unwrap();
        let root = home.join(root);
        std::fs::write(root.join("kept.txt"), "kept").unwrap();
        (dir, names, root, data)
    }

    fn stored(names: &Names) -> Vec<u8> {
        store::read(&names.state.join(NAMES_FILE)).unwrap().unwrap()
    }

    #[test]
    fn a_folder_whose_mount_fails_after_the_move_is_moved_back() {
        let (_dir, mut names, root, data) = real_folder();
        let before = stored(&names);
        let inode = root.metadata().unwrap().ino();
        let failing = |_: &Path| Err(io::Error::other("no drive"));
        let entered = names.enter("a", &root, &data, failing);
        assert!(matches!(entered, Ok(None)));
        assert_eq!(root.metadata().unwrap().ino(), inode);
        assert_eq!(
            std::fs::read_to_string(root.join("kept.txt")).unwrap(),
            "kept"
        );
        assert!(!content_path(&data, "a").exists());
        assert!(names.layouts.is_empty());
        assert_eq!(stored(&names), before);
    }

    #[test]
    fn a_folder_that_cannot_be_entered_is_not_moved() {
        for spoil in ["content", "link", "data"] {
            let (dir, mut names, root, data) = real_folder();
            let before = stored(&names);
            let inode = root.metadata().unwrap().ino();
            match spoil {
                "content" => std::fs::create_dir_all(content_path(&data, "a")).unwrap(),
                "data" => std::fs::write(&data, "").unwrap(),
                _ => {
                    let moved = dir.path().join("moved");
                    std::fs::rename(&root, &moved).unwrap();
                    std::os::unix::fs::symlink(&moved, &root).unwrap();
                }
            }
            let open = |_: &Path| -> io::Result<Arc<Drive>> { panic!("opened") };
            let entered = names.enter("a", &root, &data, open);
            assert!(matches!(entered, Ok(None)), "{spoil}");
            assert!(names.layouts.is_empty(), "{spoil}");
            assert_eq!(stored(&names), before, "{spoil}");
            if spoil != "link" {
                assert_eq!(root.metadata().unwrap().ino(), inode, "{spoil}");
                assert!(root.join("kept.txt").exists(), "{spoil}");
            }
        }
    }

    #[test]
    fn an_entering_folder_that_cannot_be_moved_back_stays_recorded() {
        let (_dir, mut names, root, data) = real_folder();
        // Something is in the mount point, so it is never taken for empty.
        let failing = |_: &Path| {
            std::fs::write(root.join("new.txt"), "new")?;
            Err(io::Error::other("no drive"))
        };
        let entered = names.enter("a", &root, &data, failing);
        assert!(matches!(entered, Err(Reason::NotMounted)));
        assert!(names.layouts.contains_key("a"));
        let kept = std::fs::read_to_string(content_path(&data, "a").join("kept.txt"));
        assert_eq!(kept.unwrap(), "kept");
        assert_eq!(
            std::fs::read_to_string(root.join("new.txt")).unwrap(),
            "new"
        );
        assert!(String::from_utf8(stored(&names))
            .unwrap()
            .contains(r#""layout":"entering""#));
    }
}
