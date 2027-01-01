//! `org.tunaos.Identity1` on the session bus (host only): who the person is
//! on Matrix and which p2panda key speaks for them.
//!
//! - `WhoAmI() -> a{sv}`: the bound identity. Keys:
//!   - `user-id` (s), `device-id` (s), `homeserver-url` (s): the Online
//!     Accounts Matrix account and its identity device;
//!   - `display-name` (s), `avatar` (s): the account's Matrix profile
//!     `displayname` and `avatar_url`, or empty strings when the profile is
//!     unset or the homeserver could not be reached;
//!   - `p2panda-key` (s): the person's p2panda Ed25519 public key, hex;
//!   - `binding` (s): the signed binding, canonical JSON (see
//!     [`crate::binding`]), with this machine's app keys;
//!   - `device-signed` (b): whether the binding carries the identity
//!     device's signature, made with the device key the homeserver
//!     publishes for it ([`crate::device`]);
//!   - `device-key` (s): that device's Ed25519 key, unpadded base64, or
//!     empty when the binding is not device-signed;
//!   - `cross-signed` (b): whether the identity device is signed by our
//!     self-signing key and our master key is signed by this device;
//!   - `backed-up` (b): whether the account's secret storage holds the
//!     p2panda key under its current default key ([`crate::backup`]);
//!     false when that is not known (offline);
//!   - `published` (b): whether a valid binding for the active account,
//!     p2panda key and creation time, signed by this device or a
//!     cross-signed own device and carrying all of this machine's stored
//!     app keys for that account, is published as the person's
//!     `org.tunaos.p2panda.keys` MSC4133 profile field (off by default;
//!     toggled with `SetPublished`);
//!   - `credentials-valid` (b): whether Online Accounts gave an access
//!     token the last time the account was read.
//!
//!   Fails with `org.tunaos.Identity1.Error.NoAccount` when there is no
//!   Matrix account in Online Accounts; `…Error.RestoreNeeded` when this
//!   machine has no p2panda key but the account's secret storage holds one
//!   (call `UseRecoveryKey`; no new key is made); and `…Error.Failed` when
//!   the Secret Service or Online Accounts fails, or the homeserver cannot
//!   be asked whether a backup exists before the first key is made. Never
//!   returns a token, a recovery key or a private key.
//! - `UseRecoveryKey(s recovery_key) -> s outcome`: opens the account's
//!   secret storage with the person's recovery key (or passphrase) for this
//!   one call, restores or backs up the p2panda key (`"restored"`,
//!   `"backed-up"`, or `"up-to-date"`), and when cross-signing secrets are
//!   present in 4S, signs the identity device with the self-signing key
//!   and signs our master key with the identity device. The recovery key is
//!   never stored. Fails with `…Error.NoAccount`, `…Error.NoSecretStorage`,
//!   `…Error.BadRecoveryKey`, `…Error.Conflict` or `…Error.Failed`.
//! - `SetPublished(b publish) -> ()`: publishes or removes the binding as
//!   the account's `org.tunaos.p2panda.keys` MSC4133 profile field. When
//!   `publish` is true, any valid binding already on the homeserver signed
//!   by this device or a cross-signed own device for the same identity has
//!   its `app_keys` merged with this machine's stored app keys (local
//!   entries override by `app_id`, refusing if the merged total exceeds
//!   [`crate::binding::MAX_APP_KEYS`]). Fails with `…Error.NoAccount`,
//!   `…Error.RestoreNeeded` or `…Error.Failed` (refuses to publish an
//!   unsigned binding).
//! - `SetPublishedFor(s user_id, b publish) -> ()`: the same as
//!   `SetPublished`, only while
//!   `user_id` is the bound account. Else fails with
//!   `…Error.AccountChanged` and publishes and removes nothing. A caller
//!   that asked the person about one account uses this: the account may
//!   have changed since.
//! - `AddAppKey(s app_id, s p2panda_key, s signature) -> b published`: adds
//!   an app's own public key to the binding (ADR 0033), replacing the key
//!   that app had. `signature` is the app key's signature over
//!   [`crate::binding::app_key_message`] for the bound user ID and `app_id`.
//!   When the profile field already names the p2panda key it merges any
//!   valid `app_keys` from a cross-signed own device's binding on the
//!   homeserver with this machine's local entries and rewrites the field at
//!   once (`published` true; refuses if the merged total exceeds
//!   [`crate::binding::MAX_APP_KEYS`]); publishing is never turned on by
//!   this. The same app on two machines has two keys, and the field holds
//!   only the one published last. Only the installed Accounts portal may call it, after the
//!   person's consent: the sender must own `org.tunaos.portal.Accounts`
//!   and run that root-owned executable. Fails with `…Error.AccessDenied`,
//!   `…Error.NoAccount`, `…Error.RestoreNeeded` or `…Error.Failed`; after an
//!   error nothing was stored here (if only the local write failed, the
//!   profile field may already hold the key, until `RemoveAppKey`).
//! - `RemoveAppKey(s app_id) -> b removed`: takes `app_id`'s key out of
//!   the active account's stored entries on this machine (preserving other
//!   Matrix accounts' stored entries) and, when published, republishes the
//!   profile field with any other valid cross-signed machine's app keys
//!   merged and `app_id` excluded; withdraws the app's stored `app-key`
//!   `"yes"` grant once no Matrix account on this machine still holds an
//!   entry for `app_id`. Any host process may call it. The grant is withdrawn
//!   first when the key is stored here, so a permission store that fails
//!   leaves everything as it was; after a later `…Error.Failed` the key is
//!   still stored here, and a refresh that finds the grant withdrawn retries
//!   the removal until it succeeds. A key that is only in the profile keeps
//!   its grant until the profile is rewritten, so the call can be repeated.
//! - `ListAppKeys() -> a(sst)`: the bound account's app keys on this
//!   machine as (app ID, key, creation time).
//! - `ResolveKey(s p2panda_key) -> (s user_id, b verified)`: resolves a
//!   p2panda Ed25519 key (hex), the identity key or an app's, to a Matrix
//!   user ID, checking the user's
//!   `org.tunaos.p2panda.keys` profile field and the cross-signing chain
//!   from our own verified identity. Returns `("", false)` when unknown.
//! - `ResolveIdentityKey(s p2panda_key) -> (s user_id, b verified)`: the
//!   same, for the person's identity key only; an app's key is unknown.
//!   Use it where a key must speak for the person, not for one of their apps.
//! - `ResolveUser(s user_id) -> (as p2panda_keys, b verified)`: resolves a
//!   Matrix user ID's `org.tunaos.p2panda.keys` profile field and checks
//!   its device signature and cross-signing chain. The identity key is
//!   first, then the apps' keys.
//! - `ListAccounts() -> as user_ids`: the Matrix IDs signed in to Online
//!   Accounts, in object-path order, without duplicates; empty when there
//!   are none.
//! - `SetAccount(s user_id) -> ()`: chooses which of them to bind and
//!   remembers the choice ([`crate::choice`]). Without a choice, or while
//!   the chosen account is not in Online Accounts, the first is bound. The
//!   p2panda key stays the same: it is the person's, not the account's.
//!   Fails, leaving the stored choice alone, with `…Error.NoAccount` when
//!   the ID is not in `ListAccounts`; `…Error.RestoreNeeded` when the
//!   current account's backed-up p2panda key is not restored here yet
//!   (switching first could make a second key); and `…Error.Failed` when
//!   the current account's profile names the p2panda key (call
//!   `SetPublished(false)` first) or cannot be read.
//! - `SignAssistPairing(s role, ay invitation_id, ay host_endpoint,
//!   ay helper_endpoint, ay handshake_hash, s peer_identity_key) ->
//!   (ay signature)`: signs one pairing transcript of attended remote help
//!   with the p2panda key (ADR 0023). It takes fields, never bytes to sign:
//!   `role` is `host` or `helper`, the others are 16, 32, 32 and 64 bytes,
//!   the two endpoint keys differ, and `peer_identity_key` is another
//!   person's p2panda key in hex. Only the installed `tuna-assisted` may
//!   call it: the sender must own `org.tunaos.Assist1` and run that
//!   root-owned executable ([`crate::assist::CallerPolicy`]). Nothing is
//!   installed there yet, so every caller is refused with
//!   `…Error.AccessDenied`. Also fails with `…Error.NoAccount`,
//!   `…Error.RestoreNeeded` or `…Error.Failed` (refused fields, or no bound
//!   identity). Neither the fields nor the signature are logged.
//! - `Changed(as user_ids)`: the Matrix IDs whose answers may have changed;
//!   today the person's own (the old and the new one after a switch), when
//!   the account, key, binding, backup, cross-signing or published state
//!   changes.
//!
//! The service owns the bus name before it reads or creates any key, so
//! two instances never make two identities, and one task does all the
//! reading and writing, so requests never race a refresh. It also watches
//! `org.freedesktop.impl.portal.PermissionStore` `Changed` signals for table
//! `"accounts"` (ids `"app-key"` and `"identity"`) and reconciles on refresh
//! so revoking or deleting either grant removes the app's stored key for
//! the active account and republishes if published. While the account, the
//! keyring, the permission store or the homeserver cannot be read, the key
//! is kept and the refresh is retried.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use event_listener::Event;
use futures_lite::{future, StreamExt as _};
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::Variant as Value;
use zeroize::Zeroizing;

use crate::app_keys;
use crate::assist::{Callers, Pairing, ASSIST_BUS_NAME, PORTAL_BUS_NAME};
use crate::backup::{self, BackupError, Outcome};
use crate::binding::{self, AppKey, Binding};
use crate::choice;
use crate::cross_signing;
use crate::device::{self, Device, DeviceState};
use crate::goa::{self, MatrixAccount};
use crate::keystore::{self, KeyError, SecretStore};
use crate::matrix::{KeyQueryResponse, MatrixApi, Session};

pub const BUS_NAME: &str = "org.tunaos.Identity1";
pub const OBJECT_PATH: &str = "/org/tunaos/Identity1";
pub const INTERFACE: &str = "org.tunaos.Identity1";

/// How long to wait before asking the homeserver again after it could not
/// be reached.
const RETRY: Duration = Duration::from_secs(60);

const PERMISSION_STORE: &str = "org.freedesktop.impl.portal.PermissionStore";
const PERMISSION_STORE_PATH: &str = "/org/freedesktop/impl/portal/PermissionStore";
/// Where the portal keeps consent to add an app key
/// (`crates/portal-accounts/src/host.rs`).
const GRANT_TABLE: &str = "accounts";
const IDENTITY_GRANT: &str = "identity";
const APP_KEY_GRANT: &str = "app-key";

/// What `WhoAmI` answers.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Snapshot {
    /// Before the first read of Online Accounts and the keyring.
    Starting,
    NoAccount,
    /// No key here, but one is backed up: waiting for the recovery key.
    RestoreNeeded(MatrixAccount),
    Bound(Bound),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Bound {
    account: MatrixAccount,
    key_hex: String,
    binding: String,
    device_signed: bool,
    device_key: String,
    cross_signed: bool,
    backed_up: bool,
    published: bool,
    credentials_valid: bool,
    display_name: String,
    avatar: String,
}

impl Snapshot {
    /// The bound identity, or the error a caller that needs it gets.
    fn bound(self) -> Result<Bound, Error> {
        match self {
            Self::Bound(bound) => Ok(bound),
            Self::NoAccount => Err(Error::NoAccount(
                "No Matrix account in Online Accounts".into(),
            )),
            Self::RestoreNeeded(account) => Err(Error::RestoreNeeded(format!(
                "{}'s p2panda identity is backed up in secret storage; \
                 restore it with UseRecoveryKey",
                account.user_id
            ))),
            Self::Failed(reason) => Err(Error::Failed(reason)),
            Self::Starting => Err(Error::Failed("the service is starting".into())),
        }
    }

    fn user_id(&self) -> Option<&str> {
        match self {
            Self::Bound(bound) => Some(&bound.account.user_id),
            Self::RestoreNeeded(account) => Some(&account.user_id),
            _ => None,
        }
    }
}

struct Shared {
    snapshot: Mutex<Snapshot>,
    ready: Event,
}

