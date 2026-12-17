//! The identity device's Matrix keys: the Olm account of the device Online
//! Accounts signed in as, which signs the binding.
//!
//! Online Accounts' Matrix provider signs in without end-to-end encryption,
//! so its device starts with no keys. tuna-identityd is the only user of
//! that device's keys: it makes the device's Olm account
//! (matrix-sdk-crypto's [`Account`]) once, keeps it in the Secret Service,
//! and uploads the device's signed `device_keys` with `/keys/upload`. Then
//! the device key Matrix publishes for the device is the key that signs
//! the binding, so a peer who trusts the device trusts the binding.
//!
//! - **Only device keys are uploaded**, no one-time or fallback keys. The
//!   device never reads encrypted messages, so other clients cannot start
//!   Olm sessions with it and do not share room keys with it.
//! - **A device that already has keys on the homeserver is never taken
//!   over.** If the homeserver publishes keys for the device ID that are
//!   not this account's (another client signed in with the same device, or
//!   the stored account was lost), the binding stays unsigned and the
//!   service says why: overwriting a published device key would break
//!   whoever holds it, and Matrix clients treat a changed device key as an
//!   attack.
//! - **The account is stored as matrix-sdk-crypto's `PickledAccount`**
//!   (JSON) in one Secret Service item per user and device, encrypted at
//!   rest by the keyring like the p2panda seed. It is the whole crypto
//!   store: without one-time keys, sessions or room keys there is nothing
//!   else to keep, so no SQLite store and no async runtime are needed.

use std::collections::HashMap;
use std::fmt;

use matrix_sdk_crypto::olm::{Account, PickledAccount};
use p2panda_core::Signature;
use ruma::{OwnedDeviceId, UserId};
use serde_json::Value;
use zeroize::Zeroizing;

use crate::binding::DeviceSigner;
use crate::keystore::{self, KeyError, SecretStore};
use crate::matrix::{ApiError, MatrixApi, Session};

/// The item's `xdg:schema`.
pub(crate) const SCHEMA: &str = "org.tunaos.Identity1.MatrixDevice";
const USER_ID: &str = "user-id";
const DEVICE_ID: &str = "device-id";
const LABEL: &str = "Tuna Accounts Matrix identity device";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DeviceError {
    /// The Secret Service failed, or holds several or a broken account.
    Store(String),
    /// The homeserver could not be asked or refused the keys.
    Homeserver(ApiError),
    /// The account's user or device ID is not a Matrix ID.
    BadId(String),
}

impl fmt::Display for DeviceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(error) => write!(f, "device keys: {error}"),
            Self::Homeserver(error) => write!(f, "device keys: {error}"),
            Self::BadId(id) => write!(f, "device keys: bad Matrix ID {id:?}"),
        }
    }
}

impl From<KeyError> for DeviceError {
    fn from(error: KeyError) -> Self {
        match error {
            KeyError::Ambiguous(count) => Self::Store(format!(
                "{count} Olm accounts are stored for this device ({SCHEMA})"
            )),
            other => Self::Store(other.to_string()),
        }
    }
}

impl From<ApiError> for DeviceError {
    fn from(error: ApiError) -> Self {
        Self::Homeserver(error)
    }
}

/// The identity device's keys, as far as they are established.
pub(crate) enum DeviceState {
    /// The homeserver publishes this account's keys for the device: the
    /// binding is signed with them.
    Ready(Device),
    /// The account exists but its keys are not on the homeserver yet
    /// (offline, or the upload failed): the binding is not signed yet.
    Pending(DeviceError),
    /// The homeserver publishes other keys for this device ID.
    HeldElsewhere,
}

/// The identity device's Olm account.
pub(crate) struct Device {
    account: Account,
}

impl Device {
    /// The device's Matrix ID.
    pub fn device_id(&self) -> &str {
        self.account.device_id().as_str()
    }

    /// The device's Ed25519 key, unpadded base64 as Matrix writes it.
    pub fn ed25519(&self) -> String {
        self.account.identity_keys().ed25519.to_base64()
    }

    /// The device's Ed25519 public key.
    pub fn ed25519_pubkey(&self) -> matrix_sdk_crypto::vodozemac::Ed25519PublicKey {
        self.account.identity_keys().ed25519
    }

