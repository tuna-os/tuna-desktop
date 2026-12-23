//! Which Matrix account to bind when Online Accounts holds several: the
//! person's choice (`SetAccount`), or else the first by object path.
//!
//! The choice is a Matrix user ID and is not secret. It is kept in the
//! Secret Service beside the keys only so that the service has one store.

use std::collections::HashMap;

use crate::goa::MatrixAccount;
use crate::keystore::SecretStore;

/// The item's `xdg:schema`, its only attribute.
const SCHEMA: &str = "org.tunaos.Identity1.Account";
const LABEL: &str = "Tuna Accounts chosen Matrix account";

/// The stored choice. Several items, or one that is not text, are an error
/// and not "no choice": another account must not be bound silently.
async fn load(store: &impl SecretStore) -> Result<Option<String>, String> {
    let items = store
        .search(&HashMap::from([("xdg:schema", SCHEMA)]))
        .await
        .map_err(|error| format!("the chosen account: {error}"))?;
    match items.as_slice() {
        [] => Ok(None),
        [item] => std::str::from_utf8(&item.secret)
            .map(|user_id| Some(user_id.to_owned()))
            .map_err(|_| format!("the chosen account ({SCHEMA}) is not text")),
        many => Err(format!(
            "{} chosen accounts are stored ({SCHEMA}); remove all but one",
            many.len()
        )),
    }
}

/// Stores the choice, replacing an earlier one.
pub(crate) async fn save(store: &impl SecretStore, user_id: &str) -> Result<(), String> {
    store
        .create(
            LABEL,
            &HashMap::from([("xdg:schema", SCHEMA)]),
            user_id.as_bytes(),
            true,
        )
        .await
        .map_err(|error| format!("storing the chosen account: {error}"))
}

/// The account to bind among `accounts` (in object-path order): the chosen
/// one if it is there, or else the first. A choice whose account is missing
/// stays stored, so it applies again when the account comes back.
pub(crate) async fn select(
    store: &impl SecretStore,
    accounts: Vec<MatrixAccount>,
) -> Result<Option<MatrixAccount>, String> {
    if accounts.is_empty() {
        return Ok(None);
    }
    let choice = load(store).await?;
    let chosen = accounts
        .iter()
        .position(|account| Some(&account.user_id) == choice.as_ref());
    if chosen.is_none() && accounts.len() > 1 {
        eprintln!(
            "tuna-identityd: {} Matrix accounts and no usable choice; binding {} \
             (choose one with SetAccount)",
            accounts.len(),
            accounts[0].user_id
        );
    }
    Ok(accounts.into_iter().nth(chosen.unwrap_or(0)))
}

#[cfg(test)]
mod tests {
    use zbus::OwnedObjectPath;

    use super::*;
    use crate::keystore::memory::MemoryStore;

    const ALICE: &str = "@alice:example.org";
    const BOB: &str = "@bob:example.org";

    /// Accounts in object-path order.
    fn accounts(user_ids: &[&str]) -> Vec<MatrixAccount> {
        user_ids
            .iter()
            .enumerate()
            .map(|(index, user_id)| MatrixAccount {
                path: OwnedObjectPath::try_from(format!("/account_{index}")).unwrap(),
                user_id: (*user_id).into(),
                homeserver_url: String::new(),
                device_id: format!("TUNA{index}"),
                account_management_url: String::new(),
            })
            .collect()
    }

    fn selected(store: &MemoryStore, user_ids: &[&str]) -> Result<Option<String>, String> {
        zbus::block_on(select(store, accounts(user_ids)))
            .map(|account| account.map(|account| account.user_id))
    }

    #[test]
    fn without_a_choice_the_first_account_is_selected() {
        let store = MemoryStore::default();
        assert_eq!(selected(&store, &[ALICE, BOB]), Ok(Some(ALICE.into())));
        assert_eq!(selected(&store, &[]), Ok(None));
    }

    #[test]
    fn the_stored_choice_is_selected_and_a_new_one_replaces_it() {
        let store = MemoryStore::default();
        for user_id in [BOB, ALICE, BOB] {
            zbus::block_on(save(&store, user_id)).unwrap();
            assert_eq!(selected(&store, &[ALICE, BOB]), Ok(Some(user_id.into())));
        }
        let items = store.items.lock().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].0,
            HashMap::from([("xdg:schema".to_owned(), SCHEMA.to_owned())])
        );
    }

    #[test]
    fn a_choice_applies_again_when_its_account_comes_back() {
        let store = MemoryStore::default();
        zbus::block_on(save(&store, BOB)).unwrap();
        assert_eq!(selected(&store, &[ALICE]), Ok(Some(ALICE.into())));
        assert_eq!(selected(&store, &[ALICE, BOB]), Ok(Some(BOB.into())));
    }

    #[test]
    fn an_unreadable_choice_selects_no_account() {
        let store = MemoryStore::default();
        zbus::block_on(save(&store, BOB)).unwrap();
        *store.fail.lock().unwrap() = Some("the collection is locked".into());
        assert!(selected(&store, &[ALICE, BOB])
            .unwrap_err()
            .contains("the collection is locked"));
        *store.fail.lock().unwrap() = None;

        store.items.lock().unwrap()[0].1 = vec![0xff];
        assert!(selected(&store, &[ALICE, BOB]).is_err(), "not text");
        let copy = store.items.lock().unwrap()[0].clone();
        store.items.lock().unwrap().push(copy);
        assert!(selected(&store, &[ALICE, BOB]).is_err(), "two choices");
    }
}
