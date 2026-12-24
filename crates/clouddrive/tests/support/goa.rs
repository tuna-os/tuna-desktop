//! A stand-in for GNOME Online Accounts, with the interfaces and properties of
//! GOA 3.58.1 that the service reads.

use std::sync::{Arc, Mutex};

use zbus::Connection;

use super::bus::connect;
use super::webdav::{DavServer, PASSWORD, USER};

const NAME: &str = "org.gnome.OnlineAccounts";
const MANAGER: &str = "/org/gnome/OnlineAccounts";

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
        }
    }
}

struct AccountInterface(Account);

#[zbus::interface(name = "org.gnome.OnlineAccounts.Account")]
impl AccountInterface {
    #[zbus(property)]
    fn id(&self) -> String {
        self.0.id.clone()
    }
    #[zbus(property)]
    fn provider_type(&self) -> String {
        self.0.provider.clone()
    }
    #[zbus(property)]
    fn identity(&self) -> String {
        self.0.identity.clone()
    }
    #[zbus(property)]
    fn files_disabled(&self) -> bool {
        self.0.files_disabled
    }
    #[zbus(property)]
    fn attention_needed(&self) -> bool {
        self.0.attention_needed
    }
}

struct Files(Account);

#[zbus::interface(name = "org.gnome.OnlineAccounts.Files")]
impl Files {
    #[zbus(property)]
    fn uri(&self) -> String {
        self.0.uri.clone()
    }
    #[zbus(property)]
    fn accept_ssl_errors(&self) -> bool {
        self.0.accept_ssl_errors
    }
}

type Asked = Arc<Mutex<Vec<(String, String)>>>;

struct PasswordBased(Account, Asked);

#[zbus::interface(name = "org.gnome.OnlineAccounts.PasswordBased")]
impl PasswordBased {
    fn get_password(&self, id: String) -> zbus::fdo::Result<String> {
        self.1.lock().unwrap().push((self.0.id.clone(), id));
        let failed = || zbus::fdo::Error::Failed(FAILURE.to_owned());
        self.0.password.clone().ok_or_else(failed)
    }
}

pub struct Goa {
    connection: Connection,
    asked: Asked,
}

impl Goa {
    pub fn start(address: &str, accounts: &[Account]) -> Self {
        let asked = Asked::default();
        let mut builder = connect(address).serve_at(MANAGER, zbus::fdo::ObjectManager);
        for account in accounts {
            let path = format!("{MANAGER}/Accounts/{}", account.object);
            builder = builder
                .serve_at(path.clone(), AccountInterface(account.clone()))
                .serve_at(path.clone(), PasswordBased(account.clone(), asked.clone()));
            if account.files {
                builder = builder.serve_at(path, Files(account.clone()));
            }
        }
        let connection = zbus::block_on(builder.name(NAME).build()).unwrap();
        Self { connection, asked }
    }

    /// The `GetPassword` calls: account ID and argument.
    pub fn asked(&self) -> Vec<(String, String)> {
        self.asked.lock().unwrap().clone()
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
