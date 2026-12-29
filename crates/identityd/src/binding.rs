//! The signed binding between a p2panda key and a Matrix user and device:
//! the profile field `org.tunaos.p2panda.keys` of
//! [docs/design/accounts-collab-office.md](../../../docs/design/accounts-collab-office.md#2-tuna-identityd).
//!
//! ```json
//! {"device_id": "TUNAxxxx",
//!  "keys": [{"created": 1733390000, "p2panda": "<ed25519 public key, hex>"}],
//!  "p2panda_signature": "<hex>",
//!  "signatures": {"@alice:example.org": {"ed25519:TUNAxxxx": "<unpadded base64>"}},
//!  "user_id": "@alice:example.org"}
//! ```
//!
//! **Version 2** (ADR 0033) adds apps' own public keys in one more field,
//! `app_keys`. Everything above is unchanged, and a binding without app
//! keys is byte for byte a version 1 binding:
//!
//! ```json
//! {"app_keys": [{"app_id": "org.example.Letters", "created": 1733390001,
//!                "p2panda": "<app's ed25519 public key, hex>",
//!                "signature": "<hex>"}],
//!  "device_id": "TUNAxxxx", "keys": [...], "p2panda_signature": "<hex>",
//!  "signatures": {...}, "user_id": "@alice:example.org"}
//! ```
//!
//! `keys` still holds exactly the person's identity key. A version 1 reader
//! ignores `app_keys` and goes on verifying and resolving the identity key;
//! it never sees an app's key, so it fails closed for those.
//!
//! Each app key proves possession with `signature`: the app signs
//! [`app_key_message`] (the context [`APP_KEY_CONTEXT`], the `user_id`, a
//! newline and the `app_id`) with its private key, which it never hands
//! over. The signature names the person and the app, so neither another
//! person's binding nor another app's entry can carry it.
//!
//! Two signatures make the binding:
//!
//! - **The back-signature** (`p2panda_signature`): the p2panda key signs
//!   [`BACK_SIGNATURE_CONTEXT`] followed by the UTF-8 `user_id`, so it
//!   claims that Matrix ID and nothing else. The context prefix keeps the
//!   signature from ever doubling as a p2panda operation or any other
//!   message the key signs.
//! - **The device signature** (`signatures`): the identity device's Matrix
//!   Ed25519 key signs the object as Matrix signs JSON: the canonical JSON
//!   of the object without `signatures` and `unsigned`, so it covers the
//!   back-signature and every field another implementation adds.
//!
//! The service signs as the identity device through [`DeviceSigner`], with
//! the device's Olm account (`crate::device`). A peer trusts the binding
//! only when the device key is itself cross-signed under a master key the
//! peer verified (SAS or QR); checking that chain is a follow-up on #1547.

use std::fmt;

use base64::engine::general_purpose::STANDARD_NO_PAD;
use base64::Engine as _;
use p2panda_core::{Signature, SigningKey, VerifyingKey};
use serde_json::{Map, Value};

/// The MSC4133 profile field the binding is published as.
pub const PROFILE_FIELD: &str = "org.tunaos.p2panda.keys";

/// Prefix of the message the p2panda key signs (see the module docs).
pub const BACK_SIGNATURE_CONTEXT: &[u8] = b"org.tunaos.p2panda.keys.v1\n";

/// Prefix of the message an app's p2panda key signs (see the module docs).
pub const APP_KEY_CONTEXT: &[u8] = b"org.tunaos.p2panda.keys.v2.app-key\n";

/// The most app keys a binding is read with.
pub const MAX_APP_KEYS: usize = 64;

/// Matrix's canonical JSON allows integers in this range only.
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// Matrix IDs are at most 255 bytes (spec, "User Identifiers").
const MAX_USER_ID_LEN: usize = 255;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindingError {
    /// Not a JSON object, or a field is missing or has the wrong type.
    Malformed(String),
    /// A user or device ID the binding cannot name.
    BadId(String),
    /// The p2panda key does not sign the user ID.
    BadBackSignature,
    /// An app's key does not sign the user ID and its app ID.
    BadAppKeySignature,
    /// An app key repeats another key of the binding, or there are too many.
    BadAppKeys(&'static str),
    /// The binding has no signature by the named device.
    NotDeviceSigned,
    /// The device signature does not verify.
    BadDeviceSignature,
    /// A value Matrix's canonical JSON cannot carry.
    NotCanonical(&'static str),
}

impl fmt::Display for BindingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(what) => write!(f, "malformed binding: {what}"),
            Self::BadId(what) => write!(f, "bad Matrix ID: {what}"),
            Self::BadBackSignature => f.write_str("the p2panda key does not sign the user ID"),
            Self::BadAppKeySignature => {
                f.write_str("an app's key does not sign the user ID and app ID")
            }
            Self::BadAppKeys(what) => write!(f, "bad app keys: {what}"),
            Self::NotDeviceSigned => f.write_str("the binding has no device signature"),
            Self::BadDeviceSignature => f.write_str("the device signature does not verify"),
            Self::NotCanonical(what) => write!(f, "not canonical JSON: {what}"),
        }
    }
}

