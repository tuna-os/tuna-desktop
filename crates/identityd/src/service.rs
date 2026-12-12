//! `org.tunaos.Identity1` on the session bus (host only): who the person is
//! on Matrix and which p2panda key speaks for them.
//!
//! - `WhoAmI() -> a{sv}`: the bound identity. Keys:
//!   - `user-id` (s), `device-id` (s), `homeserver-url` (s): the Online
//!     Accounts Matrix account and its identity device;
//!   - `p2panda-key` (s): the person's p2panda Ed25519 public key, hex;
//!   - `binding` (s): the signed binding, canonical JSON (see
//!     [`crate::binding`]);
//!   - `device-signed` (b): whether the binding carries the identity
//!     device's signature, made with the device key the homeserver
//!     publishes for it ([`crate::device`]);
//!   - `device-key` (s): that device's Ed25519 key, unpadded base64, or
//!     empty when the binding is not device-signed;
//!   - `backed-up` (b): whether the account's secret storage holds the
//!     p2panda key under its current default key ([`crate::backup`]);
//!     false when that is not known (offline);
//!   - `published` (b): whether the binding is the person's public
//!     profile field (false: publishing is a follow-up, and off until the
//!     person turns it on);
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
//!   one call, then restores the p2panda key from it when this machine has
//!   none (`"restored"`), or backs this machine's key up
//!   (`"backed-up"`, or `"up-to-date"` when it already is). The recovery
//!   key is never stored. Fails with `…Error.NoAccount`,
//!   `…Error.NoSecretStorage` (the account has no recovery set up: set it
//!   up in a Matrix client), `…Error.BadRecoveryKey`, `…Error.Conflict`
//!   (the backup holds a different p2panda key; nothing is overwritten) or
//!   `…Error.Failed`.
//! - `ResolveKey(s p2panda_key) -> (s user_id, b verified)` and
//!   `ResolveUser(s user_id) -> (as p2panda_keys, b verified)`: fail with
//!   `org.tunaos.Identity1.Error.NotImplemented` until reading peers'
//!   profile fields and checking cross-signing land (#1547).
//! - `Changed(as user_ids)`: the Matrix IDs whose answers may have changed;
//!   today the person's own, when the account, key, binding or backup
//!   changes.
//!
//! The service owns the bus name before it reads or creates any key, so
//! two instances never make two identities, and one task does all the
//! reading and writing, so a `UseRecoveryKey` never races a refresh.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use event_listener::Event;
use futures_lite::{future, StreamExt as _};
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::object_server::SignalEmitter;
use zbus::Variant as Value;
use zeroize::Zeroizing;

use crate::backup::{self, BackupError, Outcome};
use crate::binding::Binding;
use crate::device::{self, DeviceState};
use crate::goa::{self, MatrixAccount};
use crate::keystore::{self, KeyError, SecretStore};
use crate::matrix::{MatrixApi, Session};

pub const BUS_NAME: &str = "org.tunaos.Identity1";
pub const OBJECT_PATH: &str = "/org/tunaos/Identity1";
pub const INTERFACE: &str = "org.tunaos.Identity1";

/// How long to wait before asking the homeserver again after it could not
/// be reached.
const RETRY: Duration = Duration::from_secs(60);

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
    backed_up: bool,
    credentials_valid: bool,
}

impl Snapshot {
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
    NotImplemented(String),
    RestoreNeeded(String),
    NoSecretStorage(String),
    BadRecoveryKey(String),
    Conflict(String),
    Failed(String),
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

/// A `UseRecoveryKey` call, handed to the task that owns the state.
struct RecoveryRequest {
    recovery_key: Zeroizing<String>,
    reply: async_channel::Sender<Result<&'static str, Error>>,
}

struct Identity1 {
    shared: Arc<Shared>,
    requests: async_channel::Sender<RecoveryRequest>,
}

#[zbus::interface(name = "org.tunaos.Identity1")]
impl Identity1 {
    #[zbus(name = "WhoAmI")]
    async fn who_am_i(&self) -> Result<HashMap<&'static str, Value<'static>>, Error> {
        match self.shared.settled().await {
            Snapshot::Bound(bound) => Ok(HashMap::from([
                ("user-id", Value::from(bound.account.user_id)),
                ("device-id", Value::from(bound.account.device_id)),
                ("homeserver-url", Value::from(bound.account.homeserver_url)),
                ("p2panda-key", Value::from(bound.key_hex)),
                ("binding", Value::from(bound.binding)),
                ("device-signed", Value::from(bound.device_signed)),
                ("device-key", Value::from(bound.device_key)),
                ("backed-up", Value::from(bound.backed_up)),
                ("published", Value::from(false)),
                ("credentials-valid", Value::from(bound.credentials_valid)),
            ])),
            Snapshot::NoAccount => Err(Error::NoAccount(
                "No Matrix account in Online Accounts".into(),
            )),
            Snapshot::RestoreNeeded(account) => Err(Error::RestoreNeeded(format!(
                "{}'s p2panda identity is backed up in secret storage; \
                 restore it with UseRecoveryKey",
                account.user_id
            ))),
            Snapshot::Failed(reason) => Err(Error::Failed(reason)),
            Snapshot::Starting => unreachable!("settled() waits for the first snapshot"),
        }
    }

