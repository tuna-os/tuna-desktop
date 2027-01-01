//! On loopback, with a relay of the test's own whose certificate is from a
//! root made in the test. Both endpoints have no IP transport, so that
//! everything goes through the relay.

use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};

use iroh_relay::server::{
    Access, AccessControl, CertConfig, ClientRequest, QuicConfig, RelayConfig as ServerRelay,
    RelayUrls, Server, ServerConfig, TlsConfig,
};
use iroh_relay::tls::{default_provider, CaTlsConfig};
use p2panda_core::{Signature, SigningKey, VerifyingKey};
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use tuna_assist::{InvitationCode, PairingError, SigningRequest};

use super::*;
use crate::session::{Cause, Notice, SessionEnd, SessionEvent};
use crate::{HostEvent, SignError};

/// The roles of `scripts/tuna-assist-internet-nat-proof`.
mod nat;

const WAIT: Duration = Duration::from_secs(30);
const TOKEN: &str = "test-relay-token";

struct Key(SigningKey);

impl IdentitySigner for Key {
    fn identity(&self) -> VerifyingKey {
        self.0.verifying_key()
    }

    async fn sign(&self, request: &SigningRequest) -> Result<Signature, SignError> {
        Ok(self.0.sign(&request.signed_bytes(&self.identity())))
    }
}

fn key() -> Key {
    Key(SigningKey::generate())
}

/// Admits only a caller with the token, and notes whom it admitted.
#[derive(Debug, Clone, Default)]
struct Admitted(Arc<Mutex<Vec<[u8; 32]>>>);

impl AccessControl for Admitted {
    async fn on_connect(&self, request: &ClientRequest) -> Access {
        if request.auth_token().as_deref() != Some(TOKEN) {
            return Access::Deny { reason: None };
        }
        let id = *request.endpoint_id().as_bytes();
        self.0.lock().unwrap().push(id);
        Access::Allow
    }
}

struct TestRelay {
    _server: Server,
    root: CertificateDer<'static>,
    url: String,
    admitted: Admitted,
}

impl TestRelay {
    async fn start() -> Self {
        Self::start_on(Ipv4Addr::LOCALHOST, 0, 0, None).await
    }

    /// On `ip`, with a certificate for it. With a `quic` port it also answers
    /// QUIC address discovery there.
    async fn start_on(ip: Ipv4Addr, https: u16, http: u16, quic: Option<u16>) -> Self {
        let root_key = KeyPair::generate().unwrap();
        let mut root = CertificateParams::new(Vec::new()).unwrap();
        root.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let root_cert = root.self_signed(&root_key).unwrap().der().clone();
        let issuer = Issuer::new(root, root_key);
        let leaf_key = KeyPair::generate().unwrap();
        let leaf = CertificateParams::new(vec![ip.to_string()])
            .unwrap()
            .signed_by(&leaf_key, &issuer)
            .unwrap();
        let server_config = rustls::ServerConfig::builder_with_provider(default_provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![leaf.der().clone()],
                PrivatePkcs8KeyDer::from(leaf_key.serialize_der()).into(),
            )
            .unwrap();

        // Bound first, for the port that `relay_urls` needs.
        let listener = std::net::TcpListener::bind((ip, https)).unwrap();
        let tls =
            TlsConfig::from_https_listener(listener, CertConfig::Manual { server_config }).unwrap();
        let url = format!("https://{}", tls.https_bind_addr);
        let admitted = Admitted::default();
        let mut relay = ServerRelay::new((ip, http));
        relay.tls = Some(tls);
        relay.access = Arc::new(admitted.clone());
        relay.relay_urls = Some(RelayUrls::new([url.parse().unwrap()]).unwrap());
        let mut config = ServerConfig::default();
        config.relay = Some(relay);
        config.quic = quic.map(|port| QuicConfig::new((ip, port)));
        Self {
            _server: Server::spawn(config).await.unwrap(),
            root: root_cert,
            url,
            admitted,
        }
    }

    fn setting(&self) -> RelaySetting {
        RelaySetting::from_text(&self.url, TOKEN).unwrap()
    }

