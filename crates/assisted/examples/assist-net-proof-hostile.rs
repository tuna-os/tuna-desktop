//! A hostile peer for `scripts/tuna-assist-net-proof` (ADR 0023, "Limits of
//! step 3a"), and the controls it is measured against. Test only: nothing
//! installs or ships it, and it belongs on the proof's isolated network only.
//!
//! The hostile peers connect, or are connected to, and never prove a code.
//! With iroh's public `add_external_addr` they offer the other side canary
//! addresses as their own, which its NAT traversal may then probe.
//!
//! - `helper IP CANARY...`: finds the waiting host over mDNS and connects.
//! - `host IP CANARY...`: announces an invitation, and offers the canaries
//!   only after a helper's handshake, so that none of them is in an mDNS
//!   record.
//!
//! The controls are this library's own two sides without `tuna-assisted`'s
//! subnet binding, so their endpoints have a default route:
//!
//! - `open-host`: a host that announces and waits.
//! - `open-helper`: a helper that finds a host and makes one run.
//!
//! Each prints tab-separated lines on stdout.

use std::error::Error;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use iroh::address_lookup::{AddressLookup, EndpointData, UserData};
use iroh::endpoint::{presets, PortmapperConfig};
use iroh::{Endpoint, EndpointAddr, PublicKey, RelayMode, TransportAddr};
use iroh_mdns_address_lookup::MdnsAddressLookup;
use p2panda_core::{Signature, SigningKey, VerifyingKey};
use tokio::time::{sleep, timeout};
use tuna_assist::{Invitation, InvitationCode, SigningRequest};
use tuna_assisted::{
    pair_session, FoundHost, IdentitySigner, LanBrowser, PairingHost, SignError, Subnet, Timing,
    SERVICE_NAME, SESSION_ALPN,
};

/// How long the other side is waited for.
const WAIT: Duration = Duration::from_secs(30);

struct Key(SigningKey);

impl IdentitySigner for Key {
    fn identity(&self) -> VerifyingKey {
        self.0.verifying_key()
    }

    async fn sign(&self, request: &SigningRequest) -> Result<Signature, SignError> {
        Ok(self.0.sign(&request.signed_bytes(&self.identity())))
    }
}

fn say(fields: &[&str]) -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{}", fields.join("\t"))?;
    out.flush()
}

/// An endpoint on `address` alone, with no relay or port mapper.
async fn endpoint(address: IpAddr) -> Result<Endpoint, Box<dyn Error>> {
    Ok(Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .portmapper_config(PortmapperConfig::Disabled)
        .clear_address_lookup()
        .alpns(vec![SESSION_ALPN.to_vec()])
        .clear_ip_transports()
        .bind_addr(SocketAddr::new(address, 0))?
        .bind()
        .await?)
}

/// Gives the endpoint the canaries as addresses of its own, and waits until
/// it holds them all: from then on iroh offers them to its peers.
async fn offer(endpoint: &Endpoint, canaries: &[SocketAddr]) -> Result<(), Box<dyn Error>> {
    for canary in canaries {
        endpoint.add_external_addr(*canary).await;
    }
    timeout(WAIT, async {
        loop {
            let held = endpoint.addr();
            if canaries.iter().all(|c| held.ip_addrs().any(|a| a == c)) {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    Ok(())
}

/// The first host heard on the proof's network.
async fn find_host() -> Result<FoundHost, Box<dyn Error>> {
    let subnet = Subnet::new(Ipv4Addr::new(10, 231, 0, 0).into(), 24);
    let mut browser = LanBrowser::start(vec![subnet]).await?;
    let found = timeout(WAIT, async {
        loop {
            match browser.changed().await {
                Some([host, ..]) => break Some(host.clone()),
                Some([]) => {}
                None => break None,
            }
        }
    })
    .await?;
    Ok(found.ok_or("discovery stopped")?)
}

async fn hostile_helper(address: IpAddr, canaries: &[SocketAddr]) -> Result<(), Box<dyn Error>> {
    let found = find_host().await?;
    let endpoint = endpoint(address).await?;
    // Before connecting, so that the first round already has them.
    offer(&endpoint, canaries).await?;
    let host = EndpointAddr::from_parts(
        PublicKey::from_bytes(&found.endpoint_key())?,
        found.addresses().iter().copied().map(TransportAddr::Ip),
    );
    let connection = timeout(WAIT, endpoint.connect(host, SESSION_ALPN)).await??;
    say(&["offered"])?;
    // Not one byte of the handshake: the code is never proved.
    timeout(WAIT, connection.closed()).await?;
    say(&["closed"])?;
    Ok(())
}

async fn hostile_host(address: IpAddr, canaries: &[SocketAddr]) -> Result<(), Box<dyn Error>> {
    let endpoint = endpoint(address).await?;
    // Not added to the endpoint: it publishes only what is given to it here.
    let lookup = MdnsAddressLookup::builder()
        .service_name(SERVICE_NAME)
        .build(endpoint.id())?;
    let mut data =
        EndpointData::from_iter(endpoint.bound_sockets().into_iter().map(TransportAddr::Ip));
    let invitation: UserData = "0123456789abcdef0123456789abcdef".parse()?;
    data.set_user_data(Some(invitation));
    lookup.publish(&data);
    say(&["ready"])?;
    let incoming = timeout(WAIT, endpoint.accept())
        .await?
        .ok_or("the endpoint closed")?;
    let connection = timeout(WAIT, incoming.accept()?).await??;
    offer(&endpoint, canaries).await?;
    say(&["offered"])?;
    // The helper's first message is left unanswered.
    timeout(WAIT, connection.closed()).await?;
    say(&["closed"])?;
    Ok(())
}

async fn open_host() -> Result<(), Box<dyn Error>> {
    let key = Key(SigningKey::generate());
    let invitation = Invitation::new(key.identity(), Instant::now())?;
    let mut host = PairingHost::bind(invitation, key, None).await?;
    host.announce_on_lan();
    say(&["ready"])?;
    host.run_session(Timing::default(), |_| ()).await?;
    Ok(())
}

async fn open_helper() -> Result<(), Box<dyn Error>> {
    let found = find_host().await?;
    let code: InvitationCode = "AAAAA-AAAAA".parse()?;
    say(&["ready"])?;
    // It fails: the hostile host never answers.
    let key = Key(SigningKey::generate());
    let paired = pair_session(&found, code, &key, None, Timing::default()).await;
    say(&["closed", &paired.is_err().to_string()])?;
    Ok(())
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let canaries = |list: &[&str]| -> Result<Vec<SocketAddr>, std::net::AddrParseError> {
        list.iter().map(|a| a.parse()).collect()
    };
    match words.as_slice() {
        ["helper", address, list @ ..] => hostile_helper(address.parse()?, &canaries(list)?).await,
        ["host", address, list @ ..] => hostile_host(address.parse()?, &canaries(list)?).await,
        ["open-host"] => open_host().await,
        ["open-helper"] => open_helper().await,
        _ => Err("usage: assist-net-proof-hostile helper|host IP CANARY... \
                  | open-host | open-helper"
            .into()),
    }
}
