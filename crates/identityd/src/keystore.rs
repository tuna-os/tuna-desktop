//! The person's one p2panda identity, kept in the Secret Service through
//! oo7 and never written anywhere else.
//!
//! The item's secret is the 32-byte Ed25519 seed. Its attributes name the
//! schema, the public key (so a corrupted or swapped secret is caught on
//! load) and the creation time the binding publishes. More than one item
//! is an error, never a choice: two identities would split the person in
//! two, so the service refuses to pick one or to make a third.

use std::collections::HashMap;
use std::fmt;

use p2panda_core::identity::SIGNING_KEY_LEN;
use p2panda_core::{SigningKey, VerifyingKey};
use zeroize::Zeroizing;

/// The item's `xdg:schema`.
pub(crate) const SCHEMA: &str = "org.tunaos.Identity1.P2pandaKey";
const PUBLIC_KEY: &str = "public-key";
const CREATED: &str = "created";
const LABEL: &str = "Tuna Accounts p2panda identity";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum KeyError {
    /// The Secret Service failed or refused (locked, dismissed prompt, gone).
    Store(String),
    /// More than one identity item: the service will not choose.
    Ambiguous(usize),
    /// The stored item does not hold a key that matches its attributes.
    Corrupt(&'static str),
    /// Another identity is already stored; it is never replaced.
    Exists,
}

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(error) => write!(f, "Secret Service: {error}"),
            Self::Ambiguous(count) => write!(
                f,
                "{count} p2panda identities are stored ({SCHEMA}); remove all but one"
            ),
            Self::Corrupt(what) => write!(f, "the stored p2panda identity is corrupt: {what}"),
            Self::Exists => f.write_str("another p2panda identity is already stored"),
        }
    }
}

impl std::error::Error for KeyError {}

/// One stored item, as the store returns it.
pub(crate) struct StoredItem {
    pub attributes: HashMap<String, String>,
    pub secret: Zeroizing<Vec<u8>>,
}

/// The slice of the Secret Service API the identity needs, so tests run
/// against memory.
pub(crate) trait SecretStore {
    async fn search(&self, attributes: &HashMap<&str, &str>) -> Result<Vec<StoredItem>, KeyError>;
    /// Stores a new item. With `replace`, an item with the same attributes
    /// is replaced; without, it is kept and a second item is made.
    async fn create(
        &self,
        label: &str,
        attributes: &HashMap<&str, &str>,
        secret: &[u8],
        replace: bool,
    ) -> Result<(), KeyError>;
}

/// The one item matching `attributes`: none, or an error if there are
/// several.
pub(crate) async fn search_one(
    store: &impl SecretStore,
    attributes: &HashMap<&str, &str>,
) -> Result<Option<StoredItem>, KeyError> {
    let mut items = store.search(attributes).await?;
    match items.len() {
        0 => Ok(None),
        1 => Ok(items.pop()),
        many => Err(KeyError::Ambiguous(many)),
    }
}

/// The p2panda identity and when it was made.
pub(crate) struct Identity {
    pub signing: SigningKey,
    pub created: u64,
}

impl Identity {
    pub fn public(&self) -> VerifyingKey {
        self.signing.verifying_key()
    }
}

/// The stored identity, if there is exactly one.
pub(crate) async fn load(store: &impl SecretStore) -> Result<Option<Identity>, KeyError> {
    let Some(item) = search_one(store, &HashMap::from([("xdg:schema", SCHEMA)])).await? else {
        return Ok(None);
    };
    let seed: Zeroizing<[u8; SIGNING_KEY_LEN]> = Zeroizing::new(
        item.secret
            .as_slice()
            .try_into()
            .map_err(|_| KeyError::Corrupt("the secret is not a 32-byte Ed25519 seed"))?,
    );
    let signing = SigningKey::from_bytes(&seed);
    let recorded = item
        .attributes
        .get(PUBLIC_KEY)
        .ok_or(KeyError::Corrupt("no public-key attribute"))?;
    if *recorded != signing.verifying_key().to_hex() {
        return Err(KeyError::Corrupt(
            "the secret does not match its public-key attribute",
        ));
    }
    let created = item
        .attributes
        .get(CREATED)
        .and_then(|created| created.parse().ok())
        .ok_or(KeyError::Corrupt("no creation time"))?;
    Ok(Some(Identity { signing, created }))
}

/// The stored identity, made and stored first if there is none. The new key
/// is read back before it is used, so a key the store did not keep is never
/// bound or published. The caller serializes calls (it owns the bus name).
pub(crate) async fn load_or_create(
    store: &impl SecretStore,
    now: u64,
) -> Result<Identity, KeyError> {
    if let Some(identity) = load(store).await? {
        return Ok(identity);
    }
    save(store, SigningKey::generate(), now).await
}

