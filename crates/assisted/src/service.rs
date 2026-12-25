//! `org.tunaos.Assist1` on the session bus: both sides of attended remote
//! help pairing (ADR 0023, step 3b-ii). `tuna-assisted` serves it.
//!
//! The person who wants help uses these:
//!
//! - `StartInvitation() -> (s code, s label)`: makes an invitation for the
//!   person's p2panda identity, listens on the local network and announces it
//!   there. The code and the label go to the caller only. Fails with
//!   `…Error.NoAccount` when `org.tunaos.Identity1` has no account,
//!   `…Error.Busy` while an invitation waits (anyone's), `…Error.NoNetwork`
//!   with no local-network address, and `…Error.Failed` otherwise.
//! - `CancelInvitation()`: ends the caller's invitation, if it still waits.
//! - `GetState() -> (s state, s peer_key, s user_id)`: `state` is `waiting`,
//!   `paired`, `cancelled`, `expired`, `too-many-attempts` or `failed`. When
//!   paired, `peer_key` is the helper's identity key in hex and `user_id` its
//!   Matrix ID, only if `ResolveKey` verifies it.
//! - `StateChanged(s state, s peer_key, s user_id)`: sent to the caller that
//!   started the invitation, and to nobody else.
//!
//! `CancelInvitation` and `GetState` fail with `…Error.AccessDenied` for any
//! other connection. An invitation also ends when its caller leaves the bus or
//! the service stops.
//!
//! The helper uses these:
//!
//! - `StartBrowsing()`: looks for waiting invitations on the local network,
//!   for the caller, and announces nothing. Fails with `…Error.NoAccount` or
//!   `…Error.NoNetwork` as `StartInvitation` does, `…Error.Busy` while anyone
//!   browses, and `…Error.Failed` otherwise.
//! - `StopBrowsing()`: ends that, and a pairing in progress.
//! - `ListHosts() -> a(ssb)`: each host's id (its endpoint key in hex), its
//!   label, and whether it is contested: another key announces the same
//!   invitation, so the person is to be warned.
//! - `HostsChanged(a(ssb))`: that list, sent to the browsing caller alone.
//! - `Pair(s id, s code) -> (s peer_key, s user_id)`: one run against the host
//!   the person chose, with the code they typed; the service never chooses
//!   and never retries. Fails with `…Error.Busy` while a pairing runs,
//!   `…Error.UnknownHost` or `…Error.InvalidCode` before anything is sent, and
//!   `…Error.Failed`, with no detail, when the run does not pair.
//!
//! `StopBrowsing`, `ListHosts` and `Pair` fail with `…Error.AccessDenied` for
//! any other connection. Browsing and pairing also end when their caller
//! leaves the bus or the service stops.
//!
//! A pairing is not consent: nothing is shared or controlled. The code is not
//! logged, kept or put in an error. It is wiped from the service's own
//! buffers; the D-Bus library's copies of the messages are not.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::{pin, Pin};
use std::sync::Arc;
use std::time::{Duration, Instant};

use iroh::Endpoint;
use n0_future::StreamExt;
use p2panda_core::{Signature, VerifyingKey};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use tokio::runtime::Handle;
use tokio::sync::{oneshot, Mutex};
use tokio::task::{AbortHandle, JoinHandle};
use tokio::time::timeout;
use tuna_assist::{EndReason, Invitation, InvitationCode, SigningRequest};
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::message::Header;
use zbus::names::{BusName, OwnedUniqueName};
use zbus::object_server::SignalEmitter;
use zeroize::Zeroizing;

use crate::discovery::{label, FoundHost, Subnet};
use crate::helper::pair;
use crate::host::{HostError, PairingHost};
use crate::interfaces::lan_subnets;
use crate::mdns::LanBrowser;
use crate::signer::{IdentitySigner, SignError};
use crate::wire::RunError;

pub const BUS_NAME: &str = "org.tunaos.Assist1";
pub const OBJECT_PATH: &str = "/org/tunaos/Assist1";
pub const INTERFACE: &str = "org.tunaos.Assist1";

const IDENTITY_NAME: &str = "org.tunaos.Identity1";
const IDENTITY_PATH: &str = "/org/tunaos/Identity1";

/// How long the helper's Matrix ID is looked for before the pairing is
/// reported without one.
const RESOLVE: Duration = Duration::from_secs(10);

