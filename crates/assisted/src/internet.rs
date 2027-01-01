//! What a person would set and paste for attended help over the internet (ADR
//! 0037, delivery step 2): the invitation text and the relay setting.
//!
//! Only values: nothing here opens a connection, looks up a name or stores
//! anything. Only `internet_path`, which is compiled only for tests, reads them.
//! Internet use is not built.

use std::fmt;
use std::str::FromStr;

use iroh::{EndpointId, RelayUrl};
use tuna_assist::InvitationCode;
use url::Url;
use zeroize::Zeroizing;

/// Crockford base32, as the code uses.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const VERSION: u8 = 1;
/// The version, the endpoint key and the invitation identifier.
const PUBLIC_LEN: usize = 1 + 32 + 16;
/// Their characters. The last one has three spare bits, which are zero.
const PUBLIC_CHARS: usize = (PUBLIC_LEN * 8).div_ceil(5);
/// The code's characters, without its hyphen.
const CODE_CHARS: usize = 10;
/// The length of the text of an [`InternetInvitation`].
pub const INVITATION_TEXT_LEN: usize = PUBLIC_CHARS + CODE_CHARS;

/// An invitation to one host over the internet, as one pasteable string. It
/// names no relay: the helper uses the one of their own [`RelaySetting`].
///
/// Whoever reads the whole text can claim the invitation.
#[derive(Debug)]
pub struct InternetInvitation {
    host: EndpointId,
    id: [u8; 16],
    code: InvitationCode,
}

impl InternetInvitation {
    /// `id` is [`tuna_assist::Invitation::id`] of the invitation of `code`.
    pub fn new(host: EndpointId, id: [u8; 16], code: InvitationCode) -> Self {
        Self { host, id, code }
    }

    /// The host's endpoint key.
    pub fn host(&self) -> EndpointId {
        self.host
    }

    /// The invitation identifier.
    pub fn id(&self) -> [u8; 16] {
        self.id
    }

    /// The host's key, the identifier and the code, which a run takes.
    #[cfg(test)] // Only the internet_path tests use it, until step 4 calls it.
    pub(crate) fn into_parts(self) -> (EndpointId, [u8; 16], InvitationCode) {
        (self.host, self.id, self.code)
    }

    /// The one-time code.
    pub fn code(&self) -> &InvitationCode {
        &self.code
    }

    /// The text to send to the helper. It holds the code: never log it. It is
    /// wiped on drop; a copy of it is the caller's to wipe.
    pub fn encode(&self) -> Zeroizing<String> {
        let mut bytes = [0; PUBLIC_LEN];
        bytes[0] = VERSION;
        bytes[1..33].copy_from_slice(self.host.as_bytes());
        bytes[33..].copy_from_slice(&self.id);
        // The full size at once: growing would leave an unwiped copy.
        let mut text = Zeroizing::new(String::with_capacity(INVITATION_TEXT_LEN));
        let (mut bits, mut held) = (0u32, 0);
        for byte in bytes {
            bits = (bits << 8 | u32::from(byte)) & 0xfff;
            held += 8;
            while held >= 5 {
                held -= 5;
                text.push(char::from(ALPHABET[(bits >> held) as usize & 31]));
            }
        }
        text.push(char::from(ALPHABET[(bits << (5 - held)) as usize & 31]));
        text.extend(self.code.reveal().chars().filter(|&c| c != '-'));
        text
    }
}

fn value(symbol: u8) -> Option<u8> {
    let symbol = symbol.to_ascii_uppercase();
    (0..)
        .zip(ALPHABET)
        .find_map(|(value, &known)| (known == symbol).then_some(value))
}

/// Reads a pasted text. Lower case and surrounding whitespace are accepted;
/// the letters a typed code may stand in for digits (O, I, L) are not.
impl FromStr for InternetInvitation {
    type Err = InvalidInvitation;

    fn from_str(text: &str) -> Result<Self, InvalidInvitation> {
        use InvalidInvitation::{Characters, Code, Key, Length, Version};

        let text = text.trim();
        if !text.is_ascii() {
            return Err(Characters);
        }
        // The version first, so that a later, longer format is named as such.
        let [first, second, ..] = *text.as_bytes() else {
            return Err(Length);
        };
        let (first, second) = value(first).zip(value(second)).ok_or(Characters)?;
        if first << 3 | second >> 2 != VERSION {
            return Err(Version);
        }
        if text.len() != INVITATION_TEXT_LEN {
            return Err(Length);
        }
        let (public, code) = text.split_at(PUBLIC_CHARS);

        let mut bytes = [0; PUBLIC_LEN];
        let (mut bits, mut held, mut at) = (0u32, 0, 0);
        for symbol in public.bytes() {
            bits = (bits << 5 | u32::from(value(symbol).ok_or(Characters)?)) & 0xfff;
            held += 5;
            if held >= 8 {
                held -= 8;
                bytes[at] = (bits >> held) as u8;
                at += 1;
            }
        }
        if bits & ((1 << held) - 1) != 0 {
            return Err(Characters);
        }

        let mut key = [0; 32];
        key.copy_from_slice(&bytes[1..33]);
        let mut id = [0; 16];
        id.copy_from_slice(&bytes[33..]);
        let host = EndpointId::from_bytes(&key).map_err(|_| Key)?;
        // A typed code may hold spaces, hyphens and aliases; this text may not.
        if !code.bytes().all(|symbol| value(symbol).is_some()) {
            return Err(Code);
        }
        let code = code.parse().map_err(|_| Code)?;
        Ok(Self { host, id, code })
    }
}