/// Stores `signing` (a new key, or one restored from the 4S backup) as the
/// identity, and reads it back. It never replaces a stored identity: if
/// there is one already, it is returned when it is the same key and is an
/// error ([`KeyError::Exists`]) when it is another.
pub(crate) async fn save(
    store: &impl SecretStore,
    signing: SigningKey,
    created: u64,
) -> Result<Identity, KeyError> {
    if let Some(existing) = load(store).await? {
        return if existing.public() == signing.verifying_key() {
            Ok(existing)
        } else {
            Err(KeyError::Exists)
        };
    }
    let public = signing.verifying_key().to_hex();
    let created_text = created.to_string();
    let attributes = HashMap::from([
        ("xdg:schema", SCHEMA),
        (PUBLIC_KEY, public.as_str()),
        (CREATED, created_text.as_str()),
    ]);
    store
        .create(LABEL, &attributes, signing.as_bytes(), false)
        .await?;
    match load(store).await? {
        Some(identity) if identity.public() == signing.verifying_key() => Ok(identity),
        Some(_) => Err(KeyError::Corrupt("a different key was stored")),
        None => Err(KeyError::Store("the new identity was not kept".into())),
    }
}

/// The host's Secret Service (gnome-keyring or oo7-daemon) through oo7,
/// opened per operation so a keyring that starts late or restarts is
/// picked up.
pub(crate) struct Oo7Store {
    connection: zbus::Connection,
}

impl Oo7Store {
    pub fn new(connection: zbus::Connection) -> Self {
        Self { connection }
    }

    async fn keyring(&self) -> Result<oo7::Keyring, KeyError> {
        let keyring = oo7::Keyring::host_with_connection(self.connection.clone())
            .await
            .map_err(store_error)?;
        if keyring.is_locked().await.map_err(store_error)? {
            keyring.unlock().await.map_err(store_error)?;
        }
        Ok(keyring)
    }
}

fn store_error(error: oo7::Error) -> KeyError {
    KeyError::Store(error.to_string())
}

impl SecretStore for Oo7Store {
    async fn search(&self, attributes: &HashMap<&str, &str>) -> Result<Vec<StoredItem>, KeyError> {
        let keyring = self.keyring().await?;
        let mut found = Vec::new();
        for item in keyring
            .search_items(attributes)
            .await
            .map_err(store_error)?
        {
            if item.is_locked().await.map_err(store_error)? {
                item.unlock().await.map_err(store_error)?;
            }
            let secret = item.secret().await.map_err(store_error)?;
            found.push(StoredItem {
                attributes: item.attributes().await.map_err(store_error)?,
                secret: Zeroizing::new(secret.as_bytes().to_vec()),
            });
        }
        Ok(found)
    }

    async fn create(
        &self,
        label: &str,
        attributes: &HashMap<&str, &str>,
        secret: &[u8],
        replace: bool,
    ) -> Result<(), KeyError> {
        self.keyring()
            .await?
            .create_item(label, attributes, oo7::Secret::blob(secret), replace)
            .await
            .map_err(store_error)
    }
}

#[cfg(test)]
pub(crate) mod memory {
    //! An in-memory Secret Service for tests.

    use std::sync::{Arc, Mutex};

    use super::*;

    /// One item: its attributes and its secret.
    pub(crate) type Item = (HashMap<String, String>, Vec<u8>);

    #[derive(Clone, Default)]
    pub(crate) struct MemoryStore {
        pub items: Arc<Mutex<Vec<Item>>>,
        pub fail: Arc<Mutex<Option<String>>>,
    }

    impl SecretStore for MemoryStore {
        async fn search(
            &self,
            attributes: &HashMap<&str, &str>,
        ) -> Result<Vec<StoredItem>, KeyError> {
            if let Some(error) = self.fail.lock().unwrap().clone() {
                return Err(KeyError::Store(error));
            }
            Ok(self
                .items
                .lock()
                .unwrap()
                .iter()
                .filter(|(stored, _)| {
                    attributes
                        .iter()
                        .all(|(k, v)| stored.get(*k).map(String::as_str) == Some(*v))
                })
                .map(|(attributes, secret)| StoredItem {
                    attributes: attributes.clone(),
                    secret: Zeroizing::new(secret.clone()),
                })
                .collect())
        }

