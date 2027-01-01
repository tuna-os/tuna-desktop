//! A stand-in for GNOME Online Accounts, with the interfaces and properties of
//! GOA 3.58.1 that the service reads. Its accounts can change while it runs.
//! Its OAuth2 accounts give a new token at each `GetAccessToken`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use zbus::{Connection, Variant};

use super::bus::connect;
use super::webdav::{DavServer, PASSWORD, USER};

const NAME: &str = "org.gnome.OnlineAccounts";
const MANAGER: &str = "/org/gnome/OnlineAccounts";

/// What the tokens of an OAuth2 account start with. Each is this, a dash and a
/// number, so that the server can tell one from another.
pub const TOKEN_BASE: &str = "graph-access-token";

/// What a refused `GetPassword` says: a real one may repeat such things.
pub const FAILURE: &str = "alice's s3cret-app-password is not in the keyring";

#[derive(Clone)]
pub struct Account {
    /// The end of the object path.
    pub object: String,
    pub id: String,
    pub provider: String,
    pub identity: String,
    pub attention_needed: bool,
    pub files_disabled: bool,
    /// Whether it has the Files interface.
    pub files: bool,
    pub uri: String,
    pub accept_ssl_errors: bool,
    /// `None` makes `GetPassword` fail.
    pub password: Option<String>,
    /// Whether it has `OAuth2Based`, and no `PasswordBased` or `Files`, as a
    /// Microsoft 365 account has.
    pub oauth2: bool,
    /// What each token of `GetAccessToken` starts with. `None` makes it fail.
    pub token: Option<String>,
}

impl Account {
    /// An enabled account on `server`, with the address that GOA's Nextcloud
    /// provider always gives: `remote.php/webdav`.
    pub fn nextcloud(id: &str, server: &DavServer) -> Self {
        let address = server.account_url().replace("http://", "");
        Self {
            object: id.to_owned(),
            id: id.to_owned(),
            provider: "owncloud".to_owned(),
            identity: USER.to_owned(),
            attention_needed: false,
            files_disabled: false,
            files: true,
            uri: format!("dav://{USER}@{address}"),
            accept_ssl_errors: false,
            password: Some(PASSWORD.to_owned()),
            oauth2: false,
            token: None,
        }
    }

    /// An enabled OAuth2 account of this provider type, with no Files
    /// interface.
    pub fn oauth2(id: &str, provider: &str) -> Self {
        Self {
            object: id.to_owned(),
            id: id.to_owned(),
            provider: provider.to_owned(),
            identity: "alice@example.com".to_owned(),
            attention_needed: false,
            files_disabled: false,
            files: false,
            uri: String::new(),
            accept_ssl_errors: false,
            password: None,
            oauth2: true,
            token: Some(TOKEN_BASE.to_owned()),
        }
    }

    /// An enabled Microsoft 365 account.
    pub fn onedrive(id: &str) -> Self {
        Self::oauth2(id, "ms365")
    }
}

/// An account as it is now.
#[derive(Clone)]
struct Shared(Arc<Mutex<Account>>);

impl Shared {
    fn new(account: &Account) -> Self {
        Self(Arc::new(Mutex::new(account.clone())))
    }

    fn now(&self) -> MutexGuard<'_, Account> {
        self.0.lock().unwrap()
    }
}

struct AccountInterface(Shared);

#[zbus::interface(name = "org.gnome.OnlineAccounts.Account")]
impl AccountInterface {
    #[zbus(property)]
    fn id(&self) -> String {
        self.0.now().id.clone()
    }
    #[zbus(property)]
    fn provider_type(&self) -> String {
        self.0.now().provider.clone()
    }
    #[zbus(property)]
    fn identity(&self) -> String {
        self.0.now().identity.clone()
    }
    #[zbus(property)]
    fn files_disabled(&self) -> bool {
        self.0.now().files_disabled
    }
    #[zbus(property)]
    fn attention_needed(&self) -> bool {
        self.0.now().attention_needed
    }
}

struct Files(Shared);

