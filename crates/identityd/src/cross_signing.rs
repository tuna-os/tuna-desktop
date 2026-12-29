//! Matrix cross-signing verification and device self-signing (#1547).
//!
//! A peer's p2panda binding is trusted only when the full chain verifies:
//!
//! ```text
//! own identity device (oo7)
//!   └─► own master key
//!         └─► own user-signing key
//!               └─► peer master key
//!                     └─► peer self-signing key
//!                           └─► peer identity device key
//!                                 └─► peer binding ◄── peer p2panda key
//! ```
//!
//! When `UseRecoveryKey` opens secret storage (4S), if `m.cross_signing.master`
//! and `m.cross_signing.self_signing` are present, this module checks them
//! against the homeserver's published keys, signs our own identity device with
//! the self-signing key, and signs our own master key with our identity device.

use base64::engine::general_purpose::STANDARD_NO_PAD;
use base64::Engine as _;
use matrix_sdk_crypto::secret_storage::SecretStorageKey;
use matrix_sdk_crypto::types::{
    CrossSigningKey, DeviceKeys, MasterPubkey, SelfSigningPubkey, UserSigningPubkey,
};
use matrix_sdk_crypto::vodozemac::{Ed25519PublicKey, Ed25519SecretKey, Ed25519Signature};
use p2panda_core::VerifyingKey;
use ruma::DeviceKeyAlgorithm;
use serde::de::DeserializeOwned;
use serde_json::{json, Map, Value};
use zeroize::Zeroizing;

use crate::backup::{self, BackupError};
use crate::binding::{self, Binding};
use crate::device::Device;
use crate::matrix::{ApiError, KeyQueryResponse, MatrixApi, Session};

const MASTER_SECRET: &str = "m.cross_signing.master";
const SELF_SIGNING_SECRET: &str = "m.cross_signing.self_signing";

/// Result of resolving a Matrix user's MSC4133 binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedUser {
    /// The identity key first, then the apps' keys.
    pub keys: Vec<String>,
    pub verified: bool,
}

struct ParsedKey {
    key_id: String,
    pubkey: Ed25519PublicKey,
}

fn signable_canonical_json(value: &Value) -> Option<String> {
    let mut object = value.as_object()?.clone();
    object.remove("signatures");
    object.remove("unsigned");
    binding::canonical_json(&Value::Object(object)).ok()
}

fn verify_json_signature(
    signer_user_id: &str,
    signer_key_id: &str,
    public_key: &Ed25519PublicKey,
    value: &Value,
) -> bool {
    let Some(sig_b64) = value
        .get("signatures")
        .and_then(|sigs| sigs.get(signer_user_id))
        .and_then(|user_sigs| user_sigs.get(signer_key_id))
        .and_then(Value::as_str)
    else {
        return false;
    };
    let Ok(bytes) = STANDARD_NO_PAD.decode(sig_b64) else {
        return false;
    };
    let Ok(signature) = Ed25519Signature::from_slice(&bytes) else {
        return false;
    };
    let Some(canonical) = signable_canonical_json(value) else {
        return false;
    };
    public_key.verify(canonical.as_bytes(), &signature).is_ok()
}

fn signed_copy(
    value: &Value,
    signer_user_id: &str,
    signer_key_id: &str,
    sign: impl FnOnce(&str) -> Ed25519Signature,
) -> Option<Value> {
    let canonical = signable_canonical_json(value)?;
    let signature = sign(&canonical).to_base64();
    let mut object = value.as_object()?.clone();
    object.remove("unsigned");
    object.insert(
        "signatures".into(),
        json!({ signer_user_id: { signer_key_id: signature } }),
    );
    Some(Value::Object(object))
}