impl std::error::Error for BindingError {}

/// Signs as the identity device's Matrix Ed25519 key.
pub trait DeviceSigner {
    fn sign(&self, message: &[u8]) -> Signature;
}

/// An app's public key, with the app's proof that it holds the private key
/// and means it for one person. Only a verified one can be made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppKey {
    app_id: String,
    key: VerifyingKey,
    created: u64,
    signature: Signature,
}

impl AppKey {
    /// Checks `signature` (hex) by `key` (hex) over
    /// [`app_key_message`] for `user_id` and `app_id`.
    pub fn verified(
        user_id: &str,
        app_id: &str,
        key: &str,
        created: u64,
        signature: &str,
    ) -> Result<Self, BindingError> {
        check_user_id(user_id)?;
        check_app_id(app_id)?;
        if created > MAX_SAFE_INTEGER {
            return Err(BindingError::NotCanonical("creation time out of range"));
        }
        let key: VerifyingKey = key
            .parse()
            .map_err(|_| BindingError::Malformed("an app key is not a key".into()))?;
        let signature: Signature = signature
            .parse()
            .map_err(|_| BindingError::Malformed("an app key's signature is not hex".into()))?;
        if !key.verify(&app_key_message(user_id, app_id), &signature) {
            return Err(BindingError::BadAppKeySignature);
        }
        Ok(Self {
            app_id: app_id.into(),
            key,
            created,
            signature,
        })
    }

    pub fn app_id(&self) -> &str {
        &self.app_id
    }

    pub fn key(&self) -> &VerifyingKey {
        &self.key
    }

    pub fn created(&self) -> u64 {
        self.created
    }

    pub fn signature(&self) -> &Signature {
        &self.signature
    }

    fn to_value(&self) -> Value {
        serde_json::json!({
            "app_id": self.app_id,
            "p2panda": self.key.to_hex(),
            "created": self.created,
            "signature": self.signature.to_hex(),
        })
    }

    fn from_value(user_id: &str, value: &Value) -> Result<Self, BindingError> {
        let text = |name: &str| {
            value.get(name).and_then(Value::as_str).ok_or_else(|| {
                BindingError::Malformed(format!("an app key's `{name}` is not a string"))
            })
        };
        let created = value
            .get("created")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                BindingError::Malformed("an app key's `created` is not a time".into())
            })?;
        Self::verified(
            user_id,
            text("app_id")?,
            text("p2panda")?,
            created,
            text("signature")?,
        )
    }
}

/// The bytes an app signs to add its key to `user_id`'s binding.
pub fn app_key_message(user_id: &str, app_id: &str) -> Vec<u8> {
    // Neither ID can hold a newline, so the fields cannot run together.
    [
        APP_KEY_CONTEXT,
        user_id.as_bytes(),
        b"\n",
        app_id.as_bytes(),
    ]
    .concat()
}

/// A Flatpak application ID.
pub(crate) fn check_app_id(app_id: &str) -> Result<(), BindingError> {
    let well_formed = app_id.len() <= MAX_USER_ID_LEN
        && app_id.contains('.')
        && app_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-');
    if well_formed {
        Ok(())
    } else {
        Err(BindingError::BadId(format!("app ID {app_id:?}")))
    }
}

/// No app key may repeat the identity key or another app key.
fn check_app_keys(identity: &VerifyingKey, app_keys: &[AppKey]) -> Result<(), BindingError> {
    if app_keys.len() > MAX_APP_KEYS {
        return Err(BindingError::BadAppKeys("too many"));
    }
    let repeated = app_keys.iter().enumerate().any(|(index, entry)| {
        entry.key == *identity || app_keys[..index].iter().any(|other| other.key == entry.key)
    });
    if repeated {
        return Err(BindingError::BadAppKeys("a key is named twice"));
    }
    Ok(())
}

/// A binding whose back-signatures verify. The device signature is
/// checked separately with [`Binding::verify_device_signature`], because
/// only the caller knows which device key it trusts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    user_id: String,
    device_id: String,
    key: VerifyingKey,
    created: u64,
    app_keys: Vec<AppKey>,
    /// The whole object as issued or received, unknown fields included, so
    /// the device signature is checked over exactly what was signed.
    object: Map<String, Value>,
}

