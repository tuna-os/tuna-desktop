//! SSSD's `auth-mechanisms` requests over GDM's `UserVerifier.CustomJSON`
//! and the replies to them (gnome-shell 51
//! `js/gdm/authServicesSSSDSwitchable.js`), shared by the login screen, which
//! handles every mechanism, and the lock screen, which handles web login
//! ([`web_login`]), the passkey ([`passkey`]) and the smart card
//! ([`smartcard`]).

use serde_json::{json, Value};

/// authServicesSSSDSwitchable.js's service.
pub const SERVICE: &str = "gdm-switchable-auth";
/// The `protocol` of SSSD's requests.
pub const PROTOCOL: &str = "auth-mechanisms";
/// Longest request [`web_login`], [`passkey`] and [`smartcard`] read, bytes.
pub const MAX_REQUEST_LEN: usize = 64 * 1024;

/// authServices.js `Role`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Password,
    Smartcard,
    Passkey,
    /// `eidp`: web login through an identity provider.
    WebLogin,
}

impl Role {
    pub fn parse(role: &str) -> Option<Self> {
        match role {
            "password" => Some(Self::Password),
            "smartcard" => Some(Self::Smartcard),
            "passkey" => Some(Self::Passkey),
            "eidp" => Some(Self::WebLogin),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::Smartcard => "smartcard",
            Self::Passkey => "passkey",
            Self::WebLogin => "eidp",
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Certificate {
    pub token_name: String,
    pub module_name: String,
    pub key_id: String,
    pub label: String,
    pub instruction: String,
    pub pin_prompt: String,
    /// The PIN is typed on the reader's own keypad (SSSD 2.13.3).
    pub uses_keypad: bool,
}

/// Never what names the certificate or its owner.
impl std::fmt::Debug for Certificate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Certificate")
            .field("uses_keypad", &self.uses_keypad)
            .finish_non_exhaustive()
    }
}

impl Certificate {
    /// How a list of certificates shows this one, as (title, subtitle):
    /// the subject's common name (else the label) over the instruction's
    /// first line and the organisation.
    pub fn title_and_subtitle(&self) -> (String, Option<String>) {
        let mut lines = self.instruction.splitn(2, '\n');
        let description = lines.next().unwrap_or_default().to_owned();
        let subject = lines.next().unwrap_or_default();
        let field = |prefix: &str| {
            subject
                .split(',')
                .map(str::trim)
                .find_map(|f| f.strip_prefix(prefix))
                .map(str::to_owned)
        };
        let title = field("CN=").unwrap_or_else(|| self.label.clone());
        let subtitle = match field("O=") {
            Some(org) if !description.is_empty() => Some(format!("{description} — {org}")),
            Some(org) => Some(org),
            None => Some(description).filter(|d| !d.is_empty()),
        };
        (title, subtitle)
    }
}

/// One mechanism of SSSD's `authSelection`.
#[derive(Clone, Debug, PartialEq)]
pub struct Switchable {
    pub id: String,
    pub role: Role,
    pub name: String,
    pub prompt: String,
    pub certificates: Vec<Certificate>,
    pub init_prompt: Option<String>,
    pub link_prompt: Option<String>,
    pub uri: Option<String>,
    pub code: Option<String>,
    pub timeout: u64,
    /// A `timeout` was sent that is no whole number of seconds; `timeout`
    /// is then 0, which alone would read as no limit.
    pub timeout_unreadable: bool,
    /// Never SSSD's: a client marks a mechanism whose `timeout` passed.
    pub needs_refresh: bool,
    pub key_connected: bool,
    pub init_instruction: String,
    pub pin_prompt: String,
    pub pin_attempts: i64,
    pub touch_instruction: String,
    pub kerberos: Value,
    pub crypto_challenge: Value,
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// SSSD's request, its mechanisms in the order SSSD sent them (the
/// order `Object.keys` gives gnome-shell, and Login Options' order).
#[derive(serde::Deserialize)]
struct Request {
    #[serde(rename = "authSelection")]
    auth_selection: Option<Selection>,
}

#[derive(serde::Deserialize)]
struct Selection {
    mechanisms: Option<Ordered>,
    priority: Option<Vec<String>>,
}

struct Ordered(Vec<(String, Value)>);

impl<'de> serde::Deserialize<'de> for Ordered {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Entries;
        impl<'de> serde::de::Visitor<'de> for Entries {
            type Value = Ordered;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an object of mechanisms")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Ordered, A::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = map.next_entry::<String, Value>()? {
                    entries.push(entry);
                }
                Ok(Ordered(entries))
            }
        }
        deserializer.deserialize_map(Entries)
    }
}

