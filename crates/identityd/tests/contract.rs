//! The signed binding, from the built daemon (#1547): `tuna-identityd` runs
//! as its own process on a private bus and is asked over D-Bus, as an app
//! asks it. Online Accounts, the Secret Service and the homeserver are
//! stand-ins; the daemon reaches them the way it reaches the real ones
//! (D-Bus and HTTP). desktop-proofs runs these by name and records
//! G-IDENTITY-*.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD_NO_PAD;
use base64::Engine as _;
use p2panda_core::{Signature, SigningKey, VerifyingKey};
use serde_json::{json, Value};
use tuna_identityd::binding::{canonical_json, Binding, DeviceSigner, PROFILE_FIELD};
use tuna_identityd::{CallerPolicy, ASSIST_BUS_NAME, BUS_NAME, INTERFACE, OBJECT_PATH};
use zbus::{ObjectServer, OwnedObjectPath, OwnedVariant};

const ALICE: &str = "@alice:example.org";
const BOB: &str = "@bob:example.org";
const ALICE_DEVICE: &str = "TUNAALICE";
const BOB_DEVICE: &str = "TUNABOB";

/// A child process, killed on drop.
struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

// --- Homeserver -------------------------------------------------------------

/// What the homeserver holds. Its access tokens are `token-<user>|<device>`.
#[derive(Default)]
struct State {
    /// user ID -> device ID -> uploaded `device_keys`.
    device_keys: HashMap<String, HashMap<String, Value>>,
    /// user ID -> the MSC4133 field [`PROFILE_FIELD`].
    profiles: HashMap<String, Value>,
    uploads: usize,
}

/// A homeserver on loopback HTTP with the endpoints a binding needs.
#[derive(Clone)]
struct Homeserver {
    url: String,
    state: Arc<Mutex<State>>,
}

fn token(user_id: &str, device_id: &str) -> String {
    format!("token-{user_id}|{device_id}")
}

impl Homeserver {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback port");
        let url = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State::default()));
        let served = state.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let state = served.clone();
                std::thread::spawn(move || answer(stream, &state));
            }
        });
        Self { url, state }
    }

    /// The Ed25519 key published for a device, after checking that the
    /// uploaded keys are signed by it, as a Matrix client does.
    fn device_key(&self, user_id: &str, device_id: &str) -> VerifyingKey {
        let keys = self.state.lock().unwrap().device_keys[user_id][device_id].clone();
        let key_id = format!("ed25519:{device_id}");
        let key = STANDARD_NO_PAD
            .decode(keys["keys"][&key_id].as_str().unwrap())
            .unwrap();
        let key = VerifyingKey::try_from(key.as_slice()).unwrap();
        assert!(
            signed_by(&keys, user_id, &key_id, &key),
            "the published device keys are self-signed"
        );
        key
    }

    fn profile(&self, user_id: &str) -> Option<Value> {
        self.state.lock().unwrap().profiles.get(user_id).cloned()
    }

    /// Changes a profile field on the server, behind its owner's back.
    fn tamper(&self, user_id: &str, value: Value) {
        self.state
            .lock()
            .unwrap()
            .profiles
            .insert(user_id.to_owned(), value);
    }
}

/// Matrix "Checking for a signature", written out here so that the daemon's
/// signature is not judged by the code that made it.
fn signed_by(object: &Value, user_id: &str, key_id: &str, key: &VerifyingKey) -> bool {
    let Some(signature) = object["signatures"][user_id][key_id].as_str() else {
        return false;
    };
    let signature = STANDARD_NO_PAD.decode(signature).unwrap();
    let mut signed = object.clone();
    let fields = signed.as_object_mut().unwrap();
    fields.remove("signatures");
    fields.remove("unsigned");
    key.verify(
        canonical_json(&signed).unwrap().as_bytes(),
        &Signature::try_from(signature.as_slice()).unwrap(),
    )
}