impl Binding {
    /// Binds `signing`'s public key to `user_id` and `device_id`, with the
    /// back-signature and no device signature yet.
    pub fn issue(
        signing: &SigningKey,
        created: u64,
        user_id: &str,
        device_id: &str,
    ) -> Result<Self, BindingError> {
        check_user_id(user_id)?;
        check_device_id(device_id)?;
        if created > MAX_SAFE_INTEGER {
            return Err(BindingError::NotCanonical("creation time out of range"));
        }
        let key = signing.verifying_key();
        let back = signing.sign(&back_signature_message(user_id));
        let mut object = Map::new();
        object.insert(
            "keys".into(),
            serde_json::json!([{"p2panda": key.to_hex(), "created": created}]),
        );
        object.insert("user_id".into(), user_id.into());
        object.insert("device_id".into(), device_id.into());
        object.insert("signatures".into(), Value::Object(Map::new()));
        object.insert("p2panda_signature".into(), back.to_hex().into());
        Ok(Self {
            user_id: user_id.into(),
            device_id: device_id.into(),
            key,
            created,
            app_keys: Vec::new(),
            object,
        })
    }

    /// Replaces the app keys, checking that each app signed this binding's
    /// user ID. Any device signature is dropped: it no longer covers the
    /// object.
    pub fn with_app_keys(mut self, app_keys: &[AppKey]) -> Result<Self, BindingError> {
        for entry in app_keys {
            let message = app_key_message(&self.user_id, &entry.app_id);
            if !entry.key.verify(&message, &entry.signature) {
                return Err(BindingError::BadAppKeySignature);
            }
        }
        check_app_keys(&self.key, app_keys)?;
        if app_keys.is_empty() {
            self.object.remove("app_keys");
        } else {
            let values = app_keys.iter().map(AppKey::to_value).collect();
            self.object.insert("app_keys".into(), Value::Array(values));
        }
        self.object
            .insert("signatures".into(), Value::Object(Map::new()));
        self.app_keys = app_keys.to_vec();
        Ok(self)
    }

    /// Reads a binding and checks its back-signatures. `keys` carries
    /// exactly one key, because `p2panda_signature` is one signature.
    pub fn from_json(json: &str) -> Result<Self, BindingError> {
        let value: Value = serde_json::from_str(json)
            .map_err(|error| BindingError::Malformed(error.to_string()))?;
        Self::from_value(value)
    }

