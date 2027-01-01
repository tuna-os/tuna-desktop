//! The built `tuna-passkey-host` started as a browser starts it, on a private
//! bus with a stand-in for credentialsd.

use std::collections::HashMap;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use zbus::{OwnedVariant, Variant};

const NAME: &str = "xyz.iinuwa.credentialsd.Credentials";
const PATH: &str = "/org/freedesktop/portal/desktop";
const SECRET: &str = "SENTINEL-CREDENTIAL";

struct Kill(Child);

impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

type Calls = Arc<Mutex<Vec<Vec<String>>>>;

/// What the stand-in answers: a response code and its error text.
#[derive(Clone, Copy)]
struct Answer(u32, &'static str);

struct Credentialsd {
    calls: Calls,
    answer: Answer,
}

impl Credentialsd {
    fn respond(
        &self,
        key: &str,
        mut call: Vec<String>,
        options: &HashMap<String, OwnedVariant>,
    ) -> (u32, HashMap<String, OwnedVariant>) {
        for name in ["public_key", "top_origin"] {
            let text = options
                .get(name)
                .and_then(|value| value.downcast_ref::<&str>().ok());
            call.push(text.unwrap_or_default().to_owned());
        }
        self.calls.lock().unwrap().push(call);
        let Answer(code, error) = self.answer;
        let json = format!(r#"{{"id":"{SECRET}"}}"#);
        let (name, value) = if code == 0 {
            let public_key = HashMap::from([(key, Variant::from(json.as_str()))]);
            ("public_key", Variant::from(public_key))
        } else {
            ("error", Variant::from(error))
        };
        let value = OwnedVariant::try_from(value).unwrap();
        (code, HashMap::from([(name.to_owned(), value)]))
    }
}

#[zbus::interface(name = "org.freedesktop.handler.portal.experimental.Credential")]
impl Credentialsd {
    fn create_credential(
        &self,
        _parent: String,
        origin: String,
        kind: String,
        options: HashMap<String, OwnedVariant>,
        app_id: String,
    ) -> (u32, HashMap<String, OwnedVariant>) {
        let call = vec!["Create".into(), app_id, origin, kind];
        self.respond("registration_response_json", call, &options)
    }

    fn get_credential(
        &self,
        _parent: String,
        origin: String,
        options: HashMap<String, OwnedVariant>,
        app_id: String,
    ) -> (u32, HashMap<String, OwnedVariant>) {
        let call = vec!["Get".into(), app_id, origin];
        self.respond("authentication_response_json", call, &options)
    }
}

fn private_bus() -> (String, Kill) {
    let mut daemon = Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--print-address=1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("dbus-daemon");
    let mut address = String::new();
    BufReader::new(daemon.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    (address.trim().to_owned(), Kill(daemon))
}

/// What the host answers, what it wrote to stderr and what it asked for.
fn ask(answer: Option<Answer>, request: &Value) -> (Value, String, Vec<Vec<String>>) {
    let (address, _bus) = private_bus();
    let calls = Calls::default();
    let _portal = answer.map(|answer| {
        futures_lite::future::block_on(async {
            zbus::connection::Builder::address(address.as_str())
                .serve_at(
                    PATH,
                    Credentialsd {
                        calls: calls.clone(),
                        answer,
                    },
                )
                .name(NAME)
                .build()
                .await
                .unwrap()
        })
    });
    // Browsers pass the manifest's path and the add-on's ID.
    let mut host = Command::new(env!("CARGO_BIN_EXE_tuna-passkey-host"))
        .args(["/usr/lib/manifest.json", "credentialsd-helper@iinuwa.xyz"])
        .env("DBUS_SESSION_BUS_ADDRESS", &address)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let body = serde_json::to_vec(request).unwrap();
    let mut stdin = host.stdin.take().unwrap();
    stdin
        .write_all(&u32::try_from(body.len()).unwrap().to_ne_bytes())
        .unwrap();
    stdin.write_all(&body).unwrap();
    let output = host.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let mut wire = output.stdout.as_slice();
    let mut length = [0; 4];
    wire.read_exact(&mut length).unwrap();
    assert_eq!(wire.len(), u32::from_ne_bytes(length) as usize);
    let calls = calls.lock().unwrap().clone();
    (
        serde_json::from_slice(wire).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
        calls,
    )
}

fn request(cmd: &str) -> Value {
    json!({
        "requestId": 3, "cmd": cmd,
        "origin": "https://login.example.org", "topOrigin": "https://shop.example",
        "options": { "publicKey": { "challenge": "SENTINEL-CHALLENGE" } },
    })
}

#[test]
fn a_browsers_request_reaches_credentialsd_and_its_answer_comes_back() {
    let app = "org.tunaos.PasskeyHost";
    let origin = "https://login.example.org";
    for (cmd, mut asked) in [
        ("create", vec!["Create", app, origin, "publicKey"]),
        ("get", vec!["Get", app, origin]),
    ] {
        let (reply, log, calls) = ask(Some(Answer(0, "")), &request(cmd));
        assert_eq!(reply, json!({ "requestId": 3, "data": { "id": SECRET } }));
        asked.extend([
            r#"{"challenge":"SENTINEL-CHALLENGE"}"#,
            "https://shop.example",
        ]);
        assert_eq!(calls, [asked]);
        assert!(!log.contains("SENTINEL"), "{log}");
    }
}

#[test]
fn a_refused_cancelled_or_missing_service_is_an_error_the_page_understands() {
    for (answer, name) in [
        (Some(Answer(1, "")), "NotAllowedError"),
        (
            Some(Answer(2, "xyz.iinuwa.credentialsd.InvalidStateError: x")),
            "InvalidStateError",
        ),
        (None, "NotAllowedError"),
    ] {
        let (reply, _, _) = ask(answer, &request("create"));
        assert_eq!(reply["requestId"], 3);
        assert_eq!(reply["error"]["name"], name, "{reply}");
        assert!(reply.get("data").is_none());
    }
}

#[test]
fn capabilities_promise_phones_but_no_key_on_this_computer() {
    let (reply, _, calls) = ask(None, &request("getClientCapabilities"));
    assert_eq!(reply["data"]["hybridTransport"], true);
    assert_eq!(reply["data"]["userVerifyingPlatformAuthenticator"], false);
    assert!(calls.is_empty());
}

#[test]
fn the_shipped_files_and_credentialsds_patch_name_this_host() {
    let read = |path: &str| {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../");
        std::fs::read_to_string(format!("{root}{path}")).unwrap()
    };
    let manifest: Value =
        serde_json::from_str(&read("share/passkeys/xyz.iinuwa.credentialsd_helper.json")).unwrap();
    let path = "/usr/libexec/tuna-passkey-host";
    assert_eq!(manifest["path"], path);
    assert_eq!(
        manifest["allowed_extensions"],
        json!(["credentialsd-helper@iinuwa.xyz"])
    );
    // credentialsd names the caller in its prompt from this file.
    assert!(read("share/passkeys/org.tunaos.PasskeyHost.desktop").contains("NoDisplay=true"));
    let patch = read("patches/credentialsd/0001-gateway-Trust-Tuna-s-native-messaging-host.patch");
    assert!(patch.contains(path) && patch.contains("org.tunaos.PasskeyHost"));
}