/// Reads one request, answers it and closes the connection.
fn answer(stream: TcpStream, state: &Mutex<State>) {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return;
    }
    let mut words = line.split_whitespace();
    let method = words.next().unwrap_or_default().to_owned();
    let target = words.next().unwrap_or_default().to_owned();
    let mut length = 0;
    let mut bearer = String::new();
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
            break;
        }
        let Some((name, value)) = header.split_once(':') else {
            continue;
        };
        match name.to_ascii_lowercase().as_str() {
            "content-length" => length = value.trim().parse().unwrap(),
            "authorization" => {
                bearer = value.trim().trim_start_matches("Bearer ").to_owned();
            }
            _ => {}
        }
    }
    let mut body = vec![0; length];
    if reader.read_exact(&mut body).is_err() {
        return;
    }
    let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let (status, content) = route(&method, &target, &bearer, &body, &mut state.lock().unwrap());
    let content = content.to_string();
    let _ = write!(
        reader.get_mut(),
        "HTTP/1.1 {status} -\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{content}",
        content.len()
    );
}

fn route(
    method: &str,
    target: &str,
    bearer: &str,
    body: &Value,
    state: &mut State,
) -> (u16, Value) {
    let Some((user_id, device_id)) = bearer
        .strip_prefix("token-")
        .and_then(|session| session.split_once('|'))
    else {
        return (401, json!({"errcode": "M_UNKNOWN_TOKEN", "error": ""}));
    };
    let path = target
        .trim_start_matches("/_matrix/client/v3/")
        .replace("%40", "@")
        .replace("%3A", ":");
    match (method, path.split('/').collect::<Vec<_>>().as_slice()) {
        ("POST", ["keys", "upload"]) => {
            let keys = body["device_keys"].clone();
            if keys["user_id"] != user_id || keys["device_id"] != device_id {
                return (400, json!({"errcode": "M_INVALID_PARAM", "error": ""}));
            }
            state.uploads += 1;
            state
                .device_keys
                .entry(user_id.to_owned())
                .or_default()
                .insert(device_id.to_owned(), keys);
            (200, json!({"one_time_key_counts": {}}))
        }
        ("POST", ["keys", "query"]) => {
            let asked = body["device_keys"].as_object().unwrap();
            let found: serde_json::Map<String, Value> = asked
                .keys()
                .filter_map(|user| Some((user.clone(), json!(state.device_keys.get(user)?))))
                .collect();
            (200, json!({"device_keys": found, "failures": {}}))
        }
        ("GET", ["profile", user, field]) if *field == PROFILE_FIELD => {
            match state.profiles.get(*user) {
                Some(value) => (200, json!({ *field: value })),
                None => (404, json!({"errcode": "M_NOT_FOUND", "error": ""})),
            }
        }
        ("PUT", ["profile", user, field]) if *user == user_id && *field == PROFILE_FIELD => {
            state
                .profiles
                .insert(user_id.to_owned(), body[*field].clone());
            (200, json!({}))
        }
        // No secret storage, so no backup to restore before making a key.
        ("GET", ["user", _, "account_data", _]) => {
            (404, json!({"errcode": "M_NOT_FOUND", "error": ""}))
        }
        _ => (404, json!({"errcode": "M_UNRECOGNIZED", "error": path})),
    }
}

// --- Online Accounts ---------------------------------------------------------

/// The object path of the `index`th account, in object-path order.
fn account_path(index: usize) -> String {
    format!("/org/gnome/OnlineAccounts/Accounts/account_{index}")
}

struct GoaMatrix {
    user_id: String,
    device_id: String,
    homeserver_url: String,
}

#[zbus::interface(name = "org.gnome.OnlineAccounts.Matrix")]
impl GoaMatrix {
    #[zbus(property)]
    fn user_id(&self) -> String {
        self.user_id.clone()
    }
    #[zbus(property)]
    fn homeserver_url(&self) -> String {
        self.homeserver_url.clone()
    }
    #[zbus(property)]
    fn device_id(&self) -> String {
        self.device_id.clone()
    }
    #[zbus(property)]
    fn account_management_url(&self) -> String {
        String::new()
    }
}

struct GoaOAuth2(String);

#[zbus::interface(name = "org.gnome.OnlineAccounts.OAuth2Based")]
impl GoaOAuth2 {
    fn get_access_token(&self) -> (String, i32) {
        (self.0.clone(), 300)
    }
}

// --- Secret Service ------------------------------------------------------------

const SECRETS_PATH: &str = "/org/freedesktop/secrets";
const COLLECTION: &str = "/org/freedesktop/secrets/collection/login";

/// The Secret Service's `(oayays)`: session, parameters, value, type.
type Secret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

