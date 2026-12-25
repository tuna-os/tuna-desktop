//! The service on a private bus, with a stand-in for `org.tunaos.Identity1`
//! and one for mDNS. Pairing is over loopback: no multicast is used, so these
//! tests show nothing about what reaches a network.

use std::io::{BufRead, BufReader};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::{EndpointAddr, PublicKey, TransportAddr};
use n0_future::StreamExt;
use p2panda_core::{Signature, SigningKey, VerifyingKey};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tuna_assist::{InvitationCode, Role, SigningRequest};
use zbus::{MatchRule, MessageStream};

use super::*;
use crate::{label, pair, FoundHost, HostList, IdentitySigner, SignError, Subnet};

const WAIT: Duration = Duration::from_secs(30);
const HELPER_ID: &str = "@helper:example.org";

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// What the fake identity service answers.
#[derive(Clone)]
struct Fake {
    key: Arc<SigningKey>,
    account: Arc<AtomicBool>,
    signs: Arc<AtomicBool>,
    verified: Arc<AtomicBool>,
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.tunaos.Identity1.Error")]
enum FakeError {
    #[zbus(error)]
    ZBus(zbus::Error),
    NoAccount(String),
    Failed(String),
}

#[zbus::interface(name = "org.tunaos.Identity1")]
impl Fake {
    #[zbus(name = "WhoAmI")]
    async fn who_am_i(&self) -> Result<HashMap<String, zbus::OwnedVariant>, FakeError> {
        if !self.account.load(Ordering::SeqCst) {
            return Err(FakeError::NoAccount("no account".into()));
        }
        let key = zbus::Variant::from(self.key.verifying_key().to_hex());
        let key = key.try_into().expect("a string is ownable");
        Ok(HashMap::from([("p2panda-key".to_owned(), key)]))
    }

    async fn resolve_key(&self, _key: String) -> (String, bool) {
        (HELPER_ID.to_owned(), self.verified.load(Ordering::SeqCst))
    }

    #[allow(clippy::too_many_arguments)]
    async fn sign_assist_pairing(
        &self,
        role: String,
        invitation: Vec<u8>,
        host_endpoint: Vec<u8>,
        helper_endpoint: Vec<u8>,
        handshake_hash: Vec<u8>,
        peer: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> Result<Vec<u8>, FakeError> {
        // As the real service does: the caller must own the assist name.
        let bus = zbus::fdo::DBusProxy::new(connection).await?;
        let owner = bus.get_name_owner(BUS_NAME.try_into().unwrap()).await;
        if owner.ok().as_deref().map(|o| o.as_str()) != header.sender().map(|s| s.as_str()) {
            return Err(FakeError::Failed("not the assist service".into()));
        }
        if !self.signs.load(Ordering::SeqCst) {
            return Err(FakeError::Failed("the keyring is locked".into()));
        }
        assert_eq!(role, "host");
        let request = SigningRequest {
            role: Role::Host,
            invitation: invitation.try_into().unwrap(),
            host_endpoint: host_endpoint.try_into().unwrap(),
            helper_endpoint: helper_endpoint.try_into().unwrap(),
            handshake_hash: handshake_hash.try_into().unwrap(),
            peer_identity: peer.parse().unwrap(),
        };
        let bytes = request.signed_bytes(&self.key.verifying_key());
        Ok(self.key.sign(&bytes).to_bytes().to_vec())
    }
}

/// An invitation identifier, the endpoint's key and its sockets.
type Published = ([u8; 16], PublicKey, Vec<SocketAddr>);

/// What the stand-in for mDNS was asked to publish, and how often it started
/// and stopped.
#[derive(Clone, Default)]
struct Mdns {
    published: Arc<Mutex<Option<Published>>>,
    started: Arc<AtomicUsize>,
    stopped: Arc<AtomicUsize>,
}

struct Stops(Arc<AtomicUsize>);

impl Drop for Stops {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

impl Mdns {
    fn counts(&self) -> (usize, usize) {
        (
            self.started.load(Ordering::SeqCst),
            self.stopped.load(Ordering::SeqCst),
        )
    }

