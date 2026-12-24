//! Against a real homeserver. `scripts/tuna-identity-live-proof` starts a
//! throwaway Synapse on loopback and runs these tests against it, as CI's
//! desktop-proofs job does. To use another **throwaway** homeserver with
//! open registration, set `TUNA_IDENTITYD_LIVE_HOMESERVER` to its base URL:
//!
//! ```sh
//! TUNA_IDENTITYD_LIVE_HOMESERVER=http://127.0.0.1:8008 \
//!     cargo test -p tuna-identityd --lib live_ -- --nocapture
//! ```
//!
//! Without it the tests do nothing. They register new random users and sign
//! each in several times: some of those devices are machines (each with its
//! own keyring, Online Accounts stub and service, on its own private bus),
//! the others play the person's other Matrix client. Never point them at a
//! real account's homeserver: they create users and set up their secret
//! storage.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use base64::engine::general_purpose::STANDARD_NO_PAD;
use base64::Engine as _;
use matrix_sdk_crypto::olm::Account;
use ruma::{OwnedDeviceId, UserId};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use crate::backup;
use crate::binding::{self, Binding, DeviceSigner};
use crate::cross_signing::tests::{verify_peer_master_key, TestCrossSigning};
use crate::keystore::memory::MemoryStore;
use crate::matrix::{HttpApi, MatrixApi, Session};
use crate::service::tests::*;

const ENV: &str = "TUNA_IDENTITYD_LIVE_HOMESERVER";

/// The homeserver's base URL, or `None` (said on stderr) without one.
/// `scripts/tuna-identity-live-proof` fails on the skip message.
fn live_homeserver() -> Option<String> {
    let Ok(base) = std::env::var(ENV) else {
        eprintln!("{ENV} is not set: skipping the live homeserver test");
        return None;
    };
    Some(base.trim_end_matches('/').to_owned())
}

/// POSTs `body`, with the access token when given, and returns the status
/// and answer.
fn try_post(url: &str, token: Option<&str>, body: &Value) -> (u16, Value) {
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .new_agent();
    let mut request = agent.post(url);
    if let Some(token) = token {
        request = request.header("Authorization", format!("Bearer {token}"));
    }
    let mut response = request.send_json(body).expect("homeserver reachable");
    let status = response.status().as_u16();
    let text = response.body_mut().read_to_string().unwrap();
    (status, serde_json::from_str(&text).unwrap())
}

fn post(url: &str, token: Option<&str>, body: Value) -> Value {
    let (status, answer) = try_post(url, token, &body);
    assert!((200..300).contains(&status), "{url}: {status} {answer}");
    answer
}

