//! credentialsd over D-Bus: the interface xdg-desktop-portal's experimental
//! Credential portal calls. The portal isn't in a release yet, and this
//! program is outside any sandbox, so it asks credentialsd itself.
//! credentialsd answers only the callers it knows by their executable
//! (patches/credentialsd).

use std::collections::HashMap;

use serde_json::Value as Json;
use zbus::{Connection, OwnedVariant, Variant};

use crate::message::{self, Ceremony, WebError};

const NAME: &str = "xyz.iinuwa.credentialsd.Credentials";
const PATH: &str = "/org/freedesktop/portal/desktop";
const INTERFACE: &str = "org.freedesktop.handler.portal.experimental.Credential";
/// The browser cannot be told apart through the native messaging proxy, so
/// every request is from "Web Browser" (share/passkeys) and never from a
/// browser we would have to guess.
const APP_ID: &str = "org.tunaos.PasskeyHost";

fn unavailable(error: zbus::Error) -> WebError {
    eprintln!("tuna-passkey-host: {error}");
    WebError::not_allowed("This desktop cannot use passkeys right now")
}

/// Asks for a credential and waits for the person. The answer is the
/// response's JSON form, which the add-on turns back into objects.
pub async fn request(
    ceremony: Ceremony,
    public_key: &str,
    origin: &str,
    top_origin: Option<&str>,
) -> Result<Json, WebError> {
    let connection = Connection::session().await.map_err(unavailable)?;
    let mut options = HashMap::from([("public_key", Variant::from(public_key))]);
    if let Some(top_origin) = top_origin {
        options.insert("top_origin", Variant::from(top_origin));
    }
    let (bus, interface) = (Some(NAME), Some(INTERFACE));
    let reply = match ceremony {
        Ceremony::Create => {
            let body = ("", origin, "publicKey", options, APP_ID);
            connection
                .call_method(bus, PATH, interface, "CreateCredential", &body)
                .await
        }
        Ceremony::Get => {
            let body = ("", origin, options, APP_ID);
            connection
                .call_method(bus, PATH, interface, "GetCredential", &body)
                .await
        }
    }
    .map_err(unavailable)?;
    let (code, results): (u32, HashMap<String, OwnedVariant>) =
        reply.body().deserialize().map_err(unavailable)?;
    match code {
        0 => credential(ceremony, results),
        1 => Err(WebError::not_allowed("The request was cancelled")),
        _ => Err(message::service_error(
            results
                .get("error")
                .and_then(|error| error.downcast_ref::<&str>().ok())
                .unwrap_or_default(),
        )),
    }
}

fn credential(
    ceremony: Ceremony,
    mut results: HashMap<String, OwnedVariant>,
) -> Result<Json, WebError> {
    let key = match ceremony {
        Ceremony::Create => "registration_response_json",
        Ceremony::Get => "authentication_response_json",
    };
    results
        .remove("public_key")
        .and_then(|value| HashMap::<String, OwnedVariant>::try_from(value).ok())
        .and_then(|public_key| {
            let json = public_key.get(key)?.downcast_ref::<&str>().ok()?;
            serde_json::from_str(json).ok()
        })
        .ok_or_else(|| WebError::not_allowed("The desktop's answer made no sense"))
}