    /// Reads a binding from a JSON value and checks its back-signature.
    pub fn from_value(value: Value) -> Result<Self, BindingError> {
        let Value::Object(object) = value else {
            return Err(BindingError::Malformed("not a JSON object".into()));
        };
        let text = |name: &str| -> Result<String, BindingError> {
            object
                .get(name)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| BindingError::Malformed(format!("`{name}` is not a string")))
        };
        let user_id = text("user_id")?;
        let device_id = text("device_id")?;
        check_user_id(&user_id)?;
        check_device_id(&device_id)?;
        let keys = object
            .get("keys")
            .and_then(Value::as_array)
            .ok_or_else(|| BindingError::Malformed("`keys` is not a list".into()))?;
        let [entry] = keys.as_slice() else {
            return Err(BindingError::Malformed(format!(
                "`keys` has {} entries; it binds exactly one identity key",
                keys.len()
            )));
        };
        let key = entry
            .get("p2panda")
            .and_then(Value::as_str)
            .and_then(|hex| hex.parse::<VerifyingKey>().ok())
            .ok_or_else(|| BindingError::Malformed("`keys[0].p2panda` is not a key".into()))?;
        let created = entry
            .get("created")
            .and_then(Value::as_u64)
            .filter(|created| *created <= MAX_SAFE_INTEGER)
            .ok_or_else(|| BindingError::Malformed("`keys[0].created` is not a time".into()))?;
        let back: Signature = text("p2panda_signature")?
            .parse()
            .map_err(|_| BindingError::Malformed("`p2panda_signature` is not hex".into()))?;
        if !key.verify(&back_signature_message(&user_id), &back) {
            return Err(BindingError::BadBackSignature);
        }
        let app_keys = match object.get("app_keys") {
            None => Vec::new(),
            Some(Value::Array(entries)) if entries.len() <= MAX_APP_KEYS => entries
                .iter()
                .map(|entry| AppKey::from_value(&user_id, entry))
                .collect::<Result<_, _>>()?,
            Some(Value::Array(_)) => return Err(BindingError::BadAppKeys("too many")),
            Some(_) => return Err(BindingError::Malformed("`app_keys` is not a list".into())),
        };
        check_app_keys(&key, &app_keys)?;
        if !matches!(object.get("signatures"), None | Some(Value::Object(_))) {
            return Err(BindingError::Malformed(
                "`signatures` is not an object".into(),
            ));
        }
        // Everything the device signs must be canonical, or no two
        // implementations agree on the bytes.
        canonical_json(&Value::Object(object.clone()))?;
        Ok(Self {
            user_id,
            device_id,
            key,
            created,
            app_keys,
            object,
        })
    }

    pub fn user_id(&self) -> &str {
        &self.user_id
    }

    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    pub fn key(&self) -> &VerifyingKey {
        &self.key
    }

    pub fn created(&self) -> u64 {
        self.created
    }

    /// The apps' keys (version 2); empty for a version 1 binding.
    pub fn app_keys(&self) -> &[AppKey] {
        &self.app_keys
    }

    /// Every key the binding names, the identity key first.
    pub fn all_keys(&self) -> impl Iterator<Item = &VerifyingKey> {
        std::iter::once(&self.key).chain(self.app_keys.iter().map(|entry| &entry.key))
    }

    /// The binding as the profile field's value: canonical JSON.
    pub fn to_json(&self) -> String {
        canonical_json(&Value::Object(self.object.clone()))
            .expect("a binding holds only canonical values")
    }

    /// The binding as a JSON object value.
    pub fn to_value(&self) -> Value {
        Value::Object(self.object.clone())
    }

    /// `ed25519:<device_id>`, the device signature's key ID.
    pub fn device_key_id(&self) -> String {
        format!("ed25519:{}", self.device_id)
    }

    /// The bytes the device signs: the canonical JSON of the object without
    /// `signatures` and `unsigned` (Matrix "Signing JSON").
    pub fn device_signed_bytes(&self) -> Vec<u8> {
        let mut object = self.object.clone();
        object.remove("signatures");
        object.remove("unsigned");
        canonical_json(&Value::Object(object))
            .expect("a binding holds only canonical values")
            .into_bytes()
    }

    /// Adds (or replaces) the device's signature.
    pub fn sign_as_device(&mut self, signer: &impl DeviceSigner) {
        let signature = signer.sign(&self.device_signed_bytes());
        let encoded = STANDARD_NO_PAD.encode(signature.to_bytes());
        let key_id = self.device_key_id();
        let signatures = self
            .object
            .entry("signatures")
            .or_insert_with(|| Value::Object(Map::new()));
        let Value::Object(signatures) = signatures else {
            unreachable!("from_json and issue keep `signatures` an object");
        };
        let by_user = signatures
            .entry(self.user_id.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        if !by_user.is_object() {
            *by_user = Value::Object(Map::new());
        }
        if let Value::Object(by_user) = by_user {
            by_user.insert(key_id, encoded.into());
        }
    }

    /// Whether the binding carries a signature by its own device, verified
    /// or not.
    pub fn is_device_signed(&self) -> bool {
        self.device_signature().is_some()
    }

    /// Checks the device signature against `device_key`, the device's
    /// Ed25519 key as the caller knows it from the device's signed keys.
    /// Whether that key is cross-signed is the caller's question.
    pub fn verify_device_signature(&self, device_key: &VerifyingKey) -> Result<(), BindingError> {
        let encoded = self
            .device_signature()
            .ok_or(BindingError::NotDeviceSigned)?;
        let bytes = STANDARD_NO_PAD
            .decode(encoded)
            .map_err(|_| BindingError::BadDeviceSignature)?;
        let signature =
            Signature::try_from(bytes.as_slice()).map_err(|_| BindingError::BadDeviceSignature)?;
        if device_key.verify(&self.device_signed_bytes(), &signature) {
            Ok(())
        } else {
            Err(BindingError::BadDeviceSignature)
        }
    }

    fn device_signature(&self) -> Option<&str> {
        self.object
            .get("signatures")?
            .get(&self.user_id)?
            .get(self.device_key_id())?
            .as_str()
    }
}

fn back_signature_message(user_id: &str) -> Vec<u8> {
    [BACK_SIGNATURE_CONTEXT, user_id.as_bytes()].concat()
}

/// `@localpart:server`, as the spec's grammar allows it in practice: a
/// non-empty localpart and server name, no whitespace, at most 255 bytes.
pub(crate) fn check_user_id(user_id: &str) -> Result<(), BindingError> {
    let well_formed = user_id.len() <= MAX_USER_ID_LEN
        && user_id
            .strip_prefix('@')
            .and_then(|rest| rest.split_once(':'))
            .is_some_and(|(local, server)| !local.is_empty() && !server.is_empty())
        && !user_id.chars().any(|c| c.is_whitespace() || c.is_control());
    if well_formed {
        Ok(())
    } else {
        Err(BindingError::BadId(format!("user ID {user_id:?}")))
    }
}

fn check_device_id(device_id: &str) -> Result<(), BindingError> {
    let well_formed = !device_id.is_empty()
        && device_id.len() <= MAX_USER_ID_LEN
        && !device_id
            .chars()
            .any(|c| c.is_whitespace() || c.is_control());
    if well_formed {
        Ok(())
    } else {
        Err(BindingError::BadId(format!("device ID {device_id:?}")))
    }
}

