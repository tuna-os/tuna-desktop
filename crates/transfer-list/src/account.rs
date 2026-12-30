//! An online account: its provider, server and address. Signing in stays the
//! provider's own flow.

use serde::{Deserialize, Serialize};
use url::{Host, Url};

use crate::{short, Why};

/// The providers of this version, named as GNOME Online Accounts names them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Provider {
    #[serde(rename = "google")]
    Google,
    #[serde(rename = "ms_graph")]
    Microsoft365,
    #[serde(rename = "owncloud")]
    Nextcloud,
    #[serde(rename = "matrix")]
    Matrix,
}

impl Provider {
    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "google" => Self::Google,
            "ms_graph" => Self::Microsoft365,
            "owncloud" => Self::Nextcloud,
            "matrix" => Self::Matrix,
            _ => return None,
        })
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Google => "Google",
            Self::Microsoft365 => "Microsoft 365",
            Self::Nextcloud => "Nextcloud",
            Self::Matrix => "Matrix",
        }
    }

    fn has_server(self) -> bool {
        matches!(self, Self::Nextcloud | Self::Matrix)
    }

    /// Nextcloud may be installed below the root of its host.
    fn has_path(self) -> bool {
        self == Self::Nextcloud
    }
}

/// An account's server: `https`, a host, and at most a port and a path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(into = "String")]
pub struct Server {
    /// In ASCII: an internationalised name in its `xn--` form.
    host: String,
    port: Option<u16>,
    /// Empty, or starting with `/`.
    path: String,
}

impl From<Server> for String {
    fn from(server: Server) -> Self {
        server.address()
    }
}

impl Server {
    pub fn new(text: &str, path_allowed: bool) -> Result<Self, Why> {
        short(text)?;
        let rest = text.strip_prefix("https://").ok_or(Why::NotHttps)?;
        // Before the URL parser, which forgives and repairs much of this.
        if rest.contains('@') {
            return Err(Why::ServerCredentials);
        }
        if rest.contains(['?', '#']) {
            return Err(Why::ServerQuery);
        }
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        if authority.contains(|c: char| {
            c.is_control()
                || c.is_whitespace()
                || (c.is_ascii()
                    && !c.is_ascii_alphanumeric()
                    && !matches!(c, '.' | '-' | ':' | '[' | ']'))
        }) {
            return Err(Why::Server);
        }
        let path = path.trim_end_matches('/');
        if !path.is_empty() && !(path_allowed && is_plain_path(path)) {
            return Err(Why::ServerPath);
        }
        let url = Url::parse(&format!("https://{authority}/")).map_err(|_| Why::Server)?;
        let host = match url.host().ok_or(Why::Server)? {
            Host::Domain(name) if !name.ends_with('.') => name.to_owned(),
            Host::Domain(_) => return Err(Why::Server),
            // Only as it is usually written: `0x7f.1` is 127.0.0.1 too.
            Host::Ipv4(ip) if authority.split(':').next() == Some(&ip.to_string()) => {
                ip.to_string()
            }
            Host::Ipv4(_) => return Err(Why::Server),
            Host::Ipv6(ip) => format!("[{ip}]"),
        };
        if url.port() == Some(0) {
            return Err(Why::Server);
        }
        Ok(Self {
            host,
            port: url.port(),
            path: path.to_owned(),
        })
    }

    /// The host a connection goes to, in ASCII.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// An internationalised host as it is meant to be read. It can look like
    /// another name: show it only beside [`Self::host`].
    pub fn unicode_host(&self) -> Option<String> {
        let (name, valid) = idna::domain_to_unicode(&self.host);
        (valid.is_ok() && name != self.host).then_some(name)
    }

    /// The whole address, in ASCII.
    pub fn address(&self) -> String {
        let port = self.port.map(|port| format!(":{port}")).unwrap_or_default();
        format!("https://{}{port}{}", self.host, self.path)
    }
}

/// Plain names between single slashes: nothing encoded, and no `.` or `..`.
fn is_plain_path(path: &str) -> bool {
    path.split('/').skip(1).all(|part| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~'))
    })
}

/// An account to sign in to. The server is left out where the provider has
/// none of its own, or where the old computer could not name it safely.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Account {
    provider: Provider,
    #[serde(skip_serializing_if = "Option::is_none")]
    server: Option<Server>,
    address: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawAccount {
    provider: String,
    #[serde(default)]
    server: Option<String>,
    address: String,
}

impl RawAccount {
    pub(crate) fn check(&self) -> Result<Account, Why> {
        Account::new(&self.provider, self.server.as_deref(), &self.address)
    }
}

impl Account {
    pub fn new(provider: &str, server: Option<&str>, address: &str) -> Result<Self, Why> {
        let provider = Provider::from_name(provider).ok_or(Why::Provider)?;
        if server.is_some() && !provider.has_server() {
            return Err(Why::ServerNotUsed);
        }
        let server = server
            .map(|server| Server::new(server, provider.has_path()))
            .transpose()?;
        short(address)?;
        let valid = match provider {
            Provider::Google | Provider::Microsoft365 => is_email(address),
            Provider::Nextcloud => is_user_name(address),
            Provider::Matrix => is_matrix_id(address),
        };
        if !valid {
            return Err(Why::Address);
        }
        Ok(Self {
            provider,
            server,
            address: address.to_owned(),
        })
    }

    pub fn provider(&self) -> Provider {
        self.provider
    }

    pub fn server(&self) -> Option<&Server> {
        self.server.as_ref()
    }

    pub fn address(&self) -> &str {
        &self.address
    }
}

fn is_ascii_host(text: &str) -> bool {
    text.contains('.')
        && text.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
}

fn is_email(text: &str) -> bool {
    text.split_once('@').is_some_and(|(local, domain)| {
        !local.is_empty()
            && !local.starts_with('-')
            && local
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "!#$&'*+-/=?^_`{|}~.".contains(c))
            && is_ascii_host(domain)
    })
}

/// A Nextcloud login: a name in any script, or an email address. Letters and
/// digits only beside a few marks, so no control, format or direction
/// character.
fn is_user_name(text: &str) -> bool {
    !text.is_empty()
        && !text.starts_with(['-', ' '])
        && !text.ends_with(' ')
        && text
            .chars()
            .all(|c| (c.is_alphanumeric() && !is_invisible(c)) || " _.@-'+".contains(c))
}

/// Unicode's Default_Ignorable_Code_Point: drawn as nothing, or as a blank.
/// Some, the Hangul fillers, are letters.
fn is_invisible(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}'..='\u{1160}' | '\u{17b4}'..='\u{17b5}'
        | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}'
        | '\u{ffa0}' | '\u{fff0}'..='\u{fff8}' | '\u{1bca0}'..='\u{1bca3}'
        | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
}

/// `@name:server`, with the characters Matrix allows in new names.
fn is_matrix_id(text: &str) -> bool {
    let Some((name, server)) = text.strip_prefix('@').and_then(|t| t.split_once(':')) else {
        return false;
    };
    let (host, port) = match server.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (server, None),
    };
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._=-/+".contains(c))
        && is_ascii_host(host)
        && port.is_none_or(|port| {
            port.chars().all(|c| c.is_ascii_digit()) && port.parse::<u16>().is_ok_and(|p| p != 0)
        })
}
