//! The p2panda key's backup in Matrix secret storage (4S, MSC1946; spec
//! "Secret storage"), so a second machine of the same person restores the
//! same key instead of making another.
//!
//! - **Where.** The global account data `org.tunaos.p2panda.identity`, the
//!   secret's name, encrypted with `m.secret_storage.v1.aes-hmac-sha2` under
//!   the account's default secret storage key
//!   (`m.secret_storage.default_key`):
//!   `{"encrypted": {"<key id>": {"iv", "ciphertext", "mac"}}}`.
//!   matrix-sdk-crypto's [`SecretStorageKey`] does the key checks and the
//!   encryption, which binds the secret's name into the key derivation.
//! - **What.** The secret is the JSON
//!   `{"created": <unix seconds>, "seed": "<unpadded base64>", "version": 1}`:
//!   the 32-byte Ed25519 seed, and the creation time the binding publishes,
//!   so every machine issues the same binding contents.
//! - **The recovery key.** Reading or writing the secret needs the secret
//!   storage key, which only the person has (their recovery key or
//!   passphrase, as Element calls them). The service never stores it: it
//!   is used for the one `UseRecoveryKey` call and wiped.
//! - **Not set up.** If the account has no default secret storage key, the
//!   service does not make one: that is the Matrix client's recovery set-up
//!   (with cross-signing), and a second, competing key would break it.

use std::fmt;

use base64::engine::general_purpose::STANDARD_NO_PAD;
use base64::Engine as _;
use matrix_sdk_crypto::secret_storage::{AesHmacSha2EncryptedData, SecretStorageKey};
use p2panda_core::identity::SIGNING_KEY_LEN;
use p2panda_core::SigningKey;
use ruma::events::secret::request::SecretName;
use ruma::events::secret_storage::key::{
    SecretStorageEncryptionAlgorithm, SecretStorageKeyEventContent,
};
use ruma::events::EventContentFromType;
use serde_json::{json, Map, Value};
use zeroize::Zeroizing;

use crate::keystore::Identity;
use crate::matrix::{ApiError, MatrixApi, Session};

/// The secret's name and account data type.
pub const SECRET_NAME: &str = "org.tunaos.p2panda.identity";
const DEFAULT_KEY: &str = "m.secret_storage.default_key";
const SECRET_VERSION: u64 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BackupError {
    /// The account has no default secret storage key.
    NoSecretStorage,
    /// The recovery key or passphrase does not open the default key.
    BadRecoveryKey,
    /// There is no backup under the default key.
    NoBackup,
    /// The backup holds another p2panda key than this machine's.
    Conflict,
    /// The backup or the key description is not what this service writes.
    Corrupt(String),
    Homeserver(ApiError),
}

impl fmt::Display for BackupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSecretStorage => f.write_str(
                "the Matrix account has no secret storage; set up recovery in a Matrix client first",
            ),
            Self::BadRecoveryKey => f.write_str("the recovery key does not open secret storage"),
            Self::NoBackup => write!(f, "no {SECRET_NAME} backup under the default key"),
            Self::Conflict => f.write_str("the backup holds a different p2panda identity"),
            Self::Corrupt(what) => write!(f, "the {SECRET_NAME} backup is unreadable: {what}"),
            Self::Homeserver(error) => write!(f, "{error}"),
        }
    }
}

impl From<ApiError> for BackupError {
    fn from(error: ApiError) -> Self {
        Self::Homeserver(error)
    }
}

/// What the account holds, read without the recovery key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Status {
    /// The default secret storage key's ID, if there is one.
    pub default_key: Option<String>,
    /// The secret storage key IDs the identity is backed up under.
    pub backed_up_under: Vec<String>,
}

impl Status {
    /// Whether there is a backup at all (a second machine must not make a
    /// new key then).
    pub fn exists(&self) -> bool {
        !self.backed_up_under.is_empty()
    }

    /// Whether the backup is under the current default key, so a recovery
    /// key opens it.
    pub fn current(&self) -> bool {
        self.default_key
            .as_ref()
            .is_some_and(|key| self.backed_up_under.contains(key))
    }
}

pub(crate) async fn status(api: &impl MatrixApi, session: &Session) -> Result<Status, ApiError> {
    let default_key = default_key_id(api, session).await?;
    let backed_up_under = match api.account_data(session, SECRET_NAME).await? {
        Some(content) => content
            .get("encrypted")
            .and_then(Value::as_object)
            .map(|encrypted| encrypted.keys().cloned().collect())
            .unwrap_or_default(),
        None => Vec::new(),
    };
    Ok(Status {
        default_key,
        backed_up_under,
    })
}

