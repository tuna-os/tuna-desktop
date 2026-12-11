//! `org.tunaos.Identity1` on the session bus (host only): who the person is
//! on Matrix and which p2panda key speaks for them.
//!
//! - `WhoAmI() -> a{sv}`: the bound identity. Keys:
//!   - `user-id` (s), `device-id` (s), `homeserver-url` (s): the Online
//!     Accounts Matrix account and its identity device;
//!   - `p2panda-key` (s): the person's p2panda Ed25519 public key, hex;
//!   - `binding` (s): the signed binding, canonical JSON (see
//!     [`crate::binding`]);
//!   - `device-signed` (b): whether the binding carries the Matrix
//!     device's signature (false until the matrix-sdk-crypto follow-up);
//!   - `published` (b): whether the binding is the person's public
//!     profile field (false: publishing is a follow-up, and off until the
//!     person turns it on);
//!   - `credentials-valid` (b): whether Online Accounts gave an access
//!     token the last time the account was read.
//!
//!   Fails with `org.tunaos.Identity1.Error.NoAccount` when there is no
//!   Matrix account in Online Accounts, and `…Error.Failed` when the
//!   Secret Service or Online Accounts fails. Never returns a token or the
//!   private key.
//! - `ResolveKey(s p2panda_key) -> (s user_id, b verified)` and
//!   `ResolveUser(s user_id) -> (as p2panda_keys, b verified)`: fail with
//!   `org.tunaos.Identity1.Error.NotImplemented` until reading peers'
//!   profile fields and checking cross-signing land (#1547).
//! - `Changed(as user_ids)`: the Matrix IDs whose answers may have changed;
//!   today the person's own, when the account, key or binding changes.
//!
//! The service owns the bus name before it reads or creates the key, so
//! two instances never make two identities.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use event_listener::Event;
use futures_lite::StreamExt as _;
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::object_server::SignalEmitter;
use zbus::Variant as Value;

use crate::binding::Binding;
use crate::goa::{self, MatrixAccount};
use crate::keystore::{self, SecretStore};

pub const BUS_NAME: &str = "org.tunaos.Identity1";
pub const OBJECT_PATH: &str = "/org/tunaos/Identity1";
pub const INTERFACE: &str = "org.tunaos.Identity1";

/// What `WhoAmI` answers.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Snapshot {
    /// Before the first read of Online Accounts and the keyring.
    Starting,
    NoAccount,
    Bound(Bound),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Bound {
    account: MatrixAccount,
    key_hex: String,
    binding: String,
    device_signed: bool,
    credentials_valid: bool,
}

impl Snapshot {
    fn user_id(&self) -> Option<&str> {
        match self {
            Self::Bound(bound) => Some(&bound.account.user_id),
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
    Failed(String),
}

struct Identity1 {
    shared: Arc<Shared>,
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
                ("published", Value::from(false)),
                ("credentials-valid", Value::from(bound.credentials_valid)),
            ])),
            Snapshot::NoAccount => Err(Error::NoAccount(
                "No Matrix account in Online Accounts".into(),
            )),
            Snapshot::Failed(reason) => Err(Error::Failed(reason)),
            Snapshot::Starting => unreachable!("settled() waits for the first snapshot"),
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

