//! The service on a private bus, with a stand-in for `org.tunaos.Identity1`
//! and one for mDNS. Pairing is over loopback: no multicast is used, so these
//! tests show nothing about what reaches a network.

use std::io::{BufRead, BufReader};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::address_lookup::{EndpointData, EndpointInfo, UserData};
use iroh::{EndpointAddr, PublicKey, TransportAddr};
use iroh_mdns_address_lookup::DiscoveryEvent;
use n0_future::StreamExt;
use p2panda_core::{Signature, SigningKey, VerifyingKey};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tuna_assist::{Invitation, InvitationCode, Paired, Role, SigningRequest};
use zbus::{MatchRule, MessageStream};

use super::*;
use crate::{
    label, pair, FoundHost, HostError, HostEvent, HostList, IdentitySigner, LanBrowser,
    PairingHost, SignError, Subnet,
};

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
    /// While it is locked, a signature is not answered.
    hold: Arc<tokio::sync::Mutex<()>>,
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
        drop(self.hold.lock().await);
        let role = [Role::Host, Role::Helper]
            .into_iter()
            .find(|r| r.as_str() == role)
            .expect("a known role");
        let request = SigningRequest {
            role,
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
    /// The events of the latest browser, and how often one started and
    /// stopped.
    events: Arc<Mutex<Option<mpsc::UnboundedSender<DiscoveryEvent>>>>,
    browsing: Arc<AtomicUsize>,
    browsed: Arc<AtomicUsize>,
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
        let browser = self.clone();
        Lan {
            browse: Box::new(move |subnets| {
                let (send, mut events) = mpsc::unbounded_channel();
                *browser.events.lock().unwrap() = Some(send);
                browser.browsing.fetch_add(1, Ordering::SeqCst);
                let stops = Stops(Arc::clone(&browser.browsed));
                let events = n0_future::stream::poll_fn(move |context| {
                    let _ = &stops;
                    events.poll_recv(context)
                });
                let browser = LanBrowser::with_events(subnets, Box::new(events));
                Box::pin(async move { Ok(browser) })
            }),
            addresses: Box::new(move || addresses.clone()),
            announce: Box::new(move |endpoint, invitation| {
                *mdns.published.lock().unwrap() =
                    Some((invitation, endpoint.id(), endpoint.bound_sockets()));
                mdns.started.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(Stops(Arc::clone(&mdns.stopped))))
            }),
        }
    }

    /// How many browsers were started and dropped.
    fn browsers(&self) -> (usize, usize) {
        (
            self.browsing.load(Ordering::SeqCst),
            self.browsed.load(Ordering::SeqCst),
        )
    }

    async fn until_browsers(&self, counts: (usize, usize)) {
        timeout(WAIT, async {
            while self.browsers() != counts {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    fn discover(&self, event: DiscoveryEvent) {
        let events = self.events.lock().unwrap();
        events.as_ref().unwrap().send(event).unwrap();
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
            hold: Arc::default(),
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
        self.call_with(method, &()).await
    }

    async fn call_with<B, R>(&self, method: &str, body: &B) -> Result<R, String>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
        R: serde::de::DeserializeOwned + zbus::zvariant::Type,
    {
        let reply = self
            .connection
            .call_method(Some(BUS_NAME), OBJECT_PATH, Some(INTERFACE), method, body)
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

    async fn browse(&self) -> Result<(), String> {
        self.call("StartBrowsing").await
    }

    async fn stop_browsing(&self) -> Result<(), String> {
        self.call("StopBrowsing").await
    }

    async fn hosts(&self) -> Result<Vec<Listed>, String> {
        self.call("ListHosts").await
    }

    /// The host's key and its Matrix ID.
    async fn pair(&self, id: &str, code: &str) -> Result<(String, String), String> {
        self.call_with("Pair", &(id, code)).await
    }

    async fn hosts_changed(&mut self) -> Vec<Listed> {
        let message = timeout(WAIT, self.signals.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(message.header().member().unwrap().as_str(), "HostsChanged");
        message.body().deserialize().unwrap()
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

/// A host's id, label and contested flag.
type Listed = (String, String, bool);

fn announcement(invitation: [u8; 16], key: PublicKey, sockets: &[SocketAddr]) -> DiscoveryEvent {
    let mut data = EndpointData::from_iter(sockets.iter().copied().map(TransportAddr::Ip));
    let text = format!("{:032x}", u128::from_be_bytes(invitation));
    data.set_user_data(Some(text.parse::<UserData>().unwrap()));
    DiscoveryEvent::Discovered {
        endpoint_info: EndpointInfo::from_parts(key, data),
        last_updated: None,
    }
}

/// Another machine's waiting invitation, on loopback.
struct Hosting {
    key: SigningKey,
    code: String,
    invitation: [u8; 16],
    endpoint: PublicKey,
    sockets: Vec<SocketAddr>,
    /// How many runs helpers have started.
    runs: Arc<AtomicUsize>,
    waiting: JoinHandle<Result<Paired, HostError>>,
}

impl Hosting {
    async fn start() -> Self {
        let key = SigningKey::generate();
        let now = Instant::now();
        let mut invitation = Invitation::new(key.verifying_key(), now).unwrap();
        let id = invitation.id();
        let code = invitation.code(now).unwrap().reveal().to_string();
        let host = PairingHost::bind_on(invitation, Helper(key.clone()), &[loopback()])
            .await
            .unwrap();
        let endpoint = PublicKey::from_bytes(&host.endpoint_key()).unwrap();
        let sockets = host.sockets();
        let runs = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&runs);
        let waiting = tokio::spawn(host.run(move |event| {
            if matches!(event, HostEvent::Started { .. }) {
                counted.fetch_add(1, Ordering::SeqCst);
            }
        }));
        Self {
            key,
            code,
            invitation: id,
            endpoint,
            sockets,
            runs,
            waiting,
        }
    }

    fn announcement(&self) -> DiscoveryEvent {
        announcement(self.invitation, self.endpoint, &self.sockets)
    }

    fn listed(&self, contested: bool) -> Listed {
        let key = self.endpoint.as_bytes();
        let id = key.iter().map(|byte| format!("{byte:02x}")).collect();
        (id, label(self.invitation, *key), contested)
    }

    /// A code that is well formed and not this one.
    fn wrong_code(&self) -> String {
        let first = if self.code.starts_with('0') { "1" } else { "0" };
        format!("{first}{}", &self.code[1..])
    }

    /// Runs started, once any late one has had time to arrive.
    async fn runs(&self) -> usize {
        tokio::time::sleep(Duration::from_millis(500)).await;
        self.runs.load(Ordering::SeqCst)
    }
}

/// A service that browses for `client` and has found `host`.
async fn looking(client: &mut Client, desktop: &Desktop, host: &Hosting) -> Listed {
    client.browse().await.unwrap();
    desktop.mdns.discover(host.announcement());
    let listed = host.listed(false);
    assert_eq!(client.hosts_changed().await, std::slice::from_ref(&listed));
    listed
}

#[tokio::test(flavor = "multi_thread")]
async fn a_helper_pairs_with_the_host_the_person_chose() {
    let desktop = Desktop::start().await;
    let mut caller = desktop.client().await;
    let mut other = desktop.client().await;
    let host = Hosting::start().await;
    let (id, ..) = looking(&mut caller, &desktop, &host).await;
    assert_eq!(caller.hosts().await.unwrap(), [host.listed(false)]);
    // One host is listed, and the service leaves the choice to the person.
    assert_eq!(host.runs().await, 0);

    let paired = caller.pair(&id, &host.code).await.unwrap();
    assert_eq!(
        paired,
        (host.key.verifying_key().to_hex(), HELPER_ID.to_owned())
    );
    let helper = timeout(WAIT, host.waiting).await.unwrap().unwrap().unwrap();
    assert_eq!(helper.peer(), desktop.fake.key.verifying_key());
    assert!(other.heard_nothing().await);
    // The helper never announces.
    assert_eq!(desktop.mdns.counts(), (0, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_code_fails_after_exactly_one_run() {
    let desktop = Desktop::start().await;
    let mut caller = desktop.client().await;
    let host = Hosting::start().await;
    let (id, ..) = looking(&mut caller, &desktop, &host).await;
    let wrong = host.wrong_code();
    let refused = caller.pair(&id, &wrong).await.unwrap_err();
    assert_eq!(
        refused,
        format!("{}the pairing did not succeed", error("Failed"))
    );
    assert_eq!(host.runs().await, 1);
    // The person may try again, with the code typed again.
    caller.pair(&id, &host.code).await.unwrap();
    assert_eq!(host.runs().await, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_id_or_a_malformed_code_starts_no_run() {
    let desktop = Desktop::start().await;
    let mut caller = desktop.client().await;
    let host = Hosting::start().await;
    let (id, ..) = looking(&mut caller, &desktop, &host).await;
    let unknown = "0".repeat(64);
    let refused = caller.pair(&unknown, &host.code).await.unwrap_err();
    assert!(refused.starts_with(&error("UnknownHost")), "{refused}");
    assert!(!refused.contains(&host.code), "the code is in an error");
    let short = &host.code[..host.code.len() - 1];
    let refused = caller.pair(&id, short).await.unwrap_err();
    assert!(refused.starts_with(&error("InvalidCode")), "{refused}");
    assert!(!refused.contains(short), "the code is in an error");
    assert_eq!(host.runs().await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn another_connection_cannot_browse_list_or_pair() {
    let desktop = Desktop::start().await;
    let mut caller = desktop.client().await;
    let mut other = desktop.client().await;
    let host = Hosting::start().await;
    let (id, ..) = looking(&mut caller, &desktop, &host).await;
    for client in [&caller, &other] {
        let refused = client.browse().await.unwrap_err();
        assert!(refused.starts_with(&error("Busy")), "{refused}");
    }
    let refusals = [
        other.hosts().await.unwrap_err(),
        other.stop_browsing().await.unwrap_err(),
        other.pair(&id, &host.code).await.unwrap_err(),
    ];
    for refused in &refusals {
        assert!(refused.starts_with(&error("AccessDenied")), "{refused}");
    }
    assert_eq!(host.runs().await, 0);
    assert!(other.heard_nothing().await);
    assert_eq!(desktop.mdns.browsers(), (1, 0));

    caller.stop_browsing().await.unwrap();
    assert_eq!(desktop.mdns.browsers(), (1, 1));
    assert!(caller.hosts().await.is_err());
    other.browse().await.unwrap();
    // A new search starts from an empty list.
    assert_eq!(other.hosts().await.unwrap(), []);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_caller_that_leaves_the_bus_ends_browsing() {
    let desktop = Desktop::start().await;
    let caller = desktop.client().await;
    caller.browse().await.unwrap();
    caller.connection.close().await.unwrap();
    desktop.mdns.until_browsers((1, 1)).await;
    let next = desktop.client().await;
    timeout(WAIT, async {
        while next.browse().await.is_err() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_service_stopping_ends_browsing() {
    let mut desktop = Desktop::start().await;
    let caller = desktop.client().await;
    caller.browse().await.unwrap();
    desktop.bus.0.kill().unwrap();
    timeout(WAIT, &mut desktop.service)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(desktop.mdns.browsers(), (1, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_contested_host_is_reported_as_contested() {
    let desktop = Desktop::start().await;
    let mut caller = desktop.client().await;
    let host = Hosting::start().await;
    looking(&mut caller, &desktop, &host).await;
    let copy = iroh::SecretKey::generate().public();
    let event = announcement(host.invitation, copy, &host.sockets);
    desktop.mdns.discover(event);
    let listed = caller.hosts_changed().await;
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0], host.listed(true));
    assert!(listed[1].2, "the copy is warned about too");
    assert_eq!(caller.hosts().await.unwrap(), listed);
}

#[tokio::test(flavor = "multi_thread")]
async fn one_pairing_runs_at_a_time_and_stopping_ends_it() {
    let desktop = Desktop::start().await;
    let mut caller = desktop.client().await;
    let host = Hosting::start().await;
    let (id, ..) = looking(&mut caller, &desktop, &host).await;
    let held = desktop.fake.hold.lock().await;
    let first = caller.pair(&id, &host.code);
    let meanwhile = async {
        timeout(WAIT, async {
            while host.runs.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let refused = caller.pair(&id, &host.code).await.unwrap_err();
        assert!(refused.starts_with(&error("Busy")), "{refused}");
        caller.stop_browsing().await.unwrap();
    };
    let (first, ()) = tokio::join!(first, meanwhile);
    let ended = first.unwrap_err();
    assert!(ended.starts_with(&error("Failed")), "{ended}");
    drop(held);
    assert_eq!(host.runs().await, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn browsing_without_an_account_or_a_local_network_is_refused() {
    let desktop = Desktop::start().await;
    desktop.fake.account.store(false, Ordering::SeqCst);
    let caller = desktop.client().await;
    let refused = caller.browse().await.unwrap_err();
    assert!(refused.starts_with(&error("NoAccount")), "{refused}");
    assert_eq!(desktop.mdns.browsers(), (0, 0));
    // Nothing is left in use.
    desktop.fake.account.store(true, Ordering::SeqCst);
    caller.browse().await.unwrap();

    let offline = Desktop::with(Vec::new()).await;
    let caller = offline.client().await;
    let refused = caller.browse().await.unwrap_err();
    assert!(refused.starts_with(&error("NoNetwork")), "{refused}");
    assert_eq!(offline.mdns.browsers(), (0, 0));
}
