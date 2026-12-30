//! The signed binding, from the built daemon (#1547): `tuna-identityd` runs
//! as its own process on a private bus and is asked over D-Bus, as an app
//! asks it. Online Accounts, the Secret Service and the homeserver are
//! stand-ins; the daemon reaches them the way it reaches the real ones
//! (D-Bus and HTTP). desktop-proofs runs these by name and records
//! G-IDENTITY-*.
//!
//! The test at the end runs the installed daemon and the installed
//! `tuna-assisted` instead (G-ASSIST-INSTALLED-SIGN). It does nothing unless
//! `TUNA_ASSIST_INSTALLED` is set.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD_NO_PAD;
use base64::Engine as _;
use matrix_sdk_crypto::olm::{Account, PickledAccount};
use p2panda_core::{Signature, SigningKey, VerifyingKey};
use serde_json::{json, Value};
use tuna_identityd::binding::app_key_message;
use tuna_identityd::binding::{canonical_json, Binding, DeviceSigner, PROFILE_FIELD};
use tuna_identityd::{
    CallerPolicy, Callers, ASSIST_BUS_NAME, BUS_NAME, INTERFACE, OBJECT_PATH, PORTAL_BUS_NAME,
};
use zbus::object_server::SignalEmitter;
use zbus::{ObjectServer, OwnedObjectPath, OwnedVariant, Variant};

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
    /// user ID -> the public profile (displayname, avatar_url).
    matrix_profiles: HashMap<String, Value>,
    /// `/keys/query` field (`master_keys`, …) -> user ID -> cross-signing key.
    cross_signing: HashMap<&'static str, HashMap<String, Value>>,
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
            let mut answer = json!({"device_keys": found, "failures": {}});
            for (field, keys) in &state.cross_signing {
                // As a homeserver: user-signing keys go to their owner only.
                let found: serde_json::Map<String, Value> = asked
                    .keys()
                    .filter(|user| *field != "user_signing_keys" || *user == user_id)
                    .filter_map(|user| Some((user.clone(), keys.get(user)?.clone())))
                    .collect();
                answer[*field] = Value::Object(found);
            }
            (200, answer)
        }
        // One room, shared by everyone with device keys.
        ("GET", ["joined_rooms"]) => (200, json!({"joined_rooms": ["!shared:example.org"]})),
        ("GET", ["rooms", _, "joined_members"]) => {
            let joined: serde_json::Map<String, Value> = state
                .device_keys
                .keys()
                .map(|user| (user.clone(), json!({})))
                .collect();
            (200, json!({"joined": joined}))
        }
        ("GET", ["profile", user]) => (
            200,
            state
                .matrix_profiles
                .get(*user)
                .cloned()
                .unwrap_or_else(|| json!({})),
        ),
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
        ("DELETE", ["profile", user, field]) if *user == user_id && *field == PROFILE_FIELD => {
            state.profiles.remove(*user);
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
    /// The daemon's executable.
    binary: &'static str,
    _bus: Process,
}

impl Machine {
    fn start(homeserver: &Homeserver, user_id: &str, device_id: &str) -> Self {
        Self::start_with(homeserver, &[(user_id, device_id)])
    }

    /// A machine with several Matrix accounts (user ID, device ID) in
    /// Online Accounts.
    fn start_with(homeserver: &Homeserver, accounts: &[(&str, &str)]) -> Self {
        let built = env!("CARGO_BIN_EXE_tuna-identityd");
        Self::start_running(homeserver, accounts, built)
    }