impl Shared {
    fn current(&self) -> Snapshot {
        self.snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// The snapshot once the first one is known.
    async fn settled(&self) -> Snapshot {
        loop {
            let listener = self.ready.listen();
            let snapshot = self.current();
            if snapshot != Snapshot::Starting {
                return snapshot;
            }
            listener.await;
        }
    }

    fn replace(&self, next: Snapshot) -> Snapshot {
        let previous = std::mem::replace(
            &mut *self
                .snapshot
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
            next,
        );
        self.ready.notify(usize::MAX);
        previous
    }
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.tunaos.Identity1.Error")]
enum Error {
    #[zbus(error)]
    ZBus(zbus::Error),
    NoAccount(String),
    RestoreNeeded(String),
    NoSecretStorage(String),
    BadRecoveryKey(String),
    Conflict(String),
    Failed(String),
    AccessDenied(String),
    AccountChanged(String),
}

impl From<BackupError> for Error {
    fn from(error: BackupError) -> Self {
        let message = error.to_string();
        match error {
            BackupError::NoSecretStorage => Self::NoSecretStorage(message),
            BackupError::BadRecoveryKey => Self::BadRecoveryKey(message),
            BackupError::Conflict => Self::Conflict(message),
            BackupError::NoBackup | BackupError::Corrupt(_) | BackupError::Homeserver(_) => {
                Self::Failed(message)
            }
        }
    }
}

/// `ListAppKeys`'s entries: app ID, key, creation time.
type AppKeyList = Vec<(String, String, u64)>;

/// A D-Bus request handed to the task that owns the state.
enum Request {
    SignAssistPairing {
        pairing: Box<Pairing>,
        reply: async_channel::Sender<Result<Vec<u8>, Error>>,
    },
    UseRecoveryKey {
        recovery_key: Zeroizing<String>,
        reply: async_channel::Sender<Result<&'static str, Error>>,
    },
    SetPublished {
        publish: bool,
        /// The account it is meant for, when the caller says.
        user_id: Option<String>,
        reply: async_channel::Sender<Result<(), Error>>,
    },
    ListAccounts {
        reply: async_channel::Sender<Result<Vec<String>, Error>>,
    },
    SetAccount {
        user_id: String,
        reply: async_channel::Sender<Result<(), Error>>,
    },
    AddAppKey {
        app_id: String,
        p2panda_key: String,
        signature: String,
        reply: async_channel::Sender<Result<bool, Error>>,
    },
    RemoveAppKey {
        app_id: String,
        reply: async_channel::Sender<Result<bool, Error>>,
    },
    ListAppKeys {
        reply: async_channel::Sender<Result<AppKeyList, Error>>,
    },
    ResolveKey {
        p2panda_key: String,
        identity_only: bool,
        reply: async_channel::Sender<Result<(String, bool), Error>>,
    },
    ResolveUser {
        user_id: String,
        reply: async_channel::Sender<Result<(Vec<String>, bool), Error>>,
    },
}

struct Identity1 {
    shared: Arc<Shared>,
    requests: async_channel::Sender<Request>,
    callers: Callers,
}

impl Identity1 {
    async fn call_service<T>(
        &self,
        make: impl FnOnce(async_channel::Sender<Result<T, Error>>) -> Request,
    ) -> Result<T, Error> {
        let (reply, answer) = async_channel::bounded(1);
        self.requests
            .send(make(reply))
            .await
            .map_err(|_| Error::Failed("the service is stopping".into()))?;
        answer
            .recv()
            .await
            .unwrap_or_else(|_| Err(Error::Failed("the service is stopping".into())))
    }
}

#[zbus::interface(name = "org.tunaos.Identity1")]
impl Identity1 {
    #[zbus(name = "WhoAmI")]
    async fn who_am_i(&self) -> Result<HashMap<&'static str, Value<'static>>, Error> {
        let bound = self.shared.settled().await.bound()?;
        Ok(HashMap::from([
            ("user-id", Value::from(bound.account.user_id)),
            ("device-id", Value::from(bound.account.device_id)),
            ("homeserver-url", Value::from(bound.account.homeserver_url)),
            ("p2panda-key", Value::from(bound.key_hex)),
            ("display-name", Value::from(bound.display_name)),
            ("avatar", Value::from(bound.avatar)),
            ("binding", Value::from(bound.binding)),
            ("device-signed", Value::from(bound.device_signed)),
            ("device-key", Value::from(bound.device_key)),
            ("cross-signed", Value::from(bound.cross_signed)),
            ("backed-up", Value::from(bound.backed_up)),
            ("published", Value::from(bound.published)),
            ("credentials-valid", Value::from(bound.credentials_valid)),
        ]))
    }

    async fn use_recovery_key(&self, recovery_key: String) -> Result<String, Error> {
        let recovery_key = Zeroizing::new(recovery_key);
        self.call_service(|reply| Request::UseRecoveryKey {
            recovery_key,
            reply,
        })
        .await
        .map(str::to_owned)
    }

    async fn set_published(&self, publish: bool) -> Result<(), Error> {
        self.call_service(|reply| Request::SetPublished {
            publish,
            user_id: None,
            reply,
        })
        .await
    }

    async fn set_published_for(&self, user_id: String, publish: bool) -> Result<(), Error> {
        self.call_service(|reply| Request::SetPublished {
            publish,
            user_id: Some(user_id),
            reply,
        })
        .await
    }

    async fn list_accounts(&self) -> Result<Vec<String>, Error> {
        self.call_service(|reply| Request::ListAccounts { reply })
            .await
    }

    async fn set_account(&self, user_id: String) -> Result<(), Error> {
        self.call_service(|reply| Request::SetAccount { user_id, reply })
            .await
    }

    async fn resolve_key(&self, p2panda_key: String) -> Result<(String, bool), Error> {
        self.call_service(|reply| Request::ResolveKey {
            p2panda_key,
            identity_only: false,
            reply,
        })
        .await
    }

    async fn resolve_identity_key(&self, p2panda_key: String) -> Result<(String, bool), Error> {
        self.call_service(|reply| Request::ResolveKey {
            p2panda_key,
            identity_only: true,
            reply,
        })
        .await
    }

    async fn add_app_key(
        &self,
        app_id: String,
        p2panda_key: String,
        signature: String,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> Result<bool, Error> {
        if !self
            .callers
            .portal
            .admits(connection, &header, PORTAL_BUS_NAME)
            .await
        {
            return Err(Error::AccessDenied(
                "only the installed Accounts portal may add an app's key".into(),
            ));
        }
        self.call_service(|reply| Request::AddAppKey {
            app_id,
            p2panda_key,
            signature,
            reply,
        })
        .await
    }

    async fn remove_app_key(&self, app_id: String) -> Result<bool, Error> {
        self.call_service(|reply| Request::RemoveAppKey { app_id, reply })
            .await
    }

    async fn list_app_keys(&self) -> Result<AppKeyList, Error> {
        self.call_service(|reply| Request::ListAppKeys { reply })
            .await
    }

    async fn resolve_user(&self, user_id: String) -> Result<(Vec<String>, bool), Error> {
        self.call_service(|reply| Request::ResolveUser { user_id, reply })
            .await
    }

    #[allow(clippy::too_many_arguments)] // fixed D-Bus signature plus the caller check
    async fn sign_assist_pairing(
        &self,
        role: String,
        invitation_id: Vec<u8>,
        host_endpoint: Vec<u8>,
        helper_endpoint: Vec<u8>,
        handshake_hash: Vec<u8>,
        peer_identity_key: String,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> Result<Vec<u8>, Error> {
        // First, so that a refused caller learns nothing else.
        if !self
            .callers
            .assist
            .admits(connection, &header, ASSIST_BUS_NAME)
            .await
        {
            return Err(Error::AccessDenied(
                "only the installed tuna-assisted may ask for a pairing signature".into(),
            ));
        }
        let pairing = Pairing::parse(
            &role,
            &invitation_id,
            &host_endpoint,
            &helper_endpoint,
            &handshake_hash,
            &peer_identity_key,
        )
        .map_err(|reason| Error::Failed(reason.into()))?;
        let pairing = Box::new(pairing);
        self.call_service(|reply| Request::SignAssistPairing { pairing, reply })
            .await
    }

    #[zbus(signal)]
    async fn changed(emitter: &SignalEmitter<'_>, user_ids: &[String]) -> zbus::Result<()>;
}

#[derive(Debug)]
pub enum ServeError {
    Bus(zbus::Error),
    /// Another instance owns `org.tunaos.Identity1`.
    AlreadyRunning,
}

impl fmt::Display for ServeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bus(error) => write!(f, "D-Bus: {error}"),
            Self::AlreadyRunning => write!(f, "{BUS_NAME} is already owned"),
        }
    }
}

impl std::error::Error for ServeError {}

impl From<zbus::Error> for ServeError {
    fn from(error: zbus::Error) -> Self {
        Self::Bus(error)
    }
}

impl From<zbus::fdo::Error> for ServeError {
    fn from(error: zbus::fdo::Error) -> Self {
        Self::Bus(error.into())
    }
}

/// What wakes the service.
enum Wake {
    /// Online Accounts changed, or it is time to ask the homeserver again.
    Refresh,
    Request(Request),
    Stop,
}

/// Serves `org.tunaos.Identity1` on `connection` until the connection
/// closes, following Online Accounts' Matrix account.
pub(crate) async fn serve(
    connection: zbus::Connection,
    store: impl SecretStore,
    api: impl MatrixApi,
    callers: Callers,
) -> Result<(), ServeError> {
    let shared = Arc::new(Shared {
        snapshot: Mutex::new(Snapshot::Starting),
        ready: Event::new(),
    });
    let (requests, incoming) = async_channel::bounded(4);
    connection
        .object_server()
        .at(
            OBJECT_PATH,
            Identity1 {
                shared: shared.clone(),
                requests,
                callers,
            },
        )
        .await?;

    // Subscribe before the first read, so no change falls in between.
    let manager = goa::object_manager(&connection).await?;
    let added = manager.receive_interfaces_added().await?.map(|_| ());
    let removed = manager.receive_interfaces_removed().await?.map(|_| ());
    let bus = zbus::fdo::DBusProxy::new(&connection).await?;
    let owner = bus
        .receive_name_owner_changed_with_args(&[(0, goa::BUS_NAME)])
        .await?
        .map(|_| ());
    let perm_owner = bus
        .receive_name_owner_changed_with_args(&[(0, PERMISSION_STORE)])
        .await?
        .filter_map(|signal| {
            let args = signal.args().ok()?;
            args.new_owner().is_some().then_some(())
        });
    let perm_rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(PERMISSION_STORE)
        .interface(PERMISSION_STORE)
        .path(PERMISSION_STORE_PATH)
        .member("Changed")
        .add_arg(GRANT_TABLE)
        .build()?;
    let perm_changed = zbus::MessageStream::for_match_rule(perm_rule, &connection, None)
        .await?
        .filter_map(|msg| {
            let msg = msg.ok()?;
            let (table, id, _deleted, _data, _perms): (
                String,
                String,
                bool,
                zbus::OwnedVariant,
                HashMap<String, Vec<String>>,
            ) = msg.body().deserialize().ok()?;
            (table == GRANT_TABLE && (id == APP_KEY_GRANT || id == IDENTITY_GRANT)).then_some(())
        });
    let mut events = added.or(removed).or(owner).or(perm_owner).or(perm_changed);

    match connection
        .request_name_with_flags(BUS_NAME, RequestNameFlags::DO_NOT_QUEUE)
        .await
    {
        Ok(RequestNameReply::PrimaryOwner) => {}
        Ok(_) | Err(zbus::Error::NameTaken) => return Err(ServeError::AlreadyRunning),
        Err(error) => return Err(error.into()),
    }

    let service = Service {
        connection: &connection,
        store: &store,
        api: &api,
        shared: &shared,
        known_keys: Mutex::new(HashMap::new()),
    };
    let mut retry = service.refresh().await;
    loop {
        let changed = async {
            match events.next().await {
                Some(()) => Wake::Refresh,
                None => Wake::Stop,
            }
        };
        let request = async {
            match incoming.recv().await {
                Ok(request) => Wake::Request(request),
                Err(_) => Wake::Stop,
            }
        };
        let timer = async {
            if retry {
                async_io::Timer::after(RETRY).await;
                Wake::Refresh
            } else {
                future::pending().await
            }
        };
        match future::or(changed, future::or(request, timer)).await {
            Wake::Refresh => retry = service.refresh().await,
            Wake::Request(Request::UseRecoveryKey {
                recovery_key,
                reply,
            }) => {
                let result = service.use_recovery_key(&recovery_key).await;
                drop(recovery_key);
                retry = service.refresh().await;
                let _ = reply.send(result).await;
            }
            Wake::Request(Request::SetPublished {
                publish,
                user_id,
                reply,
            }) => {
                let result = service.set_published(publish, user_id.as_deref()).await;
                retry = service.refresh().await;
                let _ = reply.send(result).await;
            }
            Wake::Request(Request::ListAccounts { reply }) => {
                let _ = reply.send(service.list_accounts().await).await;
            }
            Wake::Request(Request::SetAccount { user_id, reply }) => {
                let result = service.set_account(&user_id).await;
                if result.is_ok() {
                    retry = service.refresh().await;
                }
                let _ = reply.send(result).await;
            }
            Wake::Request(Request::AddAppKey {
                app_id,
                p2panda_key,
                signature,
                reply,
            }) => {
                let result = service.add_app_key(&app_id, &p2panda_key, &signature).await;
                retry = service.refresh().await;
                let _ = reply.send(result).await;
            }
            Wake::Request(Request::RemoveAppKey { app_id, reply }) => {
                let result = service.remove_app_key(&app_id).await;
                retry = service.refresh().await;
                let _ = reply.send(result).await;
            }
            Wake::Request(Request::ListAppKeys { reply }) => {
                let _ = reply.send(service.list_app_keys().await).await;
            }
            Wake::Request(Request::ResolveKey {
                p2panda_key,
                identity_only,
                reply,
            }) => {
                let result = service.resolve_key(&p2panda_key, identity_only).await;
                let _ = reply.send(result).await;
            }
            Wake::Request(Request::ResolveUser { user_id, reply }) => {
                let result = service.resolve_user(&user_id).await;
                let _ = reply.send(result).await;
            }
            Wake::Request(Request::SignAssistPairing { pairing, reply }) => {
                let _ = reply
                    .send(service.sign_assist_pairing(&pairing).await)
                    .await;
            }
            Wake::Stop => return Ok(()),
        }
    }
}

struct Service<'a, S, A> {
    connection: &'a zbus::Connection,
    store: &'a S,
    api: &'a A,
    shared: &'a Shared,
    /// `p2panda_key` hex -> `user_id` hint from resolved users. Never
    /// trusted without re-verifying against the homeserver.
    known_keys: Mutex<HashMap<String, String>>,
}

/// One read of the account: what to answer, and whether to try again
/// later because the homeserver could not be asked.
struct Read {
    snapshot: Snapshot,
    retry: bool,
}

impl<S: SecretStore, A: MatrixApi> Service<'_, S, A> {
    /// Reads the account and the keys again, and says `Changed` if the
    /// answer differs. Returns whether to try again later.
    async fn refresh(&self) -> bool {
        // Read once: each read asks Online Accounts for an access token.
        let account = self.account().await;
        // An unread account leaves a revocation unhandled, and its signal
        // is already consumed.
        let reconcile_retry = match &account {
            Ok(Some((account, session))) => {
                self.reconcile_permissions(account, session.as_ref()).await
            }
            Ok(None) => false,
            Err(_) => true,
        };
        let Read { snapshot, retry } = self.read(account).await;
        let retry = retry || reconcile_retry;
        if let Snapshot::Failed(reason) = &snapshot {
            eprintln!("tuna-identityd: {reason}");
        }
        let previous = self.shared.replace(snapshot.clone());
        if previous == snapshot || previous == Snapshot::Starting {
            return retry;
        }
        let mut user_ids: Vec<String> = [previous.user_id(), snapshot.user_id()]
            .into_iter()
            .flatten()
            .map(str::to_owned)
            .collect();
        user_ids.dedup();
        let emitted = match SignalEmitter::new(self.connection, OBJECT_PATH) {
            Ok(emitter) => Identity1::changed(&emitter, &user_ids).await,
            Err(error) => Err(error),
        };
        if let Err(error) = emitted {
            eprintln!("tuna-identityd: cannot signal Changed: {error}");
        }
        retry
    }

    /// The signed-in Matrix accounts, in object-path order.
    async fn accounts(&self) -> Result<Vec<MatrixAccount>, String> {
        goa::list_matrix_accounts(self.connection)
            .await
            .map_err(|error| format!("Online Accounts: {error}"))
    }

    /// The Matrix account to bind ([`choice::select`]), and a session for
    /// it when Online Accounts gives an access token.
    async fn account(&self) -> Result<Option<(MatrixAccount, Option<Session>)>, String> {
        let Some(account) = choice::select(self.store, self.accounts().await?).await? else {
            return Ok(None);
        };
        // Asking for the token also checks that the account still signs
        // in, as Online Accounts' AttentionNeeded would after a revoked
        // device.
        let session = match goa::access_token(self.connection, &account).await {
            Ok(token) if !token.is_empty() => Some(Session {
                homeserver_url: account.homeserver_url.clone(),
                user_id: account.user_id.clone(),
                device_id: account.device_id.clone(),
                token,
            }),
            Ok(_) => None,
            Err(error) => {
                eprintln!(
                    "tuna-identityd: no access token for {}: {error}",
                    account.user_id
                );
                None
            }
        };
        Ok(Some((account, session)))
    }

    async fn read(
        &self,
        account: Result<Option<(MatrixAccount, Option<Session>)>, String>,
    ) -> Read {
        let failed = |reason: String, retry: bool| Read {
            snapshot: Snapshot::Failed(reason),
            retry,
        };
        let (account, session) = match account {
            Ok(Some(found)) => found,
            Ok(None) => {
                return Read {
                    snapshot: Snapshot::NoAccount,
                    retry: false,
                }
            }
            Err(reason) => return failed(reason, false),
        };
        let mut retry = false;

        // The key is made only once there is an account, and only once the
        // homeserver says there is no backup of one: a second machine
        // restores the person's key instead of minting another.
        let identity = match keystore::load(self.store).await {
            Ok(Some(identity)) => identity,
            Ok(None) => {
                let Some(session) = &session else {
                    return failed(
                        "no access token to check for a backed-up identity".into(),
                        true,
                    );
                };
                match backup::status(self.api, session).await {
                    Ok(status) if status.exists() => {
                        return Read {
                            snapshot: Snapshot::RestoreNeeded(account),
                            retry: false,
                        }
                    }
                    Ok(_) => {}
                    Err(error) => {
                        return failed(format!("checking for a backed-up identity: {error}"), true)
                    }
                }
                match keystore::load_or_create(self.store, now()).await {
                    Ok(identity) => identity,
                    Err(error) => return failed(format!("p2panda identity: {error}"), false),
                }
            }
            Err(error) => return failed(format!("p2panda identity: {error}"), false),
        };

        let backed_up = match &session {
            Some(session) => match backup::status(self.api, session).await {
                Ok(status) => status.current(),
                Err(error) => {
                    eprintln!("tuna-identityd: backup status: {error}");
                    retry = true;
                    false
                }
            },
            None => false,
        };

        let mut binding = match Binding::issue(
            &identity.signing,
            identity.created,
            &account.user_id,
            &account.device_id,
        ) {
            Ok(binding) => binding,
            Err(error) => return failed(format!("binding: {error}"), false),
        };
        // A broken list of app keys does not take the identity down: they
        // are left out, and adding, removing and publishing report it.
        let app_keys = match app_keys::load(self.store).await {
            Ok(entries) => app_keys::for_user(&entries, &account.user_id),
            Err(error) => {
                eprintln!("tuna-identityd: {error}");
                Vec::new()
            }
        };
        binding = match binding.with_app_keys(&app_keys) {
            Ok(binding) => binding,
            Err(error) => return failed(format!("binding: {error}"), false),
        };
        let mut device_key = String::new();
        let mut ready_device = None;
        match device::establish(
            self.store,
            self.api,
            &account.user_id,
            &account.device_id,
            session.as_ref(),
        )
        .await
        {
            Ok(DeviceState::Ready(device)) => {
                binding.sign_as_device(&device);
                if let Err(error) = binding.verify_device_signature(&device.verifying_key()) {
                    return failed(format!("binding: {error}"), false);
                }
                device_key = device.ed25519();
                ready_device = Some(device);
            }
            Ok(DeviceState::Pending(error)) => {
                eprintln!("tuna-identityd: device keys not published yet: {error}");
                retry = true;
            }
            Ok(DeviceState::HeldElsewhere) => eprintln!(
                "tuna-identityd: the homeserver already has other keys for device {}; \
                 the binding is not device-signed (sign in again in Online Accounts)",
                account.device_id
            ),
            Err(error) => {
                eprintln!("tuna-identityd: {error}");
                retry = true;
            }
        }

        let (keys, cross_signed) = match (&session, &ready_device) {
            (Some(session), Some(device)) => {
                match self.api.query_keys(session, &[&session.user_id]).await {
                    Ok(keys) => {
                        let verified = cross_signing::is_own_device_cross_signed(
                            &keys,
                            &session.user_id,
                            device,
                            device.device_id(),
                        );
                        (Some(keys), verified)
                    }
                    Err(error) => {
                        eprintln!("tuna-identityd: cross-signing check: {error}");
                        retry = true;
                        (None, false)
                    }
                }
            }
            _ => (None, false),
        };

        let published = match &session {
            Some(session) => match self
                .api
                .profile_field(session, &account.user_id, binding::PROFILE_FIELD)
                .await
            {
                Ok(Some(value)) => is_current_binding_published(
                    value,
                    &account,
                    &identity,
                    &app_keys,
                    ready_device.as_ref(),
                    keys.as_ref(),
                ),
                Ok(None) => false,
                Err(error) => {
                    eprintln!("tuna-identityd: profile field: {error}");
                    retry = true;
                    false
                }
            },
            None => false,
        };

        let (display_name, avatar) = match &session {
            Some(session) => match self.api.profile(session, &account.user_id).await {
                Ok(profile) => (profile.display_name, profile.avatar_url),
                Err(error) if error.is_not_found() => (String::new(), String::new()),
                Err(error) => {
                    eprintln!("tuna-identityd: Matrix profile: {error}");
                    retry = true;
                    (String::new(), String::new())
                }
            },
            None => (String::new(), String::new()),
        };

        Read {
            snapshot: Snapshot::Bound(Bound {
                key_hex: identity.public().to_hex(),
                device_signed: binding.is_device_signed(),
                device_key,
                cross_signed,
                backed_up,
                published,
                binding: binding.to_json(),
                credentials_valid: session.is_some(),
                account,
                display_name,
                avatar,
            }),
            retry,
        }
    }

    /// Signs `pairing` with the bound p2panda key.
    async fn sign_assist_pairing(&self, pairing: &Pairing) -> Result<Vec<u8>, Error> {
        let bound = self.shared.current().bound()?;
        let identity = keystore::load(self.store)
            .await
            .map_err(|error| Error::Failed(format!("p2panda identity: {error}")))?
            .filter(|identity| identity.public().to_hex() == bound.key_hex)
            .ok_or_else(|| Error::Failed("the bound p2panda identity is not stored".into()))?;
        pairing
            .sign(&identity.signing)
            .map_err(|reason| Error::Failed(reason.into()))
    }

    async fn active_session(&self) -> Result<(MatrixAccount, Session), Error> {
        let (account, session) = self
            .account()
            .await
            .map_err(Error::Failed)?
            .ok_or_else(|| Error::NoAccount("No Matrix account in Online Accounts".into()))?;
        let session = session.ok_or_else(|| {
            Error::Failed("Online Accounts gave no access token for the account".into())
        })?;
        Ok((account, session))
    }

    async fn ready_device(&self, session: &Session) -> Option<Device> {
        match device::establish(
            self.store,
            self.api,
            &session.user_id,
            &session.device_id,
            Some(session),
        )
        .await
        {
            Ok(DeviceState::Ready(device)) => Some(device),
            _ => None,
        }
    }

