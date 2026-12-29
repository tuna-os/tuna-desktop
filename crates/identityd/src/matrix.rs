//! The few Matrix client-server API calls the identity device makes, with
//! the identity device's access token from Online Accounts:
//!
//! - `POST /_matrix/client/v3/keys/upload`: the device's keys, once;
//! - `POST /_matrix/client/v3/keys/query`: device and cross-signing keys;
//! - `POST /_matrix/client/v3/keys/signatures/upload`: cross-signing
//!   signatures for our own device and master key;
//! - `GET`/`PUT` `/_matrix/client/v3/user/{userId}/account_data/{type}`: the
//!   secret storage (4S) key descriptions and the backed-up p2panda key;
//! - `GET`/`PUT`/`DELETE` `/_matrix/client/v3/profile/{userId}/{keyName}`:
//!   the MSC4133 profile field `org.tunaos.p2panda.keys`;
//! - `GET` `/_matrix/client/v3/profile/{userId}`: the account's public
//!   display name and avatar URL;
//! - `GET /_matrix/client/v3/joined_rooms` and `joined_members`: candidate
//!   peers when resolving a p2panda key by fingerprint.
//!
//! [`MatrixApi`] is the seam: [`HttpApi`] talks to the homeserver, and the
//! tests use an in-memory homeserver.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Map, Value};
use zeroize::Zeroizing;

/// Who calls the homeserver: the identity device, signed in.
#[derive(Clone)]
pub(crate) struct Session {
    pub homeserver_url: String,
    pub user_id: String,
    pub device_id: String,
    pub token: Zeroizing<String>,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("homeserver_url", &self.homeserver_url)
            .field("user_id", &self.user_id)
            .field("device_id", &self.device_id)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ApiError {
    /// The homeserver could not be reached (name, connection, TLS, timeout).
    Unreachable(String),
    /// The homeserver answered with an error.
    Status {
        status: u16,
        errcode: String,
        error: String,
    },
    /// The answer is not what the spec says.
    Malformed(String),
}

impl ApiError {
    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::Status { status: 404, .. })
            || matches!(self, Self::Status { errcode, .. } if errcode == "M_NOT_FOUND")
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable(error) => write!(f, "homeserver unreachable: {error}"),
            Self::Status {
                status,
                errcode,
                error,
            } => write!(f, "homeserver answered {status} {errcode}: {error}"),
            Self::Malformed(what) => write!(f, "unexpected homeserver answer: {what}"),
        }
    }
}

impl std::error::Error for ApiError {}

/// Device and cross-signing keys returned by `/keys/query`.
#[derive(Debug, Clone, Default)]
pub(crate) struct KeyQueryResponse {
    pub device_keys: HashMap<String, HashMap<String, Value>>,
    pub master_keys: HashMap<String, Value>,
    pub self_signing_keys: HashMap<String, Value>,
    pub user_signing_keys: HashMap<String, Value>,
}

/// The public profile fields WhoAmI exposes. Empty strings when unset.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Profile {
    pub display_name: String,
    pub avatar_url: String,
}