/// Matrix canonical JSON (spec appendix "Canonical JSON"): no whitespace,
/// object keys sorted by code point, integers only and within ±(2^53 − 1),
/// strings as serde_json writes them (shortest escapes, `\u00xx` for other
/// control characters, everything else literal UTF-8). Keys are sorted
/// here rather than trusting the map's order, which a workspace-wide
/// `preserve_order` feature of serde_json would change.
pub fn canonical_json(value: &Value) -> Result<String, BindingError> {
    let mut out = String::new();
    write_canonical(value, &mut out)?;
    Ok(out)
}

fn write_canonical(value: &Value, out: &mut String) -> Result<(), BindingError> {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => {
            let in_range = number.as_u64().map(|n| n <= MAX_SAFE_INTEGER).or_else(|| {
                number
                    .as_i64()
                    .map(|n| n.unsigned_abs() <= MAX_SAFE_INTEGER)
            });
            match in_range {
                Some(true) => out.push_str(&number.to_string()),
                Some(false) => return Err(BindingError::NotCanonical("integer out of range")),
                None => return Err(BindingError::NotCanonical("floating-point number")),
            }
        }
        Value::String(text) => write_string(text, out),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical(item, out)?;
            }
            out.push(']');
        }
        Value::Object(object) => {
            let mut keys: Vec<&String> = object.keys().collect();
            keys.sort();
            out.push('{');
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_string(key, out);
                out.push(':');
                write_canonical(&object[key], out)?;
            }
            out.push('}');
        }
    }
    Ok(())
}