#[derive(Clone)]
struct Item {
    attributes: HashMap<String, String>,
    value: Vec<u8>,
}

/// Stored items by object path: an unlocked keyring that outlives the
/// daemon, as the person's does.
type Items = Arc<Mutex<Vec<(OwnedObjectPath, Item)>>>;

fn path(path: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(path).unwrap()
}

struct SecretService;

#[zbus::interface(name = "org.freedesktop.Secret.Service")]
impl SecretService {
    /// Plain sessions only; the client falls back to one.
    fn open_session(
        &self,
        algorithm: &str,
        _input: OwnedVariant,
    ) -> zbus::fdo::Result<(OwnedVariant, OwnedObjectPath)> {
        if algorithm != "plain" {
            return Err(zbus::fdo::Error::NotSupported(algorithm.into()));
        }
        Ok((
            OwnedVariant::try_from(zbus::Variant::from("")).unwrap(),
            path("/org/freedesktop/secrets/session/s1"),
        ))
    }

    fn read_alias(&self, _name: &str) -> OwnedObjectPath {
        path(COLLECTION)
    }
}

struct SecretCollection(Items);

#[zbus::interface(name = "org.freedesktop.Secret.Collection")]
impl SecretCollection {
    fn search_items(&self, attributes: HashMap<String, String>) -> Vec<OwnedObjectPath> {
        let items = self.0.lock().unwrap();
        items
            .iter()
            .filter(|(_, item)| {
                attributes
                    .iter()
                    .all(|(name, value)| item.attributes.get(name) == Some(value))
            })
            .map(|(path, _)| path.clone())
            .collect()
    }

    async fn create_item(
        &self,
        properties: HashMap<String, OwnedVariant>,
        secret: Secret,
        replace: bool,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> (OwnedObjectPath, OwnedObjectPath) {
        let attributes = properties["org.freedesktop.Secret.Item.Attributes"]
            .try_clone()
            .unwrap();
        let item = Item {
            attributes: HashMap::try_from(attributes).unwrap(),
            value: secret.2,
        };
        let (created, new) = {
            let mut items = self.0.lock().unwrap();
            let same = items
                .iter_mut()
                .find(|(_, stored)| replace && stored.attributes == item.attributes);
            if let Some((path, stored)) = same {
                *stored = item;
                (path.clone(), false)
            } else {
                let created = path(&format!("{COLLECTION}/{}", items.len()));
                items.push((created.clone(), item));
                (created, true)
            }
        };
        if new {
            let object = SecretItem(self.0.clone(), created.clone());
            server.at(&created, object).await.unwrap();
        }
        (created, path("/"))
    }

    #[zbus(property)]
    fn locked(&self) -> bool {
        false
    }
}

struct SecretItem(Items, OwnedObjectPath);

impl SecretItem {
    fn item(&self) -> Item {
        let items = self.0.lock().unwrap();
        let (_, item) = items.iter().find(|(path, _)| *path == self.1).unwrap();
        item.clone()
    }
}

#[zbus::interface(name = "org.freedesktop.Secret.Item")]
impl SecretItem {
    fn get_secret(&self, session: OwnedObjectPath) -> (Secret,) {
        ((
            session,
            Vec::new(),
            self.item().value,
            "application/octet-stream".into(),
        ),)
    }

    #[zbus(property)]
    fn locked(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn attributes(&self) -> HashMap<String, String> {
        self.item().attributes
    }
}

// --- A machine -----------------------------------------------------------------

/// One person's machine: a session bus with Online Accounts signed in and
/// an unlocked keyring, and the built daemon.
struct Machine {
    daemon: Option<Process>,
    client: zbus::Connection,
    _services: zbus::Connection,
    items: Items,
    address: String,
    _bus: Process,
}

impl Machine {
    fn start(homeserver: &Homeserver, user_id: &str, device_id: &str) -> Self {
        Self::start_with(homeserver, &[(user_id, device_id)])
    }