/// SSSD's `authSelection` (`{"authSelection": {"mechanisms": {id: {...}},
/// "priority": [id, ...]}}`); `None` without mechanisms.
pub fn parse_selection(json: &str) -> Option<(Vec<Switchable>, Vec<String>)> {
    let request: Request = serde_json::from_str(json).ok()?;
    let selection = request.auth_selection?;
    let mechanisms = selection.mechanisms?.0;
    let priority = selection.priority.unwrap_or_default();
    let list = mechanisms
        .iter()
        .filter_map(|(id, m)| {
            let role = Role::parse(m.get("role")?.as_str()?)?;
            let certificates = m
                .get("certificates")
                .and_then(Value::as_array)
                .map(|certs| {
                    certs
                        .iter()
                        .map(|c| Certificate {
                            token_name: text(c, "tokenName").unwrap_or_default(),
                            module_name: text(c, "moduleName").unwrap_or_default(),
                            key_id: text(c, "keyId").unwrap_or_default(),
                            label: text(c, "label").unwrap_or_default(),
                            instruction: text(c, "certInstruction").unwrap_or_default(),
                            pin_prompt: text(c, "pinPrompt").unwrap_or_default(),
                            uses_keypad: c
                                .get("usesKeypad")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                        })
                        .collect()
                })
                .unwrap_or_default();
            let timeout = m.get("timeout").filter(|t| !t.is_null());
            let seconds = timeout.and_then(Value::as_u64);
            Some(Switchable {
                id: id.clone(),
                role,
                name: text(m, "name").unwrap_or_else(|| id.clone()),
                prompt: text(m, "prompt").unwrap_or_default(),
                certificates,
                init_prompt: text(m, "initPrompt").filter(|p| !p.is_empty()),
                link_prompt: text(m, "linkPrompt").filter(|p| !p.is_empty()),
                uri: text(m, "uri").filter(|u| !u.is_empty()),
                code: text(m, "code").filter(|c| !c.is_empty()),
                timeout: seconds.unwrap_or(0),
                timeout_unreadable: timeout.is_some() && seconds.is_none(),
                needs_refresh: false,
                key_connected: m
                    .get("keyConnected")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                init_instruction: text(m, "initInstruction").unwrap_or_default(),
                pin_prompt: text(m, "pinPrompt").unwrap_or_default(),
                pin_attempts: m.get("pinAttempts").and_then(Value::as_i64).unwrap_or(0),
                touch_instruction: text(m, "touchInstruction").unwrap_or_default(),
                kerberos: m.get("kerberos").cloned().unwrap_or(Value::Null),
                crypto_challenge: m.get("cryptoChallenge").cloned().unwrap_or(Value::Null),
            })
        })
        .collect();
    Some((list, priority))
}

/// The reply that answers mechanism `id` (`_formatResponse`):
/// `{"authSelection": {"status": "Ok", id: response}}`.
pub fn reply(id: &str, response: Value) -> String {
    let mut selection = serde_json::Map::new();
    selection.insert("status".to_owned(), json!("Ok"));
    selection.insert(id.to_owned(), response);
    json!({ "authSelection": selection }).to_string()
}

/// The reply once the user logged in online: it carries no credential.
pub fn web_login_reply(id: &str) -> String {
    reply(id, json!({}))
}