/// Where the service listens and how it announces and browses. The shipped
/// binary has
/// only [`Lan::installed`]; tests have their own.
struct Lan {
    addresses: Box<dyn Fn() -> Vec<Subnet> + Send + Sync>,
    announce: Box<Announce>,
    browse: Box<Browse>,
}

type Announce =
    dyn Fn(&Endpoint, [u8; 16]) -> Result<Box<dyn Send>, RunError> + Send + Sync + 'static;

type Browse = dyn Fn(Vec<Subnet>) -> Pin<Box<dyn Future<Output = Result<LanBrowser, RunError>> + Send>>
    + Send
    + Sync
    + 'static;

impl Lan {
    fn installed() -> Self {
        Self {
            addresses: Box::new(lan_subnets),
            announce: Box::new(|endpoint, invitation| {
                Ok(Box::new(crate::mdns::announce(endpoint, invitation)?))
            }),
            browse: Box::new(|subnets| Box::pin(LanBrowser::start(subnets))),
        }
    }
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.tunaos.Assist1.Error")]
enum Error {
    #[zbus(error)]
    ZBus(zbus::Error),
    NoAccount(String),
    Busy(String),
    NoNetwork(String),
    AccessDenied(String),
    UnknownHost(String),
    InvalidCode(String),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Status {
    Waiting,
    Paired { peer: String, user_id: String },
    Cancelled,
    Expired,
    TooManyAttempts,
    Failed,
}

impl Status {
    /// The state, the peer's key and its Matrix ID, as D-Bus gives them.
    fn fields(&self) -> (&str, &str, &str) {
        match self {
            Self::Waiting => ("waiting", "", ""),
            Self::Paired { peer, user_id } => ("paired", peer, user_id),
            Self::Cancelled => ("cancelled", "", ""),
            Self::Expired => ("expired", "", ""),
            Self::TooManyAttempts => ("too-many-attempts", "", ""),
            Self::Failed => ("failed", "", ""),
        }
    }
}

/// The last invitation and whose it is.
struct Slot {
    id: u64,
    owner: OwnedUniqueName,
    status: Status,
    /// Runs the invitation, then waits for the owner to leave. Aborting it
    /// drops the host, which wipes the code and stops announcing.
    task: Option<JoinHandle<()>>,
}

impl Slot {
    async fn stop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }
}

/// A search for hosts and whose it is.
struct Browsing {
    id: u64,
    owner: OwnedUniqueName,
    hosts: Vec<FoundHost>,
    /// Reads discovery's events, then waits for the owner to leave.
    task: Option<JoinHandle<()>>,
    /// The latest pairing.
    run: Option<AbortHandle>,
}

impl Browsing {
    async fn stop(mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for Browsing {
    /// Browsing that ends takes its pairing with it.
    fn drop(&mut self) {
        if let Some(run) = &self.run {
            run.abort();
        }
    }
}

#[derive(Default)]
struct Slots {
    last: u64,
    slot: Option<Slot>,
    browsing: Option<Browsing>,
}

impl Slots {
    /// The slot of invitation `id`, if no other has taken its place.
    fn of(&mut self, id: u64) -> Option<&mut Slot> {
        self.slot.as_mut().filter(|slot| slot.id == id)
    }

    fn owned_by(&mut self, header: &Header<'_>) -> Result<&mut Slot, Error> {
        self.slot
            .as_mut()
            .filter(|slot| header.sender().is_some_and(|s| *s == slot.owner.as_ref()))
            .ok_or_else(|| Error::AccessDenied("you have no invitation".into()))
    }

    /// Browsing number `id`, if it has not ended.
    fn browsing_of(&mut self, id: u64) -> Option<&mut Browsing> {
        self.browsing.as_mut().filter(|browsing| browsing.id == id)
    }

    fn end_browsing(&mut self, id: u64) {
        if self.browsing_of(id).is_some() {
            self.browsing = None;
        }
    }

    fn browsed_by(&mut self, header: &Header<'_>) -> Result<&mut Browsing, Error> {
        self.browsing
            .as_mut()
            .filter(|b| header.sender().is_some_and(|s| *s == b.owner.as_ref()))
            .ok_or_else(|| Error::AccessDenied("you are not browsing".into()))
    }
}

struct Shared {
    connection: zbus::Connection,
    /// The interface's methods run on zbus's own executor; iroh needs tokio.
    runtime: Handle,
    lan: Lan,
    slots: Mutex<Slots>,
}

/// The invitation code on its way to the caller, wiped when dropped.
struct Code(Zeroizing<String>);

impl Serialize for Code {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl zbus::zvariant::Type for Code {
    const SIGNATURE: &'static zbus::Signature = <str as zbus::zvariant::Type>::SIGNATURE;
}

/// The code as the helper typed it, wiped when dropped.
struct TypedCode(Zeroizing<String>);

impl<'de> Deserialize<'de> for TypedCode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(|text| Self(Zeroizing::new(text)))
    }
}

impl zbus::zvariant::Type for TypedCode {
    const SIGNATURE: &'static zbus::Signature = <str as zbus::zvariant::Type>::SIGNATURE;
}

type Started = Result<(Code, String), Error>;

/// A host's id, label and contested flag, as D-Bus gives them.
type Listed = (String, String, bool);

fn host_id(host: &FoundHost) -> String {
    host.endpoint_key()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn listed(hosts: &[FoundHost]) -> Vec<Listed> {
    hosts
        .iter()
        .map(|host| (host_id(host), host.label(), host.is_contested()))
        .collect()
}

fn caller(header: &Header<'_>) -> Result<OwnedUniqueName, Error> {
    let sender = header
        .sender()
        .ok_or_else(|| Error::AccessDenied("the caller has no name".into()))?;
    Ok(sender.to_owned().into())
}

struct Assist1 {
    shared: Arc<Shared>,
}

#[zbus::interface(name = "org.tunaos.Assist1")]
impl Assist1 {
    async fn start_invitation(
        &self,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(Code, String), Error> {
        let owner = caller(&header)?;
        let (reply, started) = oneshot::channel();
        {
            let mut slots = self.shared.slots.lock().await;
            if let Some(slot) = &mut slots.slot {
                if slot.status == Status::Waiting {
                    return Err(Error::Busy("an invitation is already waiting".into()));
                }
                slot.stop().await;
            }
            slots.last += 1;
            let id = slots.last;
            let task = invitation(Arc::clone(&self.shared), id, owner.clone(), reply);
            slots.slot = Some(Slot {
                id,
                owner,
                status: Status::Waiting,
                task: Some(self.shared.runtime.spawn(task)),
            });
        }
        started
            .await
            .unwrap_or_else(|_| Err(Error::Failed("the invitation was cancelled".into())))
    }

    async fn cancel_invitation(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> Result<(), Error> {
        let owner = {
            let mut slots = self.shared.slots.lock().await;
            let slot = slots.owned_by(&header)?;
            if slot.status != Status::Waiting {
                return Ok(());
            }
            // Stopped before the lock is given up, so that no other
            // invitation is announced beside this one.
            slot.stop().await;
            slot.status = Status::Cancelled;
            slot.owner.clone()
        };
        tell(connection, &owner, &Status::Cancelled).await;
        Ok(())
    }

    async fn get_state(
        &self,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(String, String, String), Error> {
        let mut slots = self.shared.slots.lock().await;
        let (state, peer, user_id) = slots.owned_by(&header)?.status.fields();
        Ok((state.into(), peer.into(), user_id.into()))
    }

    async fn start_browsing(&self, #[zbus(header)] header: Header<'_>) -> Result<(), Error> {
        let owner = caller(&header)?;
        let (reply, started) = oneshot::channel();
        {
            let mut slots = self.shared.slots.lock().await;
            if slots.browsing.is_some() {
                return Err(Error::Busy("a search is already on".into()));
            }
            slots.last += 1;
            let id = slots.last;
            let task = browsing(Arc::clone(&self.shared), id, owner.clone(), reply);
            slots.browsing = Some(Browsing {
                id,
                owner,
                hosts: Vec::new(),
                task: Some(self.shared.runtime.spawn(task)),
                run: None,
            });
        }
        started
            .await
            .unwrap_or_else(|_| Err(Error::Failed("the search was stopped".into())))
    }

    async fn stop_browsing(&self, #[zbus(header)] header: Header<'_>) -> Result<(), Error> {
        let mut slots = self.shared.slots.lock().await;
        slots.browsed_by(&header)?;
        // Stopped before the lock is given up, so that no other search runs
        // beside this one.
        if let Some(browsing) = slots.browsing.take() {
            browsing.stop().await;
        }
        Ok(())
    }

    async fn list_hosts(&self, #[zbus(header)] header: Header<'_>) -> Result<Vec<Listed>, Error> {
        let mut slots = self.shared.slots.lock().await;
        Ok(listed(&slots.browsed_by(&header)?.hosts))
    }

    async fn pair(
        &self,
        id: String,
        code: TypedCode,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(String, String), Error> {
        let run = {
            let mut slots = self.shared.slots.lock().await;
            let browsing = slots.browsed_by(&header)?;
            if browsing.run.as_ref().is_some_and(|run| !run.is_finished()) {
                return Err(Error::Busy("a pairing is already running".into()));
            }
            let host = browsing
                .hosts
                .iter()
                .find(|host| host_id(host) == id)
                .cloned()
                .ok_or_else(|| Error::UnknownHost("no listed host has this id".into()))?;
            let code: InvitationCode = code
                .0
                .parse()
                .map_err(|_| Error::InvalidCode("this is not an invitation code".into()))?;
            let run = self
                .shared
                .runtime
                .spawn(one_run(Arc::clone(&self.shared), host, code));
            browsing.run = Some(run.abort_handle());
            run
        };
        run.await
            .unwrap_or_else(|_| Err(Error::Failed("the pairing was stopped".into())))
    }

    #[zbus(signal)]
    async fn hosts_changed(emitter: &SignalEmitter<'_>, hosts: &[Listed]) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn state_changed(
        emitter: &SignalEmitter<'_>,
        state: &str,
        peer_key: &str,
        user_id: &str,
    ) -> zbus::Result<()>;
}

/// Signals to `owner` alone.
fn to<'a>(
    connection: &'a zbus::Connection,
    owner: &'a OwnedUniqueName,
) -> Option<SignalEmitter<'a>> {
    let emitter = SignalEmitter::new(connection, OBJECT_PATH).ok()?;
    Some(emitter.set_destination(BusName::Unique(owner.as_ref())))
}

/// Sends `StateChanged` to `owner` alone.
async fn tell(connection: &zbus::Connection, owner: &OwnedUniqueName, status: &Status) {
    let (state, peer, user_id) = status.fields();
    let Some(emitter) = to(connection, owner) else {
        return;
    };
    // It fails only when the connection is gone, and the service with it.
    let _ = Assist1::state_changed(&emitter, state, peer, user_id).await;
}

/// Returns once `owner` has left the bus, or that can no longer be watched.
async fn left(connection: &zbus::Connection, owner: &OwnedUniqueName) {
    let watch = async {
        let bus = zbus::fdo::DBusProxy::new(connection).await?;
        let mut changes = bus
            .receive_name_owner_changed_with_args(&[(0, owner.as_str())])
            .await?;
        // After subscribing, so that leaving cannot fall in between.
        if bus.name_has_owner(BusName::Unique(owner.as_ref())).await? {
            // A unique name changes owner once: when it leaves.
            changes.next().await;
        }
        zbus::Result::Ok(())
    };
    let _ = watch.await;
}

/// One invitation, from its start until its caller leaves the bus.
async fn invitation(
    shared: Arc<Shared>,
    id: u64,
    owner: OwnedUniqueName,
    reply: oneshot::Sender<Started>,
) {
    {
        let mut left = pin!(left(&shared.connection, &owner));
        let mut serve = pin!(async {
            let (code, label, waiting) = match open(&shared).await {
                Ok(opened) => opened,
                Err(error) => {
                    // Freed before the answer, so that trying again is not
                    // refused.
                    if let Some(slot) = shared.slots.lock().await.of(id) {
                        slot.status = Status::Failed;
                    }
                    let _ = reply.send(Err(error));
                    return;
                }
            };
            let _ = reply.send(Ok((code, label)));
            let status = waiting.await;
            match shared.slots.lock().await.of(id) {
                Some(slot) => slot.status = status.clone(),
                None => return,
            }
            tell(&shared.connection, &owner, &status).await;
        });
        tokio::select! {
            biased;
            () = &mut left => {}
            // The invitation is over; its state is the caller's until it
            // leaves.
            () = &mut serve => left.await,
        }
    }
    // The host is gone by now, so another invitation may take its place.
    let mut slots = shared.slots.lock().await;
    if slots.of(id).is_some() {
        slots.slot = None;
    }
}

/// One search, from its start until its caller stops it or leaves the bus.
async fn browsing(
    shared: Arc<Shared>,
    id: u64,
    owner: OwnedUniqueName,
    reply: oneshot::Sender<Result<(), Error>>,
) {
    {
        let mut left = pin!(left(&shared.connection, &owner));
        // Whether the search is still on when it returns.
        let mut serve = pin!(async {
            let mut browser = match look(&shared).await {
                Ok(browser) => browser,
                Err(error) => {
                    // Freed before the answer, as for an invitation.
                    shared.slots.lock().await.end_browsing(id);
                    let _ = reply.send(Err(error));
                    return false;
                }
            };
            let _ = reply.send(Ok(()));
            // Read for as long as the search is on: the mDNS crate drops
            // events that are not.
            loop {
                let changed = browser.changed().await.map(<[FoundHost]>::to_vec);
                let stopped = changed.is_none();
                let hosts = changed.unwrap_or_default();
                let list = listed(&hosts);
                match shared.slots.lock().await.browsing_of(id) {
                    Some(browsing) => browsing.hosts = hosts,
                    None => return false,
                }
                if let Some(emitter) = to(&shared.connection, &owner) {
                    // It fails only when the connection is gone.
                    let _ = Assist1::hosts_changed(&emitter, &list).await;
                }
                if stopped {
                    return true;
                }
            }
        });
        tokio::select! {
            biased;
            () = &mut left => {}
            on = &mut serve => if on {
                left.await;
            },
        }
    }
    shared.slots.lock().await.end_browsing(id);
}

/// Starts to listen for hosts, if this person can pair with one.
async fn look(shared: &Shared) -> Result<LanBrowser, Error> {
    who_am_i(&shared.connection).await?;
    let subnets = local_network(shared)?;
    (shared.lan.browse)(subnets)
        .await
        .map_err(|error| Error::Failed(error.to_string()))
}

fn local_network(shared: &Shared) -> Result<Vec<Subnet>, Error> {
    let subnets = (shared.lan.addresses)();
    if subnets.is_empty() {
        return Err(no_network());
    }
    Ok(subnets)
}

fn no_network() -> Error {
    Error::NoNetwork("there is no local network to listen on".into())
}

/// One run against `host`. Returns the host's key and its Matrix ID.
async fn one_run(
    shared: Arc<Shared>,
    host: FoundHost,
    code: InvitationCode,
) -> Result<(String, String), Error> {
    let identity = who_am_i(&shared.connection).await?;
    // Only the local address on the host's subnet: not every interface.
    let subnets = local_network(&shared)?;
    let bind = host
        .addresses()
        .iter()
        .find_map(|address| subnets.iter().find(|s| s.contains(address.ip())))
        .map(|subnet| SocketAddr::new(subnet.address(), 0))
        .ok_or_else(no_network)?;
    let signer = BusSigner {
        connection: shared.connection.clone(),
        identity,
    };
    // Why it failed is not passed on: a wrong code and any other refusal look
    // alike.
    let paired = pair(&host, code, &signer, Some(bind))
        .await
        .map_err(|_| Error::Failed("the pairing did not succeed".into()))?;
    let peer = paired.peer().to_hex();
    let user_id = verified_user(&shared.connection, &peer).await;
    Ok((peer, user_id))
}

/// Makes, binds and announces an invitation. Returns its code, its label and
/// the wait for a helper.
async fn open(shared: &Shared) -> Result<(Code, String, impl Future<Output = Status> + '_), Error> {
    let identity = who_am_i(&shared.connection).await?;
    let addresses = local_network(shared)?;
    let failed = |error: &dyn fmt::Display| Error::Failed(error.to_string());
    let now = Instant::now();
    let mut invitation = Invitation::new(identity, now).map_err(|e| failed(&e))?;
    let id = invitation.id();
    let code = invitation
        .code(now)
        .map(|code| Code(code.reveal()))
        .ok_or_else(|| Error::Failed("the invitation is over".into()))?;
    let signer = BusSigner {
        connection: shared.connection.clone(),
        identity,
    };
    let mut host = PairingHost::bind_on(invitation, signer, &addresses)
        .await
        .map_err(|e| failed(&e))?;
    let label = label(id, host.endpoint_key());
    host.announce_with(&shared.lan.announce)
        .map_err(|e| failed(&e))?;
    let waiting = async move {
        // What goes wrong with one helper's run is not reported: the
        // invitation goes on waiting.
        match host.run(|_| {}).await {
            Ok(paired) => {
                let peer = paired.peer().to_hex();
                let user_id = verified_user(&shared.connection, &peer).await;
                Status::Paired { peer, user_id }
            }
            Err(HostError::Ended(EndReason::Expired)) => Status::Expired,
            Err(HostError::Ended(EndReason::TooManyWrongCodes)) => Status::TooManyAttempts,
            Err(HostError::Ended(EndReason::Cancelled)) => Status::Cancelled,
            Err(_) => Status::Failed,
        }
    };
    Ok((code, label, waiting))
}

/// Calls `org.tunaos.Identity1` on the connection that owns [`BUS_NAME`],
/// which its caller check asks for.
async fn identity<B>(
    connection: &zbus::Connection,
    method: &str,
    body: &B,
) -> zbus::Result<zbus::Message>
where
    B: Serialize + zbus::zvariant::DynamicType,
{
    connection
        .call_method(
            Some(IDENTITY_NAME),
            IDENTITY_PATH,
            Some(IDENTITY_NAME),
            method,
            body,
        )
        .await
}

/// The person's p2panda identity key.
async fn who_am_i(connection: &zbus::Connection) -> Result<VerifyingKey, Error> {
    let reply = identity(connection, "WhoAmI", &())
        .await
        .map_err(|error| match &error {
            zbus::Error::MethodError(name, ..)
                if name.as_str() == "org.tunaos.Identity1.Error.NoAccount" =>
            {
                Error::NoAccount("add a Matrix account in Online Accounts first".into())
            }
            _ => Error::Failed(format!("the identity service: {error}")),
        })?;
    let answer: HashMap<String, zbus::OwnedVariant> = reply.body().deserialize()?;
    answer
        .get("p2panda-key")
        .and_then(|value| <&str>::try_from(&**value).ok())
        .and_then(|key| key.parse().ok())
        .ok_or_else(|| Error::Failed("the identity service gave no key".into()))
}

/// The Matrix ID of `peer`, or nothing when it cannot be verified.
async fn verified_user(connection: &zbus::Connection, peer: &str) -> String {
    let resolve = async {
        let reply = identity(connection, "ResolveKey", &(peer,)).await.ok()?;
        let (user_id, verified): (String, bool) = reply.body().deserialize().ok()?;
        verified.then_some(user_id)
    };
    timeout(RESOLVE, resolve)
        .await
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// Signs through `SignAssistPairing`. The handshake verifies what it returns
/// before it is used.
struct BusSigner {
    connection: zbus::Connection,
    identity: VerifyingKey,
}

impl IdentitySigner for BusSigner {
    fn identity(&self) -> VerifyingKey {
        self.identity
    }

    async fn sign(&self, request: &SigningRequest) -> Result<Signature, SignError> {
        let fields = (
            request.role.as_str(),
            &request.invitation[..],
            &request.host_endpoint[..],
            &request.helper_endpoint[..],
            &request.handshake_hash[..],
            request.peer_identity.to_hex(),
        );
        let reply = identity(&self.connection, "SignAssistPairing", &fields)
            .await
            .map_err(|_| SignError)?;
        let signature: Vec<u8> = reply.body().deserialize().map_err(|_| SignError)?;
        Signature::try_from(signature.as_slice()).map_err(|_| SignError)
    }
}

/// Why the service could not serve.
#[derive(Debug)]
pub enum ServeError {
    Bus(zbus::Error),
    /// Another instance owns `org.tunaos.Assist1`.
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

/// Serves `org.tunaos.Assist1` on `connection` until the bus goes away. It
/// must be called inside a tokio runtime.
pub async fn serve(connection: zbus::Connection) -> Result<(), ServeError> {
    serve_on(connection, Lan::installed()).await
}

async fn serve_on(connection: zbus::Connection, lan: Lan) -> Result<(), ServeError> {
    let shared = Arc::new(Shared {
        connection: connection.clone(),
        runtime: Handle::current(),
        lan,
        slots: Mutex::default(),
    });
    let object = Assist1 {
        shared: Arc::clone(&shared),
    };
    connection.object_server().at(OBJECT_PATH, object).await?;
    // Its stream ends with the connection.
    let bus = zbus::fdo::DBusProxy::new(&connection).await?;
    let mut changes = bus
        .receive_name_owner_changed_with_args(&[(0, BUS_NAME)])
        .await?;
    match connection
        .request_name_with_flags(BUS_NAME, RequestNameFlags::DO_NOT_QUEUE)
        .await
    {
        Ok(RequestNameReply::PrimaryOwner) => {}
        Ok(_) | Err(zbus::Error::NameTaken) => return Err(ServeError::AlreadyRunning),
        Err(error) => return Err(error.into()),
    }
    while changes.next().await.is_some() {}
    let mut slots = shared.slots.lock().await;
    if let Some(slot) = &mut slots.slot {
        slot.stop().await;
    }
    if let Some(browsing) = slots.browsing.take() {
        browsing.stop().await;
    }
    drop(slots);
    Ok(())
}

#[cfg(test)]
mod tests;