/// The client-server API calls, so tests run against memory.
pub(crate) trait MatrixApi {
    /// Uploads the device's signed `device_keys` (no one-time keys).
    async fn upload_device_keys(
        &self,
        session: &Session,
        device_keys: Value,
    ) -> Result<(), ApiError>;
    /// The `device_keys` the homeserver publishes for `session`'s own
    /// device, if any.
    async fn own_device_keys(&self, session: &Session) -> Result<Option<Value>, ApiError>;
    /// Queries device and cross-signing keys for `user_ids`.
    async fn query_keys(
        &self,
        session: &Session,
        user_ids: &[&str],
    ) -> Result<KeyQueryResponse, ApiError>;
    /// Uploads cross-signing signatures (`keys/signatures/upload`).
    async fn upload_signatures(
        &self,
        session: &Session,
        signed_keys: Value,
    ) -> Result<(), ApiError>;
    /// The user's global account data of `event_type`, if set.
    async fn account_data(
        &self,
        session: &Session,
        event_type: &str,
    ) -> Result<Option<Value>, ApiError>;
    async fn set_account_data(
        &self,
        session: &Session,
        event_type: &str,
        content: Value,
    ) -> Result<(), ApiError>;
    /// Reads an MSC4133 profile field for `user_id`, if set.
    async fn profile_field(
        &self,
        session: &Session,
        user_id: &str,
        field: &str,
    ) -> Result<Option<Value>, ApiError>;
    /// The user's public display name and avatar URL. Missing fields are
    /// empty strings.
    async fn profile(&self, session: &Session, user_id: &str) -> Result<Profile, ApiError>;
    /// Sets an MSC4133 profile field for `session`'s user.
    async fn set_profile_field(
        &self,
        session: &Session,
        field: &str,
        value: Value,
    ) -> Result<(), ApiError>;
    /// Deletes an MSC4133 profile field for `session`'s user.
    async fn delete_profile_field(&self, session: &Session, field: &str) -> Result<(), ApiError>;
    /// Rooms the signed-in user has joined.
    async fn joined_rooms(&self, session: &Session) -> Result<Vec<String>, ApiError>;
    /// User IDs of joined members in `room_id`.
    async fn joined_members(
        &self,
        session: &Session,
        room_id: &str,
    ) -> Result<Vec<String>, ApiError>;
}

/// The homeserver over HTTPS (or HTTP for a loopback test server), each
/// call on a blocking thread so the D-Bus executor never waits on it.
#[derive(Clone)]
pub(crate) struct HttpApi {
    agent: ureq::Agent,
}

/// No call takes longer than this, so a dead homeserver never holds the
/// service.
const TIMEOUT: Duration = Duration::from_secs(30);

impl HttpApi {
    pub fn new() -> Self {
        let tls = ureq::tls::TlsConfig::builder()
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .unversioned_rustls_crypto_provider(Arc::new(
                rustls::crypto::aws_lc_rs::default_provider(),
            ))
            .build();
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false)
            .tls_config(tls)
            .user_agent(concat!("tuna-identityd/", env!("CARGO_PKG_VERSION")))
            .build();
        Self {
            agent: ureq::Agent::new_with_config(config),
        }
    }

    async fn call(
        &self,
        session: &Session,
        method: &'static str,
        path: String,
        body: Option<Value>,
    ) -> Result<Value, ApiError> {
        let agent = self.agent.clone();
        let url = format!(
            "{}/_matrix/client/v3/{path}",
            session.homeserver_url.trim_end_matches('/')
        );
        let authorization = Zeroizing::new(format!("Bearer {}", session.token.as_str()));
        blocking::unblock(move || {
            let response = match (method, body) {
                ("GET", _) => agent
                    .get(&url)
                    .header("Authorization", authorization.as_str())
                    .call(),
                ("DELETE", _) => agent
                    .delete(&url)
                    .header("Authorization", authorization.as_str())
                    .call(),
                ("PUT", Some(body)) => agent
                    .put(&url)
                    .header("Authorization", authorization.as_str())
                    .send_json(body),
                (_, body) => agent
                    .post(&url)
                    .header("Authorization", authorization.as_str())
                    .send_json(body.unwrap_or_else(|| json!({}))),
            };
            let mut response =
                response.map_err(|error| ApiError::Unreachable(error.to_string()))?;
            let status = response.status().as_u16();
            let text = response
                .body_mut()
                .read_to_string()
                .map_err(|error| ApiError::Unreachable(error.to_string()))?;
            let value: Value = if text.trim().is_empty() {
                json!({})
            } else {
                serde_json::from_str(&text)
                    .map_err(|error| ApiError::Malformed(format!("{method} {path}: {error}")))?
            };
            if (200..300).contains(&status) {
                Ok(value)
            } else {
                Err(ApiError::Status {
                    status,
                    errcode: value["errcode"].as_str().unwrap_or_default().to_owned(),
                    error: value["error"].as_str().unwrap_or_default().to_owned(),
                })
            }
        })
        .await
    }
}