/// SSSD's web login (`eidp`), ready to show.
#[derive(Clone, PartialEq, Eq)]
pub struct WebLogin {
    /// The mechanism's id, for [`web_login_reply`].
    pub id: String,
    /// The label of the button shown before the dialog, if SSSD wants one.
    pub button: Option<String>,
    pub message: String,
    pub url: String,
    pub code: Option<String>,
    /// How long the login may be answered, seconds; 0 for no limit.
    pub timeout: u64,
}

/// Never the URL or the code: they are the login.
impl std::fmt::Debug for WebLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebLogin")
            .field("button", &self.button.is_some())
            .field("code", &self.code.is_some())
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

/// The first web login of SSSD's request that can be shown: it has a
/// message (`linkPrompt`), an http or https `uri` and no `timeout` that
/// cannot be read. `None` for anything else, an oversized or malformed
/// request too.
pub fn web_login(json: &str) -> Option<WebLogin> {
    if json.len() > MAX_REQUEST_LEN {
        return None;
    }
    let (mechanisms, _) = parse_selection(json)?;
    mechanisms
        .into_iter()
        .filter(|m| m.role == Role::WebLogin && !m.timeout_unreadable)
        .find_map(|m| {
            Some(WebLogin {
                message: m.link_prompt?,
                url: m.uri.filter(|uri| is_web_url(uri))?,
                id: m.id,
                button: m.init_prompt,
                code: m.code,
                timeout: m.timeout,
            })
        })
}

/// The reply that carries a passkey's PIN, with the request's `kerberos` and
/// `cryptoChallenge` echoed.
pub fn passkey_reply(id: &str, pin: &str, kerberos: &Value, crypto_challenge: &Value) -> String {
    reply(
        id,
        json!({ "pin": pin, "kerberos": kerberos, "cryptoChallenge": crypto_challenge }),
    )
}

/// SSSD's passkey, ready to show.
#[derive(Clone, PartialEq, Eq)]
pub struct Passkey {
    /// The mechanism's id, for [`passkey_reply`].
    pub id: String,
    pub key_connected: bool,
    pub init_instruction: String,
    pub pin_prompt: String,
    /// PIN tries left; 0 when SSSD did not say.
    pub pin_attempts: u32,
    pub touch_instruction: String,
    /// For [`passkey_reply`] alone, as is the challenge.
    pub kerberos: Value,
    pub crypto_challenge: Value,
}

/// Never the challenge or kerberos data.
impl std::fmt::Debug for Passkey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Passkey")
            .field("key_connected", &self.key_connected)
            .field("pin_attempts", &self.pin_attempts)
            .finish_non_exhaustive()
    }
}

/// The first passkey of SSSD's request that can be shown: with the key in it
/// has a PIN prompt, without it an instruction to insert it. `None` for
/// anything else, an oversized or malformed request too.
pub fn passkey(json: &str) -> Option<Passkey> {
    if json.len() > MAX_REQUEST_LEN {
        return None;
    }
    let (mechanisms, _) = parse_selection(json)?;
    mechanisms
        .into_iter()
        .filter(|m| m.role == Role::Passkey)
        .find(|m| {
            let first = if m.key_connected {
                &m.pin_prompt
            } else {
                &m.init_instruction
            };
            !first.is_empty()
        })
        .map(|m| Passkey {
            id: m.id,
            key_connected: m.key_connected,
            init_instruction: m.init_instruction,
            pin_prompt: m.pin_prompt,
            pin_attempts: u32::try_from(m.pin_attempts).unwrap_or(0),
            touch_instruction: m.touch_instruction,
            kerberos: m.kerberos,
            crypto_challenge: m.crypto_challenge,
        })
}