    async fn use_recovery_key(&self, recovery_key: &str) -> Result<&'static str, Error> {
        let (_, session) = self.active_session().await?;
        let key = backup::unlock(self.api, &session, recovery_key).await?;
        let local = keystore::load(self.store)
            .await
            .map_err(|error| Error::Failed(format!("p2panda identity: {error}")))?;
        let outcome = match local {
            Some(identity) => match backup::back_up(self.api, &session, &key, &identity).await? {
                Outcome::BackedUp => "backed-up",
                Outcome::UpToDate => "up-to-date",
            },
            None => match backup::restore(self.api, &session, &key).await {
                Ok(restored) => {
                    keystore::save(self.store, restored.signing, restored.created)
                        .await
                        .map_err(|error| match error {
                            KeyError::Exists => Error::Conflict(error.to_string()),
                            other => Error::Failed(format!("p2panda identity: {other}")),
                        })?;
                    "restored"
                }
                // Nothing to restore under this key. If there is no backup
                // under any key, this is the first machine: make the
                // identity here and back it up. If there is one under an
                // older key, it cannot be read; make nothing.
                Err(BackupError::NoBackup) => {
                    let elsewhere = backup::status(self.api, &session)
                        .await
                        .map_err(|error| Error::Failed(error.to_string()))?
                        .exists();
                    if elsewhere {
                        return Err(BackupError::NoBackup.into());
                    }
                    let identity = keystore::load_or_create(self.store, now())
                        .await
                        .map_err(|error| Error::Failed(format!("p2panda identity: {error}")))?;
                    backup::back_up(self.api, &session, &key, &identity).await?;
                    "backed-up"
                }
                Err(error) => return Err(error.into()),
            },
        };
        if let Some(own_device) = self.ready_device(&session).await {
            cross_signing::sign_own_identity_from_4s(self.api, &session, &key, &own_device).await?;
        }
        Ok(outcome)
    }

    async fn set_published(&self, publish: bool, user_id: Option<&str>) -> Result<(), Error> {
        // What is checked here is what is published with: one task serves the
        // requests, and the session is this account's.
        let (account, session) = self.active_session().await?;
        if user_id.is_some_and(|expected| expected != account.user_id) {
            return Err(Error::AccountChanged(
                "another Matrix account is bound now".into(),
            ));
        }
        if !publish {
            self.api
                .delete_profile_field(&session, binding::PROFILE_FIELD)
                .await
                .map_err(|error| Error::Failed(error.to_string()))?;
            return Ok(());
        }
        let identity = self.stored_identity(&account, &session).await?;
        let entries = app_keys::load(self.store).await.map_err(Error::Failed)?;
        let app_keys = app_keys::for_user(&entries, &account.user_id);
        self.publish(&account, &session, &identity, &app_keys, &HashSet::new())
            .await
    }

    /// The stored p2panda identity, or why there is none to publish.
    async fn stored_identity(
        &self,
        account: &MatrixAccount,
        session: &Session,
    ) -> Result<keystore::Identity, Error> {
        match keystore::load(self.store)
            .await
            .map_err(|error| Error::Failed(format!("p2panda identity: {error}")))?
        {
            Some(identity) => Ok(identity),
            None => {
                let exists = backup::status(self.api, session)
                    .await
                    .map_err(|error| Error::Failed(error.to_string()))?
                    .exists();
                if exists {
                    return Err(Error::RestoreNeeded(format!(
                        "{}'s p2panda identity is backed up in secret storage; \
                         restore it with UseRecoveryKey",
                        account.user_id
                    )));
                }
                Err(Error::Failed("no p2panda identity yet".into()))
            }
        }
    }

    /// Writes the device-signed binding to the account's profile, merging
    /// any app keys from a valid binding already published by this device or
    /// a cross-signed own device, except any in `excluded_apps`.
    async fn publish(
        &self,
        account: &MatrixAccount,
        session: &Session,
        identity: &keystore::Identity,
        app_keys: &[AppKey],
        excluded_apps: &HashSet<&str>,
    ) -> Result<(), Error> {
        publish_binding(
            self.store,
            self.api,
            account,
            session,
            identity,
            app_keys,
            excluded_apps,
        )
        .await
    }

    /// The profile field, when it names our p2panda key: the person has
    /// published, from this machine or another.
    async fn published_field(
        &self,
        session: &Session,
        identity: &keystore::Identity,
    ) -> Result<Option<serde_json::Value>, Error> {
        published_profile_field(self.api, session, identity).await
    }

    async fn add_app_key(
        &self,
        app_id: &str,
        p2panda_key: &str,
        signature: &str,
    ) -> Result<bool, Error> {
        let (account, session) = self.active_session().await?;
        let identity = self.stored_identity(&account, &session).await?;
        let user_id = &account.user_id;
        let mut key = AppKey::verified(user_id, app_id, p2panda_key, now(), signature)
            .map_err(|error| Error::Failed(error.to_string()))?;
        if *key.key() == identity.public() {
            return Err(Error::Failed("an app's key is its own".into()));
        }
        let mut entries = app_keys::load(self.store).await.map_err(Error::Failed)?;
        let same = |entry: &app_keys::Entry| entry.user_id == *user_id && entry.app_id == app_id;
        // Adding the same key again keeps its creation time.
        if let Some(old) = entries
            .iter()
            .find(|entry| same(entry) && entry.p2panda == key.key().to_hex())
        {
            key = AppKey::verified(user_id, app_id, p2panda_key, old.created, signature)
                .map_err(|error| Error::Failed(error.to_string()))?;
        }
        entries.retain(|entry| !same(entry));
        entries.push(app_keys::Entry::new(user_id, &key));
        let keys = app_keys::for_user(&entries, user_id);
        if keys.len() > app_keys::MAX_APPS {
            return Err(Error::Failed("too many apps have keys".into()));
        }
        // Also refuses a key another app already has.
        Binding::issue(
            &identity.signing,
            identity.created,
            user_id,
            &account.device_id,
        )
        .and_then(|binding| binding.with_app_keys(&keys))
        .map_err(|error| Error::Failed(error.to_string()))?;
        let published = self.published_field(&session, &identity).await?.is_some();
        // The homeserver first: a failure there leaves nothing added.
        if published {
            self.publish(&account, &session, &identity, &keys, &HashSet::new())
                .await?;
        }
        app_keys::save(self.store, &entries)
            .await
            .map_err(Error::Failed)?;
        Ok(published)
    }

    async fn remove_app_key(&self, app_id: &str) -> Result<bool, Error> {
        binding::check_app_id(app_id).map_err(|error| Error::Failed(error.to_string()))?;
        let (account, session) = self.active_session().await?;
        let mut entries = app_keys::load(self.store).await.map_err(Error::Failed)?;
        let before = entries.len();
        entries.retain(|entry| entry.user_id != account.user_id || entry.app_id != app_id);
        let stored = entries.len() != before;
        let mut removed = stored;
        let forget = should_forget_app_key_grant(&entries, app_id);
        // A key stored here: withdraw before the homeserver is touched. A
        // store that fails then leaves everything as it was, and after a
        // later failure the refresh finds the entry revoked and removes it.
        if forget && stored {
            self.forget_app_key_grant(app_id).await?;
        }
        let identity = self.stored_identity(&account, &session).await?;
        if let Some(field) = self.published_field(&session, &identity).await? {
            // Another machine may have published this app's key.
            let listed = field["app_keys"]
                .as_array()
                .is_some_and(|keys| keys.iter().any(|key| key["app_id"] == app_id));
            if removed || listed {
                let keys = app_keys::for_user(&entries, &account.user_id);
                let excluded = HashSet::from([app_id]);
                self.publish(&account, &session, &identity, &keys, &excluded)
                    .await?;
                removed = true;
            }
        }
        app_keys::save(self.store, &entries)
            .await
            .map_err(Error::Failed)?;
        // No key stored here: the refresh has nothing to finish, and the
        // portal forwards a retry only while the app has a grant.
        if forget && !stored {
            self.forget_app_key_grant(app_id).await?;
        }
        Ok(removed)
    }

    async fn lookup_grants(&self, id: &str) -> Result<GrantLookup, zbus::Error> {
        let store = zbus::Proxy::new(
            self.connection,
            PERMISSION_STORE,
            PERMISSION_STORE_PATH,
            PERMISSION_STORE,
        )
        .await?;
        type Row = (HashMap<String, Vec<String>>, zbus::OwnedVariant);
        match store.call::<_, _, Row>("Lookup", &(GRANT_TABLE, id)).await {
            Ok((grants, _)) => Ok(GrantLookup::Present(grants)),
            Err(error) if is_not_found(&error) => Ok(GrantLookup::Present(HashMap::new())),
            Err(error) if is_service_unknown(&error) => Ok(GrantLookup::NoStore),
            Err(error) => Err(error),
        }
    }

    /// Removes stored app keys for the active account whose `app-key` or
    /// `identity` grant was revoked or deleted in `PermissionStore`, and
    /// republishes if published. No-op when `PermissionStore` is absent.
    async fn reconcile_permissions(
        &self,
        account: &MatrixAccount,
        session: Option<&Session>,
    ) -> bool {
        // A read that fails asks for a retry: the signal that announced
        // the revocation is already consumed.
        let entries = match app_keys::load(self.store).await {
            Ok(entries) => entries,
            Err(error) => {
                eprintln!("tuna-identityd: permission revocation check: {error}");
                return true;
            }
        };
        if !entries.iter().any(|entry| entry.user_id == account.user_id) {
            return false;
        }
        let app_key_grants = match self.lookup_grants(APP_KEY_GRANT).await {
            Ok(GrantLookup::Present(grants)) => grants,
            Ok(GrantLookup::NoStore) => return false,
            Err(error) => {
                eprintln!("tuna-identityd: permission store ({APP_KEY_GRANT}): {error}");
                return true;
            }
        };
        let identity_grants = match self.lookup_grants(IDENTITY_GRANT).await {
            Ok(GrantLookup::Present(grants)) => grants,
            Ok(GrantLookup::NoStore) => return false,
            Err(error) => {
                eprintln!("tuna-identityd: permission store ({IDENTITY_GRANT}): {error}");
                return true;
            }
        };
        reconcile_user_grants(
            self.store,
            self.api,
            entries,
            account,
            session,
            (&app_key_grants, &identity_grants),
        )
        .await
    }

    /// Deletes the app's stored "yes" to adding a key. A "no" stays.
    async fn forget_app_key_grant(&self, app_id: &str) -> Result<(), Error> {
        let failed = |error: zbus::Error| {
            Error::Failed(format!("cannot withdraw the app's consent: {error}"))
        };
        let grants = match self.lookup_grants(APP_KEY_GRANT).await {
            Ok(GrantLookup::Present(grants)) => grants,
            Ok(GrantLookup::NoStore) => return Ok(()),
            Err(error) => return Err(failed(error)),
        };
        if !has_grant(&grants, app_id) {
            return Ok(());
        }
        let store = zbus::Proxy::new(
            self.connection,
            PERMISSION_STORE,
            PERMISSION_STORE_PATH,
            PERMISSION_STORE,
        )
        .await
        .map_err(failed)?;
        store
            .call::<_, _, ()>("DeletePermission", &(GRANT_TABLE, APP_KEY_GRANT, app_id))
            .await
            .map_err(failed)
    }

    async fn list_app_keys(&self) -> Result<AppKeyList, Error> {
        let bound = self.shared.current().bound()?;
        let entries = app_keys::load(self.store).await.map_err(Error::Failed)?;
        Ok(app_keys::for_user(&entries, &bound.account.user_id)
            .iter()
            .map(|key| (key.app_id().to_owned(), key.key().to_hex(), key.created()))
            .collect())
    }

    async fn list_accounts(&self) -> Result<Vec<String>, Error> {
        let mut user_ids = Vec::new();
        for account in self.accounts().await.map_err(Error::Failed)? {
            if !user_ids.contains(&account.user_id) {
                user_ids.push(account.user_id);
            }
        }
        Ok(user_ids)
    }

    /// Stores the choice of account. The caller refreshes.
    async fn set_account(&self, user_id: &str) -> Result<(), Error> {
        let accounts = self.accounts().await.map_err(Error::Failed)?;
        if !accounts.iter().any(|account| account.user_id == user_id) {
            return Err(Error::NoAccount(format!(
                "{user_id:?} is not a Matrix account in Online Accounts"
            )));
        }
        let current = choice::select(self.store, accounts)
            .await
            .map_err(Error::Failed)?;
        if current.is_some_and(|current| current.user_id != user_id) {
            self.check_can_leave_account().await?;
        }
        choice::save(self.store, user_id)
            .await
            .map_err(Error::Failed)
    }

    /// Whether the bound account can be left for another: the person's one
    /// p2panda key must not stay published under two Matrix IDs, and a key
    /// that waits to be restored must not be replaced by a second one.
    async fn check_can_leave_account(&self) -> Result<(), Error> {
        let (account, session) = self.active_session().await?;
        let user_id = &account.user_id;
        let field = self
            .api
            .profile_field(&session, user_id, binding::PROFILE_FIELD)
            .await
            .map_err(|error| {
                Error::Failed(format!(
                    "cannot check whether {user_id} publishes the p2panda key: {error}"
                ))
            })?;
        let identity = keystore::load(self.store)
            .await
            .map_err(|error| Error::Failed(format!("p2panda identity: {error}")))?;
        let Some(identity) = identity else {
            let backed_up = backup::status(self.api, &session)
                .await
                .map_err(|error| {
                    Error::Failed(format!("checking for a backed-up identity: {error}"))
                })?
                .exists();
            if backed_up {
                return Err(Error::RestoreNeeded(format!(
                    "{user_id}'s p2panda identity is backed up in secret storage; \
                     restore it with UseRecoveryKey before switching accounts"
                )));
            }
            return Ok(());
        };
        if field.is_some_and(|field| names_key(&field, &identity.public().to_hex())) {
            return Err(Error::Failed(format!(
                "{user_id} publishes the p2panda key; \
                 call SetPublished(false) before switching accounts"
            )));
        }
        Ok(())
    }

    async fn resolve_user_with(
        &self,
        session: &Session,
        own_device: Option<&Device>,
        user_id: &str,
    ) -> Result<(Vec<String>, bool), Error> {
        let resolved = cross_signing::resolve_user(self.api, session, own_device, user_id)
            .await
            .map_err(|error| Error::Failed(error.to_string()))?;
        if !resolved.keys.is_empty() {
            let mut known = self
                .known_keys
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for key_hex in &resolved.keys {
                known.insert(key_hex.clone(), user_id.to_owned());
            }
        }
        Ok((resolved.keys, resolved.verified))
    }

    async fn resolve_user(&self, user_id: &str) -> Result<(Vec<String>, bool), Error> {
        binding::check_user_id(user_id).map_err(|error| Error::Failed(error.to_string()))?;
        let (_, session) = self.active_session().await?;
        let own_device = self.ready_device(&session).await;
        self.resolve_user_with(&session, own_device.as_ref(), user_id)
            .await
    }

    async fn resolve_key(
        &self,
        p2panda_key: &str,
        identity_only: bool,
    ) -> Result<(String, bool), Error> {
        let target: p2panda_core::VerifyingKey = p2panda_key
            .parse()
            .map_err(|_| Error::Failed(format!("bad p2panda key: {p2panda_key:?}")))?;
        let target_hex = target.to_hex();
        // A user's identity key comes first in their keys.
        let names = |keys: &[String]| {
            if identity_only {
                keys.first() == Some(&target_hex)
            } else {
                keys.contains(&target_hex)
            }
        };
        if let Snapshot::Bound(bound) = self.shared.current() {
            if bound.key_hex == target_hex {
                return Ok((bound.account.user_id, true));
            }
            if !identity_only {
                let entries = app_keys::load(self.store).await.map_err(Error::Failed)?;
                if app_keys::for_user(&entries, &bound.account.user_id)
                    .iter()
                    .any(|key| *key.key() == target)
                {
                    return Ok((bound.account.user_id, true));
                }
            }
        }
        let (_, session) = self.active_session().await?;
        let own_device = self.ready_device(&session).await;
        let cached = self
            .known_keys
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&target_hex)
            .cloned();
        let mut checked = HashSet::new();
        if let Some(user_id) = cached {
            checked.insert(user_id.clone());
            let (keys, verified) = self
                .resolve_user_with(&session, own_device.as_ref(), &user_id)
                .await?;
            if names(&keys) {
                return Ok((user_id, verified));
            }
            self.known_keys
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(&target_hex);
        }
        // Another machine of ours may have published an app key.
        if !identity_only && checked.insert(session.user_id.clone()) {
            let (keys, verified) = self
                .resolve_user_with(&session, own_device.as_ref(), &session.user_id)
                .await?;
            if names(&keys) {
                return Ok((session.user_id.clone(), verified));
            }
        }
        for room_id in self
            .api
            .joined_rooms(&session)
            .await
            .map_err(|error| Error::Failed(error.to_string()))?
        {
            for member in self
                .api
                .joined_members(&session, &room_id)
                .await
                .map_err(|error| Error::Failed(error.to_string()))?
            {
                if member == session.user_id || !checked.insert(member.clone()) {
                    continue;
                }
                let (keys, verified) = self
                    .resolve_user_with(&session, own_device.as_ref(), &member)
                    .await?;
                if names(&keys) {
                    return Ok((member, verified));
                }
            }
        }
        Ok((String::new(), false))
    }
}

async fn published_profile_field(
    api: &impl MatrixApi,
    session: &Session,
    identity: &keystore::Identity,
) -> Result<Option<serde_json::Value>, Error> {
    let field = api
        .profile_field(session, &session.user_id, binding::PROFILE_FIELD)
        .await
        .map_err(|error| Error::Failed(error.to_string()))?;
    Ok(field.filter(|field| names_key(field, &identity.public().to_hex())))
}

async fn publish_binding(
    store: &impl SecretStore,
    api: &impl MatrixApi,
    account: &MatrixAccount,
    session: &Session,
    identity: &keystore::Identity,
    app_keys: &[AppKey],
    excluded_apps: &HashSet<&str>,
) -> Result<(), Error> {
    let device = match device::establish(
        store,
        api,
        &account.user_id,
        &account.device_id,
        Some(session),
    )
    .await
    {
        Ok(DeviceState::Ready(device)) => device,
        Ok(DeviceState::HeldElsewhere) => {
            return Err(Error::Failed(
                "cannot publish an unsigned binding: another client holds the device keys".into(),
            ))
        }
        Ok(DeviceState::Pending(error)) | Err(error) => {
            return Err(Error::Failed(format!(
                "cannot publish an unsigned binding: {error}"
            )))
        }
    };
    let existing_value = api
        .profile_field(session, &account.user_id, binding::PROFILE_FIELD)
        .await
        .map_err(|error| Error::Failed(error.to_string()))?;
    let existing = existing_value
        .and_then(|value| Binding::from_value(value).ok())
        .filter(|binding| {
            binding.user_id() == account.user_id
                && *binding.key() == identity.public()
                && binding.created() == identity.created
        });
    let keys = if existing
        .as_ref()
        .is_some_and(|binding| binding.device_id() != device.device_id())
    {
        Some(
            api.query_keys(session, &[&account.user_id])
                .await
                .map_err(|error| Error::Failed(error.to_string()))?,
        )
    } else {
        None
    };
    let merged = merge_app_keys(
        existing.as_ref(),
        account,
        identity,
        app_keys,
        &device,
        keys.as_ref(),
        excluded_apps,
    )?;
    let mut binding = Binding::issue(
        &identity.signing,
        identity.created,
        &account.user_id,
        &account.device_id,
    )
    .and_then(|binding| binding.with_app_keys(&merged))
    .map_err(|error| Error::Failed(error.to_string()))?;
    binding.sign_as_device(&device);
    binding
        .verify_device_signature(&device.verifying_key())
        .map_err(|error| Error::Failed(error.to_string()))?;
    api.set_profile_field(session, binding::PROFILE_FIELD, binding.to_value())
        .await
        .map_err(|error| Error::Failed(error.to_string()))
}