/// Serves `org.tunaos.Identity1` on `connection` until the connection
/// closes, following Online Accounts' Matrix account.
pub(crate) async fn serve(
    connection: zbus::Connection,
    store: impl SecretStore,
) -> Result<(), ServeError> {
    let shared = Arc::new(Shared {
        snapshot: Mutex::new(Snapshot::Starting),
        ready: Event::new(),
    });
    connection
        .object_server()
        .at(
            OBJECT_PATH,
            Identity1 {
                shared: shared.clone(),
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

    refresh(&connection, &store, &shared).await;
    while events.next().await.is_some() {
        refresh(&connection, &store, &shared).await;
    }
    Ok(())
}

/// Reads the account and the key again, and says `Changed` if the answer
/// differs.
async fn refresh(connection: &zbus::Connection, store: &impl SecretStore, shared: &Shared) {
    let next = read(connection, store).await;
    if let Snapshot::Failed(reason) = &next {
        eprintln!("tuna-identityd: {reason}");
    }
    let previous = shared.replace(next.clone());
    if previous == next || previous == Snapshot::Starting {
        return;
    }
    let mut user_ids: Vec<String> = [previous.user_id(), next.user_id()]
        .into_iter()
        .flatten()
        .map(str::to_owned)
        .collect();
    user_ids.dedup();
    let emitted = match SignalEmitter::new(connection, OBJECT_PATH) {
        Ok(emitter) => Identity1::changed(&emitter, &user_ids).await,
        Err(error) => Err(error),
    };
    if let Err(error) = emitted {
        eprintln!("tuna-identityd: cannot signal Changed: {error}");
    }
}

async fn read(connection: &zbus::Connection, store: &impl SecretStore) -> Snapshot {
    let account = match goa::find_matrix_account(connection).await {
        Ok(Some(account)) => account,
        Ok(None) => return Snapshot::NoAccount,
        Err(error) => return Snapshot::Failed(format!("Online Accounts: {error}")),
    };
    // The token is not used yet (4S and profile publishing will use it);
    // asking for it checks that the account still signs in, as Online
    // Accounts' AttentionNeeded would after a revoked device.
    let credentials_valid = match goa::access_token(connection, &account).await {
        Ok(token) => !token.is_empty(),
        Err(error) => {
            eprintln!(
                "tuna-identityd: no access token for {}: {error}",
                account.user_id
            );
            false
        }
    };
    // The key is made only once there is an account: the 4S follow-up
    // restores the person's existing key on a second machine instead.
    let identity = match keystore::load_or_create(store, now()).await {
        Ok(identity) => identity,
        Err(error) => return Snapshot::Failed(format!("p2panda identity: {error}")),
    };
    // TODO(#1547): sign as the identity device (matrix-sdk-crypto's Olm
    // account for account.device_id) with Binding::sign_as_device, then
    // device-signed is true.
    let binding = match Binding::issue(
        &identity.signing,
        identity.created,
        &account.user_id,
        &account.device_id,
    ) {
        Ok(binding) => binding,
        Err(error) => return Snapshot::Failed(format!("binding: {error}")),
    };
    Snapshot::Bound(Bound {
        key_hex: identity.public().to_hex(),
        device_signed: binding.is_device_signed(),
        binding: binding.to_json(),
        credentials_valid,
        account,
    })
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use zbus::OwnedVariant as OwnedValue;

    use super::*;
    use crate::keystore::memory::MemoryStore;

    const ACCOUNT: &str = "/org/gnome/OnlineAccounts/Accounts/account_1733390000_0";
    const ALICE: &str = "@alice:example.org";
    const DEVICE: &str = "TUNAQWERTYUI";
    const TOKEN: &str = "mat_stub-access-token-never-returned";

    /// A private dbus-daemon for one test, killed on drop.
    struct TestBus {
        child: Child,
        address: String,
    }

    impl TestBus {
        fn spawn() -> Self {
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

        fn connect(&self) -> zbus::Connection {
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

    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The Matrix provider's account interface, as tuna-os/gnome-online-
    /// accounts exposes it.
    struct StubMatrix;

    #[zbus::interface(name = "org.gnome.OnlineAccounts.Matrix")]
    impl StubMatrix {
        #[zbus(property)]
        fn user_id(&self) -> String {
            ALICE.into()
        }
        #[zbus(property)]
        fn homeserver_url(&self) -> String {
            "https://matrix.example.org".into()
        }
        #[zbus(property)]
        fn device_id(&self) -> String {
            DEVICE.into()
        }
        #[zbus(property)]
        fn account_management_url(&self) -> String {
            String::new()
        }
    }

    struct StubOAuth2 {
        calls: Arc<AtomicUsize>,
    }

    #[zbus::interface(name = "org.gnome.OnlineAccounts.OAuth2Based")]
    impl StubOAuth2 {
        fn get_access_token(&self) -> (String, i32) {
            self.calls.fetch_add(1, Ordering::SeqCst);
            (TOKEN.into(), 300)
        }
    }

    /// A stub goa-daemon: GOA's ObjectManager, and the Matrix account when
    /// `with_account`.
    fn stub_goa(bus: &TestBus, with_account: bool, calls: Arc<AtomicUsize>) -> zbus::Connection {
        let mut builder = zbus::connection::Builder::address(bus.address.as_str())
            .name(goa::BUS_NAME)
            .serve_at(goa::MANAGER_PATH, zbus::fdo::ObjectManager);
        if with_account {
            builder = builder
                .serve_at(ACCOUNT, StubOAuth2 { calls })
                .serve_at(ACCOUNT, StubMatrix);
        }
        zbus::block_on(builder.build()).expect("stub GOA connects")
    }

    fn add_account(goa: &zbus::Connection, calls: Arc<AtomicUsize>) {
        zbus::block_on(async {
            let server = goa.object_server();
            // OAuth2Based first, as goa-daemon exports an account's
            // interfaces together; Matrix last makes it a Matrix account.
            server.at(ACCOUNT, StubOAuth2 { calls }).await.unwrap();
            server.at(ACCOUNT, StubMatrix).await.unwrap();
        });
    }

    fn start_daemon(bus: &TestBus, store: MemoryStore) -> std::thread::JoinHandle<()> {
        let connection = bus.connect();
        std::thread::spawn(move || {
            let _ = zbus::block_on(serve(connection, store));
        })
    }

    fn who_am_i(client: &zbus::Connection) -> zbus::Result<HashMap<String, OwnedValue>> {
        zbus::block_on(async {
            let reply = client
                .call_method(Some(BUS_NAME), OBJECT_PATH, Some(INTERFACE), "WhoAmI", &())
                .await?;
            reply.body().deserialize::<HashMap<String, OwnedValue>>()
        })
    }

    fn error_name(result: zbus::Result<impl fmt::Debug>) -> String {
        match result {
            Err(zbus::Error::MethodError(name, _, _)) => name.to_string(),
            other => panic!("expected a D-Bus error, got {other:?}"),
        }
    }

    fn text(answer: &HashMap<String, OwnedValue>, key: &str) -> String {
        <&str>::try_from(&*answer[key]).unwrap().to_owned()
    }

    fn flag(answer: &HashMap<String, OwnedValue>, key: &str) -> bool {
        bool::try_from(&*answer[key]).unwrap()
    }

    fn wait_for_name(client: &zbus::Connection) {
        let dbus = zbus::block_on(zbus::fdo::DBusProxy::new(client)).unwrap();
        wait_until("org.tunaos.Identity1 on the bus", || {
            zbus::block_on(dbus.name_has_owner(BUS_NAME.try_into().unwrap())).unwrap()
        });
    }

    /// Collects `Changed` signals' user IDs on a thread of their own.
    fn collect_changed(client: &zbus::Connection) -> Arc<Mutex<Vec<Vec<String>>>> {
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
        let client = bus.connect();
        let changed = collect_changed(&client);
        start_daemon(&bus, store.clone());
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
        assert!(!flag(&answer, "device-signed"));
        assert!(!flag(&answer, "published"));
        assert!(calls.load(Ordering::SeqCst) >= 1, "GetAccessToken asked");

        let items = store.items.lock().unwrap().clone();
        assert_eq!(items.len(), 1, "exactly one identity is stored");
        let key = text(&answer, "p2panda-key");
        assert_eq!(items[0].0["public-key"], key);

        let binding = Binding::from_json(&text(&answer, "binding")).expect("binding verifies");
        assert_eq!(binding.key().to_hex(), key);
        assert_eq!(binding.user_id(), ALICE);
        assert_eq!(binding.device_id(), DEVICE);

        // Neither the token nor the private key is in the answer.
        let private = hex(&items[0].1);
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
            zbus::block_on(serve(second, store.clone())),
            Err(ServeError::AlreadyRunning)
        ));
        assert_eq!(store.items.lock().unwrap().len(), 1);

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
        assert_eq!(store.items.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_restarted_service_binds_the_same_stored_key() {
        let store = MemoryStore::default();
        let mut keys = Vec::new();
        for _ in 0..2 {
            // A fresh bus per run: a new session with the same keyring.
            let bus = TestBus::spawn();
            let calls = Arc::new(AtomicUsize::new(0));
            let _goa = stub_goa(&bus, true, calls);
            let client = bus.connect();
            start_daemon(&bus, store.clone());
            wait_for_name(&client);
            let answer = who_am_i(&client).unwrap();
            keys.push(text(&answer, "p2panda-key"));
        }
        assert_eq!(keys[0], keys[1]);
        assert_eq!(store.items.lock().unwrap().len(), 1);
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

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}
