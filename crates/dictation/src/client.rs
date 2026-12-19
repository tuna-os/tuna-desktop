//! The blocking HTTP request (run on a GIO blocking thread).

use crate::endpoint::Endpoint;
use crate::transcription::{parse_response, Failure, Request};
use std::sync::Arc;
use std::time::Duration;

/// A dead or slow server never holds dictation longer than this.
const TIMEOUT: Duration = Duration::from_secs(120);
/// The largest answer read.
const MAX_ANSWER: u64 = 1024 * 1024;

fn agent(endpoint: &Endpoint) -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .build();
    let mut config = ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .http_status_as_error(false)
        // A redirect could lead off this computer after the locality check.
        .max_redirects(0)
        .tls_config(tls)
        .user_agent(concat!("tuna-dictation/", env!("CARGO_PKG_VERSION")));
    if endpoint.loopback {
        // A loopback endpoint is reached directly, never through a proxy
        // from the environment (which may be another computer).
        config = config.proxy(None);
    }
    ureq::Agent::new_with_config(config.build())
}

/// Send `audio` and return the transcription.
pub fn transcribe(endpoint: &Endpoint, request: &Request<'_>) -> Result<String, Failure> {
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let form = request.multipart(seed);
    let mut response = agent(endpoint)
        .post(endpoint.url.as_str())
        .header("Content-Type", &form.content_type)
        .header("Accept", "application/json")
        .send(&form.body[..])
        .map_err(|e| Failure::Transport(e.to_string()))?;
    let status = response.status().as_u16();
    let body = response
        .body_mut()
        .with_config()
        .limit(MAX_ANSWER)
        .read_to_string()
        .map_err(|e| Failure::Transport(e.to_string()))?;
    parse_response(status, &body)
}