/// Registers a new user and returns its ID and password.
fn register(base: &str) -> (String, String) {
    // The counter keeps users apart when tests register at the same moment.
    static USERS: AtomicUsize = AtomicUsize::new(0);
    let nonce = format!(
        "{:x}-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        USERS.fetch_add(1, Ordering::Relaxed)
    );
    let username = format!("identityd{nonce}");
    let password = format!("correct-horse-{nonce}");
    let answer = post(
        &format!("{base}/_matrix/client/v3/register"),
        None,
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
        None,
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
    let Some(base) = live_homeserver() else {
        return;
    };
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

/// A person as their other Matrix client left them: a signed-in setup
/// device, secret storage and cross-signing.
struct Person {
    user_id: String,
    password: String,
    client: Session,
    recovery_key: Zeroizing<String>,
    cross_signing: TestCrossSigning,
}

/// Uploads the public cross-signing keys, answering with the password if the
/// homeserver asks for user-interactive authentication.
fn upload_cross_signing(client: &Session, password: &str, mut body: Value) {
    let url = format!(
        "{}/_matrix/client/v3/keys/device_signing/upload",
        client.homeserver_url
    );
    let (status, answer) = try_post(&url, Some(&client.token), &body);
    if status == 401 {
        body["auth"] = json!({
            "type": "m.login.password",
            "identifier": {"type": "m.id.user", "user": client.user_id},
            "password": password,
            "session": answer["session"],
        });
        post(&url, Some(&client.token), body);
    } else {
        assert_eq!(status, 200, "{url}: {answer}");
    }
}

fn person(base: &str) -> Person {
    let (user_id, password) = register(base);
    let client = sign_in(base, &user_id, &password);
    let api = HttpApi::new();
    let recovery_key = zbus::block_on(backup::set_up_secret_storage(&api, &client)).unwrap();
    let cross_signing = TestCrossSigning::generate();
    upload_cross_signing(&client, &password, cross_signing.upload_body(&user_id));
    zbus::block_on(cross_signing.store_in_4s(&api, &client, &recovery_key));
    Person {
        user_id,
        password,
        client,
        recovery_key,
        cross_signing,
    }
}

/// Puts both people in one room: `ResolveKey` looks through joined rooms.
fn share_a_room(host: &Person, guest: &Person) {
    let api = format!("{}/_matrix/client/v3", host.client.homeserver_url);
    let room = post(
        &format!("{api}/createRoom"),
        Some(&host.client.token),
        json!({"preset": "private_chat", "invite": [guest.user_id]}),
    );
    post(
        &format!("{api}/join/{}", room["room_id"].as_str().unwrap()),
        Some(&guest.client.token),
        json!({}),
    );
}

/// Someone who does not hold the identity device's key.
struct Forger(p2panda_core::SigningKey);

impl DeviceSigner for Forger {
    fn sign(&self, message: &[u8]) -> p2panda_core::Signature {
        self.0.sign(message)
    }
}

/// The exit scenario of #1547, with private buses in place of VMs.
#[test]
fn live_two_accounts_verify_across_a_real_homeserver() {
    let Some(base) = live_homeserver() else {
        return;
    };
    let api = HttpApi::new();
    let alice = person(&base);
    let bob = person(&base);
    share_a_room(&alice, &bob);

    let a_session = sign_in(&base, &alice.user_id, &alice.password);
    let a = live_machine(&a_session);
    let b = live_machine(&sign_in(&base, &bob.user_id, &bob.password));
    for (machine, person) in [(&a, &alice), (&b, &bob)] {
        assert_eq!(
            use_recovery_key(&machine.client, &person.recovery_key).unwrap(),
            "backed-up"
        );
        assert!(flag(&who_am_i(&machine.client).unwrap(), "cross-signed"));
    }
    let alice_key = text(&who_am_i(&a.client).unwrap(), "p2panda-key");
    let nobody = (String::new(), false);
    let no_keys = (Vec::new(), false);

    // Publishing is off until Alice turns it on.
    assert_eq!(resolve_user(&b.client, &alice.user_id).unwrap(), no_keys);
    assert_eq!(resolve_key(&b.client, &alice_key).unwrap(), nobody);
    set_published(&a.client, true).unwrap();

    let assert_resolves = |verified: bool| {
        assert_eq!(
            resolve_user(&b.client, &alice.user_id).unwrap(),
            (vec![alice_key.clone()], verified)
        );
        assert_eq!(
            resolve_key(&b.client, &alice_key).unwrap(),
            (alice.user_id.clone(), verified)
        );
    };
    assert_resolves(false);

    // The end state of SAS in Bob's Matrix client: his user-signing key has
    // signed Alice's master key. The interactive emoji exchange itself is
    // not run here; the daemon has no part in it.
    zbus::block_on(verify_peer_master_key(
        &api,
        &bob.client,
        &bob.cross_signing,
        &alice.user_id,
    ));
    assert_resolves(true);

    // Alice's profile field is replaced on the server. Her other client's
    // token stands in for a malicious homeserver, which holds neither her
    // p2panda key nor her identity device's key.
    let genuine =
        zbus::block_on(api.profile_field(&alice.client, &alice.user_id, binding::PROFILE_FIELD))
            .unwrap()
            .expect("Alice's binding is published");
    let forged_key = p2panda_core::SigningKey::generate();
    let mut forged = Binding::issue(
        &forged_key,
        1_733_390_005,
        &alice.user_id,
        &a_session.device_id,
    )
    .unwrap();
    forged.sign_as_device(&Forger(p2panda_core::SigningKey::generate()));
    let put_field = |value: Value| {
        zbus::block_on(api.set_profile_field(&alice.client, binding::PROFILE_FIELD, value)).unwrap()
    };
    put_field(forged.to_value());
    assert_eq!(resolve_user(&b.client, &alice.user_id).unwrap(), no_keys);
    assert_eq!(resolve_key(&b.client, &alice_key).unwrap(), nobody);
    assert_eq!(
        resolve_key(&b.client, &forged_key.verifying_key().to_hex()).unwrap(),
        nobody
    );
    // The control: only the forgery made the difference.
    put_field(genuine);
    assert_resolves(true);

    // Alice's second machine makes no key of its own and restores hers.
    let a2 = live_machine(&sign_in(&base, &alice.user_id, &alice.password));
    assert_eq!(
        error_name(who_am_i(&a2.client)),
        "org.tunaos.Identity1.Error.RestoreNeeded"
    );
    assert_eq!(identities(&a2.store), 0);
    assert_eq!(
        use_recovery_key(&a2.client, &alice.recovery_key).unwrap(),
        "restored"
    );
    assert_eq!(
        text(&who_am_i(&a2.client).unwrap(), "p2panda-key"),
        alice_key
    );
}