fn parse_cross_signing_key<K>(user_id: &str, value: &Value) -> Option<ParsedKey>
where
    K: DeserializeOwned + AsRef<CrossSigningKey>,
{
    let parsed: K = serde_json::from_value(value.clone()).ok()?;
    let inner = parsed.as_ref();
    if inner.user_id.as_str() != user_id {
        return None;
    }
    if inner.keys.iter().count() != 1 {
        return None;
    }
    let (key_id, pubkey) = inner.get_first_key_and_id()?;
    if key_id.algorithm() != DeviceKeyAlgorithm::Ed25519 {
        return None;
    }
    if key_id.key_name().as_str() != pubkey.to_base64().as_str() {
        return None;
    }
    signable_canonical_json(value)?;
    Some(ParsedKey {
        key_id: key_id.as_str().to_owned(),
        pubkey,
    })
}

fn parse_device_ed25519(user_id: &str, device_id: &str, value: &Value) -> Option<Ed25519PublicKey> {
    let parsed: DeviceKeys = serde_json::from_value(value.clone()).ok()?;
    if parsed.user_id.as_str() != user_id || parsed.device_id.as_str() != device_id {
        return None;
    }
    let ed25519 = parsed.ed25519_key()?;
    let key_id = format!("ed25519:{device_id}");
    if !verify_json_signature(user_id, &key_id, &ed25519, value) {
        return None;
    }
    Some(ed25519)
}

fn own_master_verified(
    keys: &KeyQueryResponse,
    own_user_id: &str,
    own_device: &Device,
) -> Option<ParsedKey> {
    let master_val = keys.master_keys.get(own_user_id)?;
    let master = parse_cross_signing_key::<MasterPubkey>(own_user_id, master_val)?;
    let dev_key_id = format!("ed25519:{}", own_device.device_id());
    if !verify_json_signature(
        own_user_id,
        &dev_key_id,
        &own_device.ed25519_pubkey(),
        master_val,
    ) {
        return None;
    }
    Some(master)
}

pub(crate) fn is_own_device_cross_signed(
    keys: &KeyQueryResponse,
    own_user_id: &str,
    own_device: &Device,
    target_device_id: &str,
) -> bool {
    let Some(master) = own_master_verified(keys, own_user_id, own_device) else {
        return false;
    };
    let Some(self_signing_val) = keys.self_signing_keys.get(own_user_id) else {
        return false;
    };
    let Some(self_signing) =
        parse_cross_signing_key::<SelfSigningPubkey>(own_user_id, self_signing_val)
    else {
        return false;
    };
    if !verify_json_signature(
        own_user_id,
        &master.key_id,
        &master.pubkey,
        self_signing_val,
    ) {
        return false;
    }
    let Some(device_val) = keys
        .device_keys
        .get(own_user_id)
        .and_then(|devices| devices.get(target_device_id))
    else {
        return false;
    };
    if parse_device_ed25519(own_user_id, target_device_id, device_val).is_none() {
        return false;
    }
    verify_json_signature(
        own_user_id,
        &self_signing.key_id,
        &self_signing.pubkey,
        device_val,
    )
}

fn verify_peer_chain(
    keys: &KeyQueryResponse,
    own_user_id: &str,
    own_device: &Device,
    peer_user_id: &str,
    peer_device_id: &str,
) -> bool {
    let Some(own_master) = own_master_verified(keys, own_user_id, own_device) else {
        return false;
    };
    let Some(own_user_signing_val) = keys.user_signing_keys.get(own_user_id) else {
        return false;
    };
    let Some(own_user_signing) =
        parse_cross_signing_key::<UserSigningPubkey>(own_user_id, own_user_signing_val)
    else {
        return false;
    };
    if !verify_json_signature(
        own_user_id,
        &own_master.key_id,
        &own_master.pubkey,
        own_user_signing_val,
    ) {
        return false;
    }
    let Some(peer_master_val) = keys.master_keys.get(peer_user_id) else {
        return false;
    };
    let Some(peer_master) = parse_cross_signing_key::<MasterPubkey>(peer_user_id, peer_master_val)
    else {
        return false;
    };
    if !verify_json_signature(
        own_user_id,
        &own_user_signing.key_id,
        &own_user_signing.pubkey,
        peer_master_val,
    ) {
        return false;
    }
    let Some(peer_self_signing_val) = keys.self_signing_keys.get(peer_user_id) else {
        return false;
    };
    let Some(peer_self_signing) =
        parse_cross_signing_key::<SelfSigningPubkey>(peer_user_id, peer_self_signing_val)
    else {
        return false;
    };
    if !verify_json_signature(
        peer_user_id,
        &peer_master.key_id,
        &peer_master.pubkey,
        peer_self_signing_val,
    ) {
        return false;
    }
    let Some(peer_device_val) = keys
        .device_keys
        .get(peer_user_id)
        .and_then(|devices| devices.get(peer_device_id))
    else {
        return false;
    };
    if parse_device_ed25519(peer_user_id, peer_device_id, peer_device_val).is_none() {
        return false;
    }
    verify_json_signature(
        peer_user_id,
        &peer_self_signing.key_id,
        &peer_self_signing.pubkey,
        peer_device_val,
    )
}