async fn default_key_id(
    api: &impl MatrixApi,
    session: &Session,
) -> Result<Option<String>, ApiError> {
    Ok(api
        .account_data(session, DEFAULT_KEY)
        .await?
        .and_then(|content| content.get("key")?.as_str().map(str::to_owned)))
}

/// Opens the default secret storage key with the person's recovery key or
/// passphrase.
pub(crate) async fn unlock(
    api: &impl MatrixApi,
    session: &Session,
    recovery_key: &str,
) -> Result<SecretStorageKey, BackupError> {
    let key_id = default_key_id(api, session)
        .await?
        .ok_or(BackupError::NoSecretStorage)?;
    let event_type = format!("m.secret_storage.key.{key_id}");
    let description = api
        .account_data(session, &event_type)
        .await?
        .ok_or(BackupError::NoSecretStorage)?;
    let raw = serde_json::value::to_raw_value(&description)
        .map_err(|error| BackupError::Corrupt(error.to_string()))?;
    let description = SecretStorageKeyEventContent::from_parts(&event_type, &raw)
        .map_err(|error| BackupError::Corrupt(format!("{event_type}: {error}")))?;
    // Without a key check matrix-sdk-crypto takes any input as the key (the
    // spec's "assume it is valid"), and this service writes the seed under
    // the key it opens: a key description anyone with the account's
    // access can write must prove the recovery key before it is used.
    let checked = matches!(
        &description.algorithm,
        SecretStorageEncryptionAlgorithm::V1AesHmacSha2(properties)
            if properties.iv.is_some() && properties.mac.is_some()
    );
    if !checked {
        return Err(BackupError::Corrupt(format!(
            "{event_type} has no key check (iv and mac)"
        )));
    }
    // A passphrase is stretched with PBKDF2 (500 000 rounds by default):
    // off the D-Bus executor.
    let recovery_key = Zeroizing::new(recovery_key.to_owned());
    blocking::unblock(move || SecretStorageKey::from_account_data(&recovery_key, description))
        .await
        .map_err(|_| BackupError::BadRecoveryKey)
}

/// Decrypts a 4S secret from global account data under `key`, if one exists
/// for `key.key_id()`.
pub(crate) async fn decrypt_secret(
    api: &impl MatrixApi,
    session: &Session,
    key: &SecretStorageKey,
    secret_name: &str,
) -> Result<Option<Zeroizing<Vec<u8>>>, BackupError> {
    let Some(content) = api.account_data(session, secret_name).await? else {
        return Ok(None);
    };
    let Some(encrypted) = content
        .get("encrypted")
        .and_then(|encrypted| encrypted.get(key.key_id()))
    else {
        return Ok(None);
    };
    let data: AesHmacSha2EncryptedData = serde_json::from_value(encrypted.clone())
        .map_err(|error| BackupError::Corrupt(error.to_string()))?;
    let plaintext = Zeroizing::new(
        key.decrypt(&data, &SecretName::from(secret_name))
            .map_err(|_| BackupError::Corrupt("the MAC does not verify".into()))?,
    );
    Ok(Some(plaintext))
}

/// The backed-up identity, decrypted with `key`.
pub(crate) async fn restore(
    api: &impl MatrixApi,
    session: &Session,
    key: &SecretStorageKey,
) -> Result<Identity, BackupError> {
    let plaintext = decrypt_secret(api, session, key, SECRET_NAME)
        .await?
        .ok_or(BackupError::NoBackup)?;
    decode_secret(&plaintext)
}

/// Backs `identity` up under `key`, the default key, unless it already
/// is. A backup of another identity that `key` opens is never overwritten.
pub(crate) async fn back_up(
    api: &impl MatrixApi,
    session: &Session,
    key: &SecretStorageKey,
    identity: &Identity,
) -> Result<Outcome, BackupError> {
    match restore(api, session, key).await {
        Ok(stored) if stored.public() == identity.public() => return Ok(Outcome::UpToDate),
        Ok(_) => return Err(BackupError::Conflict),
        Err(BackupError::NoBackup) => {}
        Err(error) => return Err(error),
    }
    // Entries under other (older) keys cannot be read to compare; they are
    // replaced, as a Matrix client re-encrypting its secrets under a new
    // default key would.
    let plaintext = encode_secret(identity);
    let data = key.encrypt(
        plaintext.as_bytes().to_vec(),
        &SecretName::from(SECRET_NAME),
    );
    let mut encrypted = Map::new();
    encrypted.insert(
        key.key_id().to_owned(),
        serde_json::to_value(data).expect("encrypted data serializes"),
    );
    api.set_account_data(session, SECRET_NAME, json!({ "encrypted": encrypted }))
        .await?;
    Ok(Outcome::BackedUp)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    BackedUp,
    UpToDate,
}