/// The reply that carries the PIN of a smart card's certificate, which SSSD
/// finds again by the four fields echoed. With its reader's own keypad the
/// PIN is empty and the reply says so.
pub fn smartcard_reply(id: &str, pin: &str, certificate: &Certificate) -> String {
    let mut response = json!({
        "pin": pin,
        "tokenName": certificate.token_name,
        "moduleName": certificate.module_name,
        "keyId": certificate.key_id,
        "label": certificate.label,
    });
    if certificate.uses_keypad {
        response["usesKeypad"] = json!(true);
    }
    reply(id, response)
}

/// SSSD's smart card, ready to show.
#[derive(Clone, PartialEq, Eq)]
pub struct Smartcard {
    /// The mechanism's id, for [`smartcard_reply`].
    pub id: String,
    /// Empty without a card.
    pub certificates: Vec<Certificate>,
}

/// Never the mechanism's id.
impl std::fmt::Debug for Smartcard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Smartcard")
            .field("certificates", &self.certificates)
            .finish_non_exhaustive()
    }
}

/// The first smart card of SSSD's request that can be shown: every
/// certificate has a PIN prompt; without any the user is to insert the card.
/// `None` for anything else, an oversized or malformed request too.
pub fn smartcard(json: &str) -> Option<Smartcard> {
    if json.len() > MAX_REQUEST_LEN {
        return None;
    }
    let (mechanisms, _) = parse_selection(json)?;
    mechanisms
        .into_iter()
        .filter(|m| m.role == Role::Smartcard)
        .find(|m| m.certificates.iter().all(|c| !c.pin_prompt.is_empty()))
        .map(|m| Smartcard {
            id: m.id,
            certificates: m.certificates,
        })
}

