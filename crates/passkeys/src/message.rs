//! The add-on's messages: browsers frame each JSON message with its length,
//! 32 bits in native byte order.

use std::io::{self, Read, Write};
use std::time::Duration;

use serde_json::{json, Value};

/// Far above any WebAuthn request; browsers refuse replies over 1 MiB.
const MAX_MESSAGE: u32 = 1024 * 1024;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const SHORTEST_TIMEOUT: Duration = Duration::from_secs(30);
const LONGEST_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// A failure as the page sees it: a `DOMException` name and a message.
#[derive(Debug, PartialEq, Eq)]
pub struct WebError {
    pub name: String,
    pub message: String,
}

impl WebError {
    pub fn new(name: &str, message: &str) -> Self {
        Self {
            name: name.to_owned(),
            message: message.to_owned(),
        }
    }

    pub fn not_allowed(message: &str) -> Self {
        Self::new("NotAllowedError", message)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ceremony {
    Create,
    Get,
}

#[derive(Debug, PartialEq)]
pub enum Command {
    Capabilities,
    Credential {
        ceremony: Ceremony,
        /// The WebAuthn options, as JSON with base64url byte strings.
        public_key: String,
        origin: String,
        /// Set only when the page is framed by another origin.
        top_origin: Option<String>,
        timeout: Duration,
    },
}

pub fn read(input: &mut impl Read) -> io::Result<Value> {
    let mut length = [0; 4];
    input.read_exact(&mut length)?;
    let length = u32::from_ne_bytes(length);
    if length > MAX_MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "message too long",
        ));
    }
    let mut body = vec![0; length as usize];
    input.read_exact(&mut body)?;
    Ok(serde_json::from_slice(&body)?)
}

pub fn write(output: &mut impl Write, message: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(message)?;
    let length = u32::try_from(body.len())
        .ok()
        .filter(|length| *length <= MAX_MESSAGE)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "message too long"))?;
    output.write_all(&length.to_ne_bytes())?;
    output.write_all(&body)?;
    output.flush()
}

pub fn parse(message: &Value) -> Result<Command, WebError> {
    let text = |key: &str| message.get(key).and_then(Value::as_str);
    let ceremony = match text("cmd") {
        Some("getClientCapabilities") => return Ok(Command::Capabilities),
        Some("create") => Ceremony::Create,
        Some("get") => Ceremony::Get,
        _ => return Err(WebError::new("NotSupportedError", "Unknown request")),
    };
    let options = message
        .pointer("/options/publicKey")
        .filter(|options| options.is_object())
        .ok_or_else(|| WebError::new("NotSupportedError", "Only passkeys are supported"))?;
    let origin = text("origin")
        .filter(|origin| !origin.is_empty())
        .ok_or_else(|| WebError::new("SecurityError", "The request has no origin"))?;
    let timeout = options
        .get("timeout")
        .and_then(Value::as_u64)
        .map_or(DEFAULT_TIMEOUT, Duration::from_millis)
        .clamp(SHORTEST_TIMEOUT, LONGEST_TIMEOUT);
    Ok(Command::Credential {
        ceremony,
        public_key: options.to_string(),
        origin: origin.to_owned(),
        top_origin: text("topOrigin")
            .filter(|top| *top != origin)
            .map(str::to_owned),
        timeout,
    })
}

pub fn reply(request: &Value, result: Result<Value, WebError>) -> Value {
    let id = request.get("requestId").cloned().unwrap_or(Value::Null);
    match result {
        Ok(data) => json!({ "requestId": id, "data": data }),
        Err(error) => json!({
            "requestId": id,
            "error": { "name": error.name, "message": error.message },
        }),
    }
}

/// credentialsd reports a failure as `xyz.iinuwa.credentialsd.<Name>: text`.
pub fn service_error(text: &str) -> WebError {
    const KNOWN: [&str; 7] = [
        "AbortError",
        "ConstraintError",
        "InvalidStateError",
        "NotSupportedError",
        "SecurityError",
        "NotAllowedError",
        "TypeError",
    ];
    let name = text
        .strip_prefix("xyz.iinuwa.credentialsd.")
        .and_then(|rest| rest.split(':').next())
        .filter(|name| KNOWN.contains(name))
        .unwrap_or("NotAllowedError");
    WebError::new(name, "The passkey request failed")
}