    /// Signs a canonical JSON string with the device's Ed25519 key.
    pub fn sign_canonical(&self, message: &str) -> matrix_sdk_crypto::vodozemac::Ed25519Signature {
        self.account.sign(message)
    }

    /// The device's Ed25519 key as a p2panda verifying key, to check
    /// signatures with [`crate::binding::Binding::verify_device_signature`].
    pub fn verifying_key(&self) -> p2panda_core::VerifyingKey {
        let bytes = self.account.identity_keys().ed25519.as_bytes().to_owned();
        p2panda_core::VerifyingKey::from_bytes(&bytes)
            .expect("an Olm account's Ed25519 key is a valid key")
    }

    fn device_keys_json(&self) -> Value {
        serde_json::to_value(self.account.device_keys())
            .expect("device keys always serialize to JSON")
    }
}

impl DeviceSigner for Device {
    fn sign(&self, message: &[u8]) -> Signature {
        // Matrix signs canonical JSON, which is UTF-8; the account's
        // signing API takes it as a string.
        let message = std::str::from_utf8(message).expect("the device signs canonical JSON");
        let signature = self.account.sign(message);
        Signature::try_from(signature.to_bytes().as_slice())
            .expect("an Ed25519 signature is 64 bytes")
    }
}

/// The identity device's keys for `user_id`'s `device_id`: loads its Olm
/// account, makes and uploads it if there is none and the homeserver has
/// no keys for the device, and reports whether the homeserver publishes
/// it. `session` is None when there is no access token (offline or signed
/// out); a stored, published account still signs then.
///
/// The caller serializes calls (it owns the bus name).
pub(crate) async fn establish(
    store: &impl SecretStore,
    api: &impl MatrixApi,
    user_id: &str,
    device_id: &str,
    session: Option<&Session>,
) -> Result<DeviceState, DeviceError> {
    let attributes = HashMap::from([
        ("xdg:schema", SCHEMA),
        (USER_ID, user_id),
        (DEVICE_ID, device_id),
    ]);
    let device = match load(store, &attributes, user_id, device_id).await? {
        Some(device) => device,
        None => {
            let Some(session) = session else {
                return Err(DeviceError::Homeserver(ApiError::Unreachable(
                    "no access token".into(),
                )));
            };
            // Never mint keys for a device the homeserver already has
            // keys for: someone else holds it.
            if api.own_device_keys(session).await?.is_some() {
                return Ok(DeviceState::HeldElsewhere);
            }
            let user = UserId::parse(user_id).map_err(|_| DeviceError::BadId(user_id.into()))?;
            let account = Account::with_device_id(&user, &OwnedDeviceId::from(device_id));
            save(store, &attributes, &account, false).await?;
            // Read back, so an account the store did not keep never
            // publishes keys nobody holds.
            let stored = load(store, &attributes, user_id, device_id)
                .await?
                .ok_or_else(|| DeviceError::Store("the new Olm account was not kept".into()))?;
            if stored.ed25519() != (Device { account }).ed25519() {
                return Err(DeviceError::Store(
                    "a different Olm account was stored".into(),
                ));
            }
            stored
        }
    };
    if device.account.shared() {
        return Ok(DeviceState::Ready(device));
    }
    let Some(session) = session else {
        return Ok(DeviceState::Pending(DeviceError::Homeserver(
            ApiError::Unreachable("no access token".into()),
        )));
    };
    match publish(api, session, &device).await {
        Ok(true) => {}
        Ok(false) => return Ok(DeviceState::HeldElsewhere),
        Err(error) => return Ok(DeviceState::Pending(error)),
    }
    let mut device = device;
    device.account.mark_as_shared();
    // Remember it, so the binding is signed offline too. If this fails the
    // next read asks the homeserver again and finds the same keys.
    if let Err(error) = save(store, &attributes, &device.account, true).await {
        eprintln!("tuna-identityd: cannot record the published device keys: {error}");
    }
    Ok(DeviceState::Ready(device))
}