    /// [`builder`]'s, with the test's root and no IP transport.
    fn builder<'a>(&self, setting: &'a RelaySetting, alpns: Vec<Vec<u8>>) -> (&'a Relay, Builder) {
        let (relay, builder) = builder(setting, alpns).unwrap();
        let roots = CaTlsConfig::custom_roots([self.root.clone()]);
        (relay, builder.ca_tls_config(roots).clear_ip_transports())
    }

    async fn host(&self, setting: &RelaySetting) -> (PairingHost<Key>, [u8; 16], String) {
        let signer = key();
        let now = std::time::Instant::now();
        let mut invitation = Invitation::new(signer.identity(), now).unwrap();
        let code = invitation.code(now).unwrap().reveal().to_string();
        let id = invitation.id();
        let (_, builder) = self.builder(setting, vec![PAIRING_ALPN.to_vec()]);
        let host = host_on(invitation, signer, builder).await.unwrap();
        (host, id, code)
    }

    async fn join(
        &self,
        host: [u8; 32],
        id: [u8; 16],
        code: &str,
        signer: &Key,
    ) -> Result<(Paired, Session), RunError> {
        let setting = self.setting();
        let (relay, builder) = self.builder(&setting, Vec::new());
        let code: InvitationCode = code.parse().unwrap();
        let host = iroh::EndpointId::from_bytes(&host).unwrap();
        // As it is pasted.
        let text = InternetInvitation::new(host, id, code).encode();
        let invitation = text.parse().unwrap();
        let timing = Timing::default();
        timeout(WAIT, join_on(invitation, signer, relay, builder, timing))
            .await
            .unwrap()
    }
}

