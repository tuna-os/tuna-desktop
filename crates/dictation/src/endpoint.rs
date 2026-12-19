//! Where dictated audio may go. Recorded speech is sent to a loopback
//! server unless the person has turned on `allow-remote`, whose wording
//! says the audio leaves this computer (COMMON rule: local by default).

use std::fmt;
use std::net::{IpAddr, Ipv6Addr};
use url::{Host, Url};

/// The transcription endpoint, relative to the configured base URL.
pub const TRANSCRIPTIONS_PATH: &str = "audio/transcriptions";

/// Why an endpoint was not used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Not a URL at all.
    Invalid(String),
    /// Only `http` and `https` are spoken.
    Scheme(String),
    /// The host is not this computer and `allow-remote` is off.
    Remote(String),
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::Invalid(endpoint) => write!(f, "“{endpoint}” is not a valid endpoint URL"),
            Refusal::Scheme(scheme) => write!(f, "the {scheme}: scheme is not supported"),
            Refusal::Remote(host) => write!(
                f,
                "{host} is not this computer; turn on “Allow sending audio off this computer” \
                 (allow-remote) to use it"
            ),
        }
    }
}

/// A checked endpoint: the full transcription URL and whether it stays on
/// this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub url: Url,
    pub loopback: bool,
}

/// Whether `host` names this computer: 127.0.0.0/8, ::1 (also as an
/// IPv4-mapped address), `localhost` and `*.localhost` (RFC 6761). The URL
/// parser has already canonicalised shorthand such as `127.1` or `0x7f.1`.
pub fn is_loopback(host: &Host<&str>) -> bool {
    match host {
        Host::Ipv4(ip) => ip.is_loopback(),
        Host::Ipv6(ip) => is_loopback_v6(ip),
        Host::Domain(name) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            name == "localhost" || name.ends_with(".localhost")
        }
    }
}

fn is_loopback_v6(ip: &Ipv6Addr) -> bool {
    ip.is_loopback()
        || ip
            .to_ipv4_mapped()
            .is_some_and(|v4| IpAddr::V4(v4).is_loopback())
}

/// The transcription URL for the configured base (`…/v1`), refused unless
/// it is loopback or `allow_remote` is set.
pub fn resolve(base: &str, allow_remote: bool) -> Result<Endpoint, Refusal> {
    let base = base.trim();
    let mut url = Url::parse(base).map_err(|_| Refusal::Invalid(base.to_owned()))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(Refusal::Scheme(url.scheme().to_owned()));
    }
    let host = url
        .host()
        .ok_or_else(|| Refusal::Invalid(base.to_owned()))?;
    let loopback = is_loopback(&host);
    if !loopback && !allow_remote {
        return Err(Refusal::Remote(host.to_string()));
    }
    // Credentials in the URL would be sent along; nothing here needs them.
    if !url.username().is_empty() || url.password().is_some() {
        return Err(Refusal::Invalid(base.to_owned()));
    }
    url.set_query(None);
    url.set_fragment(None);
    let path = format!("{}/{TRANSCRIPTIONS_PATH}", url.path().trim_end_matches('/'));
    url.set_path(&path);
    Ok(Endpoint { url, loopback })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_endpoint_is_local_and_gets_the_transcriptions_path() {
        let endpoint = resolve("http://127.0.0.1:8000/v1", false).unwrap();
        assert!(endpoint.loopback);
        assert_eq!(
            endpoint.url.as_str(),
            "http://127.0.0.1:8000/v1/audio/transcriptions"
        );
        // A trailing slash does not double up.
        let endpoint = resolve("http://localhost:8000/api/v1/", false).unwrap();
        assert_eq!(
            endpoint.url.as_str(),
            "http://localhost:8000/api/v1/audio/transcriptions"
        );
    }

    #[test]
    fn every_spelling_of_this_computer_is_loopback() {
        for base in [
            "http://127.0.0.1/v1",
            "http://127.1/v1",
            "http://127.255.0.9:9/v1",
            "http://0x7f.1/v1",
            "http://2130706433/v1",
            "http://[::1]:8000/v1",
            "http://[::ffff:127.0.0.1]/v1",
            "http://localhost/v1",
            "http://LOCALHOST./v1",
            "http://whisper.localhost:8080/v1",
            "https://localhost/v1",
        ] {
            assert!(resolve(base, false).is_ok_and(|e| e.loopback), "{base}");
        }
    }

    #[test]
    fn remote_endpoints_are_refused_without_allow_remote() {
        for base in [
            "https://api.openai.com/v1",
            "http://192.168.1.20:8000/v1",
            "http://10.0.0.1/v1",
            "http://0.0.0.0:8000/v1",
            "http://[::]/v1",
            "http://[fe80::1]/v1",
            "http://localhost.example.com/v1",
            "http://mylocalhost/v1",
            "http://127.0.0.1.nip.io/v1",
            "https://lemonade.example.ts.net/v1",
        ] {
            assert!(
                matches!(resolve(base, false), Err(Refusal::Remote(_))),
                "{base}"
            );
            let allowed = resolve(base, true).unwrap();
            assert!(!allowed.loopback, "{base}");
        }
    }

    #[test]
    fn the_refusal_says_audio_would_leave_this_computer() {
        let refusal = resolve("https://api.openai.com/v1", false).unwrap_err();
        let text = refusal.to_string();
        assert!(text.contains("api.openai.com"), "{text}");
        assert!(text.contains("off this computer"), "{text}");
    }

    #[test]
    fn other_schemes_bad_urls_and_credentials_are_refused_even_when_remote_is_allowed() {
        for allow_remote in [false, true] {
            assert!(matches!(
                resolve("file:///tmp/sock", allow_remote),
                Err(Refusal::Scheme(_))
            ));
            assert!(matches!(
                resolve("unix:/run/whisper.sock", allow_remote),
                Err(Refusal::Scheme(_))
            ));
            assert!(matches!(
                resolve("", allow_remote),
                Err(Refusal::Invalid(_))
            ));
            assert!(matches!(
                resolve("127.0.0.1:8000/v1", allow_remote),
                Err(Refusal::Scheme(_) | Refusal::Invalid(_))
            ));
            assert!(matches!(
                resolve("http://user:secret@localhost/v1", allow_remote),
                Err(Refusal::Invalid(_))
            ));
        }
        // A remote host is judged before anything else is said about it.
        assert!(matches!(
            resolve("http://user@example.com/v1", false),
            Err(Refusal::Remote(_))
        ));
    }

    #[test]
    fn query_and_fragment_are_dropped() {
        let endpoint = resolve("http://localhost:8000/v1?x=1#y", false).unwrap();
        assert_eq!(
            endpoint.url.as_str(),
            "http://localhost:8000/v1/audio/transcriptions"
        );
    }
}