async fn reconcile_user_grants(
    store: &impl SecretStore,
    api: &impl MatrixApi,
    entries: Vec<app_keys::Entry>,
    account: &MatrixAccount,
    session: Option<&Session>,
    (app_key_grants, identity_grants): (&Grants, &Grants),
) -> bool {
    let revoked =
        revoked_apps_for_user(&entries, &account.user_id, app_key_grants, identity_grants);
    if revoked.is_empty() {
        return false;
    }
    let mut updated = entries;
    updated.retain(|entry| entry.user_id != account.user_id || !revoked.contains(&entry.app_id));
    // Without a session the homeserver cannot be asked whether it holds a
    // revoked key. Dropping the entry would let the next publish merge that
    // key back from there, so it is kept until the profile can be read.
    let Some(session) = session else {
        return true;
    };
    let identity = match keystore::load(store).await {
        Ok(Some(identity)) => identity,
        Ok(None) => return false,
        Err(error) => {
            eprintln!("tuna-identityd: p2panda identity: {error}");
            return true;
        }
    };
    let published_field = match published_profile_field(api, session, &identity).await {
        Ok(field) => field,
        Err(error) => {
            eprintln!("tuna-identityd: permission revocation check: {error}");
            return true;
        }
    };
    let needs_republish = published_field.as_ref().is_some_and(|field| {
        field["app_keys"].as_array().is_some_and(|keys| {
            keys.iter().any(|key| {
                key["app_id"]
                    .as_str()
                    .is_some_and(|id| revoked.contains(id))
            })
        })
    });
    if needs_republish {
        let remaining = app_keys::for_user(&updated, &account.user_id);
        let excluded: HashSet<&str> = revoked.iter().map(String::as_str).collect();
        if let Err(error) = publish_binding(
            store, api, account, session, &identity, &remaining, &excluded,
        )
        .await
        {
            eprintln!("tuna-identityd: permission revocation republish: {error}");
            return true;
        }
    }
    if let Err(error) = app_keys::save(store, &updated).await {
        eprintln!("tuna-identityd: permission revocation save: {error}");
        return true;
    }
    false
}

/// Whether a profile field names the p2panda key. The binding need not be
/// valid or this machine's: another machine of the person's may have
/// published it.
fn names_key(field: &serde_json::Value, key_hex: &str) -> bool {
    field["keys"].as_array().is_some_and(|keys| {
        keys.iter().any(|key| {
            key["p2panda"]
                .as_str()
                .is_some_and(|named| named.eq_ignore_ascii_case(key_hex))
        })
    })
}

/// One `PermissionStore` row: each app's permissions.
type Grants = HashMap<String, Vec<String>>;

enum GrantLookup {
    Present(Grants),
    NoStore,
}

fn is_not_found(error: &zbus::Error) -> bool {
    matches!(
        error,
        zbus::Error::MethodError(name, _, _) if name.as_str() == "org.freedesktop.portal.Error.NotFound"
    )
}

fn is_service_unknown(error: &zbus::Error) -> bool {
    match error {
        zbus::Error::MethodError(name, _, _) => {
            name.as_str() == "org.freedesktop.DBus.Error.ServiceUnknown"
                || name.as_str() == "org.freedesktop.DBus.Error.NameHasNoOwner"
        }
        zbus::Error::FDO(error) => matches!(
            **error,
            zbus::fdo::Error::ServiceUnknown(_) | zbus::fdo::Error::NameHasNoOwner(_)
        ),
        _ => false,
    }
}

fn has_grant(grants: &HashMap<String, Vec<String>>, app_id: &str) -> bool {
    grants
        .get(app_id)
        .is_some_and(|grant| grant.first().is_some_and(|verdict| verdict == "yes"))
}

fn revoked_apps_for_user(
    entries: &[app_keys::Entry],
    user_id: &str,
    app_key_grants: &HashMap<String, Vec<String>>,
    identity_grants: &HashMap<String, Vec<String>>,
) -> HashSet<String> {
    entries
        .iter()
        .filter(|entry| entry.user_id == user_id)
        .filter(|entry| {
            !has_grant(app_key_grants, &entry.app_id) || !has_grant(identity_grants, &entry.app_id)
        })
        .map(|entry| entry.app_id.clone())
        .collect()
}

/// Keeps the app-wide `app-key` grant while another account still holds a
/// stored key for `app_id`, so permission reconciliation does not wipe it.
fn should_forget_app_key_grant(entries: &[app_keys::Entry], app_id: &str) -> bool {
    !entries.iter().any(|entry| entry.app_id == app_id)
}

fn merge_app_keys(
    existing: Option<&Binding>,
    account: &MatrixAccount,
    identity: &keystore::Identity,
    local_app_keys: &[AppKey],
    device: &Device,
    keys: Option<&KeyQueryResponse>,
    excluded_apps: &HashSet<&str>,
) -> Result<Vec<AppKey>, Error> {
    let mut by_app: BTreeMap<String, AppKey> = BTreeMap::new();
    if let Some(existing) = existing {
        if existing.user_id() == account.user_id
            && *existing.key() == identity.public()
            && existing.created() == identity.created
            && cross_signing::verify_own_binding(keys, &account.user_id, device, existing)
        {
            for remote in existing.app_keys() {
                if !excluded_apps.contains(remote.app_id()) {
                    by_app.insert(remote.app_id().to_owned(), remote.clone());
                }
            }
        }
    }
    for local in local_app_keys {
        if !excluded_apps.contains(local.app_id()) {
            by_app.insert(local.app_id().to_owned(), local.clone());
        }
    }
    if by_app.len() > binding::MAX_APP_KEYS {
        return Err(Error::Failed(format!(
            "too many app keys across machines (at most {})",
            binding::MAX_APP_KEYS
        )));
    }
    Ok(by_app.into_values().collect())
}

