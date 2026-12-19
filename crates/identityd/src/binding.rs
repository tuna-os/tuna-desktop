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

/// A binding whose back-signature verifies. The device signature is
/// checked separately with [`Binding::verify_device_signature`], because
/// only the caller knows which device key it trusts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    user_id: String,
    device_id: String,
    key: VerifyingKey,
    created: u64,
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
            object,
        })
    }

    /// Reads a binding and checks its back-signature. Version 1 carries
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
                "`keys` has {} entries; version 1 binds exactly one",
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
}