impl MatrixApi for HttpApi {
    async fn upload_device_keys(
        &self,
        session: &Session,
        device_keys: Value,
    ) -> Result<(), ApiError> {
        self.call(
            session,
            "POST",
            "keys/upload".into(),
            Some(json!({ "device_keys": device_keys })),
        )
        .await
        .map(drop)
    }

    async fn own_device_keys(&self, session: &Session) -> Result<Option<Value>, ApiError> {
        let answer = self
            .call(
                session,
                "POST",
                "keys/query".into(),
                Some(json!({ "device_keys": { &session.user_id: [&session.device_id] } })),
            )
            .await?;
        Ok(answer
            .get("device_keys")
            .and_then(|users| users.get(&session.user_id))
            .and_then(|devices| devices.get(&session.device_id))
            .cloned())
    }

    async fn account_data(
        &self,
        session: &Session,
        event_type: &str,
    ) -> Result<Option<Value>, ApiError> {
        match self
            .call(session, "GET", account_data_path(session, event_type), None)
            .await
        {
            Ok(content) => Ok(Some(content)),
            Err(error) if error.is_not_found() => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn set_account_data(
        &self,
        session: &Session,
        event_type: &str,
        content: Value,
    ) -> Result<(), ApiError> {
        self.call(
            session,
            "PUT",
            account_data_path(session, event_type),
            Some(content),
        )
        .await
        .map(drop)
    }

    async fn query_keys(
        &self,
        session: &Session,
        user_ids: &[&str],
    ) -> Result<KeyQueryResponse, ApiError> {
        let mut requested = Map::new();
        for user_id in user_ids {
            requested.insert((*user_id).to_owned(), Value::Array(Vec::new()));
        }
        let answer = self
            .call(
                session,
                "POST",
                "keys/query".into(),
                Some(json!({ "device_keys": requested })),
            )
            .await?;
        let mut device_keys = HashMap::new();
        if let Some(users) = answer.get("device_keys").and_then(Value::as_object) {
            for (user_id, devices) in users {
                if let Some(devices) = devices.as_object() {
                    let per_user = devices
                        .iter()
                        .map(|(device_id, value)| (device_id.clone(), value.clone()))
                        .collect();
                    device_keys.insert(user_id.clone(), per_user);
                }
            }
        }
        Ok(KeyQueryResponse {
            device_keys,
            master_keys: extract_user_map(&answer, "master_keys"),
            self_signing_keys: extract_user_map(&answer, "self_signing_keys"),
            user_signing_keys: extract_user_map(&answer, "user_signing_keys"),
        })
    }

    async fn upload_signatures(
        &self,
        session: &Session,
        signed_keys: Value,
    ) -> Result<(), ApiError> {
        let answer = self
            .call(
                session,
                "POST",
                "keys/signatures/upload".into(),
                Some(signed_keys),
            )
            .await?;
        if let Some(failures) = answer.get("failures").and_then(Value::as_object) {
            if !failures.is_empty() {
                return Err(ApiError::Malformed(format!(
                    "keys/signatures/upload rejected signatures: {failures:?}"
                )));
            }
        }
        Ok(())
    }

    async fn profile_field(
        &self,
        session: &Session,
        user_id: &str,
        field: &str,
    ) -> Result<Option<Value>, ApiError> {
        match self
            .call(session, "GET", profile_field_path(user_id, field), None)
            .await
        {
            Ok(content) => Ok(content.get(field).cloned()),
            Err(error) if error.is_not_found() => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn profile(&self, session: &Session, user_id: &str) -> Result<Profile, ApiError> {
        let content = self
            .call(
                session,
                "GET",
                format!("profile/{}", path_segment(user_id)),
                None,
            )
            .await?;
        Ok(Profile {
            display_name: content
                .get("displayname")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            avatar_url: content
                .get("avatar_url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        })
    }

    async fn set_profile_field(
        &self,
        session: &Session,
        field: &str,
        value: Value,
    ) -> Result<(), ApiError> {
        self.call(
            session,
            "PUT",
            profile_field_path(&session.user_id, field),
            Some(json!({ field: value })),
        )
        .await
        .map(drop)
    }

    async fn delete_profile_field(&self, session: &Session, field: &str) -> Result<(), ApiError> {
        match self
            .call(
                session,
                "DELETE",
                profile_field_path(&session.user_id, field),
                None,
            )
            .await
        {
            Ok(_) => Ok(()),
            Err(error) if error.is_not_found() => Ok(()),
            Err(error) => Err(error),
        }
    }

    async fn joined_rooms(&self, session: &Session) -> Result<Vec<String>, ApiError> {
        let answer = self
            .call(session, "GET", "joined_rooms".into(), None)
            .await?;
        Ok(answer
            .get("joined_rooms")
            .and_then(Value::as_array)
            .map(|rooms| {
                rooms
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default())
    }

    async fn joined_members(
        &self,
        session: &Session,
        room_id: &str,
    ) -> Result<Vec<String>, ApiError> {
        let path = format!("rooms/{}/joined_members", path_segment(room_id));
        let answer = self.call(session, "GET", path, None).await?;
        Ok(answer
            .get("joined")
            .and_then(Value::as_object)
            .map(|joined| joined.keys().cloned().collect())
            .unwrap_or_default())
    }
}

fn extract_user_map(answer: &Value, key: &str) -> HashMap<String, Value> {
    answer
        .get(key)
        .and_then(Value::as_object)
        .map(|users| users.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default()
}

fn profile_field_path(user_id: &str, field: &str) -> String {
    format!("profile/{}/{}", path_segment(user_id), path_segment(field))
}

fn account_data_path(session: &Session, event_type: &str) -> String {
    format!(
        "user/{}/account_data/{}",
        path_segment(&session.user_id),
        path_segment(event_type)
    )
}

/// Percent-encodes everything but RFC 3986's unreserved characters, so a
/// user ID (`@`, `:`) or event type is one path segment.
fn path_segment(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

#[cfg(test)]
pub(crate) mod memory {
    //! An in-memory homeserver: device keys, cross-signing keys, profile
    //! fields, room memberships, and global account data per user, shared by
    //! every session that signs in to it.

    use std::sync::{Arc, Mutex};

    use super::*;

    #[derive(Default)]
    pub(crate) struct State {
        /// (user ID, device ID) -> the device's uploaded `device_keys`.
        pub device_keys: HashMap<(String, String), Value>,
        /// user ID -> master cross-signing key.
        pub master_keys: HashMap<String, Value>,
        /// user ID -> self-signing key.
        pub self_signing_keys: HashMap<String, Value>,
        /// user ID -> user-signing key.
        pub user_signing_keys: HashMap<String, Value>,
        /// (user ID, event type) -> content.
        pub account_data: HashMap<(String, String), Value>,
        /// user ID -> public profile (display name and avatar URL).
        pub profiles: HashMap<String, Profile>,
        /// (user ID, field) -> MSC4133 profile field value.
        pub profile_fields: HashMap<(String, String), Value>,
        /// room ID -> joined user IDs.
        pub room_members: HashMap<String, Vec<String>>,
        pub uploads: usize,
        /// Every call fails as if the homeserver were down.
        pub down: bool,
    }

    fn merge_signatures(target: &mut Value, signed_obj: &Value) {
        let Some(new_sigs) = signed_obj.get("signatures").and_then(Value::as_object) else {
            return;
        };
        let Some(target_obj) = target.as_object_mut() else {
            return;
        };
        let target_sigs = target_obj
            .entry("signatures")
            .or_insert_with(|| Value::Object(Map::new()));
        let Some(target_sigs) = target_sigs.as_object_mut() else {
            return;
        };
        for (signer, by_key) in new_sigs {
            let Some(by_key) = by_key.as_object() else {
                continue;
            };
            let entry = target_sigs
                .entry(signer.clone())
                .or_insert_with(|| Value::Object(Map::new()));
            let Some(entry) = entry.as_object_mut() else {
                continue;
            };
            for (key_id, sig) in by_key {
                entry.insert(key_id.clone(), sig.clone());
            }
        }
    }

    #[derive(Clone, Default)]
    pub(crate) struct MemoryHomeserver {
        pub state: Arc<Mutex<State>>,
    }

    impl MemoryHomeserver {
        fn reachable(&self) -> Result<std::sync::MutexGuard<'_, State>, ApiError> {
            let state = self.state.lock().unwrap();
            if state.down {
                return Err(ApiError::Unreachable("connection refused".into()));
            }
            Ok(state)
        }
    }

    impl MatrixApi for MemoryHomeserver {
        async fn upload_device_keys(
            &self,
            session: &Session,
            device_keys: Value,
        ) -> Result<(), ApiError> {
            let mut state = self.reachable()?;
            if device_keys["user_id"] != session.user_id.as_str()
                || device_keys["device_id"] != session.device_id.as_str()
            {
                return Err(ApiError::Status {
                    status: 400,
                    errcode: "M_INVALID_PARAM".into(),
                    error: "not this session's device".into(),
                });
            }
            state.uploads += 1;
            state.device_keys.insert(
                (session.user_id.clone(), session.device_id.clone()),
                device_keys,
            );
            Ok(())
        }

        async fn own_device_keys(&self, session: &Session) -> Result<Option<Value>, ApiError> {
            Ok(self
                .reachable()?
                .device_keys
                .get(&(session.user_id.clone(), session.device_id.clone()))
                .cloned())
        }

        async fn account_data(
            &self,
            session: &Session,
            event_type: &str,
        ) -> Result<Option<Value>, ApiError> {
            Ok(self
                .reachable()?
                .account_data
                .get(&(session.user_id.clone(), event_type.to_owned()))
                .cloned())
        }

        async fn set_account_data(
            &self,
            session: &Session,
            event_type: &str,
            content: Value,
        ) -> Result<(), ApiError> {
            self.reachable()?
                .account_data
                .insert((session.user_id.clone(), event_type.to_owned()), content);
            Ok(())
        }

        async fn query_keys(
            &self,
            session: &Session,
            user_ids: &[&str],
        ) -> Result<KeyQueryResponse, ApiError> {
            let state = self.reachable()?;
            let mut out = KeyQueryResponse::default();
            for &user_id in user_ids {
                let per_user: HashMap<String, Value> = state
                    .device_keys
                    .iter()
                    .filter(|((uid, _), _)| uid == user_id)
                    .map(|((_, did), val)| (did.clone(), val.clone()))
                    .collect();
                if !per_user.is_empty() {
                    out.device_keys.insert(user_id.to_owned(), per_user);
                }
                if let Some(key) = state.master_keys.get(user_id) {
                    out.master_keys.insert(user_id.to_owned(), key.clone());
                }
                if let Some(key) = state.self_signing_keys.get(user_id) {
                    out.self_signing_keys
                        .insert(user_id.to_owned(), key.clone());
                }
                // Homeservers only return user_signing_keys for the querying user.
                if user_id == session.user_id {
                    if let Some(key) = state.user_signing_keys.get(user_id) {
                        out.user_signing_keys
                            .insert(user_id.to_owned(), key.clone());
                    }
                }
            }
            Ok(out)
        }

        async fn upload_signatures(
            &self,
            _session: &Session,
            signed_keys: Value,
        ) -> Result<(), ApiError> {
            let mut state = self.reachable()?;
            let Some(by_user) = signed_keys.as_object() else {
                return Err(ApiError::Malformed("signed_keys is not an object".into()));
            };
            for (target_user, keys_obj) in by_user {
                let Some(keys_map) = keys_obj.as_object() else {
                    continue;
                };
                for (key_or_device, signed_obj) in keys_map {
                    if let Some(target) = state
                        .device_keys
                        .get_mut(&(target_user.clone(), key_or_device.clone()))
                    {
                        merge_signatures(target, signed_obj);
                    } else if let Some(target) = state.master_keys.get_mut(target_user) {
                        let key_id = format!("ed25519:{key_or_device}");
                        if target.get("keys").and_then(|k| k.get(&key_id)).is_some() {
                            merge_signatures(target, signed_obj);
                        }
                    }
                }
            }
            Ok(())
        }

        async fn profile_field(
            &self,
            _session: &Session,
            user_id: &str,
            field: &str,
        ) -> Result<Option<Value>, ApiError> {
            Ok(self
                .reachable()?
                .profile_fields
                .get(&(user_id.to_owned(), field.to_owned()))
                .cloned())
        }

        async fn profile(&self, _session: &Session, user_id: &str) -> Result<Profile, ApiError> {
            Ok(self
                .reachable()?
                .profiles
                .get(user_id)
                .cloned()
                .unwrap_or_default())
        }

        async fn set_profile_field(
            &self,
            session: &Session,
            field: &str,
            value: Value,
        ) -> Result<(), ApiError> {
            self.reachable()?
                .profile_fields
                .insert((session.user_id.clone(), field.to_owned()), value);
            Ok(())
        }

        async fn delete_profile_field(
            &self,
            session: &Session,
            field: &str,
        ) -> Result<(), ApiError> {
            self.reachable()?
                .profile_fields
                .remove(&(session.user_id.clone(), field.to_owned()));
            Ok(())
        }

        async fn joined_rooms(&self, session: &Session) -> Result<Vec<String>, ApiError> {
            let state = self.reachable()?;
            Ok(state
                .room_members
                .iter()
                .filter(|(_, members)| members.iter().any(|m| m == &session.user_id))
                .map(|(room_id, _)| room_id.clone())
                .collect())
        }

        async fn joined_members(
            &self,
            session: &Session,
            room_id: &str,
        ) -> Result<Vec<String>, ApiError> {
            let state = self.reachable()?;
            match state.room_members.get(room_id) {
                Some(members) if members.iter().any(|m| m == &session.user_id) => {
                    Ok(members.clone())
                }
                _ => Ok(Vec::new()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_ids_and_event_types_are_single_path_segments() {
        assert_eq!(path_segment("@alice:example.org"), "%40alice%3Aexample.org");
        assert_eq!(
            path_segment("org.tunaos.p2panda.identity"),
            "org.tunaos.p2panda.identity"
        );
        assert_eq!(path_segment("a/b c"), "a%2Fb%20c");
    }

    #[test]
    fn the_session_debug_output_hides_the_token() {
        let session = Session {
            homeserver_url: "https://matrix.example.org".into(),
            user_id: "@alice:example.org".into(),
            device_id: "TUNA".into(),
            token: Zeroizing::new("mat_secret".into()),
        };
        assert!(!format!("{session:?}").contains("mat_secret"));
    }

    #[test]
    fn not_found_is_recognised_by_status_or_errcode() {
        let by_status = ApiError::Status {
            status: 404,
            errcode: String::new(),
            error: String::new(),
        };
        let by_code = ApiError::Status {
            status: 400,
            errcode: "M_NOT_FOUND".into(),
            error: String::new(),
        };
        assert!(by_status.is_not_found() && by_code.is_not_found());
        assert!(!ApiError::Unreachable("x".into()).is_not_found());
    }
}