/// The code with its last symbol changed.
fn wrong(code: &str) -> String {
    let mut wrong = code.to_string();
    let last = if wrong.pop() == Some('0') { '2' } else { '0' };
    wrong.push(last);
    wrong
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pairing_and_session_run_through_the_relay_alone_after_a_wrong_code() {
    let relay = TestRelay::start().await;
    let setting = relay.setting();
    let (host, id, code) = relay.host(&setting).await;
    assert_eq!(host.sockets(), [], "there is no IP transport to go around");
    let host_key = host.endpoint_key();
    let (started, mut helpers) = tokio::sync::mpsc::unbounded_channel();
    let running = tokio::spawn(host.run_session(Timing::default(), move |event| {
        if let HostEvent::Started { helper_endpoint } = event {
            let _ = started.send(helper_endpoint);
        }
    }));

    let helper = key();
    let refused = relay.join(host_key, id, &wrong(&code), &helper).await;
    assert_eq!(
        refused.unwrap_err(),
        RunError::Pairing(PairingError::Refused)
    );
    assert!(!running.is_finished(), "one wrong code ends no invitation");

    let (paired, mut there) = relay.join(host_key, id, &code, &helper).await.unwrap();
    let (hosted, mut here) = timeout(WAIT, running).await.unwrap().unwrap().unwrap();
    assert_eq!(hosted.peer(), helper.identity());
    assert_ne!(paired.peer(), helper.identity());
    assert!(here.local().is_none() && there.local().is_none());

    // A new endpoint key for every run.
    let first = helpers.recv().await.unwrap();
    let second = helpers.recv().await.unwrap();
    assert_ne!(first, second);
    // The relay took all three, each with the token.
    let admitted = relay.admitted.0.lock().unwrap().clone();
    for endpoint in [host_key, first, second] {
        assert!(admitted.contains(&endpoint));
    }

    assert!(here.send(Notice::Viewing));
    assert_eq!(
        timeout(WAIT, there.event()).await.unwrap(),
        SessionEvent::Viewing
    );
    there.end();
    assert_eq!(
        timeout(WAIT, here.event()).await.unwrap(),
        SessionEvent::Ended(SessionEnd::There(Cause::Stopped))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn connections_that_never_start_are_refused_once_an_invitation_has_served_enough() {
    let relay = TestRelay::start().await;
    let setting = relay.setting();
    let (host, id, code) = relay.host(&setting).await;
    let host_key = host.endpoint_key();
    let running = tokio::spawn(host.run_session(Timing::default(), |_| {}));

    let (url, builder) = {
        let (r, b) = relay.builder(&setting, Vec::new());
        (r.url().clone(), b)
    };
    let hostile = bind(builder).await.unwrap();
    let address =
        EndpointAddr::new(iroh::EndpointId::from_bytes(&host_key).unwrap()).with_relay_url(url);
    // Each one is dropped with no message 1.
    let mut served = 0;
    let refused = timeout(WAIT, async {
        while let Ok(connection) = hostile.connect(address.clone(), SESSION_ALPN).await {
            served += 1;
            connection.close(0u8.into(), b"");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(refused.is_ok(), "no connection was refused");
    assert_eq!(served, MAX_UNSTARTED_TOTAL);
    assert!(!running.is_finished(), "the invitation is still waiting");

    // The limit is the invitation's, so the right helper is refused as well.
    let refused = relay.join(host_key, id, &code, &key()).await;
    assert!(refused.is_err());
    hostile.close().await;
}

#[test]
fn the_endpoint_accepts_only_the_least_addresses_for_nat_traversal() {
    let config = format!("{:?}", transport());
    assert!(
        config.contains("max_remote_nat_traversal_addresses: Some(8)"),
        "{config}"
    );
}

/// What was logged on this thread.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Log {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

impl std::io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// On one thread, so that the log holds what iroh's tasks say of the
/// certificate: a relay that no probe reaches never becomes a home relay, so
/// there is no status to read.
#[tokio::test]
async fn a_relay_certificate_from_an_untrusted_root_is_refused() {
    let relay = TestRelay::start().await;
    let setting = relay.setting();
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_writer(move || writer.clone())
        .finish();
    let _logging = tracing::subscriber::set_default(subscriber);

    // The shipped roots, as `host` and `join` have them.
    let signer = key();
    let now = std::time::Instant::now();
    let invitation = Invitation::new(signer.identity(), now).unwrap();
    let (_, shipped) = builder(&setting, vec![PAIRING_ALPN.to_vec()]).unwrap();
    let refused = host_on(invitation, signer, shipped.clear_ip_transports()).await;
    let unreachable = RunError::Endpoint("the relay could not be reached".into());
    assert_eq!(refused.err(), Some(HostError::Endpoint(unreachable)));
    assert!(log.text().contains("UnknownIssuer"), "{}", log.text());

    // A helper does not get to a host that is waiting there either.
    let (host, id, code) = relay.host(&setting).await;
    let host_key = host.endpoint_key();
    let (report, mut events) = tokio::sync::mpsc::unbounded_channel::<HostEvent>();
    let serving = tokio::spawn(host.run(move |event| {
        let _ = report.send(event);
    }));
    let (chosen, shipped) = builder(&setting, Vec::new()).unwrap();
    let invitation = InternetInvitation::new(
        iroh::EndpointId::from_bytes(&host_key).unwrap(),
        id,
        code.parse().unwrap(),
    );
    let helper = key();
    let joined = join_on(
        invitation,
        &helper,
        chosen,
        shipped.clear_ip_transports(),
        Timing::default(),
    );
    assert!(timeout(WAIT, joined).await.unwrap().is_err());
    serving.abort();
    assert!(
        events.try_recv().is_err(),
        "the helper never reached the host"
    );
    // The relay admitted the trusting host and no one else.
    assert_eq!(*relay.admitted.0.lock().unwrap(), [host_key]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unset_relay_is_an_error_and_binds_nothing() {
    let unset = RelaySetting::Unset;
    let no_relay = RunError::Endpoint("no relay is set".into());
    // The one way to an endpoint: it gives no builder to bind.
    assert_eq!(builder(&unset, Vec::new()).err(), Some(no_relay.clone()));

    let signer = key();
    let now = std::time::Instant::now();
    let invitation = Invitation::new(signer.identity(), now).unwrap();
    let refused = host(invitation, signer, &unset).await;
    assert_eq!(refused.err(), Some(HostError::Endpoint(no_relay.clone())));

    let invitation = InternetInvitation::new(
        iroh::SecretKey::generate().public(),
        [1; 16],
        "01ABC-DEFGH".parse().unwrap(),
    );
    let joined = join(invitation, &key(), &unset, Timing::default()).await;
    assert_eq!(joined.err(), Some(no_relay));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_internet_endpoint_listens_on_the_default_route() {
    // Nothing listens at port 1: the sockets are what is looked at.
    let setting = RelaySetting::from_text("https://127.0.0.1:1", "").unwrap();
    let (_, builder) = builder(&setting, Vec::new()).unwrap();
    let endpoint = bind(builder).await.unwrap();
    let sockets = endpoint.bound_sockets();
    assert!(sockets.iter().any(|s| s.ip() == Ipv4Addr::UNSPECIFIED));
    endpoint.close().await;
}

/// On one thread, so that the log holds everything iroh's tasks say, at every
/// level, of a run through the relay with its token.
#[tokio::test]
async fn an_internet_pairing_logs_neither_the_token_nor_the_code() {
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .finish();
    let _logging = tracing::subscriber::set_default(subscriber);

    let relay = TestRelay::start().await;
    let setting = relay.setting();
    let (host, id, code) = relay.host(&setting).await;
    let host_key = host.endpoint_key();
    let running = tokio::spawn(host.run_session(Timing::default(), |_| {}));
    let helper = key();
    let refused = relay.join(host_key, id, &wrong(&code), &helper).await;
    assert!(refused.is_err());
    let (paired, mut there) = relay.join(host_key, id, &code, &helper).await.unwrap();
    let (_, here) = timeout(WAIT, running).await.unwrap().unwrap().unwrap();
    // A session holds the endpoint, whose configuration holds the token.
    let (sender, receiver) = (here.frame_sender(), there.take_frames());
    let shown = format!("{here:?} {there:?} {paired:?} {sender:?} {receiver:?}");
    there.end();
    there.closed().await;
    here.closed().await;

    assert!(log.text().contains("relay"), "nothing was logged");
    let log = log.text() + &shown;
    let plain = code.replace('-', "");
    for secret in [TOKEN, code.as_str(), plain.as_str()] {
        let at = log.find(secret);
        let line = at.map(|at| log[..at].rsplit('\n').next().unwrap_or(""));
        assert!(at.is_none(), "a secret is logged after: {line:?}");
    }
}
