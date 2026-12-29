//! The app keys this machine adds to the binding (ADR 0033): public keys
//! and the apps' signatures, never a private key. They are one item in the
//! Secret Service, so that no other file decides what the device signs, and
//! each is checked again against its user ID when it is read.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::binding::AppKey;
use crate::keystore::{self, SecretStore};

const SCHEMA: &str = "org.tunaos.Identity1.AppKeys";
const LABEL: &str = "Tuna Accounts app keys";

/// How many apps one person may have keys for.
pub(crate) const MAX_APPS: usize = 32;

/// One stored entry, as the app gave it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Entry {
    pub user_id: String,
    pub app_id: String,
    pub p2panda: String,
    pub created: u64,
    pub signature: String,
}

impl Entry {
    pub fn new(user_id: &str, key: &AppKey) -> Self {
        Self {
            user_id: user_id.into(),
            app_id: key.app_id().into(),
            p2panda: key.key().to_hex(),
            created: key.created(),
            signature: key.signature().to_hex(),
        }
    }
}

/// Every stored entry, of every account.
pub(crate) async fn load(store: &impl SecretStore) -> Result<Vec<Entry>, String> {
    let item = keystore::search_one(store, &HashMap::from([("xdg:schema", SCHEMA)]))
        .await
        .map_err(|error| format!("app keys: {error}"))?;
    match item {
        None => Ok(Vec::new()),
        Some(item) => serde_json::from_slice(&item.secret)
            .map_err(|error| format!("the stored app keys are corrupt: {error}")),
    }
}

/// Replaces the stored entries.
pub(crate) async fn save(store: &impl SecretStore, entries: &[Entry]) -> Result<(), String> {
    let secret = serde_json::to_vec(entries).map_err(|error| format!("app keys: {error}"))?;
    store
        .create(
            LABEL,
            &HashMap::from([("xdg:schema", SCHEMA)]),
            &secret,
            true,
        )
        .await
        .map_err(|error| format!("app keys: {error}"))
}

/// `user_id`'s keys, in app ID order. An entry that does not verify is
/// left out, so it is never signed by the device.
pub(crate) fn for_user(entries: &[Entry], user_id: &str) -> Vec<AppKey> {
    let mut keys: Vec<AppKey> = entries
        .iter()
        .filter(|entry| entry.user_id == user_id)
        .filter_map(|entry| {
            AppKey::verified(
                user_id,
                &entry.app_id,
                &entry.p2panda,
                entry.created,
                &entry.signature,
            )
            .ok()
        })
        .collect();
    keys.sort_by(|a, b| a.app_id().cmp(b.app_id()));
    keys
}

#[cfg(test)]
mod tests {
    use p2panda_core::SigningKey;

    use super::*;
    use crate::binding::app_key_message;
    use crate::keystore::memory::MemoryStore;

    const ALICE: &str = "@alice:example.org";

    fn entry(user_id: &str, app_id: &str) -> Entry {
        let signing = SigningKey::generate();
        let signature = signing.sign(&app_key_message(user_id, app_id)).to_hex();
        let public = signing.verifying_key().to_hex();
        Entry::new(
            user_id,
            &AppKey::verified(user_id, app_id, &public, 1, &signature).unwrap(),
        )
    }

    #[test]
    fn saving_replaces_the_one_item() {
        zbus::block_on(async {
            let store = MemoryStore::default();
            assert!(load(&store).await.unwrap().is_empty());
            let a = entry(ALICE, "org.example.A");
            let b = entry(ALICE, "org.example.B");
            save(&store, &[a.clone(), b.clone()]).await.unwrap();
            save(&store, std::slice::from_ref(&b)).await.unwrap();
            assert_eq!(load(&store).await.unwrap(), [b]);
            assert_eq!(store.items.lock().unwrap().len(), 1);
        });
    }

    #[test]
    fn only_the_users_verified_entries_are_bound() {
        let good = entry(ALICE, "org.example.B");
        let first = entry(ALICE, "org.example.A");
        let other_user = entry("@bob:example.org", "org.example.C");
        // Stored under Alice, but signed for Bob.
        let mut moved = entry("@bob:example.org", "org.example.D");
        moved.user_id = ALICE.into();
        let keys = for_user(&[good, other_user, moved, first], ALICE);
        let apps: Vec<&str> = keys.iter().map(AppKey::app_id).collect();
        assert_eq!(apps, ["org.example.A", "org.example.B"]);
    }
}