/// Makes the homeserver publish the device's keys: true when it publishes
/// exactly this account's Ed25519 key, false when it publishes another.
async fn publish(
    api: &impl MatrixApi,
    session: &Session,
    device: &Device,
) -> Result<bool, DeviceError> {
    let ours = device.ed25519();
    let key_id = format!("ed25519:{}", session.device_id);
    let published = |keys: &Value| keys["keys"][&key_id].as_str() == Some(ours.as_str());
    match api.own_device_keys(session).await? {
        Some(keys) => return Ok(published(&keys)),
        None => {
            api.upload_device_keys(session, device.device_keys_json())
                .await?
        }
    }
    // Check what the homeserver now publishes, rather than trusting that
    // the upload took.
    match api.own_device_keys(session).await? {
        Some(keys) => Ok(published(&keys)),
        None => Err(DeviceError::Homeserver(ApiError::Malformed(
            "the uploaded device keys are not published".into(),
        ))),
    }
}

async fn load(
    store: &impl SecretStore,
    attributes: &HashMap<&str, &str>,
    user_id: &str,
    device_id: &str,
) -> Result<Option<Device>, DeviceError> {
    let Some(item) = keystore::search_one(store, attributes).await? else {
        return Ok(None);
    };
    let pickle: PickledAccount = serde_json::from_slice(&item.secret)
        .map_err(|_| DeviceError::Store("the stored Olm account is not a pickle".into()))?;
    let account = Account::from_pickle(pickle)
        .map_err(|error| DeviceError::Store(format!("the stored Olm account: {error}")))?;
    if account.user_id().as_str() != user_id || account.device_id().as_str() != device_id {
        return Err(DeviceError::Store(
            "the stored Olm account is for another device".into(),
        ));
    }
    Ok(Some(Device { account }))
}