fn encode_secret(identity: &Identity) -> Zeroizing<String> {
    let seed = Zeroizing::new(STANDARD_NO_PAD.encode(identity.signing.as_bytes()));
    // Built by hand rather than through serde_json::Value, so no copy of
    // the seed is left behind unwiped.
    Zeroizing::new(format!(
        r#"{{"created":{},"seed":"{}","version":{SECRET_VERSION}}}"#,
        identity.created,
        seed.as_str()
    ))
}

fn decode_secret(plaintext: &[u8]) -> Result<Identity, BackupError> {
    #[derive(serde::Deserialize)]
    struct Secret {
        version: u64,
        seed: String,
        created: u64,
    }
    let secret: Secret = serde_json::from_slice(plaintext)
        .map_err(|_| BackupError::Corrupt("the secret is not the identity's JSON".into()))?;
    if secret.version != SECRET_VERSION {
        return Err(BackupError::Corrupt(format!(
            "version {} is not supported",
            secret.version
        )));
    }
    let seed = Zeroizing::new(secret.seed);
    let bytes = Zeroizing::new(
        STANDARD_NO_PAD
            .decode(seed.as_bytes())
            .map_err(|_| BackupError::Corrupt("the seed is not base64".into()))?,
    );
    let seed: Zeroizing<[u8; SIGNING_KEY_LEN]> = Zeroizing::new(
        bytes
            .as_slice()
            .try_into()
            .map_err(|_| BackupError::Corrupt("the seed is not 32 bytes".into()))?,
    );
    Ok(Identity {
        signing: SigningKey::from_bytes(&seed),
        created: secret.created,
    })
}

