//! Against a real homeserver: set `TUNA_IDENTITYD_LIVE_HOMESERVER` to the
//! base URL of a **throwaway** homeserver with open registration (a local
//! Synapse or Spindle in a container), then
//!
//! ```sh
//! TUNA_IDENTITYD_LIVE_HOMESERVER=http://127.0.0.1:8008 \
//!     cargo test -p tuna-identityd live_ -- --nocapture
//! ```
//!
//! Without it the test does nothing. It registers a new random user and
//! signs it in three times: two of those devices are two machines of the
//! same person (each with its own keyring, Online Accounts stub and
//! service, on its own private bus), the third plays another client that
//! already holds its device's keys. Never point it at a real account's
//! homeserver: it creates a user and sets up its secret storage.

use std::sync::Arc;

use base64::engine::general_purpose::STANDARD_NO_PAD;
use base64::Engine as _;
use matrix_sdk_crypto::olm::Account;
use ruma::{OwnedDeviceId, UserId};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use crate::backup;
use crate::binding::Binding;
use crate::keystore::memory::MemoryStore;
use crate::matrix::{HttpApi, MatrixApi, Session};
use crate::service::tests::*;

const ENV: &str = "TUNA_IDENTITYD_LIVE_HOMESERVER";

fn post(url: &str, body: Value) -> Value {
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .new_agent();
    let mut response = agent
        .post(url)
        .send_json(body)
        .expect("homeserver reachable");
    let status = response.status();
    let text = response.body_mut().read_to_string().unwrap();
    assert!(status.is_success(), "{url}: {status} {text}");
    serde_json::from_str(&text).unwrap()
}