async fn save(
    store: &impl SecretStore,
    attributes: &HashMap<&str, &str>,
    account: &Account,
    replace: bool,
) -> Result<(), DeviceError> {
    let pickle = Zeroizing::new(
        serde_json::to_vec(&account.pickle()).expect("an account pickle serializes to JSON"),
    );
    store.create(LABEL, attributes, &pickle, replace).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::binding::Binding;
    use crate::keystore::memory::MemoryStore;
    use crate::matrix::memory::MemoryHomeserver;
    use p2panda_core::SigningKey;

    const ALICE: &str = "@alice:example.org";
    const DEVICE: &str = "TUNADEVICE";

    fn session(device_id: &str) -> Session {
        Session {
            homeserver_url: "https://matrix.example.org".into(),
            user_id: ALICE.into(),
            device_id: device_id.into(),
            token: Zeroizing::new("mat_token".into()),
        }
    }

    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        zbus::block_on(future)
    }

    fn ready(state: DeviceState) -> Device {
        match state {
            DeviceState::Ready(device) => device,
            DeviceState::Pending(error) => panic!("pending: {error}"),
            DeviceState::HeldElsewhere => panic!("held elsewhere"),
        }
    }

    #[test]
    fn a_new_device_uploads_its_keys_once_and_signs_the_binding() {
        let store = MemoryStore::default();
        let server = MemoryHomeserver::default();
        let s = session(DEVICE);
        let device = ready(block_on(establish(&store, &server, ALICE, DEVICE, Some(&s))).unwrap());
        assert_eq!(server.state.lock().unwrap().uploads, 1);

        // The homeserver publishes the device's signed keys: Ed25519 and
        // Curve25519, and no one-time keys.
        let published =
            server.state.lock().unwrap().device_keys[&(ALICE.into(), DEVICE.into())].clone();
        assert_eq!(
            published["keys"][format!("ed25519:{DEVICE}")],
            device.ed25519()
        );
        assert!(published["keys"][format!("curve25519:{DEVICE}")].is_string());
        assert!(published["signatures"][ALICE][format!("ed25519:{DEVICE}")].is_string());

        // The binding's device signature verifies with the published key.
        let mut binding =
            Binding::issue(&SigningKey::generate(), 1_733_390_000, ALICE, DEVICE).unwrap();
        binding.sign_as_device(&device);
        binding
            .verify_device_signature(&device.verifying_key())
            .unwrap();
        let other = SigningKey::generate().verifying_key();
        assert!(binding.verify_device_signature(&other).is_err());

        // One item, holding no secret in its attributes; later reads load
        // it and do not upload again, even offline.
        let items = store.items.lock().unwrap().clone();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].0["xdg:schema"], SCHEMA);
        assert_eq!(items[0].0.len(), 3);
        let again = ready(block_on(establish(&store, &server, ALICE, DEVICE, Some(&s))).unwrap());
        assert_eq!(again.ed25519(), device.ed25519());
        let offline = ready(block_on(establish(&store, &server, ALICE, DEVICE, None)).unwrap());
        assert_eq!(offline.ed25519(), device.ed25519());
        assert_eq!(server.state.lock().unwrap().uploads, 1);
        assert_eq!(store.items.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_device_with_someone_elses_keys_is_not_taken_over() {
        let store = MemoryStore::default();
        let server = MemoryHomeserver::default();
        let s = session(DEVICE);
        server.state.lock().unwrap().device_keys.insert(
            (ALICE.into(), DEVICE.into()),
            serde_json::json!({"keys": {format!("ed25519:{DEVICE}"): "someoneelse"}}),
        );
        assert!(matches!(
            block_on(establish(&store, &server, ALICE, DEVICE, Some(&s))).unwrap(),
            DeviceState::HeldElsewhere
        ));
        assert!(store.items.lock().unwrap().is_empty(), "no keys minted");
        assert_eq!(server.state.lock().unwrap().uploads, 0);
    }

    #[test]
    fn an_upload_that_failed_is_retried_and_a_lost_upload_record_is_recovered() {
        let store = MemoryStore::default();
        let server = MemoryHomeserver::default();
        let s = session(DEVICE);
        // First read online: the account is made and uploaded. Then forget
        // that it was uploaded, as if recording it had failed.
        let device = ready(block_on(establish(&store, &server, ALICE, DEVICE, Some(&s))).unwrap());
        let mut account = Account::from_pickle(
            serde_json::from_slice(&store.items.lock().unwrap()[0].1).unwrap(),
        )
        .unwrap();
        assert!(account.shared());
        account = Account::from_pickle({
            let mut pickle = account.pickle();
            pickle.shared = false;
            pickle
        })
        .unwrap();
        store.items.lock().unwrap()[0].1 = serde_json::to_vec(&account.pickle()).unwrap();

        // Offline: pending, not signing with keys it cannot confirm.
        server.state.lock().unwrap().down = true;
        assert!(matches!(
            block_on(establish(&store, &server, ALICE, DEVICE, Some(&s))).unwrap(),
            DeviceState::Pending(DeviceError::Homeserver(ApiError::Unreachable(_)))
        ));
        // Back online: the homeserver already publishes these keys, so
        // they are not uploaded again.
        server.state.lock().unwrap().down = false;
        let again = ready(block_on(establish(&store, &server, ALICE, DEVICE, Some(&s))).unwrap());
        assert_eq!(again.ed25519(), device.ed25519());
        assert_eq!(server.state.lock().unwrap().uploads, 1);
    }

    #[test]
    fn without_a_token_no_account_is_made() {
        let store = MemoryStore::default();
        let server = MemoryHomeserver::default();
        assert!(block_on(establish(&store, &server, ALICE, DEVICE, None)).is_err());
        assert!(store.items.lock().unwrap().is_empty());
    }

    #[test]
    fn two_devices_of_one_account_have_their_own_keys() {
        let store = MemoryStore::default();
        let server = MemoryHomeserver::default();
        let a = ready(
            block_on(establish(
                &store,
                &server,
                ALICE,
                "TUNAA",
                Some(&session("TUNAA")),
            ))
            .unwrap(),
        );
        let b = ready(
            block_on(establish(
                &store,
                &server,
                ALICE,
                "TUNAB",
                Some(&session("TUNAB")),
            ))
            .unwrap(),
        );
        assert_ne!(a.ed25519(), b.ed25519());
        assert_eq!(store.items.lock().unwrap().len(), 2);
    }

    #[test]
    fn a_stored_account_for_another_device_is_refused() {
        let store = MemoryStore::default();
        let server = MemoryHomeserver::default();
        block_on(establish(
            &store,
            &server,
            ALICE,
            DEVICE,
            Some(&session(DEVICE)),
        ))
        .unwrap();
        // Relabel the item as another device's.
        store.items.lock().unwrap()[0]
            .0
            .insert(DEVICE_ID.into(), "OTHER".into());
        assert!(matches!(
            block_on(establish(&store, &server, ALICE, "OTHER", None)),
            Err(DeviceError::Store(_))
        ));
    }
}