#[zbus::interface(name = "org.gnome.OnlineAccounts.Files")]
impl Files {
    #[zbus(property)]
    fn uri(&self) -> String {
        self.0.now().uri.clone()
    }
    #[zbus(property)]
    fn accept_ssl_errors(&self) -> bool {
        self.0.now().accept_ssl_errors
    }
}

type Asked = Arc<Mutex<Vec<(String, String)>>>;

struct PasswordBased {
    account: Shared,
    asked: Asked,
    stuck: Arc<Mutex<BTreeSet<String>>>,
}

#[zbus::interface(name = "org.gnome.OnlineAccounts.PasswordBased")]
impl PasswordBased {
    async fn get_password(&self, argument: String) -> zbus::fdo::Result<String> {
        let id = self.account.now().id.clone();
        self.asked.lock().unwrap().push((id.clone(), argument));
        while self.stuck.lock().unwrap().contains(&id) {
            blocking::unblock(|| std::thread::sleep(Duration::from_millis(5))).await;
        }
        let failed = || zbus::fdo::Error::Failed(FAILURE.to_owned());
        self.account.now().password.clone().ok_or_else(failed)
    }
}

/// The tokens given so far: account ID and token.
type Given = Arc<Mutex<Vec<(String, String)>>>;

struct OAuth2Based {
    account: Shared,
    given: Given,
}

#[zbus::interface(name = "org.gnome.OnlineAccounts.OAuth2Based")]
impl OAuth2Based {
    fn get_access_token(&self) -> zbus::fdo::Result<(String, i32)> {
        let (id, base) = {
            let account = self.account.now();
            (account.id.clone(), account.token.clone())
        };
        let base = base.ok_or_else(|| zbus::fdo::Error::Failed(FAILURE.to_owned()))?;
        let mut given = self.given.lock().unwrap();
        let token = format!("{base}-{:04}", given.len() + 1);
        given.push((id, token.clone()));
        Ok((token, 3600))
    }
}

pub struct Goa {
    connection: Connection,
    asked: Asked,
    given: Given,
    stuck: Arc<Mutex<BTreeSet<String>>>,
    /// By the end of the object path.
    accounts: Mutex<BTreeMap<String, Shared>>,
}

fn path(object: &str) -> String {
    format!("{MANAGER}/Accounts/{object}")
}

impl Goa {
    pub fn start(address: &str, accounts: &[Account]) -> Self {
        let (asked, stuck) = (Asked::default(), Arc::default());
        let given = Given::default();
        let mut builder = connect(address).serve_at(MANAGER, zbus::fdo::ObjectManager);
        let mut all = BTreeMap::new();
        for account in accounts {
            let path = path(&account.object);
            let shared = Shared::new(account);
            builder = builder.serve_at(path.clone(), AccountInterface(shared.clone()));
            if account.oauth2 {
                let oauth2 = OAuth2Based {
                    account: shared.clone(),
                    given: given.clone(),
                };
                builder = builder.serve_at(path.clone(), oauth2);
            } else {
                let password = PasswordBased {
                    account: shared.clone(),
                    asked: asked.clone(),
                    stuck: Arc::clone(&stuck),
                };
                builder = builder.serve_at(path.clone(), password);
            }
            if account.files {
                builder = builder.serve_at(path, Files(shared.clone()));
            }
            all.insert(account.object.clone(), shared);
        }
        let connection = zbus::block_on(builder.name(NAME).build()).unwrap();
        Self {
            connection,
            asked,
            given,
            stuck,
            accounts: Mutex::new(all),
        }
    }

    /// The `GetAccessToken` calls so far: account ID and the token given.
    pub fn given(&self) -> Vec<(String, String)> {
        self.given.lock().unwrap().clone()
    }

    /// The `GetPassword` calls: account ID and argument.
    pub fn asked(&self) -> Vec<(String, String)> {
        self.asked.lock().unwrap().clone()
    }