/// Why a text is not an internet invitation. It does not repeat the text,
/// which may hold a live code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidInvitation {
    /// A character that the format does not use there.
    Characters,
    /// A version this build does not know.
    Version,
    /// Too short or too long.
    Length,
    /// The host's key is no key.
    Key,
    /// The code is no invitation code.
    Code,
}

impl fmt::Display for InvalidInvitation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Characters => "the invitation holds characters it cannot have",
            Self::Version => "the invitation is of an unknown version",
            Self::Length => "the invitation is too short or too long",
            Self::Key => "the invitation's host key is not valid",
            Self::Code => "the invitation's code is not valid",
        })
    }
}

impl std::error::Error for InvalidInvitation {}

/// The relay for internet help. TunaOS ships none: the default is unset.
#[derive(Debug, Default)]
pub enum RelaySetting {
    /// Help stays on the LAN.
    #[default]
    Unset,
    /// The one relay the person chose.
    Relay(Relay),
}

/// An `https` relay and the access token it asks for, if any.
pub struct Relay {
    url: RelayUrl,
    token: Option<Zeroizing<String>>,
}

impl Relay {
    /// The relay's URL. Its path or query may hold a secret: never log it,
    /// and do not print it with `Debug` or `Display`.
    pub fn url(&self) -> &RelayUrl {
        &self.url
    }

    /// The access token. Never log it.
    pub fn token(&self) -> Option<&str> {
        self.token.as_ref().map(|token| token.as_str())
    }
}

/// Only the origin of the URL: a path or query may hold a secret too.
impl fmt::Debug for Relay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Relay")
            .field("origin", &self.url.origin().ascii_serialization())
            .field("token", &self.token.as_ref().map(|_| "***"))
            .finish()
    }
}

impl RelaySetting {
    /// Reads the two settings as text. An empty one is unset, and surrounding
    /// whitespace is dropped. Only `https` is taken, with no exception. The
    /// token must be visible ASCII throughout.
    pub fn from_text(url: &str, token: &str) -> Result<Self, InvalidRelay> {
        use InvalidRelay::{
            Credentials, Malformed, MissingHost, NotHttps, Token, TokenWithoutRelay,
        };

        let (url, token) = (url.trim(), token.trim());
        if url.is_empty() {
            return match token {
                "" => Ok(Self::Unset),
                _ => Err(TokenWithoutRelay),
            };
        }
        // The URL parser drops tabs and newlines, and makes a host out of the
        // path of `https:///path`, so both are looked for in the text.
        if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(Malformed);
        }
        let (scheme, rest) = url.split_once(':').ok_or(Malformed)?;
        if !scheme.eq_ignore_ascii_case("https") {
            return Err(NotHttps);
        }
        let authority = rest.strip_prefix("//").ok_or(MissingHost)?;
        let authority = authority.split(['/', '\\', '?', '#']).next().unwrap_or("");
        // Any `@`, even with no name before it: the parser drops an empty one.
        if authority.contains('@') {
            return Err(Credentials);
        }
        // `:port` alone names no host.
        if authority.is_empty() || authority.starts_with(':') {
            return Err(MissingHost);
        }
        let mut url: Url = url.parse().map_err(|_| Malformed)?;
        if url.port() == Some(0) {
            return Err(Malformed);
        }
        // iroh adds a missing trailing slash itself, and logs the whole URL
        // when it does, path and query included. Added here, it has nothing
        // to log.
        if !url.path().ends_with('/') {
            let path = format!("{}/", url.path());
            url.set_path(&path);
        }
        // It goes out in an HTTP header.
        if !token.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(Token);
        }
        let url = RelayUrl::from(url);
        let token = (!token.is_empty()).then(|| Zeroizing::new(token.to_owned()));
        Ok(Self::Relay(Relay { url, token }))
    }

    /// The chosen relay.
    pub fn relay(&self) -> Option<&Relay> {
        match self {
            Self::Unset => None,
            Self::Relay(relay) => Some(relay),
        }
    }

    /// With no relay there is no internet help.
    pub fn is_lan_only(&self) -> bool {
        self.relay().is_none()
    }
}

/// Why a relay setting is refused. It repeats neither the URL nor the token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidRelay {
    /// Not a URL.
    Malformed,
    /// A scheme other than `https`.
    NotHttps,
    /// No host.
    MissingHost,
    /// A user name or password in the URL.
    Credentials,
    /// A token and no relay URL.
    TokenWithoutRelay,
    /// A token that cannot be sent: not visible ASCII throughout.
    Token,
}

impl fmt::Display for InvalidRelay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Malformed => "the relay URL is not valid",
            Self::NotHttps => "the relay URL must start with https://",
            Self::MissingHost => "the relay URL names no host",
            Self::Credentials => "the relay URL must not hold a user name or password",
            Self::TokenWithoutRelay => "there is an access token but no relay URL",
            Self::Token => "the access token holds a space or a character it cannot have",
        })
    }
}

impl std::error::Error for InvalidRelay {}