fn write_string(text: &str, out: &mut String) {
    out.push_str(&serde_json::to_string(text).expect("a string always serializes"));
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALICE: &str = "@alice:example.org";
    const DEVICE: &str = "TUNAABCDEFGH";

    struct Device(SigningKey);

    impl DeviceSigner for Device {
        fn sign(&self, message: &[u8]) -> Signature {
            self.0.sign(message)
        }
    }

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    #[test]
    fn canonical_json_matches_the_spec_examples() {
        let cases = [
            ("{}", "{}"),
            (r#"{"one": 1, "two": "Two"}"#, r#"{"one":1,"two":"Two"}"#),
            (r#"{"b": "2", "a": "1"}"#, r#"{"a":"1","b":"2"}"#),
            (
                r#"{"auth": {"success": true, "mxid": "@john.doe:example.com", "profile": {"display_name": "John Doe", "three_pids": [{"medium": "email", "address": "john.doe@example.org"}, {"medium": "msisdn", "address": "123456789"}]}}}"#,
                r#"{"auth":{"mxid":"@john.doe:example.com","profile":{"display_name":"John Doe","three_pids":[{"address":"john.doe@example.org","medium":"email"},{"address":"123456789","medium":"msisdn"}]},"success":true}}"#,
            ),
            (r#"{"a": "日本語"}"#, r#"{"a":"日本語"}"#),
            (r#"{"本": 2, "日": 1}"#, r#"{"日":1,"本":2}"#),
            (r#"{"a": "日"}"#, r#"{"a":"日"}"#),
            (r#"{"a": null}"#, r#"{"a":null}"#),
            (r#"{"a": -1}"#, r#"{"a":-1}"#),
            (r#"{"a": "\u0001\n"}"#, r#"{"a":"\u0001\n"}"#),
        ];
        for (input, expected) in cases {
            let value: Value = serde_json::from_str(input).unwrap();
            assert_eq!(canonical_json(&value).unwrap(), expected, "{input}");
        }
    }

    #[test]
    fn canonical_json_refuses_floats_and_unsafe_integers() {
        for input in [
            r#"{"a": 1.5}"#,
            r#"{"a": 9007199254740992}"#,
            r#"{"a": -9007199254740992}"#,
        ] {
            let value: Value = serde_json::from_str(input).unwrap();
            assert!(
                matches!(canonical_json(&value), Err(BindingError::NotCanonical(_))),
                "{input}"
            );
        }
        let edge: Value = serde_json::from_str(r#"[9007199254740991, -9007199254740991]"#).unwrap();
        assert_eq!(
            canonical_json(&edge).unwrap(),
            "[9007199254740991,-9007199254740991]"
        );
    }

    #[test]
    fn an_issued_binding_has_the_design_docs_shape_and_round_trips() {
        let signing = key(7);
        let binding = Binding::issue(&signing, 1_733_390_000, ALICE, DEVICE).unwrap();
        let value: Value = serde_json::from_str(&binding.to_json()).unwrap();
        assert_eq!(value["user_id"], ALICE);
        assert_eq!(value["device_id"], DEVICE);
        assert_eq!(
            value["keys"][0]["p2panda"],
            signing.verifying_key().to_hex()
        );
        assert_eq!(value["keys"][0]["created"], 1_733_390_000);
        assert_eq!(value["signatures"], serde_json::json!({}));
        assert!(value["p2panda_signature"].is_string());
        // Canonical: keys sorted, no whitespace.
        assert!(binding
            .to_json()
            .starts_with(r#"{"device_id":"TUNAABCDEFGH","keys":[{"#));
        assert!(!binding.to_json().contains(' '));

        let read = Binding::from_json(&binding.to_json()).unwrap();
        assert_eq!(read, binding);
        assert_eq!(read.key(), &signing.verifying_key());
        assert_eq!(read.user_id(), ALICE);
        assert_eq!(read.device_id(), DEVICE);
        assert_eq!(read.created(), 1_733_390_000);
        assert!(!read.is_device_signed());
    }

    #[test]
    fn the_back_signature_is_deterministic_and_domain_separated() {
        let signing = key(7);
        let a = Binding::issue(&signing, 1, ALICE, DEVICE).unwrap();
        let b = Binding::issue(&signing, 1, ALICE, DEVICE).unwrap();
        assert_eq!(a.to_json(), b.to_json(), "Ed25519 signing is deterministic");
        let value: Value = serde_json::from_str(&a.to_json()).unwrap();
        let back: Signature = value["p2panda_signature"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let mut message = BACK_SIGNATURE_CONTEXT.to_vec();
        message.extend_from_slice(ALICE.as_bytes());
        assert!(signing.verifying_key().verify(&message, &back));
        assert!(
            !signing.verifying_key().verify(ALICE.as_bytes(), &back),
            "the bare user ID is not what is signed"
        );
    }

    #[test]
    fn tampering_with_the_user_or_key_breaks_the_back_signature() {
        let binding = Binding::issue(&key(7), 1, ALICE, DEVICE).unwrap();
        let mut value: Value = serde_json::from_str(&binding.to_json()).unwrap();
        value["user_id"] = "@mallory:example.org".into();
        assert_eq!(
            Binding::from_json(&value.to_string()),
            Err(BindingError::BadBackSignature)
        );

        let mut value: Value = serde_json::from_str(&binding.to_json()).unwrap();
        value["keys"][0]["p2panda"] = key(8).verifying_key().to_hex().into();
        assert_eq!(
            Binding::from_json(&value.to_string()),
            Err(BindingError::BadBackSignature)
        );
    }

    #[test]
    fn malformed_bindings_are_refused() {
        let good: Value =
            serde_json::from_str(&Binding::issue(&key(7), 1, ALICE, DEVICE).unwrap().to_json())
                .unwrap();
        let mutate = |f: &dyn Fn(&mut Value)| {
            let mut value = good.clone();
            f(&mut value);
            Binding::from_json(&value.to_string())
        };
        assert!(matches!(
            Binding::from_json("[]"),
            Err(BindingError::Malformed(_))
        ));
        assert!(matches!(
            Binding::from_json("{"),
            Err(BindingError::Malformed(_))
        ));
        assert!(matches!(
            mutate(&|v| v["keys"] = serde_json::json!([])),
            Err(BindingError::Malformed(_))
        ));
        assert!(matches!(
            mutate(&|v| {
                let first = v["keys"][0].clone();
                v["keys"] = serde_json::json!([first.clone(), first]);
            }),
            Err(BindingError::Malformed(_))
        ));
        assert!(matches!(
            mutate(&|v| v["keys"][0]["p2panda"] = "zz".into()),
            Err(BindingError::Malformed(_))
        ));
        assert!(matches!(
            mutate(&|v| v["keys"][0]["created"] = serde_json::json!(1.5)),
            Err(BindingError::Malformed(_))
        ));
        assert!(matches!(
            mutate(&|v| v["user_id"] = "alice".into()),
            Err(BindingError::BadId(_))
        ));
        assert!(matches!(
            mutate(&|v| v["device_id"] = "".into()),
            Err(BindingError::BadId(_))
        ));
        assert!(matches!(
            mutate(&|v| v["signatures"] = "x".into()),
            Err(BindingError::Malformed(_))
        ));
        assert!(matches!(
            mutate(&|v| v["extra"] = serde_json::json!(0.5)),
            Err(BindingError::NotCanonical(_))
        ));
        for bad in ["", "@:x", "@a:", "@a b:x", "a:x"] {
            assert!(Binding::issue(&key(7), 1, bad, DEVICE).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_device_signature_covers_the_back_signature_and_unknown_fields() {
        let device = Device(key(42));
        let mut binding = Binding::issue(&key(7), 1, ALICE, DEVICE).unwrap();
        binding.sign_as_device(&device);
        assert!(binding.is_device_signed());
        binding
            .verify_device_signature(&device.0.verifying_key())
            .unwrap();

        let value: Value = serde_json::from_str(&binding.to_json()).unwrap();
        let encoded = value["signatures"][ALICE]["ed25519:TUNAABCDEFGH"]
            .as_str()
            .unwrap();
        assert_eq!(encoded.len(), 86, "unpadded base64 of 64 bytes");
        assert!(!encoded.ends_with('='));

        // Read back, the signature still verifies over the same bytes.
        let read = Binding::from_json(&binding.to_json()).unwrap();
        read.verify_device_signature(&device.0.verifying_key())
            .unwrap();
        // Signed bytes leave out `signatures` and `unsigned`.
        let mut with_unsigned = value.clone();
        with_unsigned["unsigned"] = serde_json::json!({"age": 5});
        Binding::from_json(&with_unsigned.to_string())
            .unwrap()
            .verify_device_signature(&device.0.verifying_key())
            .unwrap();

        // The wrong device key, or any signed field changed, fails.
        assert_eq!(
            read.verify_device_signature(&key(43).verifying_key()),
            Err(BindingError::BadDeviceSignature)
        );
        let mut extra = value.clone();
        extra["org.example.note"] = "added after signing".into();
        assert_eq!(
            Binding::from_json(&extra.to_string())
                .unwrap()
                .verify_device_signature(&device.0.verifying_key()),
            Err(BindingError::BadDeviceSignature)
        );
        let mut created = value.clone();
        created["keys"][0]["created"] = 2.into();
        assert_eq!(
            Binding::from_json(&created.to_string())
                .unwrap()
                .verify_device_signature(&device.0.verifying_key()),
            Err(BindingError::BadDeviceSignature)
        );

        // An unsigned binding says so.
        assert_eq!(
            Binding::issue(&key(7), 1, ALICE, DEVICE)
                .unwrap()
                .verify_device_signature(&device.0.verifying_key()),
            Err(BindingError::NotDeviceSigned)
        );
    }

    const BOB: &str = "@bob:example.org";
    const APP: &str = "org.example.Letters";

    fn app_signature(signing: &SigningKey, user_id: &str, app_id: &str) -> String {
        signing.sign(&app_key_message(user_id, app_id)).to_hex()
    }

    fn app_key(seed: u8, user_id: &str, app_id: &str) -> AppKey {
        let signing = key(seed);
        AppKey::verified(
            user_id,
            app_id,
            &signing.verifying_key().to_hex(),
            2,
            &app_signature(&signing, user_id, app_id),
        )
        .unwrap()
    }

    fn two_apps() -> Binding {
        Binding::issue(&key(7), 1, ALICE, DEVICE)
            .unwrap()
            .with_app_keys(&[
                app_key(8, ALICE, APP),
                app_key(9, ALICE, "org.example.Notes"),
            ])
            .unwrap()
    }

    #[test]
    fn a_v2_binding_has_the_documented_shape_and_round_trips() {
        let binding = two_apps();
        let value = binding.to_value();
        assert_eq!(value["app_keys"][0]["app_id"], APP);
        assert_eq!(
            value["app_keys"][0]["p2panda"],
            key(8).verifying_key().to_hex()
        );
        assert_eq!(value["app_keys"][0]["created"], 2);
        let mut message = b"org.tunaos.p2panda.keys.v2.app-key\n".to_vec();
        message.extend_from_slice(b"@alice:example.org\norg.example.Letters");
        let signature: Signature = value["app_keys"][0]["signature"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        assert!(key(8).verifying_key().verify(&message, &signature));

        let read = Binding::from_json(&binding.to_json()).unwrap();
        assert_eq!(read, binding);
        assert_eq!(read.app_keys().len(), 2);
        assert_eq!(
            read.all_keys()
                .map(VerifyingKey::to_hex)
                .collect::<Vec<_>>(),
            [7, 8, 9].map(|seed| key(seed).verifying_key().to_hex())
        );
    }

    #[test]
    fn without_app_keys_a_binding_is_a_v1_binding() {
        let plain = Binding::issue(&key(7), 1, ALICE, DEVICE).unwrap();
        let emptied = two_apps().with_app_keys(&[]).unwrap();
        assert_eq!(emptied.to_json(), plain.to_json());
        assert!(!plain.to_json().contains("app_keys"));
        assert!(Binding::from_json(&plain.to_json())
            .unwrap()
            .app_keys()
            .is_empty());
    }

    /// A v1 reader looks only at these: one entry in `keys`, the v1
    /// back-signature, and a device signature over the whole object.
    #[test]
    fn what_a_v1_reader_checks_is_unchanged_by_app_keys() {
        let device = Device(key(42));
        let mut binding = two_apps();
        binding.sign_as_device(&device);
        let value = binding.to_value();
        assert_eq!(value["keys"].as_array().unwrap().len(), 1);
        assert_eq!(value["keys"][0]["p2panda"], key(7).verifying_key().to_hex());
        let back: Signature = value["p2panda_signature"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let message = [BACK_SIGNATURE_CONTEXT, ALICE.as_bytes()].concat();
        assert!(key(7).verifying_key().verify(&message, &back));
        binding
            .verify_device_signature(&device.0.verifying_key())
            .unwrap();
    }

    #[test]
    fn an_app_key_signed_for_another_person_or_app_is_refused() {
        let signing = key(8);
        let public = signing.verifying_key().to_hex();
        let good = app_signature(&signing, ALICE, APP);
        for (user, app, signature, what) in [
            (BOB, APP, good.clone(), "replayed to another user"),
            (ALICE, "org.example.Evil", good.clone(), "another app"),
            (
                ALICE,
                APP,
                app_signature(&signing, BOB, APP),
                "signed for Bob",
            ),
            (
                ALICE,
                APP,
                signing.sign(&back_signature_message(ALICE)).to_hex(),
                "a v1 back-signature",
            ),
            (
                ALICE,
                APP,
                app_signature(&key(9), ALICE, APP),
                "another key's signature",
            ),
        ] {
            assert_eq!(
                AppKey::verified(user, app, &public, 2, &signature),
                Err(BindingError::BadAppKeySignature),
                "{what}"
            );
        }
        // Alice's entry cannot be moved into Bob's binding, built or read.
        let bob = Binding::issue(&key(7), 1, BOB, DEVICE).unwrap();
        assert_eq!(
            bob.clone().with_app_keys(&[app_key(8, ALICE, APP)]),
            Err(BindingError::BadAppKeySignature)
        );
        let mut moved = bob.to_value();
        moved["app_keys"] = two_apps().to_value()["app_keys"].clone();
        assert_eq!(
            Binding::from_value(moved),
            Err(BindingError::BadAppKeySignature)
        );
    }

    #[test]
    fn an_app_key_is_no_identity_back_signature() {
        let signing = key(8);
        let mut value = Binding::issue(&signing, 1, ALICE, DEVICE)
            .unwrap()
            .to_value();
        value["p2panda_signature"] = app_signature(&signing, ALICE, APP).into();
        assert_eq!(
            Binding::from_value(value),
            Err(BindingError::BadBackSignature)
        );
    }

    #[test]
    fn malformed_or_repeated_app_keys_refuse_the_whole_binding() {
        let good = two_apps().to_value();
        let mutate = |f: &dyn Fn(&mut Value)| {
            let mut value = good.clone();
            f(&mut value);
            Binding::from_value(value)
        };
        assert!(matches!(
            mutate(&|v| v["app_keys"] = "x".into()),
            Err(BindingError::Malformed(_))
        ));
        for field in ["app_id", "p2panda", "created", "signature"] {
            assert!(
                mutate(&|v| {
                    v["app_keys"][1].as_object_mut().unwrap().remove(field);
                })
                .is_err(),
                "{field}"
            );
        }
        assert!(matches!(
            mutate(&|v| v["app_keys"][0]["app_id"] = "a/b.c".into()),
            Err(BindingError::BadId(_))
        ));
        assert!(matches!(
            mutate(&|v| {
                let first = v["app_keys"][0].clone();
                v["app_keys"][1] = first;
            }),
            Err(BindingError::BadAppKeys(_))
        ));
        assert!(matches!(
            mutate(&|v| {
                let first = v["app_keys"][0].clone();
                v["app_keys"] = Value::Array(vec![first; MAX_APP_KEYS + 1]);
            }),
            Err(BindingError::BadAppKeys(_))
        ));
        // The identity key, even signing as an app.
        assert_eq!(
            Binding::issue(&key(7), 1, ALICE, DEVICE)
                .unwrap()
                .with_app_keys(&[app_key(7, ALICE, APP)]),
            Err(BindingError::BadAppKeys("a key is named twice"))
        );
    }

    #[test]
    fn the_device_signature_covers_the_app_keys() {
        let device = Device(key(42));
        let device_key = device.0.verifying_key();
        let mut binding = two_apps();
        binding.sign_as_device(&device);
        binding.verify_device_signature(&device_key).unwrap();
        // Dropping an entry, all of them, or adding a validly self-signed
        // one needs the device again.
        for change in [0, 1, 2] {
            let mut value = binding.to_value();
            let entries = value["app_keys"].as_array_mut().unwrap();
            match change {
                0 => {
                    entries.pop();
                }
                1 => {
                    value.as_object_mut().unwrap().remove("app_keys");
                }
                _ => entries.push(app_key(10, ALICE, "org.example.More").to_value()),
            }
            assert_eq!(
                Binding::from_value(value)
                    .unwrap()
                    .verify_device_signature(&device_key),
                Err(BindingError::BadDeviceSignature),
                "change {change}"
            );
        }
        assert!(!binding.with_app_keys(&[]).unwrap().is_device_signed());
    }
}
