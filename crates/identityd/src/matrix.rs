//! The few Matrix client-server API calls the identity device makes, with
//! the identity device's access token from Online Accounts:
//!
//! - `POST /_matrix/client/v3/keys/upload`: the device's keys, once;
//! - `POST /_matrix/client/v3/keys/query`: whether the homeserver already
//!   publishes keys for the device, and which;
//! - `GET`/`PUT /_matrix/client/v3/user/{userId}/account_data/{type}`: the
//!   secret storage (4S) key descriptions and the backed-up p2panda key.
//!
//! [`MatrixApi`] is the seam: [`HttpApi`] talks to the homeserver, and the
//! tests use an in-memory homeserver.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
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
    //! An in-memory homeserver: device keys and global account data per
    //! user, shared by every session that signs in to it.

    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use super::*;

    #[derive(Default)]
    pub(crate) struct State {
        /// (user ID, device ID) -> the device's uploaded `device_keys`.
        pub device_keys: HashMap<(String, String), Value>,
        /// (user ID, event type) -> content.
        pub account_data: HashMap<(String, String), Value>,
        pub uploads: usize,
        /// Every call fails as if the homeserver were down.
        pub down: bool,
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