    async fn until(&self, counts: (usize, usize)) {
        timeout(WAIT, async {
            while self.counts() != counts {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    /// Loopback, which the shipped service never listens on.
    fn lan(&self, addresses: Vec<Subnet>) -> Lan {
        let mdns = self.clone();
        Lan {
            addresses: Box::new(move || addresses.clone()),
            announce: Box::new(move |endpoint, invitation| {
                *mdns.published.lock().unwrap() =
                    Some((invitation, endpoint.id(), endpoint.bound_sockets()));
                mdns.started.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(Stops(Arc::clone(&mdns.stopped))))
            }),
        }
    }

    /// The host as a helper would list it, and its label.
    fn found(&self) -> (FoundHost, String) {
        let (id, key, sockets) = self.published.lock().unwrap().clone().unwrap();
        let mut list = HostList::new(vec![loopback()]);
        let addresses = sockets.into_iter().map(TransportAddr::Ip);
        list.add(id, &EndpointAddr::from_parts(key, addresses));
        (list.hosts()[0].clone(), label(id, *key.as_bytes()))
    }
}

fn loopback() -> Subnet {
    Subnet::new(Ipv4Addr::LOCALHOST.into(), 8)
}

struct Helper(SigningKey);

impl IdentitySigner for Helper {
    fn identity(&self) -> VerifyingKey {
        self.0.verifying_key()
    }

    async fn sign(&self, request: &SigningRequest) -> Result<Signature, SignError> {
        Ok(self.0.sign(&request.signed_bytes(&self.identity())))
    }
}

async fn pair_with(mdns: &Mdns, code: &str) -> Result<(SigningKey, VerifyingKey), crate::RunError> {
    let key = SigningKey::generate();
    let (host, _) = mdns.found();
    let code: InvitationCode = code.parse().unwrap();
    let bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    let paired = pair(&host, code, &Helper(key.clone()), Some(bind)).await?;
    Ok((key, paired.peer()))
}

struct Desktop {
    bus: Process,
    address: String,
    fake: Fake,
    mdns: Mdns,
    service: JoinHandle<Result<(), ServeError>>,
    _identity: zbus::Connection,
}

async fn connect(address: &str) -> zbus::Connection {
    zbus::connection::Builder::address(address)
        .build()
        .await
        .unwrap()
}

impl Desktop {
    async fn start() -> Self {
        Self::with(vec![loopback()]).await
    }

    async fn with(addresses: Vec<Subnet>) -> Self {
        let mut bus = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon starts");
        let mut address = String::new();
        BufReader::new(bus.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        let address = address.trim().to_owned();
        let fake = Fake {
            key: Arc::new(SigningKey::generate()),
            account: Arc::new(AtomicBool::new(true)),
            signs: Arc::new(AtomicBool::new(true)),
            verified: Arc::new(AtomicBool::new(true)),
        };
        let identity = zbus::connection::Builder::address(address.as_str())
            .name("org.tunaos.Identity1")
            .serve_at("/org/tunaos/Identity1", fake.clone())
            .build()
            .await
            .unwrap();
        let mdns = Mdns::default();
        let service = connect(&address).await;
        let service = tokio::spawn(serve_on(service, mdns.lan(addresses)));
        let desktop = Self {
            bus: Process(bus),
            address,
            fake,
            mdns,
            service,
            _identity: identity,
        };
        let client = connect(&desktop.address).await;
        let dbus = zbus::fdo::DBusProxy::new(&client).await.unwrap();
        timeout(WAIT, async {
            while !dbus
                .name_has_owner(BUS_NAME.try_into().unwrap())
                .await
                .unwrap()
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        desktop
    }

    async fn client(&self) -> Client {
        let connection = connect(&self.address).await;
        let rule = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface(INTERFACE)
            .build()
            .unwrap();
        let signals = MessageStream::for_match_rule(rule, &connection, None)
            .await
            .unwrap();
        Client {
            connection,
            signals,
        }
    }
}

struct Client {
    connection: zbus::Connection,
    signals: MessageStream,
}

type State = (String, String, String);

impl Client {
    async fn call<R>(&self, method: &str) -> Result<R, String>
    where
        R: serde::de::DeserializeOwned + zbus::zvariant::Type,
    {
        let reply = self
            .connection
            .call_method(Some(BUS_NAME), OBJECT_PATH, Some(INTERFACE), method, &())
            .await;
        match reply {
            Ok(message) => Ok(message.body().deserialize().unwrap()),
            Err(zbus::Error::MethodError(name, text, _)) => {
                Err(format!("{name}: {}", text.unwrap_or_default()))
            }
            Err(error) => panic!("{error}"),
        }
    }

    /// The code and the label.
    async fn start(&self) -> Result<(String, String), String> {
        self.call("StartInvitation").await
    }

    async fn cancel(&self) -> Result<(), String> {
        self.call("CancelInvitation").await
    }

    async fn state(&self) -> Result<State, String> {
        self.call("GetState").await
    }

    async fn signal(&mut self) -> State {
        let message = timeout(WAIT, self.signals.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        message.body().deserialize().unwrap()
    }

    async fn heard_nothing(&mut self) -> bool {
        timeout(Duration::from_millis(300), self.signals.next())
            .await
            .is_err()
    }
}

fn state(name: &str) -> State {
    (name.into(), String::new(), String::new())
}

fn error(name: &str) -> String {
    format!("org.tunaos.Assist1.Error.{name}: ")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_helper_pairs_and_only_the_caller_is_told_who() {
    let desktop = Desktop::start().await;
    let mut caller = desktop.client().await;
    let mut other = desktop.client().await;
    let (code, label) = caller.start().await.unwrap();
    assert_eq!(desktop.mdns.counts(), (1, 0));
    assert_eq!(label, desktop.mdns.found().1);
    assert_eq!(caller.state().await.unwrap(), state("waiting"));

    let (helper, host) = pair_with(&desktop.mdns, &code).await.unwrap();
    assert_eq!(host, desktop.fake.key.verifying_key());
    let paired = (
        "paired".to_owned(),
        helper.verifying_key().to_hex(),
        HELPER_ID.to_owned(),
    );
    assert_eq!(caller.signal().await, paired);
    assert_eq!(caller.state().await.unwrap(), paired);
    desktop.mdns.until((1, 1)).await;
    assert!(other.heard_nothing().await);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unverified_matrix_id_is_not_reported() {
    let desktop = Desktop::start().await;
    desktop.fake.verified.store(false, Ordering::SeqCst);
    let mut caller = desktop.client().await;
    let (code, _) = caller.start().await.unwrap();
    let (helper, _) = pair_with(&desktop.mdns, &code).await.unwrap();
    let key = helper.verifying_key().to_hex();
    assert_eq!(caller.signal().await, ("paired".into(), key, String::new()));
}

#[tokio::test(flavor = "multi_thread")]
async fn start_without_an_account_fails_and_announces_nothing() {
    let desktop = Desktop::start().await;
    desktop.fake.account.store(false, Ordering::SeqCst);
    let caller = desktop.client().await;
    let refused = caller.start().await.unwrap_err();
    assert!(refused.starts_with(&error("NoAccount")), "{refused}");
    assert!(refused.contains("Matrix account"), "{refused}");
    assert_eq!(desktop.mdns.counts(), (0, 0));
    // Nothing is left waiting.
    desktop.fake.account.store(true, Ordering::SeqCst);
    caller.start().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn start_without_a_local_address_fails_and_announces_nothing() {
    let desktop = Desktop::with(Vec::new()).await;
    let caller = desktop.client().await;
    let refused = caller.start().await.unwrap_err();
    assert!(refused.starts_with(&error("NoNetwork")), "{refused}");
    assert_eq!(desktop.mdns.counts(), (0, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_invitation_is_refused_while_one_waits() {
    let desktop = Desktop::start().await;
    let caller = desktop.client().await;
    let other = desktop.client().await;
    caller.start().await.unwrap();
    for client in [&caller, &other] {
        let refused = client.start().await.unwrap_err();
        assert!(refused.starts_with(&error("Busy")), "{refused}");
    }
    assert_eq!(desktop.mdns.counts(), (1, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn another_connection_cannot_cancel_or_read_the_invitation() {
    let desktop = Desktop::start().await;
    let mut caller = desktop.client().await;
    let mut other = desktop.client().await;
    let (code, _) = caller.start().await.unwrap();
    let refusals = [
        other.cancel().await.unwrap_err(),
        other.state().await.unwrap_err(),
        other.start().await.unwrap_err(),
    ];
    for refused in &refusals {
        assert!(!refused.contains(&code), "the code is in an error");
    }
    assert!(refusals[0].starts_with(&error("AccessDenied")));
    assert!(refusals[1].starts_with(&error("AccessDenied")));
    assert_eq!(desktop.mdns.counts(), (1, 0));

    caller.cancel().await.unwrap();
    assert_eq!(caller.signal().await, state("cancelled"));
    assert_eq!(caller.state().await.unwrap(), state("cancelled"));
    assert_eq!(desktop.mdns.counts(), (1, 1));
    assert!(other.heard_nothing().await);
    // The invitation is over, so another may start.
    other.start().await.unwrap();
    assert!(caller.state().await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_caller_that_leaves_the_bus_ends_its_invitation() {
    let desktop = Desktop::start().await;
    let caller = desktop.client().await;
    caller.start().await.unwrap();
    caller.connection.close().await.unwrap();
    desktop.mdns.until((1, 1)).await;
    // The place is freed just after the announcement stops.
    let next = desktop.client().await;
    timeout(WAIT, async {
        while next.start().await.is_err() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_service_stopping_ends_the_invitation() {
    let mut desktop = Desktop::start().await;
    let caller = desktop.client().await;
    caller.start().await.unwrap();
    desktop.bus.0.kill().unwrap();
    timeout(WAIT, &mut desktop.service)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(desktop.mdns.counts(), (1, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_signing_failure_claims_nothing() {
    let desktop = Desktop::start().await;
    desktop.fake.signs.store(false, Ordering::SeqCst);
    let mut caller = desktop.client().await;
    let (code, _) = caller.start().await.unwrap();
    pair_with(&desktop.mdns, &code).await.unwrap_err();
    assert_eq!(caller.state().await.unwrap(), state("waiting"));
    assert!(caller.heard_nothing().await);
    // The code was not used up.
    desktop.fake.signs.store(true, Ordering::SeqCst);
    pair_with(&desktop.mdns, &code).await.unwrap();
}