/// Registers a new user and returns its ID and password.
fn register(base: &str) -> (String, String) {
    let nonce = format!(
        "{:x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let username = format!("identityd{nonce}");
    let password = format!("correct-horse-{nonce}");
    let answer = post(
        &format!("{base}/_matrix/client/v3/register"),
        json!({
            "username": username,
            "password": password,
            "auth": {"type": "m.login.dummy"},
            "inhibit_login": true,
        }),
    );
    (answer["user_id"].as_str().unwrap().to_owned(), password)
}

/// A new device of the user, as Online Accounts' sign-in makes one.
fn sign_in(base: &str, user_id: &str, password: &str) -> Session {
    let answer = post(
        &format!("{base}/_matrix/client/v3/login"),
        json!({
            "type": "m.login.password",
            "identifier": {"type": "m.id.user", "user": user_id},
            "password": password,
            "initial_device_display_name": "tuna-identityd live test",
        }),
    );
    Session {
        homeserver_url: base.to_owned(),
        user_id: user_id.to_owned(),
        device_id: answer["device_id"].as_str().unwrap().to_owned(),
        token: Zeroizing::new(answer["access_token"].as_str().unwrap().to_owned()),
    }
}

struct LiveMachine {
    _bus: TestBus,
    _goa: zbus::Connection,
    client: zbus::Connection,
    store: MemoryStore,
}

fn live_machine(session: &Session) -> LiveMachine {
    let bus = TestBus::spawn();
    let matrix = StubMatrix {
        user_id: session.user_id.clone(),
        device_id: session.device_id.clone(),
        homeserver_url: session.homeserver_url.clone(),
    };
    let oauth2 = StubOAuth2 {
        calls: Arc::default(),
        token: session.token.to_string(),
    };
    let goa = stub_goa_with(&bus, Some((matrix, oauth2)));
    let client = bus.connect();
    let store = MemoryStore::default();
    start_daemon_with(&bus, store.clone(), HttpApi::new());
    wait_for_name(&client);
    LiveMachine {
        _bus: bus,
        _goa: goa,
        client,
        store,
    }
}

/// The device's Ed25519 key as the homeserver publishes it, checked to be
/// self-signed by that key.
fn published_device_key(session: &Session) -> Option<String> {
    let keys = zbus::block_on(HttpApi::new().own_device_keys(session)).unwrap()?;
    let key_id = format!("ed25519:{}", session.device_id);
    let key = keys["keys"][&key_id].as_str()?.to_owned();
    let mut signed = keys.clone();
    let signature = signed["signatures"][&session.user_id][&key_id]
        .as_str()
        .unwrap()
        .to_owned();
    let object = signed.as_object_mut().unwrap();
    object.remove("signatures");
    object.remove("unsigned");
    let canonical = crate::binding::canonical_json(&signed).unwrap();
    let signature =
        p2panda_core::Signature::try_from(STANDARD_NO_PAD.decode(signature).unwrap().as_slice())
            .unwrap();
    assert!(
        device_key(&key).verify(canonical.as_bytes(), &signature),
        "the published device keys are self-signed"
    );
    Some(key)
}

#[test]
fn live_two_machines_sign_with_their_devices_and_share_one_key_through_4s() {
    let Ok(base) = std::env::var(ENV) else {
        eprintln!("{ENV} is not set: skipping the live homeserver test");
        return;
    };
    let base = base.trim_end_matches('/').to_owned();
    let (user_id, password) = register(&base);
    let a_session = sign_in(&base, &user_id, &password);
    let b_session = sign_in(&base, &user_id, &password);
    let other_session = sign_in(&base, &user_id, &password);
    eprintln!(
        "live: {user_id}, devices {} {} {}",
        a_session.device_id, b_session.device_id, other_session.device_id
    );

    // Machine A: the first machine. It uploads its device keys and signs
    // the binding with the key the homeserver now publishes.
    assert_eq!(published_device_key(&a_session), None);
    let a = live_machine(&a_session);
    let first = who_am_i(&a.client).unwrap();
    assert!(flag(&first, "device-signed"));
    let published = published_device_key(&a_session).expect("A's device keys are published");
    assert_eq!(text(&first, "device-key"), published);
    let binding = Binding::from_json(&text(&first, "binding")).unwrap();
    binding
        .verify_device_signature(&device_key(&published))
        .expect("A's binding verifies with A's published device key");
    assert!(!flag(&first, "backed-up"));

    // No recovery set up yet: nothing is made behind the person's back.
    assert_eq!(
        error_name(use_recovery_key(&a.client, "EsTj 3yST y93F SLpB")),
        "org.tunaos.Identity1.Error.NoSecretStorage"
    );

    // The person sets up recovery in their Matrix client, then gives A the
    // recovery key.
    let recovery = zbus::block_on(backup::set_up_secret_storage(
        &HttpApi::new(),
        &other_session,
    ))
    .unwrap();
    assert_eq!(
        error_name(use_recovery_key(&a.client, "EsTj 3yST y93F SLpB")),
        "org.tunaos.Identity1.Error.BadRecoveryKey"
    );
    assert_eq!(use_recovery_key(&a.client, &recovery).unwrap(), "backed-up");
    assert!(flag(&who_am_i(&a.client).unwrap(), "backed-up"));
    let stored = zbus::block_on(HttpApi::new().account_data(&a_session, backup::SECRET_NAME))
        .unwrap()
        .expect("the backup is account data");
    assert!(stored["encrypted"].as_object().unwrap().len() == 1);
    let a_seed = a
        .store
        .items
        .lock()
        .unwrap()
        .iter()
        .find(|(attributes, _)| attributes["xdg:schema"] == crate::keystore::SCHEMA)
        .map(|(_, seed)| seed.clone())
        .unwrap();
    assert!(!stored
        .to_string()
        .contains(&STANDARD_NO_PAD.encode(&a_seed)));

    // Machine B: a second machine of the same person. It makes no key of
    // its own, restores A's, and signs with its own device.
    let b = live_machine(&b_session);
    assert_eq!(
        error_name(who_am_i(&b.client)),
        "org.tunaos.Identity1.Error.RestoreNeeded"
    );
    assert_eq!(identities(&b.store), 0);
    assert_eq!(use_recovery_key(&b.client, &recovery).unwrap(), "restored");
    let second = who_am_i(&b.client).unwrap();
    assert_eq!(text(&second, "p2panda-key"), text(&first, "p2panda-key"));
    assert!(flag(&second, "device-signed") && flag(&second, "backed-up"));
    let b_published = published_device_key(&b_session).unwrap();
    assert_eq!(text(&second, "device-key"), b_published);
    assert_ne!(b_published, published);
    Binding::from_json(&text(&second, "binding"))
        .unwrap()
        .verify_device_signature(&device_key(&b_published))
        .unwrap();
    eprintln!(
        "live: one p2panda key {} on {} and {}",
        text(&second, "p2panda-key"),
        a_session.device_id,
        b_session.device_id
    );

    // A device another client already holds keys for is not taken over:
    // the service binds without a device signature, and the homeserver
    // keeps the other client's key.
    let user = UserId::parse(user_id.as_str()).unwrap();
    let theirs = Account::with_device_id(
        &user,
        &OwnedDeviceId::from(other_session.device_id.as_str()),
    );
    zbus::block_on(HttpApi::new().upload_device_keys(
        &other_session,
        serde_json::to_value(theirs.device_keys()).unwrap(),
    ))
    .unwrap();
    let their_key = theirs.identity_keys().ed25519.to_base64();
    let c = live_machine(&other_session);
    // C has no key here and the account holds a backup: it waits for the
    // recovery key, then binds without a device signature.
    assert_eq!(use_recovery_key(&c.client, &recovery).unwrap(), "restored");
    let third = who_am_i(&c.client).unwrap();
    assert_eq!(text(&third, "p2panda-key"), text(&first, "p2panda-key"));
    assert!(!flag(&third, "device-signed"));
    assert_eq!(text(&third, "device-key"), "");
    assert_eq!(published_device_key(&other_session).unwrap(), their_key);
}