/// Sets up secret storage the way a Matrix client does (a new default key),
/// for tests that need an account with recovery. Returns the recovery key.
#[cfg(test)]
pub(crate) async fn set_up_secret_storage(
    api: &impl MatrixApi,
    session: &Session,
) -> Result<Zeroizing<String>, ApiError> {
    let key = SecretStorageKey::new();
    let description =
        serde_json::to_value(key.event_content()).expect("a key description serializes");
    api.set_account_data(
        session,
        &format!("m.secret_storage.key.{}", key.key_id()),
        description,
    )
    .await?;
    api.set_account_data(session, DEFAULT_KEY, json!({ "key": key.key_id() }))
        .await?;
    Ok(Zeroizing::new(key.to_base58()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matrix::memory::MemoryHomeserver;

    fn session(device_id: &str) -> Session {
        Session {
            homeserver_url: "https://matrix.example.org".into(),
            user_id: "@alice:example.org".into(),
            device_id: device_id.into(),
            token: Zeroizing::new("mat_token".into()),
        }
    }

    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        zbus::block_on(future)
    }

    fn identity() -> Identity {
        Identity {
            signing: SigningKey::generate(),
            created: 1_733_390_000,
        }
    }

    #[test]
    fn a_backup_made_on_one_device_restores_on_another() {
        let server = MemoryHomeserver::default();
        let (a, b) = (session("TUNAA"), session("TUNAB"));
        let recovery = block_on(set_up_secret_storage(&server, &a)).unwrap();
        let mine = identity();

        let before = block_on(status(&server, &a)).unwrap();
        assert!(before.default_key.is_some());
        assert!(!before.exists() && !before.current());

        let key = block_on(unlock(&server, &a, &recovery)).unwrap();
        assert_eq!(
            block_on(back_up(&server, &a, &key, &mine)).unwrap(),
            Outcome::BackedUp
        );
        assert_eq!(
            block_on(back_up(&server, &a, &key, &mine)).unwrap(),
            Outcome::UpToDate
        );

        // Another device sees the backup without the recovery key, and
        // restores the same key and creation time with it.
        let seen = block_on(status(&server, &b)).unwrap();
        assert!(seen.exists() && seen.current());
        let key = block_on(unlock(&server, &b, &recovery)).unwrap();
        let restored = block_on(restore(&server, &b, &key)).unwrap();
        assert_eq!(restored.public(), mine.public());
        assert_eq!(restored.created, mine.created);

        // The account data holds no plaintext seed.
        let stored = server.state.lock().unwrap().account_data
            [&("@alice:example.org".to_owned(), SECRET_NAME.to_owned())]
            .to_string();
        assert!(!stored.contains(&STANDARD_NO_PAD.encode(mine.signing.as_bytes())));
        assert!(!stored.contains(&mine.signing.to_hex()));
    }

    #[test]
    fn a_wrong_recovery_key_opens_nothing() {
        let server = MemoryHomeserver::default();
        let a = session("TUNAA");
        block_on(set_up_secret_storage(&server, &a)).unwrap();
        let other = SecretStorageKey::new().to_base58();
        assert_eq!(
            block_on(unlock(&server, &a, &other)).err(),
            Some(BackupError::BadRecoveryKey)
        );
        assert_eq!(
            block_on(unlock(&server, &a, "not a key")).err(),
            Some(BackupError::BadRecoveryKey)
        );
    }

    /// Anyone who can write the account's data (the homeserver, any other
    /// device of the person) can make a default key with no key check
    /// (`iv`/`mac`) and weak passphrase parameters. Without the check any
    /// input "opens" it, and `back_up` would then encrypt the seed under a
    /// key derived from the person's passphrase with one PBKDF2 round.
    #[test]
    fn a_key_without_a_key_check_opens_nothing() {
        let server = MemoryHomeserver::default();
        let a = session("TUNAA");
        let recovery = block_on(set_up_secret_storage(&server, &a)).unwrap();
        let weak = "attackerkey";
        {
            let mut state = server.state.lock().unwrap();
            state.account_data.insert(
                (
                    "@alice:example.org".to_owned(),
                    format!("m.secret_storage.key.{weak}"),
                ),
                json!({
                    "algorithm": "m.secret_storage.v1.aes-hmac-sha2",
                    "passphrase": {"algorithm": "m.pbkdf2", "salt": "x", "iterations": 1},
                }),
            );
            state.account_data.insert(
                ("@alice:example.org".to_owned(), DEFAULT_KEY.to_owned()),
                json!({ "key": weak }),
            );
        }
        for input in ["my passphrase", "a typo", recovery.as_str()] {
            assert!(
                matches!(
                    block_on(unlock(&server, &a, input)),
                    Err(BackupError::Corrupt(_))
                ),
                "{input:?}"
            );
        }
        assert!(!server
            .state
            .lock()
            .unwrap()
            .account_data
            .contains_key(&("@alice:example.org".to_owned(), SECRET_NAME.to_owned())));
    }

    #[test]
    fn without_secret_storage_nothing_is_set_up_behind_the_persons_back() {
        let server = MemoryHomeserver::default();
        let a = session("TUNAA");
        assert_eq!(
            block_on(unlock(&server, &a, "EsT...")).err(),
            Some(BackupError::NoSecretStorage)
        );
        assert!(server.state.lock().unwrap().account_data.is_empty());
    }

    #[test]
    fn a_backup_of_another_identity_is_not_overwritten() {
        let server = MemoryHomeserver::default();
        let a = session("TUNAA");
        let recovery = block_on(set_up_secret_storage(&server, &a)).unwrap();
        let key = block_on(unlock(&server, &a, &recovery)).unwrap();
        let first = identity();
        block_on(back_up(&server, &a, &key, &first)).unwrap();
        assert_eq!(
            block_on(back_up(&server, &a, &key, &identity())).err(),
            Some(BackupError::Conflict)
        );
        assert_eq!(
            block_on(restore(&server, &a, &key)).unwrap().public(),
            first.public()
        );
    }

    #[test]
    fn a_tampered_backup_is_refused() {
        let server = MemoryHomeserver::default();
        let a = session("TUNAA");
        let recovery = block_on(set_up_secret_storage(&server, &a)).unwrap();
        let key = block_on(unlock(&server, &a, &recovery)).unwrap();
        block_on(back_up(&server, &a, &key, &identity())).unwrap();
        {
            let mut state = server.state.lock().unwrap();
            let content = state
                .account_data
                .get_mut(&("@alice:example.org".to_owned(), SECRET_NAME.to_owned()))
                .unwrap();
            let entry = &mut content["encrypted"][key.key_id()];
            let mut ciphertext = STANDARD_NO_PAD
                .decode(entry["ciphertext"].as_str().unwrap().trim_end_matches('='))
                .unwrap();
            ciphertext[0] ^= 1;
            entry["ciphertext"] = STANDARD_NO_PAD.encode(ciphertext).into();
        }
        assert!(matches!(
            block_on(restore(&server, &a, &key)),
            Err(BackupError::Corrupt(_))
        ));
    }

    #[test]
    fn the_secret_round_trips_and_is_versioned() {
        let mine = identity();
        let encoded = encode_secret(&mine);
        let value: Value = serde_json::from_str(&encoded).unwrap();
        assert_eq!(value["version"], 1);
        assert_eq!(value["created"], 1_733_390_000);
        let decoded = decode_secret(encoded.as_bytes()).unwrap();
        assert_eq!(decoded.public(), mine.public());
        assert!(decode_secret(br#"{"version":2,"seed":"","created":1}"#).is_err());
        assert!(decode_secret(br#"{"version":1,"seed":"AAAA","created":1}"#).is_err());
    }
}