fn is_current_binding_published(
    value: serde_json::Value,
    account: &MatrixAccount,
    identity: &keystore::Identity,
    app_keys: &[AppKey],
    device: Option<&Device>,
    keys: Option<&KeyQueryResponse>,
) -> bool {
    let Some(device) = device else {
        return false;
    };
    let Ok(parsed) = Binding::from_value(value) else {
        return false;
    };
    parsed.user_id() == account.user_id
        && *parsed.key() == identity.public()
        && parsed.created() == identity.created
        && app_keys
            .iter()
            .all(|local| parsed.app_keys().contains(local))
        && cross_signing::verify_own_binding(keys, &account.user_id, device, &parsed)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use zbus::OwnedVariant as OwnedValue;

    use super::*;
    use crate::keystore::memory::MemoryStore;

    /// Runa reads the bound account from the start of this message (`restore_user` in
    /// `runa/src/matrix_setup.rs`).
    #[test]
    fn restore_needed_starts_with_the_bound_account() {
        let account = MatrixAccount {
            path: zbus::OwnedObjectPath::try_from("/a").unwrap(),
            user_id: "@ada:example.org".into(),
            homeserver_url: String::new(),
            device_id: "D".into(),
            account_management_url: String::new(),
        };
        let error = Snapshot::RestoreNeeded(account).bound().unwrap_err();
        let Error::RestoreNeeded(message) = error else {
            panic!("{error:?}");
        };
        assert!(message.starts_with("@ada:example.org's p2panda identity"));
    }
    use crate::matrix::memory::MemoryHomeserver;

    pub(crate) const ACCOUNT: &str = "/org/gnome/OnlineAccounts/Accounts/account_1733390000_0";
    const ALICE: &str = "@alice:example.org";
    const DEVICE: &str = "TUNAQWERTYUI";
    const TOKEN: &str = "mat_stub-access-token-never-returned";

    /// A private dbus-daemon for one test, killed on drop.
    pub(crate) struct TestBus {
        child: Child,
        address: String,
    }

    impl TestBus {
        pub fn spawn() -> Self {
            // No service directories, as in tests/contract.rs: the standard session bus would start
            // the host's own permission store, which holds no grants, and every app key would go.
            let config = tempfile::NamedTempFile::new().expect("bus configuration");
            std::fs::write(
                config.path(),
                "<busconfig><type>session</type>\
                 <listen>unix:tmpdir=/tmp</listen>\
                 <policy context=\"default\">\
                 <allow send_destination=\"*\" eavesdrop=\"true\"/>\
                 <allow eavesdrop=\"true\"/>\
                 <allow own=\"*\"/></policy></busconfig>",
            )
            .unwrap();
            let mut child = Command::new("dbus-daemon")
                .arg(format!("--config-file={}", config.path().display()))
                .args(["--nofork", "--print-address=1"])
                .stdout(Stdio::piped())
                .spawn()
                .expect("private test bus starts");
            let mut address = String::new();
            BufReader::new(child.stdout.take().expect("bus prints its address"))
                .read_line(&mut address)
                .expect("bus address line readable");
            Self {
                child,
                address: address.trim().to_owned(),
            }
        }

        pub fn connect(&self) -> zbus::Connection {
            zbus::block_on(
                zbus::connection::Builder::address(self.address.as_str())
                    .method_timeout(Duration::from_secs(5))
                    .build(),
            )
            .expect("test peer connects")
        }
    }

    impl Drop for TestBus {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    pub(crate) fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The Matrix provider's account interface, as tuna-os/gnome-online-
    /// accounts exposes it.
    #[derive(Clone)]
    pub(crate) struct StubMatrix {
        pub user_id: String,
        pub device_id: String,
        pub homeserver_url: String,
    }

    impl Default for StubMatrix {
        fn default() -> Self {
            Self {
                user_id: ALICE.into(),
                device_id: DEVICE.into(),
                homeserver_url: "https://matrix.example.org".into(),
            }
        }
    }

    #[zbus::interface(name = "org.gnome.OnlineAccounts.Matrix")]
    impl StubMatrix {
        #[zbus(property)]
        fn user_id(&self) -> String {
            self.user_id.clone()
        }
        #[zbus(property)]
        fn homeserver_url(&self) -> String {
            self.homeserver_url.clone()
        }
        #[zbus(property)]
        fn device_id(&self) -> String {
            self.device_id.clone()
        }
        #[zbus(property)]
        fn account_management_url(&self) -> String {
            String::new()
        }
    }

    pub(crate) struct StubOAuth2 {
        pub calls: Arc<AtomicUsize>,
        pub token: String,
    }

    #[zbus::interface(name = "org.gnome.OnlineAccounts.OAuth2Based")]
    impl StubOAuth2 {
        fn get_access_token(&self) -> (String, i32) {
            self.calls.fetch_add(1, Ordering::SeqCst);
            (self.token.clone(), 300)
        }
    }

    fn oauth2(calls: Arc<AtomicUsize>) -> StubOAuth2 {
        StubOAuth2 {
            calls,
            token: TOKEN.into(),
        }
    }

    /// A stub goa-daemon: GOA's ObjectManager, and the Matrix account when
    /// `with_account`.
    fn stub_goa(bus: &TestBus, with_account: bool, calls: Arc<AtomicUsize>) -> zbus::Connection {
        stub_goa_with(
            bus,
            with_account.then(|| (StubMatrix::default(), oauth2(calls))),
        )
    }

    pub(crate) fn stub_goa_with(
        bus: &TestBus,
        account: Option<(StubMatrix, StubOAuth2)>,
    ) -> zbus::Connection {
        let mut builder = zbus::connection::Builder::address(bus.address.as_str())
            .name(goa::BUS_NAME)
            .serve_at(goa::MANAGER_PATH, zbus::fdo::ObjectManager);
        if let Some((matrix, oauth2)) = account {
            builder = builder.serve_at(ACCOUNT, oauth2).serve_at(ACCOUNT, matrix);
        }
        zbus::block_on(builder.build()).expect("stub GOA connects")
    }

    fn add_account(goa: &zbus::Connection, calls: Arc<AtomicUsize>) {
        zbus::block_on(async {
            let server = goa.object_server();
            // OAuth2Based first, as goa-daemon exports an account's
            // interfaces together; Matrix last makes it a Matrix account.
            server.at(ACCOUNT, oauth2(calls)).await.unwrap();
            server.at(ACCOUNT, StubMatrix::default()).await.unwrap();
        });
    }

    fn start_daemon(bus: &TestBus, store: MemoryStore) -> std::thread::JoinHandle<()> {
        start_daemon_with(bus, store, MemoryHomeserver::default())
    }

    pub(crate) fn start_daemon_with<A: MatrixApi + Send + 'static>(
        bus: &TestBus,
        store: MemoryStore,
        api: A,
    ) -> std::thread::JoinHandle<()> {
        let connection = bus.connect();
        std::thread::spawn(move || {
            let callers = Callers::installed();
            let _ = zbus::block_on(serve(connection, store, api, callers));
        })
    }

    pub(crate) fn use_recovery_key(
        client: &zbus::Connection,
        recovery_key: &str,
    ) -> zbus::Result<String> {
        zbus::block_on(async {
            let reply = client
                .call_method(
                    Some(BUS_NAME),
                    OBJECT_PATH,
                    Some(INTERFACE),
                    "UseRecoveryKey",
                    &(recovery_key,),
                )
                .await?;
            reply.body().deserialize::<String>()
        })
    }

    pub(crate) fn set_published(client: &zbus::Connection, publish: bool) -> zbus::Result<()> {
        zbus::block_on(async {
            client
                .call_method(
                    Some(BUS_NAME),
                    OBJECT_PATH,
                    Some(INTERFACE),
                    "SetPublished",
                    &(publish,),
                )
                .await?;
            Ok(())
        })
    }

    fn set_published_for(
        client: &zbus::Connection,
        user_id: &str,
        publish: bool,
    ) -> zbus::Result<()> {
        zbus::block_on(async {
            client
                .call_method(
                    Some(BUS_NAME),
                    OBJECT_PATH,
                    Some(INTERFACE),
                    "SetPublishedFor",
                    &(user_id, publish),
                )
                .await?;
            Ok(())
        })
    }

    fn list_accounts(client: &zbus::Connection) -> zbus::Result<Vec<String>> {
        zbus::block_on(async {
            let reply = client
                .call_method(
                    Some(BUS_NAME),
                    OBJECT_PATH,
                    Some(INTERFACE),
                    "ListAccounts",
                    &(),
                )
                .await?;
            reply.body().deserialize::<Vec<String>>()
        })
    }

    fn set_account(client: &zbus::Connection, user_id: &str) -> zbus::Result<()> {
        zbus::block_on(async {
            client
                .call_method(
                    Some(BUS_NAME),
                    OBJECT_PATH,
                    Some(INTERFACE),
                    "SetAccount",
                    &(user_id,),
                )
                .await?;
            Ok(())
        })
    }

    pub(crate) fn resolve_key(
        client: &zbus::Connection,
        p2panda_key: &str,
    ) -> zbus::Result<(String, bool)> {
        zbus::block_on(async {
            let reply = client
                .call_method(
                    Some(BUS_NAME),
                    OBJECT_PATH,
                    Some(INTERFACE),
                    "ResolveKey",
                    &(p2panda_key,),
                )
                .await?;
            reply.body().deserialize::<(String, bool)>()
        })
    }

    pub(crate) fn resolve_user(
        client: &zbus::Connection,
        user_id: &str,
    ) -> zbus::Result<(Vec<String>, bool)> {
        zbus::block_on(async {
            let reply = client
                .call_method(
                    Some(BUS_NAME),
                    OBJECT_PATH,
                    Some(INTERFACE),
                    "ResolveUser",
                    &(user_id,),
                )
                .await?;
            reply.body().deserialize::<(Vec<String>, bool)>()
        })
    }

    pub(crate) fn who_am_i(client: &zbus::Connection) -> zbus::Result<HashMap<String, OwnedValue>> {
        zbus::block_on(async {
            let reply = client
                .call_method(Some(BUS_NAME), OBJECT_PATH, Some(INTERFACE), "WhoAmI", &())
                .await?;
            reply.body().deserialize::<HashMap<String, OwnedValue>>()
        })
    }

    pub(crate) fn error_name(result: zbus::Result<impl fmt::Debug>) -> String {
        match result {
            Err(zbus::Error::MethodError(name, _, _)) => name.to_string(),
            other => panic!("expected a D-Bus error, got {other:?}"),
        }
    }

    pub(crate) fn text(answer: &HashMap<String, OwnedValue>, key: &str) -> String {
        <&str>::try_from(&*answer[key]).unwrap().to_owned()
    }

    pub(crate) fn flag(answer: &HashMap<String, OwnedValue>, key: &str) -> bool {
        bool::try_from(&*answer[key]).unwrap()
    }

    pub(crate) fn wait_for_name(client: &zbus::Connection) {
        let dbus = zbus::block_on(zbus::fdo::DBusProxy::new(client)).unwrap();
        wait_until("org.tunaos.Identity1 on the bus", || {
            zbus::block_on(dbus.name_has_owner(BUS_NAME.try_into().unwrap())).unwrap()
        });
    }

    /// Collects `Changed` signals' user IDs on a thread of their own.
    pub(crate) fn collect_changed(client: &zbus::Connection) -> Arc<Mutex<Vec<Vec<String>>>> {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface(INTERFACE)
            .member("Changed")
            .build()
            .unwrap();
        let mut stream = zbus::block_on(zbus::MessageStream::for_match_rule(rule, client, None))
            .expect("Changed match rule");
        let sink = seen.clone();
        std::thread::spawn(move || {
            zbus::block_on(async move {
                while let Some(Ok(message)) = stream.next().await {
                    if let Ok(ids) = message.body().deserialize::<Vec<String>>() {
                        sink.lock().unwrap().push(ids);
                    }
                }
            })
        });
        seen
    }

    #[test]
    fn identity1_binds_one_key_to_the_goa_matrix_account_and_follows_it() {
        let bus = TestBus::spawn();
        let calls = Arc::new(AtomicUsize::new(0));
        let goa = stub_goa(&bus, false, calls.clone());
        let store = MemoryStore::default();
        let server = MemoryHomeserver::default();
        let client = bus.connect();
        let changed = collect_changed(&client);
        start_daemon_with(&bus, store.clone(), server.clone());
        wait_for_name(&client);

        // No Matrix account: no identity, and no key is made.
        assert_eq!(
            error_name(who_am_i(&client)),
            "org.tunaos.Identity1.Error.NoAccount"
        );
        assert!(store.items.lock().unwrap().is_empty());

        // Signing in adds the account; the service binds a new key to it.
        add_account(&goa, calls.clone());
        wait_until("Changed for the new account", || {
            changed
                .lock()
                .unwrap()
                .iter()
                .any(|ids| ids == &[ALICE.to_owned()])
        });
        let answer = who_am_i(&client).unwrap();
        assert_eq!(text(&answer, "user-id"), ALICE);
        assert_eq!(text(&answer, "device-id"), DEVICE);
        assert_eq!(
            text(&answer, "homeserver-url"),
            "https://matrix.example.org"
        );
        assert!(flag(&answer, "credentials-valid"));
        assert!(flag(&answer, "device-signed"));
        assert!(!flag(&answer, "backed-up"), "no secret storage set up");
        assert!(!flag(&answer, "published"));
        assert!(calls.load(Ordering::SeqCst) >= 1, "GetAccessToken asked");

        let items = store.items.lock().unwrap().clone();
        assert_eq!(
            identities(&store),
            1,
            "exactly one identity is stored (and the device's Olm account)"
        );
        let key = text(&answer, "p2panda-key");
        assert!(items.iter().any(|(attributes, _)| attributes
            .get("public-key")
            .is_some_and(|stored| *stored == key)));

        let binding = Binding::from_json(&text(&answer, "binding")).expect("binding verifies");
        assert_eq!(binding.key().to_hex(), key);
        assert_eq!(binding.user_id(), ALICE);
        assert_eq!(binding.device_id(), DEVICE);
        // Signed by the device key the homeserver publishes for DEVICE.
        let published = server.state.lock().unwrap().device_keys
            [&(ALICE.to_owned(), DEVICE.to_owned())]["keys"][format!("ed25519:{DEVICE}")]
        .as_str()
        .unwrap()
        .to_owned();
        assert_eq!(text(&answer, "device-key"), published);
        binding
            .verify_device_signature(&device_key(&published))
            .expect("the device signature verifies with the published key");

        // Neither the token nor a private key is in the answer.
        let identity_item = items
            .iter()
            .find(|(attributes, _)| attributes["xdg:schema"] == keystore::SCHEMA)
            .unwrap();
        let private = hex(&identity_item.1);
        for value in answer.values() {
            let shown = format!("{value:?}");
            assert!(!shown.contains(TOKEN));
            assert!(!shown.contains(&private));
        }

        // Own key resolves locally; profile field is unpublished by default.
        assert_eq!(resolve_key(&client, &key).unwrap(), (ALICE.into(), true));
        assert_eq!(resolve_user(&client, ALICE).unwrap(), (Vec::new(), false));

        // Opting into publishing writes the signed binding to the profile.
        let before_pub = changed.lock().unwrap().len();
        set_published(&client, true).unwrap();
        wait_until("Changed after SetPublished(true)", || {
            changed.lock().unwrap().len() > before_pub
        });
        assert!(flag(&who_am_i(&client).unwrap(), "published"));
        assert_eq!(
            resolve_user(&client, ALICE).unwrap(),
            (vec![key.clone()], false)
        );
        set_published(&client, false).unwrap();
        assert!(!flag(&who_am_i(&client).unwrap(), "published"));
        assert_eq!(resolve_user(&client, ALICE).unwrap(), (Vec::new(), false));

        // A second instance does not take over or make another key.
        let second = bus.connect();
        assert!(matches!(
            zbus::block_on(serve(
                second,
                store.clone(),
                server.clone(),
                Callers::installed()
            )),
            Err(ServeError::AlreadyRunning)
        ));
        assert_eq!(identities(&store), 1);
        assert_eq!(server.state.lock().unwrap().uploads, 1);

        // Removing the account: Changed, and no identity; the key stays.
        let before = changed.lock().unwrap().len();
        zbus::block_on(goa.object_server().remove::<StubMatrix, _>(ACCOUNT)).unwrap();
        wait_until("Changed for the removed account", || {
            changed.lock().unwrap().len() > before
        });
        assert_eq!(
            changed.lock().unwrap().last().unwrap(),
            &vec![ALICE.to_owned()]
        );
        assert_eq!(
            error_name(who_am_i(&client)),
            "org.tunaos.Identity1.Error.NoAccount"
        );
        assert_eq!(identities(&store), 1);
    }

    #[test]
    fn a_restarted_service_binds_the_same_stored_key() {
        let store = MemoryStore::default();
        let server = MemoryHomeserver::default();
        let mut keys = Vec::new();
        for _ in 0..2 {
            // A fresh bus per run: a new session with the same keyring.
            let bus = TestBus::spawn();
            let calls = Arc::new(AtomicUsize::new(0));
            let _goa = stub_goa(&bus, true, calls);
            let client = bus.connect();
            start_daemon_with(&bus, store.clone(), server.clone());
            wait_for_name(&client);
            let answer = who_am_i(&client).unwrap();
            keys.push((text(&answer, "p2panda-key"), text(&answer, "device-key")));
        }
        assert_eq!(keys[0], keys[1], "the same p2panda and device keys");
        assert_eq!(identities(&store), 1);
        assert_eq!(server.state.lock().unwrap().uploads, 1);
    }

    #[test]
    fn a_keyring_failure_is_reported_not_papered_over() {
        let store = MemoryStore::default();
        *store.fail.lock().unwrap() = Some("the collection is locked".into());
        let bus = TestBus::spawn();
        let _goa = stub_goa(&bus, true, Arc::new(AtomicUsize::new(0)));
        let client = bus.connect();
        start_daemon(&bus, store.clone());
        wait_for_name(&client);
        assert_eq!(
            error_name(who_am_i(&client)),
            "org.tunaos.Identity1.Error.Failed"
        );
        assert!(store.items.lock().unwrap().is_empty());
    }

    #[test]
    fn without_online_accounts_there_is_no_account() {
        let bus = TestBus::spawn();
        let client = bus.connect();
        start_daemon(&bus, MemoryStore::default());
        wait_for_name(&client);
        assert_eq!(
            error_name(who_am_i(&client)),
            "org.tunaos.Identity1.Error.NoAccount"
        );
    }

    /// One machine of the person's: its own bus, keyring and Online
    /// Accounts device, against the shared homeserver.
    struct Machine {
        _bus: TestBus,
        _goa: zbus::Connection,
        client: zbus::Connection,
        store: MemoryStore,
    }

    fn machine_for(server: &MemoryHomeserver, user_id: &str, device_id: &str) -> Machine {
        let bus = TestBus::spawn();
        let matrix = StubMatrix {
            user_id: user_id.into(),
            device_id: device_id.into(),
            ..StubMatrix::default()
        };
        let goa = stub_goa_with(&bus, Some((matrix, oauth2(Arc::default()))));
        let client = bus.connect();
        let store = MemoryStore::default();
        start_daemon_with(&bus, store.clone(), server.clone());
        wait_for_name(&client);
        Machine {
            _bus: bus,
            _goa: goa,
            client,
            store,
        }
    }

    fn machine(server: &MemoryHomeserver, device_id: &str) -> Machine {
        machine_for(server, ALICE, device_id)
    }

    #[test]
    fn profile_fields_are_empty_when_the_homeserver_cannot_be_reached() {
        let server = MemoryHomeserver::default();
        let machine = machine(&server, "TUNAA");
        // The daemon makes the key on its first read, while the homeserver
        // is up: wait for it to be bound before taking the homeserver down.
        // Without the key, the read below finds no local identity and fails
        // checking for a backed-up one instead of answering with empty
        // profile fields — a race with the daemon's first refresh, which
        // only starts once the bus name (what wait_for_name waits for)
        // appears.
        wait_until("bound before the homeserver goes down", || {
            who_am_i(&machine.client).is_ok()
        });
        server.state.lock().unwrap().down = true;
        let shared = Shared {
            snapshot: Mutex::new(Snapshot::Starting),
            ready: Event::new(),
        };
        let service = Service {
            connection: &machine.client,
            store: &machine.store,
            api: &server,
            shared: &shared,
            known_keys: Mutex::default(),
        };
        match zbus::block_on(async { service.read(service.account().await).await }).snapshot {
            Snapshot::Bound(bound) => {
                assert_eq!(bound.display_name, "");
                assert_eq!(bound.avatar, "");
            }
            other => panic!("a homeserver outage should not unbind the identity: {other:?}"),
        }
    }

    #[test]
    fn no_pairing_is_signed_while_the_key_awaits_a_restore_or_cannot_be_read() {
        let server = MemoryHomeserver::default();
        let setup = Session {
            homeserver_url: String::new(),
            user_id: ALICE.into(),
            device_id: "ELEMENT".into(),
            token: Zeroizing::new(String::new()),
        };
        let recovery = zbus::block_on(backup::set_up_secret_storage(&server, &setup)).unwrap();
        let a = machine(&server, "TUNAA");
        use_recovery_key(&a.client, &recovery).unwrap();
        // The request the service task handles once the caller is admitted:
        // the caller check is the contract tests'.
        let sign = |store: &MemoryStore, snapshot: Snapshot| {
            let shared = Shared {
                snapshot: Mutex::new(snapshot),
                ready: Event::new(),
            };
            let service = Service {
                connection: &a.client,
                store,
                api: &server,
                shared: &shared,
                known_keys: Mutex::default(),
            };
            let peer = p2panda_core::SigningKey::generate()
                .verifying_key()
                .to_hex();
            let pairing =
                Pairing::parse("host", &[1; 16], &[2; 32], &[3; 32], &[4; 64], &peer).unwrap();
            zbus::block_on(service.sign_assist_pairing(&pairing))
        };
        let account = MatrixAccount {
            user_id: ALICE.into(),
            path: zbus::OwnedObjectPath::try_from(ACCOUNT).unwrap(),
            homeserver_url: String::new(),
            device_id: "TUNAA".into(),
            account_management_url: String::new(),
        };
        assert!(matches!(
            sign(&a.store, Snapshot::RestoreNeeded(account)),
            Err(Error::RestoreNeeded(_))
        ));
        assert!(matches!(
            sign(&a.store, Snapshot::Failed("locked".into())),
            Err(Error::Failed(_))
        ));
    }

    #[test]
    fn a_second_machine_restores_the_backed_up_key_instead_of_making_one() {
        let server = MemoryHomeserver::default();
        let setup = Session {
            homeserver_url: String::new(),
            user_id: ALICE.into(),
            device_id: "ELEMENT".into(),
            token: Zeroizing::new(String::new()),
        };
        let recovery = zbus::block_on(backup::set_up_secret_storage(&server, &setup)).unwrap();

        // The first machine makes the key, and backs it up when the person
        // gives the recovery key.
        let a = machine(&server, "TUNAA");
        let first = who_am_i(&a.client).unwrap();
        assert!(!flag(&first, "backed-up"));
        assert_eq!(
            error_name(use_recovery_key(&a.client, "EsTj 3yST y93F SLpB")),
            "org.tunaos.Identity1.Error.BadRecoveryKey"
        );
        assert_eq!(use_recovery_key(&a.client, &recovery).unwrap(), "backed-up");
        assert_eq!(
            use_recovery_key(&a.client, &recovery).unwrap(),
            "up-to-date"
        );
        let first = who_am_i(&a.client).unwrap();
        assert!(flag(&first, "backed-up"));

        // The second machine sees the backup and waits for the recovery
        // key; it makes no key of its own.
        let b = machine(&server, "TUNAB");
        assert_eq!(
            error_name(who_am_i(&b.client)),
            "org.tunaos.Identity1.Error.RestoreNeeded"
        );
        assert_eq!(identities(&b.store), 0);
        let changed = collect_changed(&b.client);
        assert_eq!(use_recovery_key(&b.client, &recovery).unwrap(), "restored");
        wait_until("Changed after the restore", || {
            changed
                .lock()
                .unwrap()
                .iter()
                .any(|ids| ids == &[ALICE.to_owned()])
        });

        // Same person, same key and binding contents; each machine's own
        // device signs its binding.
        let second = who_am_i(&b.client).unwrap();
        assert_eq!(text(&second, "p2panda-key"), text(&first, "p2panda-key"));
        assert!(flag(&second, "device-signed") && flag(&second, "backed-up"));
        assert_ne!(text(&second, "device-key"), text(&first, "device-key"));
        let binding = Binding::from_json(&text(&second, "binding")).unwrap();
        assert_eq!(binding.device_id(), "TUNAB");
        assert_eq!(
            binding.created(),
            Binding::from_json(&text(&first, "binding"))
                .unwrap()
                .created()
        );
        binding
            .verify_device_signature(&device_key(&text(&second, "device-key")))
            .unwrap();
        assert_eq!(identities(&b.store), 1);

        // No answer carries the recovery key.
        for answer in [&first, &second] {
            for value in answer.values() {
                assert!(!format!("{value:?}").contains(recovery.as_str()));
            }
        }
    }

    #[test]
    fn no_key_is_made_while_the_homeserver_cannot_say_whether_one_is_backed_up() {
        let server = MemoryHomeserver::default();
        server.state.lock().unwrap().down = true;
        let bus = TestBus::spawn();
        let goa = stub_goa(&bus, false, Arc::default());
        let client = bus.connect();
        let store = MemoryStore::default();
        start_daemon_with(&bus, store.clone(), server.clone());
        wait_for_name(&client);
        let changed = collect_changed(&client);
        add_account(&goa, Arc::default());
        wait_until("the account is read", || {
            matches!(
                who_am_i(&client).map_err(|error| error_name(Err::<(), _>(error))),
                Err(name) if name == "org.tunaos.Identity1.Error.Failed"
            )
        });
        assert!(store.items.lock().unwrap().is_empty(), "no key, no device");

        // The homeserver is back; the next look at the account makes the
        // key (there is no backup) and the device keys.
        server.state.lock().unwrap().down = false;
        zbus::block_on(goa.object_server().remove::<StubMatrix, _>(ACCOUNT)).unwrap();
        zbus::block_on(goa.object_server().at(ACCOUNT, StubMatrix::default())).unwrap();
        wait_until("bound after the homeserver returns", || {
            who_am_i(&client).is_ok()
        });
        let answer = who_am_i(&client).unwrap();
        assert!(flag(&answer, "device-signed"));
        assert_eq!(identities(&store), 1);
        assert!(!changed.lock().unwrap().is_empty());
    }

    #[test]
    fn two_accounts_publish_and_verify_peer_bindings_across_sas() {
        let server = MemoryHomeserver::default();
        let bob_id = "@bob:example.org";
        let alice_setup = Session {
            homeserver_url: String::new(),
            user_id: ALICE.into(),
            device_id: "ELEMENTA".into(),
            token: Zeroizing::new(String::new()),
        };
        let bob_setup = Session {
            homeserver_url: String::new(),
            user_id: bob_id.into(),
            device_id: "ELEMENTB".into(),
            token: Zeroizing::new(String::new()),
        };
        let alice_rec =
            zbus::block_on(backup::set_up_secret_storage(&server, &alice_setup)).unwrap();
        let bob_rec = zbus::block_on(backup::set_up_secret_storage(&server, &bob_setup)).unwrap();
        let _alice_cs = zbus::block_on(crate::cross_signing::tests::set_up_cross_signing(
            &server,
            &alice_setup,
            &alice_rec,
        ));
        let bob_cs = zbus::block_on(crate::cross_signing::tests::set_up_cross_signing(
            &server, &bob_setup, &bob_rec,
        ));
        server
            .state
            .lock()
            .unwrap()
            .room_members
            .insert("!doc:example.org".into(), vec![ALICE.into(), bob_id.into()]);

        let a = machine_for(&server, ALICE, "TUNAA");
        let b = machine_for(&server, bob_id, "TUNAB");

        assert!(!flag(&who_am_i(&a.client).unwrap(), "cross-signed"));
        assert_eq!(
            use_recovery_key(&a.client, &alice_rec).unwrap(),
            "backed-up"
        );
        assert_eq!(use_recovery_key(&b.client, &bob_rec).unwrap(), "backed-up");
        assert!(flag(&who_am_i(&a.client).unwrap(), "cross-signed"));
        assert!(flag(&who_am_i(&b.client).unwrap(), "cross-signed"));

        // Off by default until Alice turns publishing on.
        assert_eq!(resolve_user(&b.client, ALICE).unwrap(), (Vec::new(), false));
        set_published(&a.client, true).unwrap();
        let alice_key = text(&who_am_i(&a.client).unwrap(), "p2panda-key");

        // Before SAS verification: Bob sees Alice's key, unverified.
        assert_eq!(
            resolve_user(&b.client, ALICE).unwrap(),
            (vec![alice_key.clone()], false)
        );
        assert_eq!(
            resolve_key(&b.client, &alice_key).unwrap(),
            (ALICE.into(), false)
        );

        // After SAS verification: Bob's user-signing key signs Alice's master key.
        zbus::block_on(crate::cross_signing::tests::verify_peer_master_key(
            &server, &bob_setup, &bob_cs, ALICE,
        ));
        assert_eq!(
            resolve_user(&b.client, ALICE).unwrap(),
            (vec![alice_key.clone()], true)
        );
        assert_eq!(
            resolve_key(&b.client, &alice_key).unwrap(),
            (ALICE.into(), true)
        );

        // Server-side tampering: replacing Alice's profile field with a
        // forged key causes Bob to reject it immediately.
        let forged_key = p2panda_core::SigningKey::generate();
        let forged_binding = Binding::issue(&forged_key, 1_733_390_005, ALICE, "TUNAA").unwrap();
        server.state.lock().unwrap().profile_fields.insert(
            (ALICE.into(), binding::PROFILE_FIELD.into()),
            forged_binding.to_value(),
        );
        assert_eq!(resolve_user(&b.client, ALICE).unwrap(), (Vec::new(), false));
        assert_eq!(
            resolve_key(&b.client, &alice_key).unwrap(),
            (String::new(), false)
        );
        assert_eq!(
            resolve_key(&b.client, &forged_key.verifying_key().to_hex()).unwrap(),
            (String::new(), false)
        );
    }

    #[test]
    fn unsigned_binding_is_never_published() {
        let server = MemoryHomeserver::default();
        server.state.lock().unwrap().device_keys.insert(
            (ALICE.into(), DEVICE.into()),
            serde_json::json!({"keys": {format!("ed25519:{DEVICE}"): "someoneelse"}}),
        );
        let a = machine(&server, DEVICE);
        assert!(!flag(&who_am_i(&a.client).unwrap(), "device-signed"));
        assert_eq!(
            error_name(set_published(&a.client, true)),
            "org.tunaos.Identity1.Error.Failed"
        );
        assert!(!flag(&who_am_i(&a.client).unwrap(), "published"));
        assert!(server.state.lock().unwrap().profile_fields.is_empty());
    }

    const BOB: &str = "@bob:example.org";
    const FAILED: &str = "org.tunaos.Identity1.Error.Failed";

    /// Alice's machine with Bob's account added after hers in object-path
    /// order, and a second account object of Alice's after both.
    fn machine_with_two_accounts(server: &MemoryHomeserver) -> Machine {
        let machine = machine(server, DEVICE);
        zbus::block_on(async {
            let objects = machine._goa.object_server();
            for (index, user_id) in [(1, BOB), (2, ALICE)] {
                let path = format!("{ACCOUNT}{index}");
                let matrix = StubMatrix {
                    user_id: user_id.into(),
                    device_id: format!("TUNA{index}"),
                    ..StubMatrix::default()
                };
                objects.at(&*path, oauth2(Arc::default())).await.unwrap();
                objects.at(&*path, matrix).await.unwrap();
            }
        });
        machine
    }

    /// The stored account choices.
    fn choices(store: &MemoryStore) -> Vec<String> {
        store
            .items
            .lock()
            .unwrap()
            .iter()
            .filter(|(attributes, _)| attributes["xdg:schema"] == "org.tunaos.Identity1.Account")
            .map(|(_, value)| String::from_utf8(value.clone()).unwrap())
            .collect()
    }

    fn bound_user(client: &zbus::Connection) -> String {
        text(&who_am_i(client).unwrap(), "user-id")
    }

    #[test]
    fn set_account_switches_the_binding_and_says_changed_for_both_ids() {
        let m = machine_with_two_accounts(&MemoryHomeserver::default());
        assert_eq!(list_accounts(&m.client).unwrap(), [ALICE, BOB]);
        let key = text(&who_am_i(&m.client).unwrap(), "p2panda-key");
        let changed = collect_changed(&m.client);

        // Choosing the account in use stores the choice and changes nothing.
        set_account(&m.client, ALICE).unwrap();
        assert_eq!(choices(&m.store), [ALICE]);
        assert_eq!(bound_user(&m.client), ALICE);

        set_account(&m.client, BOB).unwrap();
        assert_eq!(choices(&m.store), [BOB], "the choice is replaced");
        let answer = who_am_i(&m.client).unwrap();
        assert_eq!(text(&answer, "user-id"), BOB);
        assert_eq!(text(&answer, "p2panda-key"), key);
        assert_eq!(identities(&m.store), 1);
        wait_until("Changed for the switch", || {
            !changed.lock().unwrap().is_empty()
        });
        assert_eq!(
            *changed.lock().unwrap(),
            [vec![ALICE.to_owned(), BOB.to_owned()]],
            "one signal, for the switch only"
        );
    }

    #[test]
    fn publishing_for_an_account_is_refused_once_another_is_bound() {
        const CHANGED: &str = "org.tunaos.Identity1.Error.AccountChanged";
        let server = MemoryHomeserver::default();
        let m = machine_with_two_accounts(&server);
        let published = || -> Vec<String> {
            let state = server.state.lock().unwrap();
            let fields = state.profile_fields.keys();
            fields.map(|(user_id, _)| user_id.clone()).collect()
        };
        set_published_for(&m.client, ALICE, true).unwrap();
        assert_eq!(published(), [ALICE]);
        set_published_for(&m.client, ALICE, false).unwrap();
        assert!(published().is_empty());

        // The caller looks, the account changes, the caller's call arrives.
        assert_eq!(bound_user(&m.client), ALICE);
        set_account(&m.client, BOB).unwrap();
        assert_eq!(
            error_name(set_published_for(&m.client, ALICE, true)),
            CHANGED
        );
        assert!(published().is_empty(), "neither account publishes");

        // `SetPublished` still acts on whoever is bound.
        set_published(&m.client, true).unwrap();
        assert_eq!(published(), [BOB]);
        assert_eq!(
            error_name(set_published_for(&m.client, ALICE, false)),
            CHANGED
        );
        assert_eq!(published(), [BOB], "nor is anything removed");
    }

    #[test]
    fn set_account_refuses_an_unknown_id_and_keeps_the_choice() {
        let m = machine_with_two_accounts(&MemoryHomeserver::default());
        set_account(&m.client, BOB).unwrap();
        assert_eq!(
            error_name(set_account(&m.client, "@mallory:example.org")),
            "org.tunaos.Identity1.Error.NoAccount"
        );
        assert_eq!(choices(&m.store), [BOB]);
        assert_eq!(bound_user(&m.client), BOB);
    }

    #[test]
    fn set_account_refuses_to_leave_a_published_key_behind() {
        let server = MemoryHomeserver::default();
        let m = machine_with_two_accounts(&server);
        set_published(&m.client, true).unwrap();
        match set_account(&m.client, BOB) {
            Err(zbus::Error::MethodError(name, Some(message), _)) => {
                assert_eq!(name.as_str(), FAILED);
                assert!(message.contains("SetPublished(false)"), "{message}");
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
        assert!(choices(&m.store).is_empty());
        assert_eq!(bound_user(&m.client), ALICE);
        // Nothing was unpublished or published on the person's behalf.
        let published: Vec<_> = server
            .state
            .lock()
            .unwrap()
            .profile_fields
            .keys()
            .map(|(user_id, _)| user_id.clone())
            .collect();
        assert_eq!(published, [ALICE]);

        // A field that names another key is not ours to protect.
        let other = p2panda_core::SigningKey::generate();
        server.state.lock().unwrap().profile_fields.insert(
            (ALICE.into(), binding::PROFILE_FIELD.into()),
            Binding::issue(&other, 1, ALICE, "OTHER")
                .unwrap()
                .to_value(),
        );
        set_account(&m.client, BOB).unwrap();
        assert_eq!(bound_user(&m.client), BOB);
    }

    #[test]
    fn set_account_refuses_when_the_profile_field_cannot_be_read() {
        let server = MemoryHomeserver::default();
        let m = machine_with_two_accounts(&server);
        who_am_i(&m.client).unwrap();
        server.state.lock().unwrap().down = true;
        assert_eq!(error_name(set_account(&m.client, BOB)), FAILED);
        assert!(choices(&m.store).is_empty());
        server.state.lock().unwrap().down = false;
        set_account(&m.client, BOB).unwrap();
        assert_eq!(bound_user(&m.client), BOB);
    }

    #[test]
    fn set_account_makes_no_second_key_while_the_first_awaits_a_restore() {
        let server = MemoryHomeserver::default();
        let setup = Session {
            homeserver_url: String::new(),
            user_id: ALICE.into(),
            device_id: "ELEMENT".into(),
            token: Zeroizing::new(String::new()),
        };
        let recovery = zbus::block_on(backup::set_up_secret_storage(&server, &setup)).unwrap();
        let a = machine(&server, "TUNAA");
        use_recovery_key(&a.client, &recovery).unwrap();
        let key = text(&who_am_i(&a.client).unwrap(), "p2panda-key");

        // Bob's account has no backup, so binding it now would mint a key.
        let b = machine_with_two_accounts(&server);
        assert_eq!(
            error_name(set_account(&b.client, BOB)),
            "org.tunaos.Identity1.Error.RestoreNeeded"
        );
        assert_eq!(identities(&b.store), 0);
        assert!(choices(&b.store).is_empty());
        use_recovery_key(&b.client, &recovery).unwrap();
        set_account(&b.client, BOB).unwrap();
        assert_eq!(text(&who_am_i(&b.client).unwrap(), "p2panda-key"), key);
    }

    #[test]
    fn without_matrix_accounts_the_list_is_empty_and_nothing_can_be_chosen() {
        let bus = TestBus::spawn();
        let client = bus.connect();
        start_daemon(&bus, MemoryStore::default());
        wait_for_name(&client);
        assert!(list_accounts(&client).unwrap().is_empty());
        assert_eq!(
            error_name(set_account(&client, ALICE)),
            "org.tunaos.Identity1.Error.NoAccount"
        );
    }

    /// A permission store holding the `app-key` grants.
    #[derive(Clone, Default)]
    struct Grants(Arc<Mutex<HashMap<String, Vec<String>>>>);

    #[zbus::interface(name = "org.freedesktop.impl.portal.PermissionStore")]
    impl Grants {
        fn lookup(&self, table: String, id: String) -> (HashMap<String, Vec<String>>, OwnedValue) {
            assert_eq!((table.as_str(), id.as_str()), ("accounts", "app-key"));
            let data = OwnedValue::try_from(zbus::Variant::from(0u8)).unwrap();
            (self.0.lock().unwrap().clone(), data)
        }

        fn delete_permission(&self, _table: String, _id: String, app: String) {
            self.0.lock().unwrap().remove(&app);
        }
    }

    #[test]
    fn removing_an_app_key_withdraws_a_yes_and_keeps_a_no() {
        let server = MemoryHomeserver::default();
        let m = machine(&server, DEVICE);
        who_am_i(&m.client).unwrap();
        let grants = Grants::default();
        for (app, verdict) in [("a.Yes", "yes"), ("a.No", "no")] {
            grants
                .0
                .lock()
                .unwrap()
                .insert(app.into(), vec![verdict.into()]);
        }
        let _store = zbus::block_on(
            zbus::connection::Builder::address(m._bus.address.as_str())
                .name(PERMISSION_STORE)
                .serve_at(PERMISSION_STORE_PATH, grants.clone())
                .build(),
        )
        .unwrap();
        for app in ["a.Yes", "a.No"] {
            let removed: bool = zbus::block_on(m.client.call_method(
                Some(BUS_NAME),
                OBJECT_PATH,
                Some(INTERFACE),
                "RemoveAppKey",
                &(app,),
            ))
            .unwrap()
            .body()
            .deserialize()
            .unwrap();
            assert!(!removed, "there was no key");
        }
        let left: Vec<String> = grants.0.lock().unwrap().keys().cloned().collect();
        assert_eq!(left, ["a.No"]);
    }

    /// With the homeserver gone, a published binding cannot change, so
    /// neither does what is stored.
    #[test]
    fn a_published_app_key_changes_only_when_the_profile_does() {
        let server = MemoryHomeserver::default();
        let m = machine(&server, DEVICE);
        who_am_i(&m.client).unwrap();
        set_published(&m.client, true).unwrap();
        let signing = p2panda_core::SigningKey::generate();
        let signature = signing
            .sign(&binding::app_key_message(ALICE, "a.App"))
            .to_hex();
        let entry = app_keys::Entry {
            user_id: ALICE.into(),
            app_id: "a.App".into(),
            p2panda: signing.verifying_key().to_hex(),
            created: 1,
            signature,
        };
        zbus::block_on(app_keys::save(&m.store, std::slice::from_ref(&entry))).unwrap();
        server.state.lock().unwrap().down = true;
        let refused = zbus::block_on(m.client.call_method(
            Some(BUS_NAME),
            OBJECT_PATH,
            Some(INTERFACE),
            "RemoveAppKey",
            &("a.App",),
        ));
        assert_eq!(
            error_name(refused.map(drop)),
            "org.tunaos.Identity1.Error.Failed"
        );
        assert_eq!(zbus::block_on(app_keys::load(&m.store)).unwrap(), [entry]);
    }

    #[test]
    fn is_current_binding_published_accepts_extra_remote_app_keys() {
        zbus::block_on(async {
            let server = MemoryHomeserver::default();
            let store = MemoryStore::default();
            let session = Session {
                homeserver_url: String::new(),
                user_id: ALICE.into(),
                device_id: DEVICE.into(),
                token: Zeroizing::new(TOKEN.into()),
            };
            let DeviceState::Ready(device) =
                device::establish(&store, &server, ALICE, DEVICE, Some(&session))
                    .await
                    .unwrap()
            else {
                panic!("device not ready");
            };
            let identity = keystore::load_or_create(&store, 1_733_390_000)
                .await
                .unwrap();
            let app_a_key = p2panda_core::SigningKey::generate();
            let app_b_key = p2panda_core::SigningKey::generate();
            let app_a = AppKey::verified(
                ALICE,
                "org.example.A",
                &app_a_key.verifying_key().to_hex(),
                10,
                &app_a_key
                    .sign(&binding::app_key_message(ALICE, "org.example.A"))
                    .to_hex(),
            )
            .unwrap();
            let app_b = AppKey::verified(
                ALICE,
                "org.example.B",
                &app_b_key.verifying_key().to_hex(),
                11,
                &app_b_key
                    .sign(&binding::app_key_message(ALICE, "org.example.B"))
                    .to_hex(),
            )
            .unwrap();
            let mut binding = Binding::issue(&identity.signing, identity.created, ALICE, DEVICE)
                .unwrap()
                .with_app_keys(&[app_a, app_b.clone()])
                .unwrap();
            binding.sign_as_device(&device);
            let account = MatrixAccount {
                user_id: ALICE.into(),
                path: zbus::OwnedObjectPath::try_from(ACCOUNT).unwrap(),
                homeserver_url: String::new(),
                device_id: DEVICE.into(),
                account_management_url: String::new(),
            };
            assert!(is_current_binding_published(
                binding.to_value(),
                &account,
                &identity,
                &[app_b],
                Some(&device),
                None,
            ));
        });
    }

    fn make_app_key(user_id: &str, app_id: &str, created: u64) -> AppKey {
        let signing = p2panda_core::SigningKey::generate();
        let signature = signing
            .sign(&binding::app_key_message(user_id, app_id))
            .to_hex();
        AppKey::verified(
            user_id,
            app_id,
            &signing.verifying_key().to_hex(),
            created,
            &signature,
        )
        .unwrap()
    }

    #[test]
    fn merge_app_keys_and_published_status_handle_cross_signed_and_untrusted_machines() {
        zbus::block_on(async {
            let server = MemoryHomeserver::default();
            let setup = Session {
                homeserver_url: String::new(),
                user_id: ALICE.into(),
                device_id: "ELEMENT".into(),
                token: Zeroizing::new(String::new()),
            };
            let recovery = backup::set_up_secret_storage(&server, &setup)
                .await
                .unwrap();
            let _cs =
                crate::cross_signing::tests::set_up_cross_signing(&server, &setup, &recovery).await;

            let store_a = MemoryStore::default();
            let store_b = MemoryStore::default();
            let store_c = MemoryStore::default();
            let session_a = Session {
                homeserver_url: String::new(),
                user_id: ALICE.into(),
                device_id: "TUNAA".into(),
                token: Zeroizing::new(TOKEN.into()),
            };
            let session_b = Session {
                homeserver_url: String::new(),
                user_id: ALICE.into(),
                device_id: "TUNAB".into(),
                token: Zeroizing::new(TOKEN.into()),
            };
            let session_c = Session {
                homeserver_url: String::new(),
                user_id: ALICE.into(),
                device_id: "TUNAC".into(),
                token: Zeroizing::new(TOKEN.into()),
            };
            let DeviceState::Ready(dev_a) =
                device::establish(&store_a, &server, ALICE, "TUNAA", Some(&session_a))
                    .await
                    .unwrap()
            else {
                panic!("dev_a not ready");
            };
            let DeviceState::Ready(dev_b) =
                device::establish(&store_b, &server, ALICE, "TUNAB", Some(&session_b))
                    .await
                    .unwrap()
            else {
                panic!("dev_b not ready");
            };
            let DeviceState::Ready(dev_c) =
                device::establish(&store_c, &server, ALICE, "TUNAC", Some(&session_c))
                    .await
                    .unwrap()
            else {
                panic!("dev_c not ready");
            };

            let s4_key = backup::unlock(&server, &setup, &recovery).await.unwrap();
            cross_signing::sign_own_identity_from_4s(&server, &session_a, &s4_key, &dev_a)
                .await
                .unwrap();
            cross_signing::sign_own_identity_from_4s(&server, &session_b, &s4_key, &dev_b)
                .await
                .unwrap();

            let identity = keystore::load_or_create(&store_a, 1_733_390_000)
                .await
                .unwrap();
            let app_a = make_app_key(ALICE, "org.example.A", 10);
            let app_shared_remote = make_app_key(ALICE, "org.example.Shared", 11);
            let app_shared_local = make_app_key(ALICE, "org.example.Shared", 12);
            let app_b = make_app_key(ALICE, "org.example.B", 13);

            let mut remote_binding =
                Binding::issue(&identity.signing, identity.created, ALICE, "TUNAA")
                    .unwrap()
                    .with_app_keys(&[app_a.clone(), app_shared_remote.clone()])
                    .unwrap();
            remote_binding.sign_as_device(&dev_a);

            let account_b = MatrixAccount {
                user_id: ALICE.into(),
                path: zbus::OwnedObjectPath::try_from(ACCOUNT).unwrap(),
                homeserver_url: String::new(),
                device_id: "TUNAB".into(),
                account_management_url: String::new(),
            };
            let keys = server.query_keys(&session_b, &[ALICE]).await.unwrap();

            // Machine B with no local keys still sees A's cross-signed binding as published.
            assert!(is_current_binding_published(
                remote_binding.to_value(),
                &account_b,
                &identity,
                &[],
                Some(&dev_b),
                Some(&keys),
            ));
            // Machine B with an unpublished local key (or a different local key for Shared) sees published = false.
            assert!(!is_current_binding_published(
                remote_binding.to_value(),
                &account_b,
                &identity,
                std::slice::from_ref(&app_b),
                Some(&dev_b),
                Some(&keys),
            ));
            assert!(!is_current_binding_published(
                remote_binding.to_value(),
                &account_b,
                &identity,
                std::slice::from_ref(&app_shared_local),
                Some(&dev_b),
                Some(&keys),
            ));
            // Untrusted device C does not see A's binding as published.
            let account_c = MatrixAccount {
                device_id: "TUNAC".into(),
                ..account_b.clone()
            };
            assert!(!is_current_binding_published(
                remote_binding.to_value(),
                &account_c,
                &identity,
                &[],
                Some(&dev_c),
                Some(&keys),
            ));

            // Merging on cross-signed B keeps A's keys, overrides Shared with local, and drops excluded.
            let merged = merge_app_keys(
                Some(&remote_binding),
                &account_b,
                &identity,
                &[app_b.clone(), app_shared_local.clone()],
                &dev_b,
                Some(&keys),
                &HashSet::new(),
            )
            .unwrap();
            assert_eq!(merged, vec![app_a.clone(), app_b.clone(), app_shared_local]);

            let after_remove = merge_app_keys(
                Some(&remote_binding),
                &account_b,
                &identity,
                std::slice::from_ref(&app_b),
                &dev_b,
                Some(&keys),
                &HashSet::from(["org.example.A"]),
            )
            .unwrap();
            assert_eq!(after_remove, vec![app_b.clone(), app_shared_remote]);

            // Un-cross-signed device C ignores remote_binding during merge.
            let ignored = merge_app_keys(
                Some(&remote_binding),
                &account_c,
                &identity,
                std::slice::from_ref(&app_b),
                &dev_c,
                Some(&keys),
                &HashSet::new(),
            )
            .unwrap();
            assert_eq!(ignored, vec![app_b]);

            // Merging past MAX_APP_KEYS (64) is refused before building or writing a binding.
            let remote_many: Vec<AppKey> = (0..binding::MAX_APP_KEYS)
                .map(|i| make_app_key(ALICE, &format!("org.example.R{i}"), 100 + i as u64))
                .collect();
            let mut full_remote =
                Binding::issue(&identity.signing, identity.created, ALICE, "TUNAA")
                    .unwrap()
                    .with_app_keys(&remote_many)
                    .unwrap();
            full_remote.sign_as_device(&dev_a);
            let merged_too_many = merge_app_keys(
                Some(&full_remote),
                &account_b,
                &identity,
                &[make_app_key(ALICE, "org.example.Extra", 200)],
                &dev_b,
                Some(&keys),
                &HashSet::new(),
            );
            assert!(matches!(
                merged_too_many,
                Err(Error::Failed(message)) if message.contains("too many app keys")
            ));
        });
    }

    #[test]
    fn revoked_apps_for_user_checks_both_grants_and_scopes_to_user() {
        let app1 = make_app_key(ALICE, "org.example.One", 1);
        let app2 = make_app_key(ALICE, "org.example.Two", 2);
        let app3 = make_app_key(ALICE, "org.example.Three", 3);
        let bob_app1 = make_app_key(BOB, "org.example.One", 4);
        let entries = vec![
            app_keys::Entry::new(ALICE, &app1),
            app_keys::Entry::new(ALICE, &app2),
            app_keys::Entry::new(ALICE, &app3),
            app_keys::Entry::new(BOB, &bob_app1),
        ];
        let app_key_grants = HashMap::from([
            ("org.example.One".into(), vec!["yes".into()]),
            ("org.example.Two".into(), vec!["no".into()]),
            // org.example.Three deleted from app-key
        ]);
        let identity_grants = HashMap::from([
            // org.example.One deleted from identity
            ("org.example.Two".into(), vec!["yes".into()]),
            ("org.example.Three".into(), vec!["yes".into()]),
        ]);
        let revoked = revoked_apps_for_user(&entries, ALICE, &app_key_grants, &identity_grants);
        assert_eq!(
            revoked,
            HashSet::from([
                "org.example.One".into(),
                "org.example.Two".into(),
                "org.example.Three".into(),
            ])
        );
        // Active user with both grants kept is untouched.
        let both_yes = HashMap::from([("org.example.One".into(), vec!["yes".into()])]);
        assert!(revoked_apps_for_user(&entries, BOB, &both_yes, &both_yes).is_empty());

        // App-wide grant stays while another account keeps an entry for the app.
        let only_alice_left = vec![app_keys::Entry::new(ALICE, &app1)];
        assert!(!should_forget_app_key_grant(
            &only_alice_left,
            "org.example.One"
        ));
        assert!(should_forget_app_key_grant(
            &only_alice_left,
            "org.example.Two"
        ));
    }

    fn admits_this_process() -> Callers {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        let executable = std::env::current_exe().unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
        let owner = std::fs::metadata(&executable).unwrap().uid();
        let policy = crate::assist::CallerPolicy::new(vec![executable], owner);
        Callers {
            assist: policy.clone(),
            portal: policy,
        }
    }

    fn machine_with_callers(
        server: &MemoryHomeserver,
        user_id: &str,
        device_id: &str,
        callers: Callers,
    ) -> Machine {
        let bus = TestBus::spawn();
        let matrix = StubMatrix {
            user_id: user_id.into(),
            device_id: device_id.into(),
            ..StubMatrix::default()
        };
        let goa = stub_goa_with(&bus, Some((matrix, oauth2(Arc::default()))));
        let client = bus.connect();
        let store = MemoryStore::default();
        let daemon_conn = bus.connect();
        let api = server.clone();
        let daemon_store = store.clone();
        std::thread::spawn(move || {
            let _ = zbus::block_on(serve(daemon_conn, daemon_store, api, callers));
        });
        wait_for_name(&client);
        Machine {
            _bus: bus,
            _goa: goa,
            client,
            store,
        }
    }

    fn add_app_key_call(
        client: &zbus::Connection,
        user_id: &str,
        app_id: &str,
        signing: &p2panda_core::SigningKey,
    ) -> zbus::Result<bool> {
        let key = signing.verifying_key().to_hex();
        let signature = signing
            .sign(&binding::app_key_message(user_id, app_id))
            .to_hex();
        zbus::block_on(async {
            let reply = client
                .call_method(
                    Some(BUS_NAME),
                    OBJECT_PATH,
                    Some(INTERFACE),
                    "AddAppKey",
                    &(app_id, key, signature),
                )
                .await?;
            reply.body().deserialize::<bool>()
        })
    }

    fn remove_app_key_call(client: &zbus::Connection, app_id: &str) -> zbus::Result<bool> {
        zbus::block_on(async {
            let reply = client
                .call_method(
                    Some(BUS_NAME),
                    OBJECT_PATH,
                    Some(INTERFACE),
                    "RemoveAppKey",
                    &(app_id,),
                )
                .await?;
            reply.body().deserialize::<bool>()
        })
    }

    fn list_app_keys_call(client: &zbus::Connection) -> zbus::Result<AppKeyList> {
        zbus::block_on(async {
            let reply = client
                .call_method(
                    Some(BUS_NAME),
                    OBJECT_PATH,
                    Some(INTERFACE),
                    "ListAppKeys",
                    &(),
                )
                .await?;
            reply.body().deserialize::<AppKeyList>()
        })
    }

    #[test]
    fn two_machines_merge_app_keys_and_both_report_published() {
        let server = MemoryHomeserver::default();
        let setup = Session {
            homeserver_url: String::new(),
            user_id: ALICE.into(),
            device_id: "ELEMENT".into(),
            token: Zeroizing::new(String::new()),
        };
        let recovery = zbus::block_on(backup::set_up_secret_storage(&server, &setup)).unwrap();
        let _cs = zbus::block_on(crate::cross_signing::tests::set_up_cross_signing(
            &server, &setup, &recovery,
        ));

        let a = machine_with_callers(&server, ALICE, "TUNAA", admits_this_process());
        zbus::block_on(a.client.request_name(PORTAL_BUS_NAME)).unwrap();
        assert_eq!(use_recovery_key(&a.client, &recovery).unwrap(), "backed-up");

        // Machine B starts after A has backed up so it restores the same identity.
        let b = machine_with_callers(&server, ALICE, "TUNAB", admits_this_process());
        zbus::block_on(b.client.request_name(PORTAL_BUS_NAME)).unwrap();
        assert_eq!(use_recovery_key(&b.client, &recovery).unwrap(), "restored");

        // Machine A adds appA + shared(k1) and publishes.
        let app_a = p2panda_core::SigningKey::generate();
        let shared_a = p2panda_core::SigningKey::generate();
        assert!(!add_app_key_call(&a.client, ALICE, "org.example.A", &app_a).unwrap());
        assert!(!add_app_key_call(&a.client, ALICE, "org.example.Shared", &shared_a).unwrap());
        set_published(&a.client, true).unwrap();
        assert!(flag(&who_am_i(&a.client).unwrap(), "published"));

        // Machine B refreshes (via UseRecoveryKey "up-to-date"): with no local keys,
        // published is true because A's cross-signed binding is on the server.
        assert_eq!(
            use_recovery_key(&b.client, &recovery).unwrap(),
            "up-to-date"
        );
        assert!(flag(&who_am_i(&b.client).unwrap(), "published"));

        // Machine B adds appB and overrides Shared with k2 while already published.
        let app_b = p2panda_core::SigningKey::generate();
        let shared_b = p2panda_core::SigningKey::generate();
        assert!(add_app_key_call(&b.client, ALICE, "org.example.B", &app_b).unwrap());
        assert!(add_app_key_call(&b.client, ALICE, "org.example.Shared", &shared_b).unwrap());
        assert!(flag(&who_am_i(&b.client).unwrap(), "published"));

        let field = server
            .state
            .lock()
            .unwrap()
            .profile_fields
            .get(&(ALICE.into(), binding::PROFILE_FIELD.into()))
            .unwrap()
            .clone();
        let published = Binding::from_value(field).unwrap();
        let published_apps: Vec<(&str, String)> = published
            .app_keys()
            .iter()
            .map(|k| (k.app_id(), k.key().to_hex()))
            .collect();
        assert_eq!(
            published_apps,
            [
                ("org.example.A", app_a.verifying_key().to_hex()),
                ("org.example.B", app_b.verifying_key().to_hex()),
                ("org.example.Shared", shared_b.verifying_key().to_hex()),
            ]
        );

        // Machine A still has Shared=k1 locally while the server has Shared=k2,
        // so A removes Shared, dropping it from the server while preserving A and B.
        assert!(remove_app_key_call(&a.client, "org.example.Shared").unwrap());
        let field = server
            .state
            .lock()
            .unwrap()
            .profile_fields
            .get(&(ALICE.into(), binding::PROFILE_FIELD.into()))
            .unwrap()
            .clone();
        let after_remove = Binding::from_value(field).unwrap();
        let remaining_apps: Vec<&str> =
            after_remove.app_keys().iter().map(AppKey::app_id).collect();
        assert_eq!(remaining_apps, ["org.example.A", "org.example.B"]);
        assert!(flag(&who_am_i(&a.client).unwrap(), "published"));
        // B still stores Shared=k2 locally, which A just removed from the server,
        // so B reports published = false until B removes Shared locally too.
        assert_eq!(
            use_recovery_key(&b.client, &recovery).unwrap(),
            "up-to-date"
        );
        assert!(!flag(&who_am_i(&b.client).unwrap(), "published"));
        assert!(remove_app_key_call(&b.client, "org.example.Shared").unwrap());
        assert!(flag(&who_am_i(&b.client).unwrap(), "published"));
    }

    #[test]
    fn publishing_for_an_account_keeps_another_machines_app_keys() {
        let server = MemoryHomeserver::default();
        let setup = Session {
            homeserver_url: String::new(),
            user_id: ALICE.into(),
            device_id: "ELEMENT".into(),
            token: Zeroizing::new(String::new()),
        };
        let recovery = zbus::block_on(backup::set_up_secret_storage(&server, &setup)).unwrap();
        let _cs = zbus::block_on(crate::cross_signing::tests::set_up_cross_signing(
            &server, &setup, &recovery,
        ));
        let a = machine_with_callers(&server, ALICE, "TUNAA", admits_this_process());
        zbus::block_on(a.client.request_name(PORTAL_BUS_NAME)).unwrap();
        assert_eq!(use_recovery_key(&a.client, &recovery).unwrap(), "backed-up");
        let b = machine_with_callers(&server, ALICE, "TUNAB", admits_this_process());
        zbus::block_on(b.client.request_name(PORTAL_BUS_NAME)).unwrap();
        assert_eq!(use_recovery_key(&b.client, &recovery).unwrap(), "restored");

        // B's key is added while nothing is published, so only B holds it.
        let app_a = p2panda_core::SigningKey::generate();
        let app_b = p2panda_core::SigningKey::generate();
        assert!(!add_app_key_call(&b.client, ALICE, "org.example.B", &app_b).unwrap());
        assert!(!add_app_key_call(&a.client, ALICE, "org.example.A", &app_a).unwrap());
        set_published(&a.client, true).unwrap();

        set_published_for(&b.client, ALICE, true).unwrap();
        let field = server
            .state
            .lock()
            .unwrap()
            .profile_fields
            .get(&(ALICE.into(), binding::PROFILE_FIELD.into()))
            .unwrap()
            .clone();
        let published = Binding::from_value(field).unwrap();
        let apps: Vec<&str> = published.app_keys().iter().map(AppKey::app_id).collect();
        assert_eq!(apps, ["org.example.A", "org.example.B"]);
        assert!(flag(&who_am_i(&b.client).unwrap(), "published"));
    }

    #[derive(Debug, zbus::DBusError)]
    #[zbus(prefix = "org.freedesktop.portal.Error")]
    enum TestStoreError {
        #[zbus(error)]
        ZBus(zbus::Error),
        NotFound(String),
        Failed(String),
    }

    type PermissionTables = HashMap<(String, String), HashMap<String, Vec<String>>>;

    #[derive(Clone, Default)]
    struct TestPermissionStore {
        tables: Arc<Mutex<PermissionTables>>,
        fail_delete: Arc<std::sync::atomic::AtomicBool>,
        /// The row ID whose `Lookup` fails.
        fail_lookup: Arc<Mutex<Option<&'static str>>>,
    }

    #[zbus::interface(name = "org.freedesktop.impl.portal.PermissionStore")]
    impl TestPermissionStore {
        fn lookup(
            &self,
            table: String,
            id: String,
        ) -> Result<(HashMap<String, Vec<String>>, OwnedValue), TestStoreError> {
            if *self.fail_lookup.lock().unwrap() == Some(id.as_str()) {
                return Err(TestStoreError::Failed("simulated store failure".into()));
            }
            let tables = self.tables.lock().unwrap();
            let Some(rows) = tables.get(&(table.clone(), id.clone())) else {
                return Err(TestStoreError::NotFound(format!("no {table}/{id}")));
            };
            let data = OwnedValue::try_from(zbus::Variant::from(0u8)).unwrap();
            Ok((rows.clone(), data))
        }

        async fn set_permission(
            &self,
            table: String,
            create: bool,
            id: String,
            app: String,
            permissions: Vec<String>,
            #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        ) {
            let snapshot = {
                let mut tables = self.tables.lock().unwrap();
                if create {
                    tables.entry((table.clone(), id.clone())).or_default();
                }
                let entry = tables.entry((table.clone(), id.clone())).or_default();
                entry.insert(app, permissions);
                entry.clone()
            };
            let data = Value::from(0u8);
            let _ = Self::changed(&emitter, &table, &id, false, data, snapshot).await;
        }

        async fn delete_permission(
            &self,
            table: String,
            id: String,
            app: String,
            #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        ) -> Result<(), TestStoreError> {
            if self.fail_delete.load(Ordering::SeqCst) {
                return Err(TestStoreError::Failed("simulated store failure".into()));
            }
            let snapshot = {
                let mut tables = self.tables.lock().unwrap();
                let Some(rows) = tables.get_mut(&(table.clone(), id.clone())) else {
                    return Ok(());
                };
                rows.remove(&app);
                rows.clone()
            };
            let data = Value::from(0u8);
            let _ = Self::changed(&emitter, &table, &id, false, data, snapshot).await;
            Ok(())
        }

        async fn delete(
            &self,
            table: String,
            id: String,
            #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        ) {
            let previous = self
                .tables
                .lock()
                .unwrap()
                .remove(&(table.clone(), id.clone()))
                .unwrap_or_default();
            let data = Value::from(0u8);
            let _ = Self::changed(&emitter, &table, &id, true, data, previous).await;
        }

        #[zbus(signal)]
        async fn changed(
            emitter: &SignalEmitter<'_>,
            table: &str,
            id: &str,
            deleted: bool,
            data: Value<'_>,
            permissions: HashMap<String, Vec<String>>,
        ) -> zbus::Result<()>;
    }

    #[test]
    fn permission_store_revocation_removes_app_key_and_republishes() {
        let server = MemoryHomeserver::default();
        let m = machine_with_callers(&server, ALICE, DEVICE, admits_this_process());
        zbus::block_on(m.client.request_name(PORTAL_BUS_NAME)).unwrap();
        who_am_i(&m.client).unwrap();

        let store = TestPermissionStore::default();
        for id in [IDENTITY_GRANT, APP_KEY_GRANT] {
            store.tables.lock().unwrap().insert(
                (GRANT_TABLE.into(), id.into()),
                HashMap::from([
                    ("org.example.One".into(), vec!["yes".into()]),
                    ("org.example.Two".into(), vec!["yes".into()]),
                    ("org.example.Three".into(), vec!["yes".into()]),
                ]),
            );
        }
        let store_conn = zbus::block_on(
            zbus::connection::Builder::address(m._bus.address.as_str())
                .name(PERMISSION_STORE)
                .serve_at(PERMISSION_STORE_PATH, store.clone())
                .build(),
        )
        .unwrap();

        let k1 = p2panda_core::SigningKey::generate();
        let k2 = p2panda_core::SigningKey::generate();
        let k3 = p2panda_core::SigningKey::generate();
        add_app_key_call(&m.client, ALICE, "org.example.One", &k1).unwrap();
        add_app_key_call(&m.client, ALICE, "org.example.Two", &k2).unwrap();
        add_app_key_call(&m.client, ALICE, "org.example.Three", &k3).unwrap();
        set_published(&m.client, true).unwrap();

        let changed = collect_changed(&m.client);
        let perm_proxy = zbus::block_on(zbus::Proxy::new(
            &store_conn,
            PERMISSION_STORE,
            PERMISSION_STORE_PATH,
            PERMISSION_STORE,
        ))
        .unwrap();

        // 1. Revoke org.example.One's `app-key` grant via SetPermission -> ["no"].
        let before = changed.lock().unwrap().len();
        zbus::block_on(perm_proxy.call::<_, _, ()>(
            "SetPermission",
            &(
                GRANT_TABLE,
                true,
                APP_KEY_GRANT,
                "org.example.One",
                vec!["no"],
            ),
        ))
        .unwrap();
        wait_until("Changed after app-key SetPermission", || {
            changed.lock().unwrap().len() > before
                && list_app_keys_call(&m.client)
                    .unwrap()
                    .iter()
                    .all(|(app, _, _)| app != "org.example.One")
        });
        let field = server
            .state
            .lock()
            .unwrap()
            .profile_fields
            .get(&(ALICE.into(), binding::PROFILE_FIELD.into()))
            .unwrap()
            .clone();
        let binding = Binding::from_value(field).unwrap();
        let apps: Vec<&str> = binding.app_keys().iter().map(AppKey::app_id).collect();
        assert_eq!(apps, ["org.example.Three", "org.example.Two"]);

        // 2. Delete org.example.Two's `identity` grant via DeletePermission.
        let before = changed.lock().unwrap().len();
        zbus::block_on(perm_proxy.call::<_, _, ()>(
            "DeletePermission",
            &(GRANT_TABLE, IDENTITY_GRANT, "org.example.Two"),
        ))
        .unwrap();
        wait_until("Changed after identity DeletePermission", || {
            changed.lock().unwrap().len() > before
                && list_app_keys_call(&m.client)
                    .unwrap()
                    .iter()
                    .all(|(app, _, _)| app != "org.example.Two")
        });
        let field = server
            .state
            .lock()
            .unwrap()
            .profile_fields
            .get(&(ALICE.into(), binding::PROFILE_FIELD.into()))
            .unwrap()
            .clone();
        let binding = Binding::from_value(field).unwrap();
        let apps: Vec<&str> = binding.app_keys().iter().map(AppKey::app_id).collect();
        assert_eq!(apps, ["org.example.Three"]);

        // 3. Delete the entire `app-key` row; org.example.Three is removed too.
        let before = changed.lock().unwrap().len();
        zbus::block_on(perm_proxy.call::<_, _, ()>("Delete", &(GRANT_TABLE, APP_KEY_GRANT)))
            .unwrap();
        wait_until("Changed after app-key Delete", || {
            changed.lock().unwrap().len() > before
                && list_app_keys_call(&m.client).unwrap().is_empty()
        });
        let field = server
            .state
            .lock()
            .unwrap()
            .profile_fields
            .get(&(ALICE.into(), binding::PROFILE_FIELD.into()))
            .unwrap()
            .clone();
        assert!(Binding::from_value(field).unwrap().app_keys().is_empty());
    }

    #[test]
    fn remove_app_key_preserves_other_accounts_stored_keys() {
        let server = MemoryHomeserver::default();
        let bus = TestBus::spawn();
        let matrix_a = StubMatrix {
            user_id: ALICE.into(),
            device_id: DEVICE.into(),
            ..StubMatrix::default()
        };
        let goa = stub_goa_with(&bus, Some((matrix_a, oauth2(Arc::default()))));
        zbus::block_on(async {
            let objects = goa.object_server();
            let path = format!("{ACCOUNT}1");
            let matrix_b = StubMatrix {
                user_id: BOB.into(),
                device_id: "TUNAB".into(),
                ..StubMatrix::default()
            };
            objects.at(&*path, oauth2(Arc::default())).await.unwrap();
            objects.at(&*path, matrix_b).await.unwrap();
        });
        let client = bus.connect();
        let store = MemoryStore::default();
        let daemon_conn = bus.connect();
        let api = server.clone();
        let daemon_store = store.clone();
        std::thread::spawn(move || {
            let _ = zbus::block_on(serve(daemon_conn, daemon_store, api, admits_this_process()));
        });
        wait_for_name(&client);
        zbus::block_on(client.request_name(PORTAL_BUS_NAME)).unwrap();

        let perm_store = TestPermissionStore::default();
        for id in [IDENTITY_GRANT, APP_KEY_GRANT] {
            perm_store.tables.lock().unwrap().insert(
                (GRANT_TABLE.into(), id.into()),
                HashMap::from([("org.example.App".into(), vec!["yes".into()])]),
            );
        }
        let _perm = zbus::block_on(
            zbus::connection::Builder::address(bus.address.as_str())
                .name(PERMISSION_STORE)
                .serve_at(PERMISSION_STORE_PATH, perm_store.clone())
                .build(),
        )
        .unwrap();

        let alice_app = p2panda_core::SigningKey::generate();
        let bob_app = p2panda_core::SigningKey::generate();
        add_app_key_call(&client, ALICE, "org.example.App", &alice_app).unwrap();

        set_account(&client, BOB).unwrap();
        add_app_key_call(&client, BOB, "org.example.App", &bob_app).unwrap();
        set_published(&client, true).unwrap();

        assert!(remove_app_key_call(&client, "org.example.App").unwrap());
        assert!(list_app_keys_call(&client).unwrap().is_empty());
        let bob_profile = server
            .state
            .lock()
            .unwrap()
            .profile_fields
            .get(&(BOB.into(), binding::PROFILE_FIELD.into()))
            .unwrap()
            .clone();
        assert!(Binding::from_value(bob_profile)
            .unwrap()
            .app_keys()
            .is_empty());
        // The app-key grant remains while Alice still holds an entry.
        assert_eq!(
            perm_store
                .tables
                .lock()
                .unwrap()
                .get(&(GRANT_TABLE.into(), APP_KEY_GRANT.into()))
                .and_then(|rows| rows.get("org.example.App")),
            Some(&vec!["yes".to_owned()])
        );

        set_published(&client, false).unwrap();
        set_account(&client, ALICE).unwrap();
        let alice_listed = list_app_keys_call(&client).unwrap();
        assert_eq!(alice_listed.len(), 1);
        assert_eq!(
            (alice_listed[0].0.as_str(), alice_listed[0].1.as_str()),
            (
                "org.example.App",
                alice_app.verifying_key().to_hex().as_str()
            )
        );
        // Removing Alice's last remaining entry withdraws the app-key grant.
        assert!(remove_app_key_call(&client, "org.example.App").unwrap());
        assert_eq!(
            perm_store
                .tables
                .lock()
                .unwrap()
                .get(&(GRANT_TABLE.into(), APP_KEY_GRANT.into()))
                .and_then(|rows| rows.get("org.example.App")),
            None
        );
    }

    #[test]
    fn a_failed_consent_withdrawal_leaves_the_app_key_published() {
        let server = MemoryHomeserver::default();
        let m = machine_with_callers(&server, ALICE, DEVICE, admits_this_process());
        zbus::block_on(m.client.request_name(PORTAL_BUS_NAME)).unwrap();
        who_am_i(&m.client).unwrap();

        let store = TestPermissionStore::default();
        for id in [IDENTITY_GRANT, APP_KEY_GRANT] {
            store.tables.lock().unwrap().insert(
                (GRANT_TABLE.into(), id.into()),
                HashMap::from([("org.example.App".into(), vec!["yes".into()])]),
            );
        }
        let _store_conn = zbus::block_on(
            zbus::connection::Builder::address(m._bus.address.as_str())
                .name(PERMISSION_STORE)
                .serve_at(PERMISSION_STORE_PATH, store.clone())
                .build(),
        )
        .unwrap();
        let key = p2panda_core::SigningKey::generate();
        add_app_key_call(&m.client, ALICE, "org.example.App", &key).unwrap();
        set_published(&m.client, true).unwrap();

        store.fail_delete.store(true, Ordering::SeqCst);
        assert_eq!(
            error_name(remove_app_key_call(&m.client, "org.example.App")),
            "org.tunaos.Identity1.Error.Failed"
        );
        assert_eq!(list_app_keys_call(&m.client).unwrap().len(), 1);
        let field = server
            .state
            .lock()
            .unwrap()
            .profile_fields
            .get(&(ALICE.into(), binding::PROFILE_FIELD.into()))
            .unwrap()
            .clone();
        assert_eq!(Binding::from_value(field).unwrap().app_keys().len(), 1);
    }

    #[test]
    fn a_refresh_with_stored_app_keys_asks_for_one_access_token() {
        let bus = TestBus::spawn();
        let calls = Arc::new(AtomicUsize::new(0));
        let _goa = stub_goa(&bus, true, calls.clone());
        let store = MemoryStore::default();
        let key = make_app_key(&StubMatrix::default().user_id, "org.example.App", 10);
        let entry = app_keys::Entry::new(&StubMatrix::default().user_id, &key);
        zbus::block_on(app_keys::save(&store, &[entry])).unwrap();
        let _daemon = start_daemon(&bus, store);
        let client = bus.connect();
        wait_for_name(&client);
        who_am_i(&client).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[derive(Clone, Default)]
    struct FailingAppKeysSaveStore {
        inner: MemoryStore,
        fail_app_keys_save: Arc<std::sync::atomic::AtomicBool>,
        /// The `xdg:schema` whose search fails.
        fail_search: Arc<Mutex<Option<&'static str>>>,
    }

    impl SecretStore for FailingAppKeysSaveStore {
        async fn search(
            &self,
            attributes: &HashMap<&str, &str>,
        ) -> Result<Vec<keystore::StoredItem>, KeyError> {
            if attributes.get("xdg:schema").copied() == *self.fail_search.lock().unwrap() {
                return Err(KeyError::Store("simulated keyring read failure".into()));
            }
            self.inner.search(attributes).await
        }

        async fn create(
            &self,
            label: &str,
            attributes: &HashMap<&str, &str>,
            secret: &[u8],
            replace: bool,
        ) -> Result<(), KeyError> {
            if self.fail_app_keys_save.load(Ordering::SeqCst)
                && attributes.get("xdg:schema") == Some(&"org.tunaos.Identity1.AppKeys")
            {
                return Err(KeyError::Store("simulated keyring write failure".into()));
            }
            self.inner.create(label, attributes, secret, replace).await
        }
    }

    #[test]
    fn reconcile_user_grants_retries_when_save_fails() {
        zbus::block_on(async {
            let server = MemoryHomeserver::default();
            let store = FailingAppKeysSaveStore::default();
            let identity = keystore::load_or_create(&store, 1_733_390_000)
                .await
                .unwrap();
            let app_key = make_app_key(ALICE, "org.example.One", 10);
            let entry = app_keys::Entry::new(ALICE, &app_key);
            app_keys::save(&store, std::slice::from_ref(&entry))
                .await
                .unwrap();
            let account = MatrixAccount {
                user_id: ALICE.into(),
                path: zbus::OwnedObjectPath::try_from(ACCOUNT).unwrap(),
                homeserver_url: String::new(),
                device_id: DEVICE.into(),
                account_management_url: String::new(),
            };
            let session = Session {
                homeserver_url: String::new(),
                user_id: ALICE.into(),
                device_id: DEVICE.into(),
                token: Zeroizing::new(TOKEN.into()),
            };
            publish_binding(
                &store,
                &server,
                &account,
                &session,
                &identity,
                std::slice::from_ref(&app_key),
                &HashSet::new(),
            )
            .await
            .unwrap();

            let app_key_grants = HashMap::from([("org.example.One".into(), vec!["no".into()])]);
            let identity_grants = HashMap::from([("org.example.One".into(), vec!["yes".into()])]);

            store.fail_app_keys_save.store(true, Ordering::SeqCst);
            assert!(
                reconcile_user_grants(
                    &store,
                    &server,
                    vec![entry.clone()],
                    &account,
                    Some(&session),
                    (&app_key_grants, &identity_grants),
                )
                .await,
                "failed local save after republish must ask for retry"
            );
            // Server was republished without the revoked app key.
            let field = server
                .state
                .lock()
                .unwrap()
                .profile_fields
                .get(&(ALICE.into(), binding::PROFILE_FIELD.into()))
                .unwrap()
                .clone();
            assert!(Binding::from_value(field).unwrap().app_keys().is_empty());

            // Once the keyring recovers, the retry saves the local removal.
            store.fail_app_keys_save.store(false, Ordering::SeqCst);
            assert!(
                !reconcile_user_grants(
                    &store,
                    &server,
                    vec![entry],
                    &account,
                    Some(&session),
                    (&app_key_grants, &identity_grants),
                )
                .await
            );
            assert!(app_keys::load(&store).await.unwrap().is_empty());
        });
    }

    #[test]
    fn a_revoked_key_is_not_resurrected_after_a_refresh_without_a_session() {
        zbus::block_on(async {
            let server = MemoryHomeserver::default();
            let store = MemoryStore::default();
            let identity = keystore::load_or_create(&store, 1_733_390_000)
                .await
                .unwrap();
            let account = MatrixAccount {
                user_id: ALICE.into(),
                path: zbus::OwnedObjectPath::try_from(ACCOUNT).unwrap(),
                homeserver_url: String::new(),
                device_id: DEVICE.into(),
                account_management_url: String::new(),
            };
            let session = Session {
                homeserver_url: String::new(),
                user_id: ALICE.into(),
                device_id: DEVICE.into(),
                token: Zeroizing::new(TOKEN.into()),
            };
            let app_key = make_app_key(ALICE, "org.example.One", 10);
            let entry = app_keys::Entry::new(ALICE, &app_key);
            app_keys::save(&store, std::slice::from_ref(&entry))
                .await
                .unwrap();
            let publish = |keys: Vec<AppKey>| {
                let (store, server, account, session, identity) =
                    (&store, &server, &account, &session, &identity);
                async move {
                    publish_binding(
                        store,
                        server,
                        account,
                        session,
                        identity,
                        &keys,
                        &HashSet::new(),
                    )
                    .await
                    .unwrap();
                }
            };
            publish(vec![app_key.clone()]).await;

            let app_key_grants = HashMap::from([("org.example.One".into(), vec!["no".into()])]);
            let identity_grants = HashMap::from([("org.example.One".into(), vec!["yes".into()])]);
            for session in [None, Some(&session)] {
                let entries = app_keys::load(&store).await.unwrap();
                let retry = reconcile_user_grants(
                    &store,
                    &server,
                    entries,
                    &account,
                    session,
                    (&app_key_grants, &identity_grants),
                )
                .await;
                assert_eq!(retry, session.is_none());
            }
            assert!(app_keys::load(&store).await.unwrap().is_empty());
            publish(Vec::new()).await;
            let field = server
                .state
                .lock()
                .unwrap()
                .profile_fields
                .get(&(ALICE.into(), binding::PROFILE_FIELD.into()))
                .unwrap()
                .clone();
            assert!(Binding::from_value(field).unwrap().app_keys().is_empty());
        });
    }

    #[test]
    fn a_failed_publish_leaves_a_profile_only_app_key_removable() {
        let server = MemoryHomeserver::default();
        let m = machine_with_callers(&server, ALICE, DEVICE, admits_this_process());
        zbus::block_on(m.client.request_name(PORTAL_BUS_NAME)).unwrap();
        who_am_i(&m.client).unwrap();

        let store = TestPermissionStore::default();
        for id in [IDENTITY_GRANT, APP_KEY_GRANT] {
            store.tables.lock().unwrap().insert(
                (GRANT_TABLE.into(), id.into()),
                HashMap::from([("org.example.App".into(), vec!["yes".into()])]),
            );
        }
        let _store_conn = zbus::block_on(
            zbus::connection::Builder::address(m._bus.address.as_str())
                .name(PERMISSION_STORE)
                .serve_at(PERMISSION_STORE_PATH, store.clone())
                .build(),
        )
        .unwrap();
        let key = p2panda_core::SigningKey::generate();
        add_app_key_call(&m.client, ALICE, "org.example.App", &key).unwrap();
        set_published(&m.client, true).unwrap();
        // As when the profile was written and the local save then failed.
        zbus::block_on(app_keys::save(&m.store, &[])).unwrap();
        let grant = || {
            store.tables.lock().unwrap()[&(GRANT_TABLE.into(), APP_KEY_GRANT.into())]
                .contains_key("org.example.App")
        };

        server.state.lock().unwrap().down = true;
        assert_eq!(
            error_name(remove_app_key_call(&m.client, "org.example.App")),
            "org.tunaos.Identity1.Error.Failed"
        );
        // The portal forwards a retry only while the app has a grant.
        assert!(grant());

        server.state.lock().unwrap().down = false;
        assert!(remove_app_key_call(&m.client, "org.example.App").unwrap());
        assert!(!grant());
        let field = server
            .state
            .lock()
            .unwrap()
            .profile_fields
            .get(&(ALICE.into(), binding::PROFILE_FIELD.into()))
            .unwrap()
            .clone();
        assert!(Binding::from_value(field).unwrap().app_keys().is_empty());
    }

    #[test]
    fn a_transient_read_failure_during_reconciliation_asks_for_a_retry() {
        let bus = TestBus::spawn();
        let permissions = TestPermissionStore::default();
        let _permissions_conn = zbus::block_on(
            zbus::connection::Builder::address(bus.address.as_str())
                .name(PERMISSION_STORE)
                .serve_at(PERMISSION_STORE_PATH, permissions.clone())
                .build(),
        )
        .unwrap();
        let connection = bus.connect();
        let server = MemoryHomeserver::default();
        let store = FailingAppKeysSaveStore::default();
        let shared = Shared {
            snapshot: Mutex::new(Snapshot::Starting),
            ready: Event::new(),
        };
        let service = Service {
            connection: &connection,
            store: &store,
            api: &server,
            shared: &shared,
            known_keys: Mutex::new(HashMap::new()),
        };
        let account = MatrixAccount {
            user_id: ALICE.into(),
            path: zbus::OwnedObjectPath::try_from(ACCOUNT).unwrap(),
            homeserver_url: String::new(),
            device_id: DEVICE.into(),
            account_management_url: String::new(),
        };
        let session = Session {
            homeserver_url: String::new(),
            user_id: ALICE.into(),
            device_id: DEVICE.into(),
            token: Zeroizing::new(TOKEN.into()),
        };
        zbus::block_on(async {
            keystore::load_or_create(&store, 1_733_390_000)
                .await
                .unwrap();
            let entry = app_keys::Entry::new(ALICE, &make_app_key(ALICE, "org.example.One", 10));
            app_keys::save(&store, &[entry]).await.unwrap();
            let reconcile = || service.reconcile_permissions(&account, Some(&session));

            for id in [APP_KEY_GRANT, IDENTITY_GRANT] {
                *permissions.fail_lookup.lock().unwrap() = Some(id);
                assert!(reconcile().await, "failed Lookup of {id}");
            }
            *permissions.fail_lookup.lock().unwrap() = None;

            // No grants at all, so the key is revoked.
            for schema in ["org.tunaos.Identity1.AppKeys", keystore::SCHEMA] {
                *store.fail_search.lock().unwrap() = Some(schema);
                assert!(reconcile().await, "failed read of {schema}");
            }
            *store.fail_search.lock().unwrap() = None;
            assert!(!reconcile().await);
            assert!(app_keys::load(&store).await.unwrap().is_empty());
        });

        // Which account is chosen cannot be read from the keyring.
        let _goa = stub_goa(&bus, true, Arc::default());
        *store.fail_search.lock().unwrap() = Some("org.tunaos.Identity1.Account");
        assert!(zbus::block_on(service.refresh()), "failed account read");
    }

    pub(crate) fn identities(store: &MemoryStore) -> usize {
        store
            .items
            .lock()
            .unwrap()
            .iter()
            .filter(|(attributes, _)| attributes["xdg:schema"] == keystore::SCHEMA)
            .count()
    }

    pub(crate) fn device_key(base64: &str) -> p2panda_core::VerifyingKey {
        use base64::Engine as _;
        let bytes = base64::engine::general_purpose::STANDARD_NO_PAD
            .decode(base64)
            .unwrap();
        p2panda_core::VerifyingKey::from_bytes(&bytes.try_into().unwrap()).unwrap()
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}