/// What credentialsd can do, under WebAuthn's names
/// (`PublicKeyCredential.getClientCapabilities()`): security keys and phones,
/// but nothing kept on this computer.
pub fn capabilities() -> Value {
    json!({
        "conditionalCreate": false,
        "conditionalGet": false,
        "hybridTransport": true,
        "passkeyPlatformAuthenticator": true,
        "userVerifyingPlatformAuthenticator": false,
        "relatedOrigins": true,
        "signalAllAcceptedCredentials": false,
        "signalCurrentUserDetails": false,
        "signalUnknownCredential": false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(extra: Value) -> Value {
        let mut message = json!({
            "requestId": 7, "cmd": "get", "origin": "https://login.example.org",
            "topOrigin": "https://login.example.org",
            "options": { "publicKey": { "challenge": "AAAA" } },
        });
        for (key, value) in extra.as_object().unwrap() {
            message[key] = value.clone();
        }
        message
    }

    #[test]
    fn messages_survive_framing() {
        let message = request(json!({}));
        let mut wire = Vec::new();
        write(&mut wire, &message).unwrap();
        assert_eq!(
            wire[..4],
            u32::try_from(wire.len() - 4).unwrap().to_ne_bytes()
        );
        assert_eq!(read(&mut wire.as_slice()).unwrap(), message);
    }

    #[test]
    fn an_oversized_or_cut_off_message_is_refused() {
        assert!(read(&mut u32::MAX.to_ne_bytes().as_slice()).is_err());
        assert!(read(&mut [9, 0, 0, 0, b'{'].as_slice()).is_err());
    }

    #[test]
    fn a_framed_page_names_its_top_origin() {
        let top = |message| match parse(&message).unwrap() {
            Command::Credential { top_origin, .. } => top_origin,
            Command::Capabilities => panic!("not a credential request"),
        };
        assert_eq!(top(request(json!({}))), None);
        assert_eq!(
            top(request(json!({ "topOrigin": "https://shop.example" }))).as_deref(),
            Some("https://shop.example")
        );
    }

    #[test]
    fn the_pages_timeout_is_kept_within_limits() {
        let timeout = |ms: Value| match parse(&request(
            json!({ "options": { "publicKey": { "timeout": ms } } }),
        ))
        .unwrap()
        {
            Command::Credential { timeout, .. } => timeout,
            Command::Capabilities => panic!("not a credential request"),
        };
        assert_eq!(timeout(json!(60_000)), Duration::from_secs(60));
        assert_eq!(timeout(json!(1)), SHORTEST_TIMEOUT);
        assert_eq!(timeout(json!(u64::MAX)), LONGEST_TIMEOUT);
        assert_eq!(timeout(json!(null)), DEFAULT_TIMEOUT);
    }

    #[test]
    fn a_request_without_an_origin_or_a_passkey_is_refused() {
        assert_eq!(
            parse(&request(json!({ "origin": "" }))).unwrap_err().name,
            "SecurityError"
        );
        assert_eq!(
            parse(&request(json!({ "options": { "password": true } })))
                .unwrap_err()
                .name,
            "NotSupportedError"
        );
        assert_eq!(
            parse(&request(json!({ "cmd": "x" }))).unwrap_err().name,
            "NotSupportedError"
        );
    }

    #[test]
    fn only_known_error_names_reach_the_page() {
        assert_eq!(
            service_error("xyz.iinuwa.credentialsd.InvalidStateError: no description").name,
            "InvalidStateError"
        );
        assert_eq!(
            service_error("xyz.iinuwa.credentialsd.Other: x").name,
            "NotAllowedError"
        );
        assert_eq!(service_error("anything").name, "NotAllowedError");
    }
}