    /// A machine with several Matrix accounts (user ID, device ID) in
    /// Online Accounts.
    fn start_with(homeserver: &Homeserver, accounts: &[(&str, &str)]) -> Self {
        let mut bus = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon starts");
        let stdout = bus.stdout.take().unwrap();
        let bus = Process(bus);
        let mut address = String::new();
        BufReader::new(stdout).read_line(&mut address).unwrap();
        let address = address.trim().to_owned();

        let items = Items::default();
        let mut services = zbus::connection::Builder::address(address.as_str())
            .serve_at("/org/gnome/OnlineAccounts", zbus::fdo::ObjectManager);
        for (index, (user_id, device_id)) in accounts.iter().enumerate() {
            services = services
                .serve_at(account_path(index), GoaOAuth2(token(user_id, device_id)))
                .serve_at(
                    account_path(index),
                    GoaMatrix {
                        user_id: (*user_id).to_owned(),
                        device_id: (*device_id).to_owned(),
                        homeserver_url: homeserver.url.clone(),
                    },
                );
        }
        let services = services
            .serve_at(SECRETS_PATH, SecretService)
            .serve_at(COLLECTION, SecretCollection(items.clone()))
            .name("org.gnome.OnlineAccounts")
            .name("org.freedesktop.secrets");
        let services = zbus::block_on(services.build()).expect("the stand-ins connect");
        let client = zbus::connection::Builder::address(address.as_str())
            .method_timeout(Duration::from_secs(20));
        let client = zbus::block_on(client.build()).expect("the client connects");
        let mut machine = Self {
            daemon: None,
            client,
            _services: services,
            items,
            address,
            _bus: bus,
        };
        machine.start_daemon();
        machine
    }

    /// Replaces the built daemon with the library in this process, which
    /// admits the callers `callers` says. It runs until the bus stops.
    fn serve_library(&mut self, callers: CallerPolicy) {
        self.daemon = None;
        self.wait_for_owner(false);
        let connection = zbus::connection::Builder::address(self.address.as_str());
        let connection = zbus::block_on(connection.build()).expect("the service connects");
        std::thread::spawn(move || zbus::block_on(tuna_identityd::run(connection, callers)));
        self.wait_for_owner(true);
    }

    /// Starts the daemon, after stopping one that runs.
    fn start_daemon(&mut self) {
        self.daemon = None;
        self.wait_for_owner(false);
        let daemon = Command::new(env!("CARGO_BIN_EXE_tuna-identityd"))
            .env("DBUS_SESSION_BUS_ADDRESS", &self.address)
            .env_remove("http_proxy")
            .env_remove("HTTP_PROXY")
            .env_remove("ALL_PROXY")
            .spawn()
            .expect("the built daemon starts");
        self.daemon = Some(Process(daemon));
        self.wait_for_owner(true);
    }