        async fn create(
            &self,
            _label: &str,
            attributes: &HashMap<&str, &str>,
            secret: &[u8],
            replace: bool,
        ) -> Result<(), KeyError> {
            if let Some(error) = self.fail.lock().unwrap().clone() {
                return Err(KeyError::Store(error));
            }
            let attributes: HashMap<String, String> = attributes
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            let mut items = self.items.lock().unwrap();
            if replace {
                items.retain(|(stored, _)| *stored != attributes);
            }
            items.push((attributes, secret.to_vec()));
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::memory::MemoryStore;
    use super::*;

    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        zbus::block_on(future)
    }

    #[test]
    fn the_first_load_creates_one_identity_and_later_loads_return_it() {
        let store = MemoryStore::default();
        assert!(block_on(load(&store)).unwrap().is_none());
        let first = block_on(load_or_create(&store, 1_733_390_000)).unwrap();
        assert_eq!(first.created, 1_733_390_000);
        let again = block_on(load_or_create(&store, 1_900_000_000)).unwrap();
        assert_eq!(again.public(), first.public());
        assert_eq!(again.created, 1_733_390_000, "the original creation time");
        assert_eq!(store.items.lock().unwrap().len(), 1, "exactly one item");

        let items = store.items.lock().unwrap();
        let (attributes, secret) = &items[0];
        assert_eq!(attributes["xdg:schema"], SCHEMA);
        assert_eq!(attributes[PUBLIC_KEY], first.public().to_hex());
        assert_eq!(attributes[CREATED], "1733390000");
        assert_eq!(secret.as_slice(), first.signing.as_bytes());
        // The private key is nowhere in the attributes, which some
        // Secret Service implementations keep unencrypted.
        let private = first.signing.to_hex();
        assert!(attributes.values().all(|value| !value.contains(&private)));
    }

    #[test]
    fn a_second_store_on_the_same_keyring_sees_the_same_key() {
        let store = MemoryStore::default();
        let first = block_on(load_or_create(&store, 1)).unwrap();
        let other = MemoryStore {
            items: store.items.clone(),
            ..MemoryStore::default()
        };
        assert_eq!(
            block_on(load(&other)).unwrap().unwrap().public(),
            first.public()
        );
    }

    #[test]
    fn two_items_are_ambiguous_and_nothing_new_is_made() {
        let store = MemoryStore::default();
        block_on(load_or_create(&store, 1)).unwrap();
        let copy = store.items.lock().unwrap()[0].clone();
        store.items.lock().unwrap().push(copy);
        assert_eq!(
            block_on(load_or_create(&store, 2)).err(),
            Some(KeyError::Ambiguous(2))
        );
        assert_eq!(store.items.lock().unwrap().len(), 2);
    }

    #[test]
    fn a_secret_that_does_not_match_its_public_key_is_corrupt() {
        let store = MemoryStore::default();
        block_on(load_or_create(&store, 1)).unwrap();
        store.items.lock().unwrap()[0].1 = vec![9; 32];
        assert!(matches!(block_on(load(&store)), Err(KeyError::Corrupt(_))));
        store.items.lock().unwrap()[0].1 = vec![9; 31];
        assert!(matches!(block_on(load(&store)), Err(KeyError::Corrupt(_))));
        // A corrupt identity is not replaced by a new one.
        assert!(block_on(load_or_create(&store, 2)).is_err());
        assert_eq!(store.items.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_store_failure_is_reported_and_no_key_is_used() {
        let store = MemoryStore::default();
        *store.fail.lock().unwrap() = Some("collection is locked".into());
        assert_eq!(
            block_on(load_or_create(&store, 1)).err(),
            Some(KeyError::Store("collection is locked".into()))
        );
    }

    #[test]
    fn a_store_that_drops_the_new_key_is_an_error() {
        struct Forgetful;
        impl SecretStore for Forgetful {
            async fn search(&self, _: &HashMap<&str, &str>) -> Result<Vec<StoredItem>, KeyError> {
                Ok(Vec::new())
            }
            async fn create(
                &self,
                _: &str,
                _: &HashMap<&str, &str>,
                _: &[u8],
                _: bool,
            ) -> Result<(), KeyError> {
                Ok(())
            }
        }
        assert!(matches!(
            block_on(load_or_create(&Forgetful, 1)),
            Err(KeyError::Store(_))
        ));
    }

    #[test]
    fn the_signing_key_debug_output_hides_the_secret() {
        let store = MemoryStore::default();
        let identity = block_on(load_or_create(&store, 1)).unwrap();
        let shown = format!("{:?}", identity.signing);
        assert!(!shown.contains(&identity.signing.to_hex()));
    }
}