    async fn use_recovery_key(&self, recovery_key: String) -> Result<String, Error> {
        let recovery_key = Zeroizing::new(recovery_key);
        let (reply, answer) = async_channel::bounded(1);
        self.requests
            .send(RecoveryRequest {
                recovery_key,
                reply,
            })
            .await
            .map_err(|_| Error::Failed("the service is stopping".into()))?;
        match answer.recv().await {
            Ok(result) => result.map(str::to_owned),
            Err(_) => Err(Error::Failed("the service is stopping".into())),
        }
    }

    /// Not yet: needs peers' profile fields and cross-signing (#1547).
    async fn resolve_key(&self, _p2panda_key: String) -> Result<(String, bool), Error> {
        Err(Error::NotImplemented(
            "ResolveKey needs profile publishing and cross-signing (#1547)".into(),
        ))
    }

    /// Not yet: needs peers' profile fields and cross-signing (#1547).
    async fn resolve_user(&self, _user_id: String) -> Result<(Vec<String>, bool), Error> {
        Err(Error::NotImplemented(
            "ResolveUser needs profile publishing and cross-signing (#1547)".into(),
        ))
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
    Recovery(RecoveryRequest),
    Stop,
}

/// Serves `org.tunaos.Identity1` on `connection` until the connection
/// closes, following Online Accounts' Matrix account.
pub(crate) async fn serve(
    connection: zbus::Connection,
    store: impl SecretStore,
    api: impl MatrixApi,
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
    let mut events = added.or(removed).or(owner);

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
                Ok(request) => Wake::Recovery(request),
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
            Wake::Recovery(request) => {
                let result = service.use_recovery_key(&request.recovery_key).await;
                drop(request.recovery_key);
                retry = service.refresh().await;
                let _ = request.reply.send(result).await;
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
        let Read { snapshot, retry } = self.read().await;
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

    /// The Matrix account, and a session for it when Online Accounts gives
    /// an access token.
    async fn account(&self) -> Result<Option<(MatrixAccount, Option<Session>)>, String> {
        let account = match goa::find_matrix_account(self.connection).await {
            Ok(Some(account)) => account,
            Ok(None) => return Ok(None),
            Err(error) => return Err(format!("Online Accounts: {error}")),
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

    async fn read(&self) -> Read {
        let failed = |reason: String, retry: bool| Read {
            snapshot: Snapshot::Failed(reason),
            retry,
        };
        let (account, session) = match self.account().await {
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
        let mut device_key = String::new();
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

        Read {
            snapshot: Snapshot::Bound(Bound {
                key_hex: identity.public().to_hex(),
                device_signed: binding.is_device_signed(),
                device_key,
                backed_up,
                binding: binding.to_json(),
                credentials_valid: session.is_some(),
                account,
            }),
            retry,
        }
    }

    async fn use_recovery_key(&self, recovery_key: &str) -> Result<&'static str, Error> {
        let (_, session) = self
            .account()
            .await
            .map_err(Error::Failed)?
            .ok_or_else(|| Error::NoAccount("No Matrix account in Online Accounts".into()))?;
        let session = session.ok_or_else(|| {
            Error::Failed("Online Accounts gave no access token for the account".into())
        })?;
        let key = backup::unlock(self.api, &session, recovery_key).await?;
        let local = keystore::load(self.store)
            .await
            .map_err(|error| Error::Failed(format!("p2panda identity: {error}")))?;
        match local {
            Some(identity) => match backup::back_up(self.api, &session, &key, &identity).await? {
                Outcome::BackedUp => Ok("backed-up"),
                Outcome::UpToDate => Ok("up-to-date"),
            },
            None => match backup::restore(self.api, &session, &key).await {
                Ok(restored) => {
                    keystore::save(self.store, restored.signing, restored.created)
                        .await
                        .map_err(|error| match error {
                            KeyError::Exists => Error::Conflict(error.to_string()),
                            other => Error::Failed(format!("p2panda identity: {other}")),
                        })?;
                    Ok("restored")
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
                    Ok("backed-up")
                }
                Err(error) => Err(error.into()),
            },
        }
    }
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
            let mut child = Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address=1"])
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
            let _ = zbus::block_on(serve(connection, store, api));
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

        // Peer resolution is not implemented yet, and says so.
        let resolve_key = zbus::block_on(client.call_method(
            Some(BUS_NAME),
            OBJECT_PATH,
            Some(INTERFACE),
            "ResolveKey",
            &(key.as_str(),),
        ));
        assert_eq!(
            error_name(resolve_key),
            "org.tunaos.Identity1.Error.NotImplemented"
        );
        let resolve_user = zbus::block_on(client.call_method(
            Some(BUS_NAME),
            OBJECT_PATH,
            Some(INTERFACE),
            "ResolveUser",
            &(ALICE,),
        ));
        assert_eq!(
            error_name(resolve_user),
            "org.tunaos.Identity1.Error.NotImplemented"
        );

        // A second instance does not take over or make another key.
        let second = bus.connect();
        assert!(matches!(
            zbus::block_on(serve(second, store.clone(), server.clone())),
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

    fn machine(server: &MemoryHomeserver, device_id: &str) -> Machine {
        let bus = TestBus::spawn();
        let matrix = StubMatrix {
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
