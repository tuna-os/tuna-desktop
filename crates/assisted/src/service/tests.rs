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
use tuna_assist::{Invitation, InvitationCode, Paired, PairingError, Role, SigningRequest};
use zbus::{MatchRule, MessageStream};

use super::*;
use crate::session::Notice;
use crate::{
    label, pair_session, FoundHost, HostError, HostEvent, HostList, IdentitySigner, LanBrowser,
    PairingHost, RunError, SignError, Subnet,
};

mod control;
mod eis_server;
mod frames;
mod input;
mod screen;

use screen::{Desk, Portal, Video};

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
    /// While it is locked, a key is not resolved.
    hold_resolve: Arc<tokio::sync::Mutex<()>>,
    signed: Arc<AtomicUsize>,
    resolving: Arc<AtomicUsize>,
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

    async fn resolve_identity_key(&self, _key: String) -> (String, bool) {
        self.resolving.fetch_add(1, Ordering::SeqCst);
        drop(self.hold_resolve.lock().await);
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
        self.signed.fetch_add(1, Ordering::SeqCst);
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
            answer: ANSWER,
            control_answer: CONTROL_ANSWER,
            control_cooldown: CONTROL_COOLDOWN,
            timing: Timing::default(),
            screen_bus: Arc::new(|| Box::pin(zbus::Connection::session())),
            source: Video::default().source(),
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

/// The helper's key, the host's, and the session, which ends when dropped.
async fn pair_with(
    mdns: &Mdns,
    code: &str,
) -> Result<(SigningKey, VerifyingKey, Session), RunError> {
    pair_from(Ipv4Addr::LOCALHOST, mdns, code).await
}

/// [`pair_with`], the helper bound on `address`.
async fn pair_from(
    address: Ipv4Addr,
    mdns: &Mdns,
    code: &str,
) -> Result<(SigningKey, VerifyingKey, Session), RunError> {
    let key = SigningKey::generate();
    let (host, _) = mdns.found();
    let code: InvitationCode = code.parse().unwrap();
    let bind = SocketAddr::new(IpAddr::V4(address), 0);
    let signer = Helper(key.clone());
    let timing = Timing::default();
    let (paired, session) = pair_session(&host, code, &signer, Some(bind), timing).await?;
    Ok((key, paired.peer(), session))
}

struct Desktop {
    bus: Process,
    address: String,
    fake: Fake,
    mdns: Mdns,
    service: JoinHandle<Result<(), ServeError>>,
    /// The stand-ins for the ScreenCast portal and the screen saver.
    portal: Portal,
    saver: Desk,
    /// The stand-in for `pipewiresrc`.
    video: Video,
    /// Whether the next screen connection fails.
    bus_fails: Arc<AtomicBool>,
    /// The service's own connection, which owns its name.
    served: zbus::Connection,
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
        Self::made(addresses, ANSWER).await
    }

    /// One that waits only `answer` for the host's person.
    async fn answering(answer: Duration) -> Self {
        Self::made(vec![loopback()], answer).await
    }

    async fn made(addresses: Vec<Subnet>, answer: Duration) -> Self {
        Self::timed(addresses, answer, Timing::default()).await
    }

    async fn timed(addresses: Vec<Subnet>, answer: Duration, timing: Timing) -> Self {
        Self::configured(addresses, answer, CONTROL_ANSWER, CONTROL_COOLDOWN, timing).await
    }

    async fn controlling(control_answer: Duration, control_cooldown: Duration) -> Self {
        Self::configured(
            vec![loopback()],
            ANSWER,
            control_answer,
            control_cooldown,
            Timing::default(),
        )
        .await
    }

    async fn configured(
        addresses: Vec<Subnet>,
        answer: Duration,
        control_answer: Duration,
        control_cooldown: Duration,
        timing: Timing,
    ) -> Self {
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
            hold_resolve: Arc::default(),
            signed: Arc::default(),
            resolving: Arc::default(),
        };
        let identity = zbus::connection::Builder::address(address.as_str())
            .name("org.tunaos.Identity1")
            .serve_at("/org/tunaos/Identity1", fake.clone())
            .build()
            .await
            .unwrap();
        let mdns = Mdns::default();
        let portal = Portal::start(&address).await;
        let saver = Desk::start(&address).await;
        let service = connect(&address).await;
        let mut lan = mdns.lan(addresses);
        let bus_address = address.clone();
        let bus_fails: Arc<AtomicBool> = Arc::default();
        let failing = Arc::clone(&bus_fails);
        lan.screen_bus = Arc::new(move || {
            let address = bus_address.clone();
            let fails = failing.swap(false, Ordering::SeqCst);
            Box::pin(async move {
                if fails {
                    return Err(zbus::Error::InvalidReply);
                }
                zbus::connection::Builder::address(address.as_str())
                    .build()
                    .await
            })
        });
        let video = Video::default();
        lan.source = video.source();
        lan.answer = answer;
        lan.control_answer = control_answer;
        lan.control_cooldown = control_cooldown;
        lan.timing = timing;
        let served = service.clone();
        let service = tokio::spawn(serve_on(service, lan));
        let desktop = Self {
            bus: Process(bus),
            address,
            fake,
            mdns,
            service,
            portal,
            saver,
            video,
            bus_fails,
            served,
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

    /// Until `host` is listed for this searching client.
    async fn hosts_changed_after(&self, desktop: &Desktop, host: &Hosting) {
        desktop.mdns.discover(host.announcement());
        timeout(WAIT, async {
            while self.hosts().await.unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    async fn signal(&mut self) -> State {
        let message = timeout(WAIT, self.signals.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        message.body().deserialize().unwrap()
    }

    async fn allow(&self) -> Result<(), String> {
        self.call("Allow").await
    }

    async fn refuse(&self) -> Result<(), String> {
        self.call("Refuse").await
    }

    async fn end(&self) -> Result<(), String> {
        self.call("End").await
    }

    async fn request_control(&self) -> Result<(), String> {
        self.call("RequestControl").await
    }

    async fn answer_control(&self, allow: bool) -> Result<(), String> {
        self.call_with("AnswerControl", &(allow,)).await
    }

    async fn stop_control(&self) -> Result<(), String> {
        self.call("StopControl").await
    }

    async fn control_changed(&mut self) -> (String, String) {
        let message = timeout(WAIT, self.signals.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            message.header().member().unwrap().as_str(),
            "ControlChanged"
        );
        message.body().deserialize().unwrap()
    }

    /// The side and the reason of `SessionEnded`.
    async fn session_ended(&mut self) -> (String, String) {
        let message = timeout(WAIT, self.signals.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(message.header().member().unwrap().as_str(), "SessionEnded");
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

    let (helper, host, _session) = pair_with(&desktop.mdns, &code).await.unwrap();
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
    let (helper, _, _session) = pair_with(&desktop.mdns, &code).await.unwrap();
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

/// What a side is told when the other one refuses the run.
fn refusal() -> RunError {
    RunError::Pairing(PairingError::Refused)
}

/// A signer that answers only while `hold` is free.
struct Held {
    key: Helper,
    hold: Arc<tokio::sync::Mutex<()>>,
    signing: Arc<AtomicUsize>,
}

impl IdentitySigner for Held {
    fn identity(&self) -> VerifyingKey {
        self.key.identity()
    }

    async fn sign(&self, request: &SigningRequest) -> Result<Signature, SignError> {
        self.signing.fetch_add(1, Ordering::SeqCst);
        drop(self.hold.lock().await);
        self.key.sign(request).await
    }
}

/// Well under `RUN_LIMIT`, after which a run ends by itself.
const PROMPT: Duration = Duration::from_secs(5);

async fn until(count: &AtomicUsize, wanted: usize) {
    timeout(PROMPT, async {
        while count.load(Ordering::SeqCst) < wanted {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the count did not reach {wanted} in time"));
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
    /// How many runs the helper's refusal ended.
    refused: Arc<AtomicUsize>,
    /// While it is locked, this host does not sign.
    hold: Arc<tokio::sync::Mutex<()>>,
    signing: Arc<AtomicUsize>,
    waiting: JoinHandle<Result<(Paired, Session), HostError>>,
}

impl Hosting {
    async fn start() -> Self {
        let key = SigningKey::generate();
        let now = Instant::now();
        let mut invitation = Invitation::new(key.verifying_key(), now).unwrap();
        let id = invitation.id();
        let code = invitation.code(now).unwrap().reveal().to_string();
        let hold: Arc<tokio::sync::Mutex<()>> = Arc::default();
        let signing = Arc::new(AtomicUsize::new(0));
        let signer = Held {
            key: Helper(key.clone()),
            hold: Arc::clone(&hold),
            signing: Arc::clone(&signing),
        };
        let host = PairingHost::bind_on(invitation, signer, &[loopback()])
            .await
            .unwrap();
        let endpoint = PublicKey::from_bytes(&host.endpoint_key()).unwrap();
        let sockets = host.sockets();
        let runs = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&runs);
        let refused = Arc::new(AtomicUsize::new(0));
        let refusals = Arc::clone(&refused);
        let waiting = tokio::spawn(
            host.run_session(Timing::default(), move |event| match event {
                HostEvent::Started { .. } => {
                    counted.fetch_add(1, Ordering::SeqCst);
                }
                HostEvent::Failed(error) if error == refusal() => {
                    refusals.fetch_add(1, Ordering::SeqCst);
                }
                HostEvent::Failed(_) => {}
            }),
        );
        Self {
            key,
            code,
            invitation: id,
            endpoint,
            sockets,
            runs,
            refused,
            hold,
            signing,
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
    let (helper, _session) = timeout(WAIT, host.waiting).await.unwrap().unwrap().unwrap();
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
    let _held = desktop.fake.hold.lock().await;
    let first = caller.pair(&id, &host.code);
    let meanwhile = async {
        until(&desktop.fake.signed, 1).await;
        let refused = caller.pair(&id, &host.code).await.unwrap_err();
        assert!(refused.starts_with(&error("Busy")), "{refused}");
        caller.stop_browsing().await.unwrap();
        // The host was told before the search was reported stopped.
        until(&host.refused, 1).await;
    };
    let (first, ()) = timeout(PROMPT, async { tokio::join!(first, meanwhile) })
        .await
        .expect("stopping ends the run");
    let stopped = format!("{}the pairing was stopped", error("Failed"));
    assert_eq!(first.unwrap_err(), stopped);
    assert_eq!(host.runs().await, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_caller_that_leaves_the_bus_ends_its_pairing() {
    let desktop = Desktop::start().await;
    let mut caller = desktop.client().await;
    let host = Hosting::start().await;
    let (id, ..) = looking(&mut caller, &desktop, &host).await;
    let _held = desktop.fake.hold.lock().await;
    let leaving = caller.connection.clone();
    let code = host.code.clone();
    let pairing = tokio::spawn(async move {
        let body = (id.as_str(), code.as_str());
        let destination = Some(BUS_NAME);
        leaving
            .call_method(destination, OBJECT_PATH, Some(INTERFACE), "Pair", &body)
            .await
            .map(drop)
    });
    until(&desktop.fake.signed, 1).await;
    caller.connection.close().await.unwrap();
    until(&host.refused, 1).await;
    pairing.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_service_stopping_ends_its_pairing() {
    let mut desktop = Desktop::start().await;
    let mut caller = desktop.client().await;
    let host = Hosting::start().await;
    let (id, ..) = looking(&mut caller, &desktop, &host).await;
    let held = desktop.fake.hold.clone();
    let _held = held.lock().await;
    let pairing = caller.pair(&id, &host.code);
    tokio::pin!(pairing);
    tokio::select! {
        _ = &mut pairing => panic!("the signature is held"),
        () = until(&desktop.fake.signed, 1) => {}
    }
    desktop.bus.0.kill().unwrap();
    timeout(PROMPT, &mut desktop.service)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    until(&host.refused, 1).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_while_the_host_signs_still_reports_the_pairing() {
    let desktop = Desktop::start().await;
    let mut caller = desktop.client().await;
    let host = Hosting::start().await;
    let (id, ..) = looking(&mut caller, &desktop, &host).await;
    let held = host.hold.lock().await;
    let pairing = caller.pair(&id, &host.code);
    let meanwhile = async {
        // The helper has sent all it sends: the host may claim.
        until(&host.signing, 1).await;
        let stop = caller.stop_browsing();
        tokio::pin!(stop);
        let early = timeout(Duration::from_millis(500), &mut stop).await;
        assert!(early.is_err(), "the run is still waited for");
        // Others are not kept waiting with it, and cannot pair yet.
        let other = desktop.client().await;
        timeout(Duration::from_secs(1), other.browse())
            .await
            .expect("the service still answers")
            .unwrap();
        other.hosts_changed_after(&desktop, &host).await;
        let refused = other.pair(&host.listed(false).0, &host.code).await;
        let refused = refused.unwrap_err();
        assert!(refused.starts_with(&error("Busy")), "{refused}");
        drop(held);
        stop.await.unwrap();
    };
    let (paired, ()) = timeout(PROMPT, async { tokio::join!(pairing, meanwhile) })
        .await
        .unwrap();
    assert_eq!(paired.unwrap().0, host.key.verifying_key().to_hex());
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_after_the_claim_still_reports_the_pairing() {
    let desktop = Desktop::start().await;
    let mut caller = desktop.client().await;
    let host = Hosting::start().await;
    let (id, ..) = looking(&mut caller, &desktop, &host).await;
    let _held = desktop.fake.hold_resolve.lock().await;
    let pairing = caller.pair(&id, &host.code);
    let meanwhile = async {
        until(&desktop.fake.resolving, 1).await;
        caller.stop_browsing().await.unwrap();
    };
    let (paired, ()) = timeout(PROMPT, async { tokio::join!(pairing, meanwhile) })
        .await
        .expect("the lookup is cut short");
    let peer = host.key.verifying_key().to_hex();
    assert_eq!(paired.unwrap(), (peer, String::new()));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_service_stopping_waits_for_a_run_the_host_may_claim() {
    let mut desktop = Desktop::start().await;
    let mut caller = desktop.client().await;
    let host = Hosting::start().await;
    let (id, ..) = looking(&mut caller, &desktop, &host).await;
    let held = host.hold.lock().await;
    let pairing = caller.pair(&id, &host.code);
    tokio::pin!(pairing);
    tokio::select! {
        _ = &mut pairing => panic!("the signature is held"),
        () = until(&host.signing, 1) => {}
    }
    desktop.bus.0.kill().unwrap();
    let early = timeout(Duration::from_millis(500), &mut desktop.service).await;
    assert!(early.is_err(), "the service left the run behind");
    drop(held);
    timeout(PROMPT, &mut desktop.service)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    timeout(PROMPT, host.waiting)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

/// A helper stuck in a run with the service, which is signing.
async fn stuck(desktop: &Desktop, code: &str) -> JoinHandle<Result<(), RunError>> {
    let (mdns, code) = (desktop.mdns.clone(), code.to_owned());
    let run = tokio::spawn(async move { pair_with(&mdns, &code).await.map(drop) });
    until(&desktop.fake.signed, 1).await;
    run
}

async fn refused(run: JoinHandle<Result<(), RunError>>) {
    let ended = timeout(PROMPT, run).await.expect("the run ends").unwrap();
    assert_eq!(ended.unwrap_err(), refusal());
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_refuses_a_helper_in_a_run() {
    let desktop = Desktop::start().await;
    let caller = desktop.client().await;
    let (code, _) = caller.start().await.unwrap();
    let _held = desktop.fake.hold.lock().await;
    let run = stuck(&desktop, &code).await;
    caller.cancel().await.unwrap();
    refused(run).await;
    assert_eq!(caller.state().await.unwrap(), state("cancelled"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_caller_that_leaves_refuses_a_helper_in_a_run() {
    let desktop = Desktop::start().await;
    let caller = desktop.client().await;
    let (code, _) = caller.start().await.unwrap();
    let _held = desktop.fake.hold.lock().await;
    let run = stuck(&desktop, &code).await;
    caller.connection.close().await.unwrap();
    refused(run).await;
    desktop.mdns.until((1, 1)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_service_stopping_refuses_a_helper_in_a_run() {
    let mut desktop = Desktop::start().await;
    let caller = desktop.client().await;
    let (code, _) = caller.start().await.unwrap();
    let held = desktop.fake.hold.clone();
    let _held = held.lock().await;
    let run = stuck(&desktop, &code).await;
    desktop.bus.0.kill().unwrap();
    timeout(PROMPT, &mut desktop.service)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    refused(run).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_after_a_claim_keeps_the_pairing() {
    let desktop = Desktop::start().await;
    let mut caller = desktop.client().await;
    let (code, _) = caller.start().await.unwrap();
    let held = desktop.fake.hold_resolve.lock().await;
    let (helper, _, _session) = pair_with(&desktop.mdns, &code).await.unwrap();
    until(&desktop.fake.resolving, 1).await;
    timeout(PROMPT, caller.cancel()).await.unwrap().unwrap();
    drop(held);
    let paired = (
        "paired".to_owned(),
        helper.verifying_key().to_hex(),
        HELPER_ID.to_owned(),
    );
    assert_eq!(caller.signal().await, paired);
    assert_eq!(caller.state().await.unwrap(), paired);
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

fn only(last: u8) -> Subnet {
    Subnet::new(Ipv4Addr::new(127, 0, 0, last).into(), 32)
}

/// A container bridge that both machines have sorts before the network they
/// share, so one address is not enough.
#[tokio::test(flavor = "multi_thread")]
async fn a_helper_listens_on_every_subnet_it_shares_with_the_host_and_nowhere_else() {
    let local = [only(1), only(2), only(3)];
    let mut list = HostList::new(local.to_vec());
    let announced = [1, 2].map(|last| TransportAddr::Ip(([127, 0, 0, last], 4000).into()));
    let key = iroh::SecretKey::generate().public();
    list.add([1; 16], &EndpointAddr::from_parts(key, announced));
    let (subnets, endpoint) = helper_endpoint(&list.hosts()[0], &local).unwrap();
    assert_eq!(subnets, [only(1), only(2)]);
    let endpoint = endpoint.await.unwrap();
    let mut bound: Vec<_> = endpoint.bound_sockets().iter().map(|s| s.ip()).collect();
    bound.sort();
    assert_eq!(bound, [only(1).address(), only(2).address()]);
    endpoint.close().await;
    assert!(helper_endpoint(&list.hosts()[0], &[only(3)]).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_helper_pairs_when_one_of_two_shared_addresses_does_not_answer() {
    let desktop = Desktop::with(vec![only(2), only(1)]).await;
    let mut caller = desktop.client().await;
    let host = Hosting::start().await;
    caller.browse().await.unwrap();
    let mut sockets = host.sockets.clone();
    sockets.push(SocketAddr::new(only(2).address(), sockets[0].port()));
    let event = announcement(host.invitation, host.endpoint, &sockets);
    desktop.mdns.discover(event);
    let (id, ..) = caller.hosts_changed().await.remove(0);
    caller.pair(&id, &host.code).await.unwrap();
}

/// How a session this side did not end was ended.
async fn ended(session: &mut Session) -> SessionEnd {
    timeout(PROMPT, async {
        loop {
            if let SessionEvent::Ended(end) = session.event().await {
                return end;
            }
        }
    })
    .await
    .expect("the session ends")
}

/// Panics if the session ends, or says anything, in the next `while_`.
async fn lasts(session: &mut Session, while_: Duration) {
    let event = timeout(while_, session.event()).await;
    assert!(event.is_err(), "{event:?}");
}

const BY_PEER: SessionEnd = SessionEnd::There(Cause::Stopped);

fn why(side: &str, reason: &str) -> (String, String) {
    (side.into(), reason.into())
}

/// An invitation of `caller`, claimed, and the helper's session with it.
async fn claimed(desktop: &Desktop, caller: &Client) -> (SigningKey, Session) {
    let (code, _) = caller.start().await.unwrap();
    let (helper, _, session) = pair_with(&desktop.mdns, &code).await.unwrap();
    (helper, session)
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_caller_that_invited_may_answer_and_end_the_session() {
    let desktop = Desktop::start().await;
    let mut caller = desktop.client().await;
    let mut other = desktop.client().await;
    let held = desktop.fake.hold_resolve.lock().await;
    let (helper, mut session) = claimed(&desktop, &caller).await;
    until(&desktop.fake.resolving, 1).await;

    // Claimed, and not yet reported.
    let early = caller.allow().await.unwrap_err();
    assert!(early.starts_with(&error("Failed")), "{early}");
    for refused in [other.allow().await, other.refuse().await, other.end().await] {
        let refused = refused.unwrap_err();
        assert!(refused.starts_with(&error("AccessDenied")), "{refused}");
    }
    drop(held);
    let peer = helper.verifying_key().to_hex();
    let paired = ("paired".to_owned(), peer.clone(), HELPER_ID.to_owned());
    assert_eq!(caller.signal().await, paired);

    caller.allow().await.unwrap();
    for again in [caller.allow().await, caller.refuse().await] {
        let again = again.unwrap_err();
        assert!(again.starts_with(&error("Failed")), "{again}");
    }
    // Granted: the helper is told it is viewing, and the session goes on.
    assert_eq!(session.event().await, SessionEvent::Viewing);
    lasts(&mut session, Duration::from_millis(500)).await;
    for client in [&caller, &other] {
        let busy = client.start().await.unwrap_err();
        assert!(busy.starts_with(&error("Busy")), "{busy}");
    }

    caller.end().await.unwrap();
    assert_eq!(ended(&mut session).await, BY_PEER);
    assert_eq!(caller.session_ended().await, why("host", "ended"));
    let over = ("ended".to_owned(), peer, HELPER_ID.to_owned());
    assert_eq!(caller.state().await.unwrap(), over);
    // Over already.
    caller.end().await.unwrap();
    assert!(caller.allow().await.is_err());
    assert!(other.heard_nothing().await);
    other.start().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn end_without_a_session_fails() {
    let desktop = Desktop::start().await;
    let caller = desktop.client().await;
    let denied = caller.end().await.unwrap_err();
    assert!(denied.starts_with(&error("AccessDenied")), "{denied}");
    caller.start().await.unwrap();
    for none in [
        caller.end().await,
        caller.allow().await,
        caller.refuse().await,
    ] {
        let none = none.unwrap_err();
        assert!(none.starts_with(&error("Failed")), "{none}");
    }
    assert_eq!(caller.state().await.unwrap(), state("waiting"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_ends_the_session_on_the_other_side() {
    let desktop = Desktop::start().await;
    let mut caller = desktop.client().await;
    // Refused while the Matrix ID is still looked for, which it cuts short.
    let _held = desktop.fake.hold_resolve.lock().await;
    let (helper, mut session) = claimed(&desktop, &caller).await;
    until(&desktop.fake.resolving, 1).await;
    timeout(PROMPT, caller.refuse()).await.unwrap().unwrap();
    assert_eq!(ended(&mut session).await, BY_PEER);
    let key = helper.verifying_key().to_hex();
    assert_eq!(caller.signal().await, ("paired".into(), key, String::new()));
    assert_eq!(caller.session_ended().await, why("host", "refused"));
    assert_eq!(caller.state().await.unwrap().0, "ended");
}

#[tokio::test(flavor = "multi_thread")]
async fn no_answer_ends_the_session_and_the_lookup_does_not_put_it_off() {
    let answer = Duration::from_secs(1);
    let desktop = Desktop::answering(answer).await;
    let mut caller = desktop.client().await;
    // Longer than the answer is waited for, and than the test's own wait.
    let _held = desktop.fake.hold_resolve.lock().await;
    let (_, mut session) = claimed(&desktop, &caller).await;
    let began = Instant::now();
    assert_eq!(ended(&mut session).await, BY_PEER);
    assert!(began.elapsed() < answer + Duration::from_secs(1));
    assert_eq!(caller.signal().await.0, "paired");
    assert_eq!(caller.session_ended().await, why("host", "no-answer"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_allowed_session_outlasts_the_answer_timeout() {
    let desktop = Desktop::answering(Duration::from_secs(2)).await;
    let mut caller = desktop.client().await;
    let (_, mut session) = claimed(&desktop, &caller).await;
    assert_eq!(caller.signal().await.0, "paired");
    caller.allow().await.unwrap();
    assert_eq!(session.event().await, SessionEvent::Viewing);
    lasts(&mut session, Duration::from_secs(3)).await;
    assert_eq!(caller.state().await.unwrap().0, "paired");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_caller_that_leaves_the_bus_ends_its_session() {
    let desktop = Desktop::start().await;
    let mut caller = desktop.client().await;
    let (_, mut session) = claimed(&desktop, &caller).await;
    assert_eq!(caller.signal().await.0, "paired");
    caller.connection.close().await.unwrap();
    assert_eq!(ended(&mut session).await, BY_PEER);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_service_stopping_ends_the_hosts_session() {
    let mut desktop = Desktop::start().await;
    let caller = desktop.client().await;
    // Also while the pairing is still to be reported.
    let held = desktop.fake.hold_resolve.clone();
    let _held = held.lock().await;
    let (_, mut session) = claimed(&desktop, &caller).await;
    until(&desktop.fake.resolving, 1).await;
    desktop.bus.0.kill().unwrap();
    timeout(PROMPT, &mut desktop.service)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(ended(&mut session).await, BY_PEER);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_helpers_end_is_told_to_the_host() {
    let desktop = Desktop::start().await;
    let mut caller = desktop.client().await;
    let (_, session) = claimed(&desktop, &caller).await;
    assert_eq!(caller.signal().await.0, "paired");
    session.end();
    assert_eq!(caller.session_ended().await, why("host", "ended-by-peer"));
    assert_eq!(caller.state().await.unwrap().0, "ended");
}

/// A service whose `client` has paired with `host`, and the host's session.
async fn helping(client: &mut Client, desktop: &Desktop, host: Hosting) -> (String, Session) {
    let (id, ..) = looking(client, desktop, &host).await;
    client.pair(&id, &host.code).await.unwrap();
    let (_, session) = timeout(WAIT, host.waiting).await.unwrap().unwrap().unwrap();
    (id, session)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_helper_with_no_viewer_takes_every_frame() {
    let desktop = Desktop::start().await;
    let mut client = desktop.client().await;
    let host = Hosting::start().await;
    let (_, session) = helping(&mut client, &desktop, host).await;
    assert!(session.send(Notice::Viewing));
    let frames = session.frame_sender().unwrap();
    // Far more than the stream's window, the queues and the send window hold.
    timeout(WAIT, async {
        for _ in 0..200 {
            loop {
                if let Some(place) = frames.reserve() {
                    assert!(place.send(vec![0; 64 * 1024]));
                    break;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
    })
    .await
    .expect("the helper takes them all");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_helper_that_paired_may_end_its_session() {
    let desktop = Desktop::start().await;
    let mut caller = desktop.client().await;
    let mut other = desktop.client().await;
    let host = Hosting::start().await;
    let code = host.code.clone();
    let (id, mut session) = helping(&mut caller, &desktop, host).await;
    let denied = other.end().await.unwrap_err();
    assert!(denied.starts_with(&error("AccessDenied")), "{denied}");
    lasts(&mut session, Duration::from_millis(500)).await;
    let busy = caller.pair(&id, &code).await.unwrap_err();
    assert!(busy.starts_with(&error("Busy")), "{busy}");
    // The answer is the host's to give.
    for refused in [caller.allow().await, caller.refuse().await] {
        let refused = refused.unwrap_err();
        assert!(refused.starts_with(&error("AccessDenied")), "{refused}");
    }

    caller.end().await.unwrap();
    assert_eq!(ended(&mut session).await, BY_PEER);
    assert_eq!(caller.session_ended().await, why("helper", "ended"));
    caller.end().await.unwrap();
    assert!(other.heard_nothing().await);
    // The search goes on, and may pair again.
    let next = Hosting::start().await;
    desktop.mdns.discover(next.announcement());
    let (next_id, ..) = next.listed(false);
    timeout(PROMPT, async {
        while !caller.hosts().await.unwrap().iter().any(|h| h.0 == next_id) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    caller.pair(&next_id, &next.code).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_the_search_ends_the_helpers_session() {
    let desktop = Desktop::start().await;
    let mut caller = desktop.client().await;
    let host = Hosting::start().await;
    let (_, mut session) = helping(&mut caller, &desktop, host).await;
    timeout(PROMPT, caller.stop_browsing())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ended(&mut session).await, BY_PEER);
    assert_eq!(caller.session_ended().await, why("helper", "ended"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_helper_that_leaves_the_bus_ends_its_session() {
    let desktop = Desktop::start().await;
    let mut caller = desktop.client().await;
    let host = Hosting::start().await;
    let (_, mut session) = helping(&mut caller, &desktop, host).await;
    caller.connection.close().await.unwrap();
    assert_eq!(ended(&mut session).await, BY_PEER);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_service_stopping_ends_the_helpers_session() {
    let mut desktop = Desktop::start().await;
    let mut caller = desktop.client().await;
    let host = Hosting::start().await;
    let (_, mut session) = helping(&mut caller, &desktop, host).await;
    desktop.bus.0.kill().unwrap();
    timeout(PROMPT, &mut desktop.service)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(ended(&mut session).await, BY_PEER);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_hosts_end_is_told_to_the_helper() {
    let desktop = Desktop::start().await;
    let mut caller = desktop.client().await;
    let host = Hosting::start().await;
    let (_, session) = helping(&mut caller, &desktop, host).await;
    session.end();
    assert_eq!(caller.session_ended().await, why("helper", "ended-by-peer"));
}

/// What the tests with their own values stand in for.
#[test]
fn the_installed_service_has_the_adrs_answer_time_and_session_timing() {
    let lan = Lan::installed();
    assert_eq!(lan.answer, Duration::from_secs(60));
    assert_eq!(lan.control_answer, Duration::from_secs(60));
    assert_eq!(lan.control_cooldown, Duration::from_secs(10));
    assert_eq!(lan.timing, Timing::default());
}

#[test]
fn control_state_machines_enforce_valid_transitions() {
    let (host, _host_rx) = HostControl::new();
    // Cannot answer or stop before a request arrives.
    assert!(host.begin_answer(true).is_err());
    assert!(host.begin_answer(false).is_err());
    assert!(host.begin_stop().is_none());
    assert!(!host.take_requested());
    assert!(!host.end_if_active());

    // Request -> Allow -> On -> Stop -> Off.
    host.set_phase(HostControlPhase::Requested);
    assert!(host.begin_stop().is_none());
    assert!(host.begin_answer(true).unwrap().is_none());
    // Duplicate answer or stop while Authorizing fails.
    assert!(host.begin_answer(false).is_err());
    assert!(host.begin_stop().is_none());
    host.set_phase(HostControlPhase::On);
    assert!(host.begin_stop().is_some());
    // Duplicate stop while Stopping fails.
    assert!(host.begin_stop().is_none());
    assert!(host.end_if_active());
    assert!(!host.end_if_active());

    // Timeout consumes Requested once.
    host.set_phase(HostControlPhase::Requested);
    assert!(host.take_requested());
    assert!(!host.take_requested());

    // Ended host control refuses everything.
    host.set_phase(HostControlPhase::Requested);
    host.mark_ended();
    assert!(host.begin_answer(true).is_err());
    assert!(!host.take_requested());

    let (helper, _helper_rx) = HelperControl::new();
    assert!(helper.begin_stop().is_none());
    assert!(helper.begin_request().is_ok());
    // Duplicate request while Requested fails; failure resets to Off.
    assert!(helper.begin_request().is_err());
    assert!(helper.begin_stop().is_none());
    helper.finish_request_failed();
    assert!(helper.begin_request().is_ok());
    helper.set_phase(HelperControlPhase::On);
    assert!(helper.begin_request().is_err());
    assert!(helper.begin_stop().is_some());
    assert!(helper.begin_stop().is_none());
    helper.mark_ended();
    assert!(helper.begin_request().is_err());
    assert!(helper.begin_stop().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn both_sides_give_their_sessions_the_services_timing() {
    let timing = Timing {
        lifetime: Duration::from_secs(2),
        ..Timing::default()
    };
    let desktop = Desktop::timed(vec![loopback()], ANSWER, timing).await;
    let mut caller = desktop.client().await;
    let (_, mut session) = claimed(&desktop, &caller).await;
    assert_eq!(caller.signal().await.0, "paired");
    assert_eq!(caller.session_ended().await, why("host", "lifetime"));
    let there = SessionEnd::There(Cause::Lifetime);
    assert_eq!(ended(&mut session).await, there);

    let mut helper = desktop.client().await;
    let host = Hosting::start().await;
    let (_, _session) = helping(&mut helper, &desktop, host).await;
    assert_eq!(helper.session_ended().await, why("helper", "lifetime"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_hosts_session_ends_on_a_path_outside_the_subnets_it_is_bound_on() {
    let desktop = Desktop::with(vec![only(1)]).await;
    let mut caller = desktop.client().await;
    let (code, _) = caller.start().await.unwrap();
    // The helper's address is outside the host's one subnet. The host may
    // close before its last message arrives, so the helper's result is open.
    let _helper = pair_from(Ipv4Addr::new(127, 0, 0, 2), &desktop.mdns, &code).await;
    assert_eq!(caller.signal().await.0, "paired");
    assert_eq!(caller.session_ended().await, why("host", "off-subnet"));
}

/// No path of the helper's can be put outside its subnets here, as it takes no
/// migration: this looks at what its session was given.
#[tokio::test(flavor = "multi_thread")]
async fn the_helpers_session_checks_the_subnets_it_is_bound_on() {
    let desktop = Desktop::start().await;
    let host = Hosting::start().await;
    let mut hosts = HostList::new(vec![loopback()]);
    let address = EndpointAddr::from_parts(
        host.endpoint,
        host.sockets.iter().copied().map(TransportAddr::Ip),
    );
    hosts.add(host.invitation, &address);
    // The host is on the first of these only.
    let shared = Shared {
        connection: desktop.served.clone(),
        runtime: Handle::current(),
        lan: desktop.mdns.lan(vec![only(1), only(3)]),
        slots: tokio::sync::Mutex::default(),
    };
    let found = hosts.hosts()[0].clone();
    let code = host.code.parse().unwrap();
    let (_say, mut said) = watch::channel(Say::Nothing);
    let (session, _) = dialled(&shared, found, code, &mut said).await.unwrap();
    assert_eq!(session.local(), Some(&[only(1)][..]));
}

#[test]
fn every_way_a_session_ends_has_its_documented_reason() {
    for (cause, name) in [
        (Cause::Silence, "silence"),
        (Cause::Lifetime, "lifetime"),
        (Cause::Protocol, "protocol"),
        (Cause::Flood, "flood"),
        (Cause::Lost, "lost"),
        (Cause::OffSubnet, "off-subnet"),
    ] {
        assert_eq!(reason(SessionEnd::Here(cause)), name);
        assert_eq!(reason(SessionEnd::There(cause)), name);
    }
    assert_eq!(reason(SessionEnd::Here(Cause::Stopped)), "ended");
    assert_eq!(reason(SessionEnd::There(Cause::Stopped)), "ended-by-peer");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_peer_ending_it_does_not_wait_for_the_hosts_lookup() {
    let desktop = Desktop::start().await;
    let mut caller = desktop.client().await;
    let _held = desktop.fake.hold_resolve.lock().await;
    let (helper, session) = claimed(&desktop, &caller).await;
    until(&desktop.fake.resolving, 1).await;
    session.end();
    // Well before the lookup gives up by itself.
    let key = helper.verifying_key().to_hex();
    let told = timeout(PROMPT, caller.signal()).await.unwrap();
    assert_eq!(told, ("paired".into(), key, String::new()));
    assert_eq!(caller.session_ended().await, why("host", "ended-by-peer"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_peer_ending_it_does_not_wait_for_the_helpers_lookup() {
    let desktop = Desktop::start().await;
    let mut caller = desktop.client().await;
    let host = Hosting::start().await;
    let (id, ..) = looking(&mut caller, &desktop, &host).await;
    let _held = desktop.fake.hold_resolve.lock().await;
    let pairing = caller.pair(&id, &host.code);
    let meanwhile = async {
        let (_, session) = host.waiting.await.unwrap().unwrap();
        until(&desktop.fake.resolving, 1).await;
        session.end();
        session
    };
    let (paired, _session) = timeout(PROMPT, async { tokio::join!(pairing, meanwhile) })
        .await
        .expect("the lookup is cut short");
    assert_eq!(paired.unwrap().1, "");
    assert_eq!(caller.session_ended().await, why("helper", "ended-by-peer"));
}