    /// While stuck, `GetPassword` of this account ID does not answer, as if the
    /// user did not unlock the keyring.
    pub fn set_stuck(&self, id: &str, stuck: bool) {
        let mut all = self.stuck.lock().unwrap();
        if stuck {
            all.insert(id.to_owned());
        } else {
            all.remove(id);
        }
    }

    /// The user adds an account.
    pub fn add(&self, account: &Account) {
        let (path, shared) = (path(&account.object), Shared::new(account));
        let server = self.connection.object_server();
        zbus::block_on(async {
            if account.oauth2 {
                let oauth2 = OAuth2Based {
                    account: shared.clone(),
                    given: self.given.clone(),
                };
                server.at(&*path, oauth2).await.unwrap();
            } else {
                let password = PasswordBased {
                    account: shared.clone(),
                    asked: self.asked.clone(),
                    stuck: self.stuck.clone(),
                };
                server.at(&*path, password).await.unwrap();
            }
            let interface = AccountInterface(shared.clone());
            server.at(&*path, interface).await.unwrap();
            if account.files {
                server.at(&*path, Files(shared.clone())).await.unwrap();
            }
        });
        let mut accounts = self.accounts.lock().unwrap();
        accounts.insert(account.object.clone(), shared);
    }

    /// The user removes an account.
    pub fn remove(&self, object: &str) {
        let account = self.accounts.lock().unwrap().remove(object).unwrap();
        let path = path(object);
        let server = self.connection.object_server();
        zbus::block_on(async {
            if account.now().files {
                server.remove::<Files, _>(&*path).await.unwrap();
            }
            if account.now().oauth2 {
                server.remove::<OAuth2Based, _>(&*path).await.unwrap();
            } else {
                server.remove::<PasswordBased, _>(&*path).await.unwrap();
            }
            server.remove::<AccountInterface, _>(&*path).await.unwrap();
        });
    }

    /// The user turns the Files switch: GOA has the interface only while it is
    /// on, and not at all for an OAuth2 account.
    pub fn switch_files(&self, object: &str, on: bool) {
        self.change(object, |account| account.files_disabled = !on);
        let shared = self.accounts.lock().unwrap()[object].clone();
        if shared.now().oauth2 {
            return;
        }
        shared.now().files = on;
        let path = path(object);
        let server = self.connection.object_server();
        zbus::block_on(async {
            if on {
                server.at(&*path, Files(shared)).await.unwrap();
            } else {
                server.remove::<Files, _>(&*path).await.unwrap();
            }
        });
    }

    /// Changes properties of an account and signals it.
    pub fn change(&self, object: &str, change: impl FnOnce(&mut Account)) {
        self.change_silently(object, change);
        self.signal_change(&self.connection, None, object);
    }

    pub fn change_silently(&self, object: &str, change: impl FnOnce(&mut Account)) {
        change(&mut self.accounts.lock().unwrap()[object].now());
    }

    /// `PropertiesChanged` of an account, as `sender` would send it. Names no
    /// property, as the service must not rely on that.
    pub fn signal_change(&self, sender: &Connection, to: Option<&str>, object: &str) {
        let body = (
            "org.gnome.OnlineAccounts.Account",
            HashMap::<&str, Variant>::new(),
            Vec::<&str>::new(),
        );
        let signal = sender.emit_signal(
            to,
            path(object),
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            &body,
        );
        zbus::block_on(signal).unwrap();
    }
}

/// The name is free at once, for the next one.
impl Drop for Goa {
    fn drop(&mut self) {
        let _ = zbus::block_on(self.connection.release_name(NAME));
    }
}

struct BrokenManager;

#[zbus::interface(name = "org.freedesktop.DBus.ObjectManager")]
impl BrokenManager {
    fn get_managed_objects(&self) -> zbus::fdo::Result<Vec<String>> {
        Err(zbus::fdo::Error::Failed(FAILURE.to_owned()))
    }
}

/// An Online Accounts that cannot list its accounts.
pub fn broken(address: &str) -> Connection {
    let builder = connect(address).serve_at(MANAGER, BrokenManager);
    zbus::block_on(builder.name(NAME).build()).unwrap()
}