/// Checks `binding`'s device signature against `target_user_id`'s self-signed
/// device keys in `keys`.
fn verify_binding_from_keys(
    keys: &KeyQueryResponse,
    target_user_id: &str,
    binding: &Binding,
) -> bool {
    let Some(device_val) = keys
        .device_keys
        .get(target_user_id)
        .and_then(|devices| devices.get(binding.device_id()))
    else {
        return false;
    };
    let Some(device_ed25519) =
        parse_device_ed25519(target_user_id, binding.device_id(), device_val)
    else {
        return false;
    };
    let Ok(device_verifying) = VerifyingKey::from_bytes(device_ed25519.as_bytes()) else {
        return false;
    };
    binding.verify_device_signature(&device_verifying).is_ok()
}

/// Whether `binding` (for `own_user_id`) carries a valid device signature
/// from `own_device` itself or from another device of `own_user_id` that is
/// cross-signed under a master key `own_device` signed.
pub(crate) fn verify_own_binding(
    keys: Option<&KeyQueryResponse>,
    own_user_id: &str,
    own_device: &Device,
    binding: &Binding,
) -> bool {
    if binding.user_id() != own_user_id {
        return false;
    }
    if binding.device_id() == own_device.device_id() {
        return binding
            .verify_device_signature(&own_device.verifying_key())
            .is_ok();
    }
    keys.is_some_and(|keys| {
        verify_binding_from_keys(keys, own_user_id, binding)
            && is_own_device_cross_signed(keys, own_user_id, own_device, binding.device_id())
    })
}

/// Whether our own identity device is cross-signed under a master key
/// that our device itself signed.
#[cfg(test)]
pub(crate) async fn own_device_cross_signed(
    api: &impl MatrixApi,
    session: &Session,
    own_device: &Device,
) -> Result<bool, ApiError> {
    let keys = api.query_keys(session, &[&session.user_id]).await?;
    Ok(is_own_device_cross_signed(
        &keys,
        &session.user_id,
        own_device,
        own_device.device_id(),
    ))
}

async fn decrypt_ed25519_secret(
    api: &impl MatrixApi,
    session: &Session,
    key: &SecretStorageKey,
    secret_name: &str,
) -> Result<Option<Ed25519SecretKey>, BackupError> {
    let Some(plaintext) = backup::decrypt_secret(api, session, key, secret_name).await? else {
        return Ok(None);
    };
    let text = Zeroizing::new(
        String::from_utf8(plaintext.to_vec())
            .map_err(|_| BackupError::Corrupt(format!("{secret_name} is not UTF-8")))?,
    );
    let secret = Ed25519SecretKey::from_base64(text.trim())
        .map_err(|_| BackupError::Corrupt(format!("{secret_name} is not an Ed25519 seed")))?;
    Ok(Some(secret))
}