    fn wait_for_owner(&self, owned: bool) {
        let bus = zbus::block_on(zbus::fdo::DBusProxy::new(&self.client)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while zbus::block_on(bus.name_has_owner(BUS_NAME.try_into().unwrap())).unwrap() != owned {
            assert!(
                Instant::now() < deadline,
                "{BUS_NAME} never became owned={owned}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn try_call(
        &self,
        method: &str,
        body: &(impl serde::Serialize + zbus::wire::DynamicType),
    ) -> zbus::Result<zbus::Message> {
        zbus::block_on(self.client.call_method(
            Some(BUS_NAME),
            OBJECT_PATH,
            Some(INTERFACE),
            method,
            body,
        ))
    }

    fn call(
        &self,
        method: &str,
        body: &(impl serde::Serialize + zbus::wire::DynamicType),
    ) -> zbus::Message {
        self.try_call(method, body)
            .unwrap_or_else(|error| panic!("{method}: {error}"))
    }

    fn who_am_i(&self) -> HashMap<String, OwnedVariant> {
        self.call("WhoAmI", &()).body().deserialize().unwrap()
    }

    fn resolve_user(&self, user_id: &str) -> (Vec<String>, bool) {
        self.call("ResolveUser", &(user_id,))
            .body()
            .deserialize()
            .unwrap()
    }
}

fn text(answer: &HashMap<String, OwnedVariant>, key: &str) -> String {
    <&str>::try_from(&*answer[key]).unwrap().to_owned()
}

fn flag(answer: &HashMap<String, OwnedVariant>, key: &str) -> bool {
    bool::try_from(&*answer[key]).unwrap()
}

// --- The contract -----------------------------------------------------------------

#[test]
fn the_daemon_signs_the_binding_with_the_p2panda_and_device_keys() {
    let homeserver = Homeserver::start();
    let mut machine = Machine::start(&homeserver, ALICE, ALICE_DEVICE);
    let answer = machine.who_am_i();
    assert!(flag(&answer, "device-signed"));
    let binding: Value = serde_json::from_str(&text(&answer, "binding")).unwrap();
    assert_eq!(binding["user_id"], ALICE);
    assert_eq!(binding["device_id"], ALICE_DEVICE);

    // The device's signature, by the key the homeserver publishes for it.
    let device_key = homeserver.device_key(ALICE, ALICE_DEVICE);
    assert_eq!(
        text(&answer, "device-key"),
        STANDARD_NO_PAD.encode(device_key.as_bytes())
    );
    let key_id = format!("ed25519:{ALICE_DEVICE}");
    assert!(signed_by(&binding, ALICE, &key_id, &device_key));

    // The p2panda key's signature over the Matrix ID.
    let p2panda = text(&answer, "p2panda-key");
    assert_eq!(binding["keys"][0]["p2panda"], p2panda.as_str());
    let key: VerifyingKey = p2panda.parse().unwrap();
    let back: Signature = binding["p2panda_signature"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let message = format!("org.tunaos.p2panda.keys.v1\n{ALICE}");
    assert!(key.verify(message.as_bytes(), &back));

    // Nothing is published until the person turns it on.
    assert!(!flag(&answer, "published"));
    assert_eq!(homeserver.profile(ALICE), None);

    // A restarted daemon signs with the same two keys from the keyring.
    machine.start_daemon();
    let again = machine.who_am_i();
    assert!(flag(&again, "device-signed"));
    for name in ["p2panda-key", "device-key", "binding"] {
        assert_eq!(text(&again, name), text(&answer, name), "{name}");
    }
    assert_eq!(homeserver.state.lock().unwrap().uploads, 1);
    assert_eq!(
        machine.items.lock().unwrap().len(),
        2,
        "one p2panda identity and one device account are stored"
    );
}

struct Signer(SigningKey);

impl DeviceSigner for Signer {
    fn sign(&self, message: &[u8]) -> Signature {
        self.0.sign(message)
    }
}

#[test]
fn a_peers_daemon_refuses_a_binding_tampered_with_on_the_server() {
    let homeserver = Homeserver::start();
    let alice = Machine::start(&homeserver, ALICE, ALICE_DEVICE);
    let bob = Machine::start(&homeserver, BOB, BOB_DEVICE);
    let key = text(&alice.who_am_i(), "p2panda-key");
    assert_eq!(bob.resolve_user(ALICE), (vec![], false), "not published");

    alice.call("SetPublished", &(true,));
    let published = homeserver.profile(ALICE).expect("the binding is published");
    // Control: untouched, it names Alice's key. Nobody has verified Alice,
    // so it is unverified.
    let genuine = (vec![key], false);
    assert_eq!(bob.resolve_user(ALICE), genuine);

    // An attacker's binding for Alice: a valid back-signature by its own
    // p2panda key, and a device signature by a key that is not her device's.
    let mut forged = Binding::issue(&SigningKey::generate(), 1, ALICE, ALICE_DEVICE).unwrap();
    forged.sign_as_device(&Signer(SigningKey::generate()));
    let forged = forged.to_value();
    let mut key_swapped = published.clone();
    key_swapped["keys"] = forged["keys"].clone();
    key_swapped["p2panda_signature"] = forged["p2panda_signature"].clone();
    let mut created_changed = published.clone();
    created_changed["keys"][0]["created"] = json!(1);
    let mut unsigned = published.clone();
    unsigned["signatures"] = json!({});
    let mut back_signature_swapped = published.clone();
    back_signature_swapped["p2panda_signature"] = forged["p2panda_signature"].clone();
    for (what, tampered) in [
        ("another device key's signature", forged),
        ("another p2panda key", key_swapped),
        ("another creation time", created_changed),
        ("no device signature", unsigned),
        ("another back-signature", back_signature_swapped),
    ] {
        homeserver.tamper(ALICE, tampered);
        assert_eq!(bob.resolve_user(ALICE), (vec![], false), "{what}");
    }

    // The refusals came from the tampering: the genuine binding still works.
    homeserver.tamper(ALICE, published);
    assert_eq!(bob.resolve_user(ALICE), genuine);
}

#[test]
fn the_chosen_account_is_bound_and_survives_a_restart() {
    let homeserver = Homeserver::start();
    let mut machine = Machine::start_with(&homeserver, &[(ALICE, ALICE_DEVICE), (BOB, BOB_DEVICE)]);
    let listed: Vec<String> = machine
        .call("ListAccounts", &())
        .body()
        .deserialize()
        .unwrap();
    assert_eq!(listed, [ALICE, BOB]);
    // Until one is chosen, the first by object path is bound.
    let first = machine.who_am_i();
    assert_eq!(text(&first, "user-id"), ALICE);

    machine.call("SetAccount", &(BOB,));
    let p2panda = text(&first, "p2panda-key");
    let bound_to_bob = |answer: &HashMap<String, OwnedVariant>| {
        assert_eq!(text(answer, "user-id"), BOB);
        assert_eq!(text(answer, "device-id"), BOB_DEVICE);
        assert_eq!(text(answer, "p2panda-key"), p2panda, "the person's one key");
        let binding = Binding::from_json(&text(answer, "binding")).expect("a valid binding");
        assert_eq!(binding.user_id(), BOB);
        assert_eq!(binding.device_id(), BOB_DEVICE);
        assert_eq!(binding.key().to_hex(), p2panda);
        binding
            .verify_device_signature(&homeserver.device_key(BOB, BOB_DEVICE))
            .expect("signed by the second account's device");
    };
    bound_to_bob(&machine.who_am_i());

    machine.start_daemon();
    bound_to_bob(&machine.who_am_i());

    match machine.try_call("SetAccount", &("@mallory:example.org",)) {
        Err(zbus::Error::MethodError(name, _, _)) => {
            assert_eq!(name.as_str(), "org.tunaos.Identity1.Error.NoAccount");
        }
        other => panic!("an unknown account is refused, got {other:?}"),
    }
    bound_to_bob(&machine.who_am_i());
}

// --- Pairing signatures for remote assistance (ADR 0023, step 2) -------------

const ACCESS_DENIED: &str = "org.tunaos.Identity1.Error.AccessDenied";

/// `SignAssistPairing`'s arguments.
type Pairing<'a> = (&'a str, &'a [u8], &'a [u8], &'a [u8], &'a [u8], &'a str);

const INVITATION: &[u8] = &[0x11; 16];
const HOST_ENDPOINT: &[u8] = &[0xa1; 32];
const HELPER_ENDPOINT: &[u8] = &[0xb2; 32];
const HANDSHAKE_HASH: &[u8] = &[0xc3; 64];

fn pairing<'a>(role: &'a str, peer: &'a str) -> Pairing<'a> {
    (
        role,
        INVITATION,
        HOST_ENDPOINT,
        HELPER_ENDPOINT,
        HANDSHAKE_HASH,
        peer,
    )
}

fn error_name(result: zbus::Result<zbus::Message>) -> String {
    match result {
        Err(zbus::Error::MethodError(name, _, _)) => name.to_string(),
        other => panic!("expected a D-Bus error, got {other:?}"),
    }
}

/// The shipped daemon accepts only the installed `tuna-assisted`. This test
/// process is not it, whether or not it owns the assist name.
#[test]
fn the_built_daemon_refuses_to_sign_a_pairing_for_another_executable() {
    let homeserver = Homeserver::start();
    let machine = Machine::start(&homeserver, ALICE, ALICE_DEVICE);
    machine.who_am_i();
    let peer = SigningKey::generate().verifying_key().to_hex();
    let sign = |role: &str| machine.try_call("SignAssistPairing", &pairing(role, &peer));

    // Nobody owns the assist name, so no caller does.
    for role in ["host", "helper"] {
        assert_eq!(error_name(sign(role)), ACCESS_DENIED, "{role}");
    }
    // Owning the name is not enough: the executable must be the installed one.
    zbus::block_on(machine.client.request_name(ASSIST_BUS_NAME)).unwrap();
    for role in ["host", "helper"] {
        assert_eq!(error_name(sign(role)), ACCESS_DENIED, "{role}");
    }
}

/// A policy that admits this test process, standing in for `tuna-assisted`.
fn admits_this_process() -> CallerPolicy {
    let executable = std::env::current_exe().unwrap();
    // A permissive umask may leave the test binary group-writable.
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
    let owner = std::fs::metadata(&executable).unwrap().uid();
    CallerPolicy::new(vec![executable], owner)
}

/// The bytes `SigningRequest::signed_bytes` of `crates/assist` builds.
fn signed_bytes(role: &str, host: &VerifyingKey, helper: &VerifyingKey) -> Vec<u8> {
    let mut bytes = b"org.tunaos.assist.pairing.v1\n".to_vec();
    for field in [
        role.as_bytes(),
        INVITATION,
        HOST_ENDPOINT,
        HELPER_ENDPOINT,
        HANDSHAKE_HASH,
        host.as_bytes(),
        helper.as_bytes(),
    ] {
        bytes.push(u8::try_from(field.len()).unwrap());
        bytes.extend_from_slice(field);
    }
    bytes
}

#[test]
fn the_identity_service_signs_a_pairing_for_the_admitted_assist_service() {
    let homeserver = Homeserver::start();
    let mut machine = Machine::start(&homeserver, ALICE, ALICE_DEVICE);
    machine.serve_library(admits_this_process());
    let own: VerifyingKey = text(&machine.who_am_i(), "p2panda-key").parse().unwrap();
    let peer = SigningKey::generate().verifying_key();
    let peer_hex = peer.to_hex();

    // The admitted executable must still own the assist name.
    let refused = machine.try_call("SignAssistPairing", &pairing("host", &peer_hex));
    assert_eq!(error_name(refused), ACCESS_DENIED);
    zbus::block_on(machine.client.request_name(ASSIST_BUS_NAME)).unwrap();

    for (role, host, helper) in [("host", &own, &peer), ("helper", &peer, &own)] {
        let signature: Vec<u8> = machine
            .call("SignAssistPairing", &pairing(role, &peer_hex))
            .body()
            .deserialize()
            .unwrap();
        let signature = Signature::try_from(signature.as_slice()).unwrap();
        // `verify` is strict.
        assert!(own.verify(&signed_bytes(role, host, helper), &signature));
    }

    // Refused fields are not signed.
    let own_hex = own.to_hex();
    let good = pairing("host", &peer_hex);
    for (what, refused) in [
        ("role", pairing("guest", &peer_hex)),
        (
            "invitation",
            (good.0, &[1; 15][..], good.2, good.3, good.4, good.5),
        ),
        (
            "host endpoint",
            (good.0, good.1, &[1; 33][..], good.3, good.4, good.5),
        ),
        (
            "helper endpoint",
            (good.0, good.1, good.2, &[1; 31][..], good.4, good.5),
        ),
        (
            "handshake hash",
            (good.0, good.1, good.2, good.3, &[1; 32][..], good.5),
        ),
        (
            "equal endpoints",
            (good.0, good.1, good.2, good.2, good.4, good.5),
        ),
        ("peer key", pairing("host", "not a key")),
        ("own key as peer", pairing("host", &own_hex)),
    ] {
        assert_eq!(
            error_name(machine.try_call("SignAssistPairing", &refused)),
            "org.tunaos.Identity1.Error.Failed",
            "{what}"
        );
    }

    // Another connection of the same executable does not own the name.
    let other = zbus::connection::Builder::address(machine.address.as_str());
    let other = zbus::block_on(other.build()).unwrap();
    let refused = zbus::block_on(other.call_method(
        Some(BUS_NAME),
        OBJECT_PATH,
        Some(INTERFACE),
        "SignAssistPairing",
        &pairing("host", &peer_hex),
    ));
    assert_eq!(error_name(refused), ACCESS_DENIED);
}

#[test]
fn no_pairing_is_signed_without_a_bound_identity() {
    let homeserver = Homeserver::start();
    let mut machine = Machine::start_with(&homeserver, &[]);
    machine.serve_library(admits_this_process());
    zbus::block_on(machine.client.request_name(ASSIST_BUS_NAME)).unwrap();
    let peer = SigningKey::generate().verifying_key().to_hex();
    let refused = machine.try_call("SignAssistPairing", &pairing("host", &peer));
    assert_eq!(error_name(refused), "org.tunaos.Identity1.Error.NoAccount");
    assert!(machine.items.lock().unwrap().is_empty(), "no key is made");
}