    fn start_running(
        homeserver: &Homeserver,
        accounts: &[(&str, &str)],
        binary: &'static str,
    ) -> Self {
        // No service directories: the standard session bus would start the
        // host's own permission store, which holds no grants, and the daemon
        // would then take every app key back.
        let config = tempfile::NamedTempFile::new().expect("bus configuration");
        std::fs::write(
            config.path(),
            "<busconfig><type>session</type>\
             <listen>unix:tmpdir=/tmp</listen>\
             <policy context=\"default\">\
             <allow send_destination=\"*\" eavesdrop=\"true\"/>\
             <allow eavesdrop=\"true\"/>\
             <allow own=\"*\"/></policy></busconfig>",
        )
        .unwrap();
        let mut bus = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.path().display()))
            .args(["--nofork", "--print-address=1"])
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
            binary,
            _bus: bus,
        };
        machine.start_daemon();
        machine
    }

    /// Replaces the built daemon with the library in this process, which
    /// admits the callers `callers` says. It runs until the bus stops.
    fn serve_library(&mut self, callers: Callers) {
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
        self.daemon = Some(self.spawn(self.binary));
        self.wait_for_owner(true);
    }

    /// Runs `binary` on this machine's session bus.
    fn spawn(&self, binary: &str) -> Process {
        let child = Command::new(binary)
            .env("DBUS_SESSION_BUS_ADDRESS", &self.address)
            .env_remove("http_proxy")
            .env_remove("HTTP_PROXY")
            .env_remove("ALL_PROXY")
            .spawn()
            .unwrap_or_else(|error| panic!("{binary}: {error}"));
        Process(child)
    }

    fn wait_for_owner(&self, owned: bool) {
        self.wait_for_name(BUS_NAME, owned);
    }

    fn wait_for_name(&self, name: &str, owned: bool) {
        let bus = zbus::block_on(zbus::fdo::DBusProxy::new(&self.client)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while zbus::block_on(bus.name_has_owner(name.try_into().unwrap())).unwrap() != owned {
            assert!(
                Instant::now() < deadline,
                "{name} never became owned={owned}"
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
    homeserver.state.lock().unwrap().matrix_profiles.insert(
        ALICE.into(),
        json!({"displayname": "Alice Example", "avatar_url": "mxc://example.org/avatar"}),
    );
    let mut machine = Machine::start(&homeserver, ALICE, ALICE_DEVICE);
    let answer = machine.who_am_i();
    assert!(flag(&answer, "device-signed"));
    assert_eq!(text(&answer, "display-name"), "Alice Example");
    assert_eq!(text(&answer, "avatar"), "mxc://example.org/avatar");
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

#[test]
fn who_am_i_carries_the_matrix_profile_name_and_avatar() {
    let homeserver = Homeserver::start();
    homeserver.state.lock().unwrap().matrix_profiles.insert(
        ALICE.into(),
        json!({"displayname": "Alice Example", "avatar_url": "mxc://example.org/avatar"}),
    );
    let machine = Machine::start(&homeserver, ALICE, ALICE_DEVICE);
    let answer = machine.who_am_i();
    assert_eq!(text(&answer, "display-name"), "Alice Example");
    assert_eq!(text(&answer, "avatar"), "mxc://example.org/avatar");
}

#[test]
fn who_am_i_has_empty_profile_fields_when_the_profile_is_unset() {
    let homeserver = Homeserver::start();
    let machine = Machine::start(&homeserver, ALICE, ALICE_DEVICE);
    let answer = machine.who_am_i();
    assert_eq!(text(&answer, "display-name"), "");
    assert_eq!(text(&answer, "avatar"), "");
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

// --- App keys (ADR 0034) ------------------------------------------------------

/// The arguments of `AddAppKey` for a key of an app's own.
fn app_key(signing: &SigningKey, user_id: &str, app_id: &str) -> (String, String, String) {
    (
        app_id.to_owned(),
        signing.verifying_key().to_hex(),
        signing.sign(&app_key_message(user_id, app_id)).to_hex(),
    )
}

#[test]
fn an_apps_key_is_published_resolved_and_removed() {
    const APP: &str = "org.example.Letters";
    let homeserver = Homeserver::start();
    let mut alice = Machine::start(&homeserver, ALICE, ALICE_DEVICE);
    alice.serve_library(admits_this_process());
    let bob = Machine::start(&homeserver, BOB, BOB_DEVICE);
    let identity = text(&alice.who_am_i(), "p2panda-key");
    let signing = SigningKey::generate();
    let key = signing.verifying_key().to_hex();
    let add = |args: &(String, String, String)| alice.try_call("AddAppKey", args);
    let resolve = |method: &str, key: &str| -> (String, bool) {
        bob.call(method, &(key,)).body().deserialize().unwrap()
    };

    // Only the portal may add a key.
    let good = app_key(&signing, ALICE, APP);
    assert_eq!(error_name(add(&good)), ACCESS_DENIED);
    zbus::block_on(alice.client.request_name(PORTAL_BUS_NAME)).unwrap();

    // A key signed for another person or app is refused.
    for refused in [
        app_key(&signing, BOB, APP),
        (
            APP.to_owned(),
            good.1.clone(),
            app_key(&signing, ALICE, "a.B").2,
        ),
    ] {
        assert_eq!(
            error_name(add(&refused)),
            "org.tunaos.Identity1.Error.Failed"
        );
    }

    // Adding publishes nothing while publishing is off.
    let published: bool = add(&good).unwrap().body().deserialize().unwrap();
    assert!(!published);
    assert_eq!(homeserver.profile(ALICE), None);

    alice.call("SetPublished", &(true,));
    assert!(flag(&alice.who_am_i(), "published"));
    let field = homeserver.profile(ALICE).expect("published");
    assert_eq!(field["app_keys"][0]["p2panda"], key.as_str());
    assert_eq!(field["keys"][0]["p2panda"], identity.as_str());
    assert_eq!(
        bob.resolve_user(ALICE),
        (vec![identity.clone(), key.clone()], false)
    );
    assert_eq!(resolve("ResolveKey", &key), (ALICE.into(), false));
    assert_eq!(resolve("ResolveIdentityKey", &identity).0, ALICE);
    assert_eq!(resolve("ResolveIdentityKey", &key), (String::new(), false));

    // The homeserver cannot add, drop or move an app's key.
    let mut dropped = field.clone();
    dropped.as_object_mut().unwrap().remove("app_keys");
    let mut added = field.clone();
    let other = app_key(&SigningKey::generate(), ALICE, "org.example.Evil");
    added["app_keys"]
        .as_array_mut()
        .unwrap()
        .push(json!({"app_id": other.0, "p2panda": other.1, "created": 1, "signature": other.2}));
    for tampered in [dropped, added] {
        homeserver.tamper(ALICE, tampered);
        assert_eq!(bob.resolve_user(ALICE), (vec![], false));
    }
    homeserver.tamper(ALICE, field);

    // Removal takes it off the profile.
    let listed: Vec<(String, String, u64)> =
        alice.call("ListAppKeys", &()).body().deserialize().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!((listed[0].0.as_str(), listed[0].1.as_str()), (APP, &*key));
    let removed: bool = alice
        .call("RemoveAppKey", &(APP,))
        .body()
        .deserialize()
        .unwrap();
    assert!(removed);
    assert!(homeserver.profile(ALICE).unwrap().get("app_keys").is_none());
    assert_eq!(bob.resolve_user(ALICE), (vec![identity], false));
    assert_eq!(resolve("ResolveKey", &key), (String::new(), false));
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.portal.Error")]
enum StoreError {
    #[zbus(error)]
    ZBus(zbus::Error),
    NotFound(String),
}

type PermissionTables = HashMap<(String, String), HashMap<String, Vec<String>>>;

#[derive(Clone, Default)]
struct ContractPermissionStore {
    tables: Arc<Mutex<PermissionTables>>,
}

#[zbus::interface(name = "org.freedesktop.impl.portal.PermissionStore")]
impl ContractPermissionStore {
    fn lookup(
        &self,
        table: String,
        id: String,
    ) -> Result<(HashMap<String, Vec<String>>, OwnedVariant), StoreError> {
        let tables = self.tables.lock().unwrap();
        let Some(rows) = tables.get(&(table.clone(), id.clone())) else {
            return Err(StoreError::NotFound(format!("no {table}/{id}")));
        };
        let data = OwnedVariant::try_from(Variant::from(0u8)).unwrap();
        Ok((rows.clone(), data))
    }

    async fn set_permission(
        &self,
        table: String,
        _create: bool,
        id: String,
        app: String,
        permissions: Vec<String>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) {
        let snapshot = {
            let mut tables = self.tables.lock().unwrap();
            let entry = tables.entry((table.clone(), id.clone())).or_default();
            entry.insert(app, permissions);
            entry.clone()
        };
        let _ = Self::changed(&emitter, &table, &id, false, Variant::from(0u8), snapshot).await;
    }

    async fn delete_permission(
        &self,
        table: String,
        id: String,
        app: String,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) {
        let snapshot = {
            let mut tables = self.tables.lock().unwrap();
            let Some(rows) = tables.get_mut(&(table.clone(), id.clone())) else {
                return;
            };
            rows.remove(&app);
            rows.clone()
        };
        let _ = Self::changed(&emitter, &table, &id, false, Variant::from(0u8), snapshot).await;
    }

    #[zbus(signal)]
    async fn changed(
        emitter: &SignalEmitter<'_>,
        table: &str,
        id: &str,
        deleted: bool,
        data: Variant<'_>,
        permissions: HashMap<String, Vec<String>>,
    ) -> zbus::Result<()>;
}

/// Copies the p2panda identity secret item from `source` to `target` so
/// two contract-test machines share the same person's p2panda identity.
fn copy_p2panda_identity(source: &Machine, target: &Machine) {
    const SCHEMA: &str = "org.tunaos.Identity1.P2pandaKey";
    let identity_item = source
        .items
        .lock()
        .unwrap()
        .iter()
        .find(|(_, item)| item.attributes.get("xdg:schema").map(String::as_str) == Some(SCHEMA))
        .map(|(_, item)| item.clone())
        .expect("source holds a p2panda identity item");
    let mut items = target.items.lock().unwrap();
    let slot = items
        .iter_mut()
        .find(|(_, item)| item.attributes.get("xdg:schema").map(String::as_str) == Some(SCHEMA))
        .expect("target holds a p2panda identity item");
    slot.1 = identity_item;
}

#[test]
fn app_keys_merge_across_machines_reconcile_permissions_and_scope_removal() {
    const PERM_STORE: &str = "org.freedesktop.impl.portal.PermissionStore";
    const PERM_PATH: &str = "/org/freedesktop/impl/portal/PermissionStore";
    const SECOND_DEVICE: &str = "TUNAALICE2";

    let homeserver = Homeserver::start();
    let mut alice_a = Machine::start(&homeserver, ALICE, ALICE_DEVICE);
    let mut alice_b = Machine::start(&homeserver, ALICE, SECOND_DEVICE);
    alice_a.who_am_i();
    alice_b.who_am_i();
    copy_p2panda_identity(&alice_a, &alice_b);
    alice_a.serve_library(admits_this_process());
    zbus::block_on(alice_a.client.request_name(PORTAL_BUS_NAME)).unwrap();

    let cs = CrossSigning::publish(&homeserver, &alice_a, ALICE, ALICE_DEVICE);
    cs.sign_device(&homeserver, &alice_b, SECOND_DEVICE);

    let perm_store_a = ContractPermissionStore::default();
    for id in ["identity", "app-key"] {
        perm_store_a.tables.lock().unwrap().insert(
            ("accounts".into(), id.into()),
            HashMap::from([("org.example.A".into(), vec!["yes".into()])]),
        );
    }
    let perm_conn_a = zbus::block_on(
        zbus::connection::Builder::address(alice_a.address.as_str())
            .name(PERM_STORE)
            .serve_at(PERM_PATH, perm_store_a.clone())
            .build(),
    )
    .unwrap();

    // 1. Two cross-signed machines merge their app keys and report published.
    let key_a = SigningKey::generate();
    let key_b = SigningKey::generate();
    let published_a: bool = alice_a
        .call("AddAppKey", &app_key(&key_a, ALICE, "org.example.A"))
        .body()
        .deserialize()
        .unwrap();
    assert!(!published_a);
    alice_a.call("SetPublished", &(true,));
    assert!(flag(&alice_a.who_am_i(), "published"));

    // B's service starts now, so its first refresh sees what A published. (A
    // library service cannot be restarted: it holds the name until its bus
    // stops.)
    alice_b.serve_library(admits_this_process());
    zbus::block_on(alice_b.client.request_name(PORTAL_BUS_NAME)).unwrap();
    let answer_b = alice_b.who_am_i();
    assert_eq!(
        text(&alice_a.who_am_i(), "p2panda-key"),
        text(&answer_b, "p2panda-key")
    );
    assert!(flag(&answer_b, "published"));

    let published_b: bool = alice_b
        .call("AddAppKey", &app_key(&key_b, ALICE, "org.example.B"))
        .body()
        .deserialize()
        .unwrap();
    assert!(published_b);
    assert!(flag(&alice_b.who_am_i(), "published"));
    let profile = homeserver.profile(ALICE).unwrap();
    let binding = Binding::from_value(profile).unwrap();
    let apps: Vec<&str> = binding.app_keys().iter().map(|k| k.app_id()).collect();
    assert_eq!(apps, ["org.example.A", "org.example.B"]);

    // 2. Revoking org.example.A in PermissionStore removes it and republishes,
    //    preserving org.example.B from the other machine.
    let perm_proxy_a = zbus::block_on(zbus::Proxy::new(
        &perm_conn_a,
        PERM_STORE,
        PERM_PATH,
        PERM_STORE,
    ))
    .unwrap();
    zbus::block_on(perm_proxy_a.call::<_, _, ()>(
        "SetPermission",
        &("accounts", true, "app-key", "org.example.A", vec!["no"]),
    ))
    .unwrap();
    eventually(
        "org.example.A removed after PermissionStore revocation",
        || {
            let listed: Vec<(String, String, u64)> = alice_a
                .call("ListAppKeys", &())
                .body()
                .deserialize()
                .unwrap();
            let field = homeserver.profile(ALICE)?;
            let binding = Binding::from_value(field).ok()?;
            let apps: Vec<&str> = binding.app_keys().iter().map(|k| k.app_id()).collect();
            (listed.is_empty() && apps == ["org.example.B"]).then_some(())
        },
    );

    // 3. RemoveAppKey scopes to the active account and keeps the grant while
    //    another account on the machine still holds an entry.
    let multi_homeserver = Homeserver::start();
    let mut multi = Machine::start_with(&multi_homeserver, &[(ALICE, "MULTI_A"), (BOB, "MULTI_B")]);
    multi.serve_library(admits_this_process());
    zbus::block_on(multi.client.request_name(PORTAL_BUS_NAME)).unwrap();
    let perm_store_m = ContractPermissionStore::default();
    for id in ["identity", "app-key"] {
        perm_store_m.tables.lock().unwrap().insert(
            ("accounts".into(), id.into()),
            HashMap::from([("org.example.Shared".into(), vec!["yes".into()])]),
        );
    }
    let _perm_conn_m = zbus::block_on(
        zbus::connection::Builder::address(multi.address.as_str())
            .name(PERM_STORE)
            .serve_at(PERM_PATH, perm_store_m.clone())
            .build(),
    )
    .unwrap();

    let alice_shared = SigningKey::generate();
    let bob_shared = SigningKey::generate();
    multi.call(
        "AddAppKey",
        &app_key(&alice_shared, ALICE, "org.example.Shared"),
    );
    multi.call("SetAccount", &(BOB,));
    multi.call(
        "AddAppKey",
        &app_key(&bob_shared, BOB, "org.example.Shared"),
    );
    multi.call("SetPublished", &(true,));
    assert!(multi
        .call("RemoveAppKey", &("org.example.Shared",))
        .body()
        .deserialize::<bool>()
        .unwrap());
    assert!(Binding::from_value(multi_homeserver.profile(BOB).unwrap())
        .unwrap()
        .app_keys()
        .is_empty());
    assert_eq!(
        perm_store_m
            .tables
            .lock()
            .unwrap()
            .get(&("accounts".into(), "app-key".into()))
            .and_then(|rows| rows.get("org.example.Shared")),
        Some(&vec!["yes".to_owned()])
    );

    multi.call("SetPublished", &(false,));
    multi.call("SetAccount", &(ALICE,));
    let alice_keys: Vec<(String, String, u64)> =
        multi.call("ListAppKeys", &()).body().deserialize().unwrap();
    assert_eq!(alice_keys.len(), 1);
    assert_eq!(alice_keys[0].0, "org.example.Shared");
    assert!(multi
        .call("RemoveAppKey", &("org.example.Shared",))
        .body()
        .deserialize::<bool>()
        .unwrap());
    assert_eq!(
        perm_store_m
            .tables
            .lock()
            .unwrap()
            .get(&("accounts".into(), "app-key".into()))
            .and_then(|rows| rows.get("org.example.Shared")),
        None
    );
}

/// The shipped daemon admits only the installed portal.
#[test]
fn the_built_daemon_refuses_an_app_key_from_another_executable() {
    let homeserver = Homeserver::start();
    let machine = Machine::start(&homeserver, ALICE, ALICE_DEVICE);
    machine.who_am_i();
    zbus::block_on(machine.client.request_name(PORTAL_BUS_NAME)).unwrap();
    let args = app_key(&SigningKey::generate(), ALICE, "org.example.Letters");
    let refused = machine.try_call("AddAppKey", &args);
    assert_eq!(error_name(refused), ACCESS_DENIED);
    assert_eq!(machine.items.lock().unwrap().len(), 2, "nothing stored");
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
fn admits_this_process() -> Callers {
    let executable = std::env::current_exe().unwrap();
    // A permissive umask may leave the test binary group-writable.
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
    let owner = std::fs::metadata(&executable).unwrap().uid();
    let policy = CallerPolicy::new(vec![executable], owner);
    Callers {
        assist: policy.clone(),
        portal: policy,
    }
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

// --- The installed services together (ADR 0023) ------------------------------

const INSTALLED_IDENTITYD: &str = "/usr/bin/tuna-identityd";
const INSTALLED_ASSISTED: &str = "/usr/bin/tuna-assisted";

/// A person's cross-signing keys, as their Matrix client would have made them.
struct CrossSigning {
    user_id: &'static str,
    device_id: &'static str,
    master: SigningKey,
    self_signing: SigningKey,
    user_signing: SigningKey,
}

fn public(key: &SigningKey) -> String {
    STANDARD_NO_PAD.encode(key.verifying_key().as_bytes())
}

/// What `key` signs `object` with, as Matrix writes it.
fn matrix_signature(key: &SigningKey, object: &Value) -> String {
    let mut signed = object.clone();
    let fields = signed.as_object_mut().unwrap();
    fields.remove("signatures");
    fields.remove("unsigned");
    let signature = key.sign(canonical_json(&signed).unwrap().as_bytes());
    STANDARD_NO_PAD.encode(signature.to_bytes())
}

fn sign_master_and_device(
    homeserver: &Homeserver,
    machine: &Machine,
    user_id: &str,
    device_id: &str,
    self_signing: &SigningKey,
) {
    let account = machine
        .items
        .lock()
        .unwrap()
        .iter()
        .find(|(_, item)| item.attributes["xdg:schema"] == "org.tunaos.Identity1.MatrixDevice")
        .map(|(_, item)| serde_json::from_slice::<PickledAccount>(&item.value).unwrap())
        .map(|pickle| Account::from_pickle(pickle).unwrap())
        .expect("the daemon stored its device account");
    let mut state = homeserver.state.lock().unwrap();
    let master_key = state
        .cross_signing
        .get_mut("master_keys")
        .unwrap()
        .get_mut(user_id)
        .unwrap();
    let mut unsigned_master = master_key.clone();
    if let Some(map) = unsigned_master.as_object_mut() {
        map.remove("signatures");
        map.remove("unsigned");
    }
    let canonical = canonical_json(&unsigned_master).unwrap();
    master_key["signatures"][user_id][format!("ed25519:{device_id}")] =
        json!(account.sign(&canonical).to_base64());

    let devices = state.device_keys.get_mut(user_id).unwrap();
    let device = devices.get_mut(device_id).unwrap();
    let self_signing_id = format!("ed25519:{}", public(self_signing));
    device["signatures"][user_id][self_signing_id] = json!(matrix_signature(self_signing, device));
}

impl CrossSigning {
    /// Publishes keys for the person of `machine`, whose daemon has uploaded
    /// its device keys: the device signs the master key, and the
    /// self-signing key signs the device.
    fn publish(
        homeserver: &Homeserver,
        machine: &Machine,
        user_id: &'static str,
        device_id: &'static str,
    ) -> Self {
        let [master, self_signing, user_signing] = [(); 3].map(|()| SigningKey::generate());
        let key = |usage: &str, key: &SigningKey| {
            let key = public(key);
            let id = format!("ed25519:{key}");
            json!({"user_id": user_id, "usage": [usage], "keys": {id: key}})
        };
        let master_id = format!("ed25519:{}", public(&master));
        let by_master = |mut object: Value| {
            object["signatures"][user_id][&master_id] = json!(matrix_signature(&master, &object));
            object
        };

        {
            let mut state = homeserver.state.lock().unwrap();
            for (field, value) in [
                ("master_keys", key("master", &master)),
                (
                    "self_signing_keys",
                    by_master(key("self_signing", &self_signing)),
                ),
                (
                    "user_signing_keys",
                    by_master(key("user_signing", &user_signing)),
                ),
            ] {
                let users = state.cross_signing.entry(field).or_default();
                users.insert(user_id.to_owned(), value);
            }
        }
        sign_master_and_device(homeserver, machine, user_id, device_id, &self_signing);
        Self {
            user_id,
            device_id,
            master,
            self_signing,
            user_signing,
        }
    }

    /// Signs one more of the same person's devices under this cross-signing key.
    fn sign_device(&self, homeserver: &Homeserver, machine: &Machine, device_id: &str) {
        sign_master_and_device(
            homeserver,
            machine,
            self.user_id,
            device_id,
            &self.self_signing,
        );
    }

    /// Verifies `peer`: signs their master key with our user-signing key.
    fn verify(&self, homeserver: &Homeserver, peer: &Self) {
        assert_ne!(
            (self.user_id, self.device_id),
            (peer.user_id, peer.device_id)
        );
        let mut state = homeserver.state.lock().unwrap();
        let masters = state.cross_signing.get_mut("master_keys").unwrap();
        let master = masters.get_mut(peer.user_id).unwrap();
        assert_eq!(
            master["keys"][format!("ed25519:{}", public(&peer.master))],
            public(&peer.master)
        );
        let id = format!("ed25519:{}", public(&self.user_signing));
        master["signatures"][self.user_id][id] =
            json!(matrix_signature(&self.user_signing, master));
    }
}

/// Calls `org.tunaos.Assist1` on `machine`.
fn assist(
    machine: &Machine,
    method: &str,
    body: &(impl serde::Serialize + zbus::wire::DynamicType),
) -> zbus::Message {
    zbus::block_on(machine.client.call_method(
        Some(ASSIST_BUS_NAME),
        "/org/tunaos/Assist1",
        Some("org.tunaos.Assist1"),
        method,
        body,
    ))
    .unwrap_or_else(|error| panic!("{method}: {error}"))
}

/// Calls `probe` until it has an answer.
fn eventually<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(found) = probe() {
            return found;
        }
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Both binaries as installed, the daemon with its shipped caller policy:
/// the two pair through `org.tunaos.Assist1`, which needs a signature from
/// each daemon. `scripts/tuna-assist-installed-netns` gives them a network.
/// It needs both, so it returns at once without `TUNA_ASSIST_INSTALLED`;
/// desktop-proofs sets that and looks for the line printed at the end.
#[test]
fn the_installed_identity_service_signs_a_pairing_for_the_installed_assist_service() {
    if std::env::var_os("TUNA_ASSIST_INSTALLED").is_none() {
        eprintln!("skipped: TUNA_ASSIST_INSTALLED is not set");
        return;
    }
    for path in [INSTALLED_IDENTITYD, INSTALLED_ASSISTED] {
        let metadata = std::fs::metadata(path).unwrap_or_else(|error| panic!("{path}: {error}"));
        assert_eq!(
            (metadata.uid(), metadata.mode() & 0o7777),
            (0, 0o755),
            "{path} is root-owned with mode 0755"
        );
    }
    let homeserver = Homeserver::start();
    let start = |user_id, device_id| {
        Machine::start_running(&homeserver, &[(user_id, device_id)], INSTALLED_IDENTITYD)
    };
    let (host, helper) = (start(ALICE, ALICE_DEVICE), start(BOB, BOB_DEVICE));
    let key = |machine: &Machine| text(&machine.who_am_i(), "p2panda-key");
    let (host_key, helper_key) = (key(&host), key(&helper));

    // Each has published their binding and verified the other.
    let alice = CrossSigning::publish(&homeserver, &host, ALICE, ALICE_DEVICE);
    let bob = CrossSigning::publish(&homeserver, &helper, BOB, BOB_DEVICE);
    alice.verify(&homeserver, &bob);
    bob.verify(&homeserver, &alice);
    for machine in [&host, &helper] {
        machine.call("SetPublished", &(true,));
    }

    // Owning the assist name does not get another executable a signature.
    zbus::block_on(host.client.request_name(ASSIST_BUS_NAME)).unwrap();
    let request = pairing("host", &helper_key);
    let refused = host.try_call("SignAssistPairing", &request);
    assert_eq!(error_name(refused), ACCESS_DENIED);
    zbus::block_on(host.client.release_name(ASSIST_BUS_NAME)).unwrap();

    let _services = [&host, &helper].map(|machine| {
        let service = machine.spawn(INSTALLED_ASSISTED);
        machine.wait_for_name(ASSIST_BUS_NAME, true);
        service
    });
    // Nor while the installed service runs beside it.
    let refused = host.try_call("SignAssistPairing", &request);
    assert_eq!(error_name(refused), ACCESS_DENIED);

    let (code, label): (String, String) = assist(&host, "StartInvitation", &())
        .body()
        .deserialize()
        .unwrap();
    assist(&helper, "StartBrowsing", &());
    let id = eventually("the helper never listed the host", || {
        let hosts: Vec<(String, String, bool)> = assist(&helper, "ListHosts", &())
            .body()
            .deserialize()
            .unwrap();
        hosts
            .into_iter()
            .find(|host| host.1 == label)
            .map(|host| host.0)
    });
    let seen_by_helper: (String, String) = assist(&helper, "Pair", &(id, code))
        .body()
        .deserialize()
        .unwrap();
    assert_eq!(seen_by_helper, (host_key, ALICE.to_owned()));
    let seen_by_host = eventually("the host never reported the pairing", || {
        let state: (String, String, String) =
            assist(&host, "GetState", &()).body().deserialize().unwrap();
        (state.0 != "waiting").then_some(state)
    });
    assert_eq!(
        seen_by_host,
        ("paired".to_owned(), helper_key, BOB.to_owned())
    );
    println!("the installed services paired");
}