/// Using the unlocked 4S key, signs our own master key with our identity
/// device and signs our own identity device with our self-signing key, when
/// those secrets exist in 4S and match the keys on the homeserver.
pub(crate) async fn sign_own_identity_from_4s(
    api: &impl MatrixApi,
    session: &Session,
    key: &SecretStorageKey,
    own_device: &Device,
) -> Result<(), BackupError> {
    let keys = api.query_keys(session, &[&session.user_id]).await?;
    let mut user_signed = Map::new();

    let master_secret = decrypt_ed25519_secret(api, session, key, MASTER_SECRET).await?;
    if let (Some(master_secret), Some(master_val)) =
        (&master_secret, keys.master_keys.get(&session.user_id))
    {
        let master = parse_cross_signing_key::<MasterPubkey>(&session.user_id, master_val)
            .ok_or_else(|| BackupError::Corrupt("malformed master key on homeserver".into()))?;
        if master.pubkey != master_secret.public_key() {
            return Err(BackupError::Corrupt(
                "m.cross_signing.master in 4S does not match the homeserver".into(),
            ));
        }
        let dev_key_id = format!("ed25519:{}", own_device.device_id());
        if !verify_json_signature(
            &session.user_id,
            &dev_key_id,
            &own_device.ed25519_pubkey(),
            master_val,
        ) {
            if let Some(signed) = signed_copy(master_val, &session.user_id, &dev_key_id, |msg| {
                own_device.sign_canonical(msg)
            }) {
                user_signed.insert(master.pubkey.to_base64(), signed);
            }
        }
    }

    let self_signing_secret =
        decrypt_ed25519_secret(api, session, key, SELF_SIGNING_SECRET).await?;
    if let (Some(self_signing_secret), Some(self_signing_val)) = (
        &self_signing_secret,
        keys.self_signing_keys.get(&session.user_id),
    ) {
        let self_signing =
            parse_cross_signing_key::<SelfSigningPubkey>(&session.user_id, self_signing_val)
                .ok_or_else(|| {
                    BackupError::Corrupt("malformed self-signing key on homeserver".into())
                })?;
        if self_signing.pubkey != self_signing_secret.public_key() {
            return Err(BackupError::Corrupt(
                "m.cross_signing.self_signing in 4S does not match the homeserver".into(),
            ));
        }
        let Some(master_val) = keys.master_keys.get(&session.user_id) else {
            return Err(BackupError::Corrupt(
                "self-signing key has no master key on homeserver".into(),
            ));
        };
        let master = parse_cross_signing_key::<MasterPubkey>(&session.user_id, master_val)
            .ok_or_else(|| BackupError::Corrupt("malformed master key on homeserver".into()))?;
        if !verify_json_signature(
            &session.user_id,
            &master.key_id,
            &master.pubkey,
            self_signing_val,
        ) {
            return Err(BackupError::Corrupt(
                "self-signing key on homeserver is not signed by master key".into(),
            ));
        }
        if let Some(device_val) = keys
            .device_keys
            .get(&session.user_id)
            .and_then(|devices| devices.get(own_device.device_id()))
        {
            if parse_device_ed25519(&session.user_id, own_device.device_id(), device_val).is_some()
                && !verify_json_signature(
                    &session.user_id,
                    &self_signing.key_id,
                    &self_signing.pubkey,
                    device_val,
                )
            {
                if let Some(signed) =
                    signed_copy(device_val, &session.user_id, &self_signing.key_id, |msg| {
                        self_signing_secret.sign(msg.as_bytes())
                    })
                {
                    user_signed.insert(own_device.device_id().to_owned(), signed);
                }
            }
        }
    }

    if !user_signed.is_empty() {
        api.upload_signatures(session, json!({ &session.user_id: user_signed }))
            .await?;
    }
    Ok(())
}