/// An http or https URL with something after the scheme, and no space or
/// control character that could disguise it.
pub fn is_web_url(url: &str) -> bool {
    let rest = ["https://", "http://"].iter().find_map(|scheme| {
        url.get(..scheme.len())
            .filter(|start| start.eq_ignore_ascii_case(scheme))
            .map(|_| &url[scheme.len()..])
    });
    rest.is_some_and(|rest| !rest.is_empty() && !rest.starts_with('/'))
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(mechanisms: Value) -> String {
        json!({"authSelection": {"mechanisms": mechanisms, "priority": ["eidp"]}}).to_string()
    }

    fn eidp() -> Value {
        json!({
            "name": "Web Login", "role": "eidp", "initPrompt": "Log In",
            "linkPrompt": "Log in online with another device",
            "uri": "https://idp.example/device", "code": "1234-5678", "timeout": 300,
        })
    }

    #[test]
    fn web_login_is_found_beside_other_mechanisms() {
        let found = web_login(&request(json!({
            "password": {"name": "Password", "role": "password", "prompt": "Password"},
            "idp1": eidp(),
        })))
        .unwrap();
        assert_eq!(
            found,
            WebLogin {
                id: "idp1".into(),
                button: Some("Log In".into()),
                message: "Log in online with another device".into(),
                url: "https://idp.example/device".into(),
                code: Some("1234-5678".into()),
                timeout: 300,
            }
        );
        let debug = format!("{found:?}");
        assert!(!debug.contains("idp.example") && !debug.contains("1234"));
        // No button, no code, no limit: SSSD may leave them out.
        let mut bare = eidp();
        for key in ["initPrompt", "code", "timeout"] {
            bare.as_object_mut().unwrap().remove(key);
        }
        let found = web_login(&request(json!({ "eidp": bare }))).unwrap();
        assert_eq!((found.button, found.code, found.timeout), (None, None, 0));
    }

    /// Only an absent, null or zero `timeout` is no limit: one that cannot
    /// be read must not become an offer without an end.
    #[test]
    fn a_web_login_with_an_unreadable_timeout_is_not_offered() {
        let with = |timeout: &str| {
            let json = request(json!({ "eidp": eidp() }));
            let changed = json.replace("300", timeout);
            assert_ne!(json, changed);
            web_login(&changed).map(|found| found.timeout)
        };
        for timeout in ["1e30", "18446744073709551616", "-1", "0.5", "\"300\"", "[]"] {
            assert_eq!(with(timeout), None, "{timeout}");
        }
        for (timeout, seconds) in [("null", 0), ("0", 0), ("18446744073709551615", u64::MAX)] {
            assert_eq!(with(timeout), Some(seconds), "{timeout}");
        }
    }

    #[test]
    fn requests_without_a_usable_web_login_offer_none() {
        let with = |key: &str, value: Value| {
            let mut m = eidp();
            m[key] = value;
            request(json!({ "eidp": m }))
        };
        let oversized = with("code", json!("x".repeat(MAX_REQUEST_LEN)));
        for (what, json) in [
            ("not JSON", "{".to_owned()),
            ("no selection", "{}".to_owned()),
            (
                "no eidp",
                request(json!({"p": {"role": "password", "prompt": "Password"}})),
            ),
            ("no message", with("linkPrompt", json!(""))),
            ("no uri", with("uri", json!(null))),
            ("a file", with("uri", json!("file:///etc/passwd"))),
            ("a script", with("uri", json!("javascript:alert(1)"))),
            ("no host", with("uri", json!("https:///x"))),
            ("a line break", with("uri", json!("https://a.example/\nb"))),
            ("oversized", oversized),
        ] {
            assert_eq!(web_login(&json), None, "{what}");
        }
        assert!(web_login(&with("uri", json!("HTTP://a.example"))).is_some());
    }

    #[test]
    fn the_web_login_reply_names_the_mechanism_and_carries_nothing() {
        let reply: Value = serde_json::from_str(&web_login_reply("idp1")).unwrap();
        assert_eq!(
            reply,
            json!({"authSelection": {"status": "Ok", "idp1": {}}})
        );
    }

    fn fido(connected: bool) -> Value {
        json!({
            "name": "Passkey", "role": "passkey",
            "initInstruction": "Insert your passkey device, then press ENTER.",
            "keyConnected": connected, "pinRequest": true, "pinPrompt": "Security key PIN",
            "pinAttempts": 8, "touchInstruction": "Touch security key",
            "kerberos": false, "cryptoChallenge": "challenge-1",
        })
    }

    #[test]
    fn a_passkey_is_found_beside_web_login_and_never_debugs_its_challenge() {
        let json = request(json!({ "eidp": eidp(), "key1": fido(true) }));
        assert!(web_login(&json).is_some());
        let found = passkey(&json).unwrap();
        assert_eq!(found.id, "key1");
        assert!(found.key_connected);
        assert_eq!(
            found.init_instruction,
            "Insert your passkey device, then press ENTER."
        );
        assert_eq!(found.pin_prompt, "Security key PIN");
        assert_eq!(found.pin_attempts, 8);
        assert_eq!(found.touch_instruction, "Touch security key");
        let debug = format!("{found:?}");
        assert!(!debug.contains("challenge-1") && !debug.contains("kerberos"));
        // The reply echoes what came with the request.
        let reply: Value = serde_json::from_str(&passkey_reply(
            &found.id,
            "4711",
            &found.kerberos,
            &found.crypto_challenge,
        ))
        .unwrap();
        assert_eq!(
            reply,
            json!({"authSelection": {"status": "Ok", "key1": {
                "pin": "4711", "kerberos": false, "cryptoChallenge": "challenge-1",
            }}})
        );
    }

    #[test]
    fn requests_without_a_usable_passkey_offer_none() {
        let with = |connected: bool, key: &str, value: Value| {
            let mut m = fido(connected);
            m[key] = value;
            request(json!({ "passkey": m }))
        };
        for (what, json) in [
            ("not JSON", "{".to_owned()),
            ("no passkey", request(json!({ "eidp": eidp() }))),
            ("no PIN prompt", with(true, "pinPrompt", json!(null))),
            ("no instruction", with(false, "initInstruction", json!(""))),
            (
                "oversized",
                with(true, "cryptoChallenge", json!("x".repeat(MAX_REQUEST_LEN))),
            ),
        ] {
            assert_eq!(passkey(&json), None, "{what}");
        }
        for attempts in [json!(-1), json!("2"), json!(null), json!(u64::MAX)] {
            let found = passkey(&with(true, "pinAttempts", attempts)).unwrap();
            assert_eq!(found.pin_attempts, 0, "unreadable: no warning");
        }
    }

    fn card(keypad: bool) -> Value {
        let mut second = json!({
            "tokenName": "token-2", "moduleName": "module-2.so", "keyId": "key-2",
            "label": "label-2", "certInstruction": "Signing\nCN=Ada L", "pinPrompt": "PIN 2",
        });
        if keypad {
            second["usesKeypad"] = json!(true);
        }
        json!({
            "name": "Smartcard", "role": "smartcard", "certificates": [
                {"tokenName": "token-1", "moduleName": "module-1.so", "keyId": "key-1",
                 "label": "label-1", "pinPrompt": "PIN 1",
                 "certInstruction": "Certificate for PIV\nCN=Ada Lovelace,O=Example"},
                second,
            ],
        })
    }

    #[test]
    fn a_smart_card_is_found_beside_the_others_and_never_debugs_its_certificates() {
        let json = request(json!({ "eidp": eidp(), "card:1": card(false), "key1": fido(true) }));
        assert!(web_login(&json).is_some() && passkey(&json).is_some());
        let found = smartcard(&json).unwrap();
        assert_eq!((found.id.as_str(), found.certificates.len()), ("card:1", 2));
        let shown: Vec<_> = found
            .certificates
            .iter()
            .map(Certificate::title_and_subtitle)
            .collect();
        assert_eq!(
            shown,
            [
                (
                    "Ada Lovelace".to_owned(),
                    Some("Certificate for PIV — Example".to_owned())
                ),
                ("Ada L".to_owned(), Some("Signing".to_owned())),
            ]
        );
        let debug = format!("{found:?}");
        for text in ["card:1", "token-", "module-", "key-", "label-", "Ada"] {
            assert!(!debug.contains(text), "{debug}");
        }
        // Without a card there is only the instruction to insert it.
        let empty = json!({"role": "smartcard", "certificates": []});
        let found = smartcard(&request(json!({ "card": empty }))).unwrap();
        assert!(found.certificates.is_empty());
    }

    #[test]
    fn the_smart_card_reply_names_its_certificate_and_a_keypad_only_when_it_has_one() {
        let sent = |keypad: bool, pin: &str| -> Value {
            let found = smartcard(&request(json!({ "card:1": card(keypad) }))).unwrap();
            serde_json::from_str(&smartcard_reply(&found.id, pin, &found.certificates[1])).unwrap()
        };
        let mut response = json!({
            "pin": "4711", "tokenName": "token-2", "moduleName": "module-2.so",
            "keyId": "key-2", "label": "label-2",
        });
        assert_eq!(
            sent(false, "4711"),
            json!({"authSelection": {"status": "Ok", "card:1": response}})
        );
        response["pin"] = json!("");
        response["usesKeypad"] = json!(true);
        assert_eq!(
            sent(true, ""),
            json!({"authSelection": {"status": "Ok", "card:1": response}})
        );
    }

    #[test]
    fn requests_without_a_usable_smart_card_offer_none() {
        let mut silent = card(false);
        silent["certificates"][1]["pinPrompt"] = json!("");
        let mut oversized = card(false);
        oversized["certificates"][0]["label"] = json!("x".repeat(MAX_REQUEST_LEN));
        for (what, json) in [
            ("not JSON", "{".to_owned()),
            ("no smart card", request(json!({ "eidp": eidp() }))),
            (
                "a certificate without a prompt",
                request(json!({ "c": silent })),
            ),
            ("oversized", request(json!({ "c": oversized }))),
        ] {
            assert_eq!(smartcard(&json), None, "{what}");
        }
    }
}
