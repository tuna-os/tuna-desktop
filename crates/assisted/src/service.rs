//! `org.tunaos.Assist1` on the session bus: the host side of attended remote
//! help (ADR 0023, step 3b-ii-a). `tuna-assisted` serves it.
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
//! A pairing is not consent: nothing is shared or controlled. The code is not
//! logged, kept or put in an error. It is wiped from the service's own
//! buffers; the D-Bus library's copy of the reply is not.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use iroh::Endpoint;
use n0_future::StreamExt;
use p2panda_core::{Signature, VerifyingKey};
use serde::{Serialize, Serializer};
use tokio::runtime::Handle;
use tokio::sync::{oneshot, Mutex};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tuna_assist::{EndReason, Invitation, SigningRequest};
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::message::Header;
use zbus::names::{BusName, OwnedUniqueName};
use zbus::object_server::SignalEmitter;
use zeroize::Zeroizing;

use crate::discovery::{label, Subnet};
use crate::host::{HostError, PairingHost};
use crate::interfaces::lan_subnets;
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

/// Where the service listens and how it announces. The shipped binary has
/// only [`Lan::installed`]; tests have their own.
struct Lan {
    addresses: Box<dyn Fn() -> Vec<Subnet> + Send + Sync>,
    announce: Box<Announce>,
}

type Announce =
    dyn Fn(&Endpoint, [u8; 16]) -> Result<Box<dyn Send>, RunError> + Send + Sync + 'static;

impl Lan {
    fn installed() -> Self {
        Self {
            addresses: Box::new(lan_subnets),
            announce: Box::new(|endpoint, invitation| {
                Ok(Box::new(crate::mdns::announce(endpoint, invitation)?))
            }),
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

#[derive(Default)]
struct Slots {
    last: u64,
    slot: Option<Slot>,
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

type Started = Result<(Code, String), Error>;

struct Assist1 {
    shared: Arc<Shared>,
}

#[zbus::interface(name = "org.tunaos.Assist1")]
impl Assist1 {
    async fn start_invitation(
        &self,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(Code, String), Error> {
        let owner: OwnedUniqueName = header
            .sender()
            .ok_or_else(|| Error::AccessDenied("the caller has no name".into()))?
            .to_owned()
            .into();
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

    #[zbus(signal)]
    async fn state_changed(
        emitter: &SignalEmitter<'_>,
        state: &str,
        peer_key: &str,
        user_id: &str,
    ) -> zbus::Result<()>;
}

/// Sends `StateChanged` to `owner` alone.
async fn tell(connection: &zbus::Connection, owner: &OwnedUniqueName, status: &Status) {
    let (state, peer, user_id) = status.fields();
    let Ok(emitter) = SignalEmitter::new(connection, OBJECT_PATH) else {
        return;
    };
    let emitter = emitter.set_destination(BusName::Unique(owner.as_ref()));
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

/// Makes, binds and announces an invitation. Returns its code, its label and
/// the wait for a helper.
async fn open(shared: &Shared) -> Result<(Code, String, impl Future<Output = Status> + '_), Error> {
    let identity = who_am_i(&shared.connection).await?;
    let addresses = (shared.lan.addresses)();
    if addresses.is_empty() {
        return Err(Error::NoNetwork(
            "there is no local network to listen on".into(),
        ));
    }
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
    if let Some(slot) = &mut shared.slots.lock().await.slot {
        slot.stop().await;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