/// Resolves `target_user_id`'s MSC4133 `org.tunaos.p2panda.keys` profile field
/// and checks the cross-signing chain from `own_device`.
pub(crate) async fn resolve_user(
    api: &impl MatrixApi,
    session: &Session,
    own_device: Option<&Device>,
    target_user_id: &str,
) -> Result<ResolvedUser, ApiError> {
    let Some(field_value) = api
        .profile_field(session, target_user_id, binding::PROFILE_FIELD)
        .await?
    else {
        return Ok(ResolvedUser {
            keys: Vec::new(),
            verified: false,
        });
    };
    let Ok(binding) = Binding::from_value(field_value) else {
        return Ok(ResolvedUser {
            keys: Vec::new(),
            verified: false,
        });
    };
    if binding.user_id() != target_user_id {
        return Ok(ResolvedUser {
            keys: Vec::new(),
            verified: false,
        });
    }

    let query_users: Vec<&str> = if target_user_id == session.user_id {
        vec![&session.user_id]
    } else {
        vec![&session.user_id, target_user_id]
    };
    let keys = api.query_keys(session, &query_users).await?;
    if !verify_binding_from_keys(&keys, target_user_id, &binding) {
        return Ok(ResolvedUser {
            keys: Vec::new(),
            verified: false,
        });
    }

    let verified = match own_device {
        Some(own_device) if target_user_id == session.user_id => {
            is_own_device_cross_signed(&keys, &session.user_id, own_device, binding.device_id())
        }
        Some(own_device) => verify_peer_chain(
            &keys,
            &session.user_id,
            own_device,
            target_user_id,
            binding.device_id(),
        ),
        None => false,
    };

    Ok(ResolvedUser {
        keys: binding.all_keys().map(VerifyingKey::to_hex).collect(),
        verified,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::device::{self, DeviceState};
    use crate::keystore::memory::MemoryStore;
    use crate::matrix::memory::MemoryHomeserver;
    use p2panda_core::SigningKey;
    use ruma::events::secret::request::SecretName;

    /// The private cross-signing keys a person's Matrix client makes.
    pub(crate) struct TestCrossSigning {
        master: Ed25519SecretKey,
        self_signing: Ed25519SecretKey,
        user_signing: Ed25519SecretKey,
    }

    impl TestCrossSigning {
        pub fn generate() -> Self {
            Self {
                master: Ed25519SecretKey::new(),
                self_signing: Ed25519SecretKey::new(),
                user_signing: Ed25519SecretKey::new(),
            }
        }

        /// The public keys, as `keys/device_signing/upload` takes them.
        pub fn upload_body(&self, user_id: &str) -> Value {
            let signer = Some((user_id, &self.master));
            json!({
                "master_key":
                    make_cross_signing_json(user_id, "master", &self.master, None),
                "self_signing_key":
                    make_cross_signing_json(user_id, "self_signing", &self.self_signing, signer),
                "user_signing_key":
                    make_cross_signing_json(user_id, "user_signing", &self.user_signing, signer),
            })
        }

        /// Stores the private seeds in 4S under `recovery_key`.
        pub async fn store_in_4s(
            &self,
            api: &impl MatrixApi,
            session: &Session,
            recovery_key: &str,
        ) {
            let storage_key = backup::unlock(api, session, recovery_key).await.unwrap();
            for (secret_name, secret) in [
                (MASTER_SECRET, &self.master),
                (SELF_SIGNING_SECRET, &self.self_signing),
                ("m.cross_signing.user_signing", &self.user_signing),
            ] {
                let seed = Zeroizing::new(secret.to_base64());
                let data =
                    storage_key.encrypt(seed.as_bytes().to_vec(), &SecretName::from(secret_name));
                let mut encrypted = Map::new();
                encrypted.insert(
                    storage_key.key_id().to_owned(),
                    serde_json::to_value(data).unwrap(),
                );
                api.set_account_data(session, secret_name, json!({ "encrypted": encrypted }))
                    .await
                    .unwrap();
            }
        }
    }

    fn make_cross_signing_json(
        user_id: &str,
        usage: &str,
        secret: &Ed25519SecretKey,
        signer: Option<(&str, &Ed25519SecretKey)>,
    ) -> Value {
        let pub_b64 = secret.public_key().to_base64();
        let key_id = format!("ed25519:{pub_b64}");
        let base = json!({
            "user_id": user_id,
            "usage": [usage],
            "keys": { key_id: pub_b64 },
        });
        if let Some((signer_id, signer_secret)) = signer {
            let signer_key_id = format!("ed25519:{}", signer_secret.public_key().to_base64());
            signed_copy(&base, signer_id, &signer_key_id, |msg| {
                signer_secret.sign(msg.as_bytes())
            })
            .unwrap()
        } else {
            base
        }
    }

    /// Sets up cross-signing keys on `server` and stores their private seeds
    /// in 4S under `recovery_key`, as a Matrix client does.
    pub(crate) async fn set_up_cross_signing(
        server: &MemoryHomeserver,
        session: &Session,
        recovery_key: &str,
    ) -> TestCrossSigning {
        let keys = TestCrossSigning::generate();
        let mut body = keys.upload_body(&session.user_id);
        {
            let mut state = server.state.lock().unwrap();
            let user_id = &session.user_id;
            state
                .master_keys
                .insert(user_id.clone(), body["master_key"].take());
            state
                .self_signing_keys
                .insert(user_id.clone(), body["self_signing_key"].take());
            state
                .user_signing_keys
                .insert(user_id.clone(), body["user_signing_key"].take());
        }
        keys.store_in_4s(server, session, recovery_key).await;
        keys
    }

    /// Simulates SAS/QR verification in a Matrix client: `verifier` signs
    /// `peer_user_id`'s master key with `verifier`'s user-signing key.
    pub(crate) async fn verify_peer_master_key(
        api: &impl MatrixApi,
        verifier_session: &Session,
        verifier_keys: &TestCrossSigning,
        peer_user_id: &str,
    ) {
        let keys = api
            .query_keys(verifier_session, &[peer_user_id])
            .await
            .unwrap();
        let peer_master = keys.master_keys.get(peer_user_id).unwrap();
        let parsed = parse_cross_signing_key::<MasterPubkey>(peer_user_id, peer_master).unwrap();
        let signer_key_id = format!(
            "ed25519:{}",
            verifier_keys.user_signing.public_key().to_base64()
        );
        let signed = signed_copy(
            peer_master,
            &verifier_session.user_id,
            &signer_key_id,
            |msg| verifier_keys.user_signing.sign(msg.as_bytes()),
        )
        .unwrap();
        api.upload_signatures(
            verifier_session,
            json!({ peer_user_id: { parsed.pubkey.to_base64(): signed } }),
        )
        .await
        .unwrap();
    }

    fn session(user_id: &str, device_id: &str) -> Session {
        Session {
            homeserver_url: "https://matrix.example.org".into(),
            user_id: user_id.into(),
            device_id: device_id.into(),
            token: Zeroizing::new("mat_token".into()),
        }
    }

    fn ready(state: DeviceState) -> Device {
        match state {
            DeviceState::Ready(device) => device,
            _ => panic!("device not ready"),
        }
    }

    #[test]
    fn peer_is_unverified_before_sas_verified_after_and_rejected_when_tampered() {
        zbus::block_on(async {
            let server = MemoryHomeserver::default();
            let alice_s = session("@alice:example.org", "TUNAA");
            let bob_s = session("@bob:example.org", "TUNAB");

            let alice_rec = backup::set_up_secret_storage(&server, &alice_s)
                .await
                .unwrap();
            let bob_rec = backup::set_up_secret_storage(&server, &bob_s)
                .await
                .unwrap();
            let _alice_cs = set_up_cross_signing(&server, &alice_s, &alice_rec).await;
            let bob_cs = set_up_cross_signing(&server, &bob_s, &bob_rec).await;

            let alice_store = MemoryStore::default();
            let bob_store = MemoryStore::default();
            let alice_dev = ready(
                device::establish(
                    &alice_store,
                    &server,
                    &alice_s.user_id,
                    &alice_s.device_id,
                    Some(&alice_s),
                )
                .await
                .unwrap(),
            );
            let bob_dev = ready(
                device::establish(
                    &bob_store,
                    &server,
                    &bob_s.user_id,
                    &bob_s.device_id,
                    Some(&bob_s),
                )
                .await
                .unwrap(),
            );

            let alice_key = backup::unlock(&server, &alice_s, &alice_rec).await.unwrap();
            let bob_key = backup::unlock(&server, &bob_s, &bob_rec).await.unwrap();
            sign_own_identity_from_4s(&server, &alice_s, &alice_key, &alice_dev)
                .await
                .unwrap();
            sign_own_identity_from_4s(&server, &bob_s, &bob_key, &bob_dev)
                .await
                .unwrap();
            assert!(own_device_cross_signed(&server, &alice_s, &alice_dev)
                .await
                .unwrap());
            assert!(own_device_cross_signed(&server, &bob_s, &bob_dev)
                .await
                .unwrap());

            let alice_p2p = SigningKey::generate();
            let mut binding = Binding::issue(
                &alice_p2p,
                1_733_390_000,
                &alice_s.user_id,
                &alice_s.device_id,
            )
            .unwrap();
            binding.sign_as_device(&alice_dev);
            server
                .set_profile_field(&alice_s, binding::PROFILE_FIELD, binding.to_value())
                .await
                .unwrap();

            // Before SAS verification: Bob sees Alice's key, unverified.
            let before = resolve_user(&server, &bob_s, Some(&bob_dev), &alice_s.user_id)
                .await
                .unwrap();
            assert_eq!(before.keys, vec![alice_p2p.verifying_key().to_hex()]);
            assert!(!before.verified);

            // After SAS verification: Bob's user-signing key signs Alice's master key.
            verify_peer_master_key(&server, &bob_s, &bob_cs, &alice_s.user_id).await;
            let after = resolve_user(&server, &bob_s, Some(&bob_dev), &alice_s.user_id)
                .await
                .unwrap();
            assert_eq!(after.keys, vec![alice_p2p.verifying_key().to_hex()]);
            assert!(after.verified);

            // Server-side tampering: replacing Alice's profile field with a
            // key signed by an attacker fails verification.
            let evil_p2p = SigningKey::generate();
            let mut evil_binding = Binding::issue(
                &evil_p2p,
                1_733_390_001,
                &alice_s.user_id,
                &alice_s.device_id,
            )
            .unwrap();
            // Even if signed with a different device key, it won't match TUNAA.
            let evil_dev = SigningKey::generate();
            struct FakeDev(SigningKey);
            impl crate::binding::DeviceSigner for FakeDev {
                fn sign(&self, msg: &[u8]) -> p2panda_core::Signature {
                    self.0.sign(msg)
                }
            }
            evil_binding.sign_as_device(&FakeDev(evil_dev));
            server
                .set_profile_field(&alice_s, binding::PROFILE_FIELD, evil_binding.to_value())
                .await
                .unwrap();
            let tampered = resolve_user(&server, &bob_s, Some(&bob_dev), &alice_s.user_id)
                .await
                .unwrap();
            assert!(tampered.keys.is_empty());
            assert!(!tampered.verified);
        });
    }

    #[test]
    fn homeserver_cannot_spoof_our_own_master_key_to_trust_a_peer() {
        zbus::block_on(async {
            let server = MemoryHomeserver::default();
            let alice_s = session("@alice:example.org", "TUNAA");
            let bob_s = session("@bob:example.org", "TUNAB");

            let alice_rec = backup::set_up_secret_storage(&server, &alice_s)
                .await
                .unwrap();
            let _alice_cs = set_up_cross_signing(&server, &alice_s, &alice_rec).await;
            let alice_store = MemoryStore::default();
            let bob_store = MemoryStore::default();
            let alice_dev = ready(
                device::establish(
                    &alice_store,
                    &server,
                    &alice_s.user_id,
                    &alice_s.device_id,
                    Some(&alice_s),
                )
                .await
                .unwrap(),
            );
            let bob_dev = ready(
                device::establish(
                    &bob_store,
                    &server,
                    &bob_s.user_id,
                    &bob_s.device_id,
                    Some(&bob_s),
                )
                .await
                .unwrap(),
            );
            let alice_key = backup::unlock(&server, &alice_s, &alice_rec).await.unwrap();
            sign_own_identity_from_4s(&server, &alice_s, &alice_key, &alice_dev)
                .await
                .unwrap();

            // Homeserver fabricates Bob's cross-signing keys without Bob's device
            // signature on Bob's master key, and signs Alice's master key with it.
            let fake_bob_master = Ed25519SecretKey::new();
            let fake_bob_user = Ed25519SecretKey::new();
            let fake_master_json =
                make_cross_signing_json(&bob_s.user_id, "master", &fake_bob_master, None);
            let fake_user_json = make_cross_signing_json(
                &bob_s.user_id,
                "user_signing",
                &fake_bob_user,
                Some((&bob_s.user_id, &fake_bob_master)),
            );
            {
                let mut state = server.state.lock().unwrap();
                state
                    .master_keys
                    .insert(bob_s.user_id.clone(), fake_master_json);
                state
                    .user_signing_keys
                    .insert(bob_s.user_id.clone(), fake_user_json);
            }
            let fake_cs = TestCrossSigning {
                user_signing: fake_bob_user,
                ..TestCrossSigning::generate()
            };
            verify_peer_master_key(&server, &bob_s, &fake_cs, &alice_s.user_id).await;

            let alice_p2p = SigningKey::generate();
            let mut binding = Binding::issue(
                &alice_p2p,
                1_733_390_000,
                &alice_s.user_id,
                &alice_s.device_id,
            )
            .unwrap();
            binding.sign_as_device(&alice_dev);
            server
                .set_profile_field(&alice_s, binding::PROFILE_FIELD, binding.to_value())
                .await
                .unwrap();

            let resolved = resolve_user(&server, &bob_s, Some(&bob_dev), &alice_s.user_id)
                .await
                .unwrap();
            assert_eq!(resolved.keys, vec![alice_p2p.verifying_key().to_hex()]);
            assert!(
                !resolved.verified,
                "Bob's device never signed Bob's master key, so the chain must not verify"
            );
        });
    }

    #[test]
    fn own_binding_verifies_for_cross_signed_own_device_and_rejects_untrusted() {
        zbus::block_on(async {
            let server = MemoryHomeserver::default();
            let alice_a = session("@alice:example.org", "TUNAA");
            let alice_b = session("@alice:example.org", "TUNAB");
            let alice_c = session("@alice:example.org", "TUNAC");

            let rec = backup::set_up_secret_storage(&server, &alice_a)
                .await
                .unwrap();
            let _cs = set_up_cross_signing(&server, &alice_a, &rec).await;

            let store_a = MemoryStore::default();
            let store_b = MemoryStore::default();
            let store_c = MemoryStore::default();
            let dev_a = ready(
                device::establish(
                    &store_a,
                    &server,
                    &alice_a.user_id,
                    &alice_a.device_id,
                    Some(&alice_a),
                )
                .await
                .unwrap(),
            );
            let dev_b = ready(
                device::establish(
                    &store_b,
                    &server,
                    &alice_b.user_id,
                    &alice_b.device_id,
                    Some(&alice_b),
                )
                .await
                .unwrap(),
            );
            let dev_c = ready(
                device::establish(
                    &store_c,
                    &server,
                    &alice_c.user_id,
                    &alice_c.device_id,
                    Some(&alice_c),
                )
                .await
                .unwrap(),
            );

            let key = backup::unlock(&server, &alice_a, &rec).await.unwrap();
            sign_own_identity_from_4s(&server, &alice_a, &key, &dev_a)
                .await
                .unwrap();
            sign_own_identity_from_4s(&server, &alice_b, &key, &dev_b)
                .await
                .unwrap();

            let p2p = SigningKey::generate();
            let mut binding_a =
                Binding::issue(&p2p, 1_733_390_000, &alice_a.user_id, "TUNAA").unwrap();
            binding_a.sign_as_device(&dev_a);

            let keys = server
                .query_keys(&alice_b, &[&alice_b.user_id])
                .await
                .unwrap();
            assert!(verify_own_binding(
                Some(&keys),
                &alice_b.user_id,
                &dev_b,
                &binding_a
            ));
            assert!(verify_own_binding(
                None,
                &alice_a.user_id,
                &dev_a,
                &binding_a
            ));
            // Device C was never cross-signed, so it neither trusts A nor is trusted by B.
            assert!(!verify_own_binding(
                Some(&keys),
                &alice_c.user_id,
                &dev_c,
                &binding_a
            ));
            let mut binding_c =
                Binding::issue(&p2p, 1_733_390_000, &alice_c.user_id, "TUNAC").unwrap();
            binding_c.sign_as_device(&dev_c);
            assert!(!verify_own_binding(
                Some(&keys),
                &alice_b.user_id,
                &dev_b,
                &binding_c
            ));
        });
    }
}
