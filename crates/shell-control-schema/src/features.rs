//! Named features: how a message, command or field is added without claiming
//! a protocol minor or an enum variant (ADR 0026).
//!
//! Each file in `src/features/` is one feature: its payload type and the
//! [`Feature`] impl that names and validates it. The build generates the
//! module list and [`FEATURES`]. Right after `Hello` each side sends its names
//! once per connection, in [`Message::Features`]. A payload travels as
//! [`Message::Feature`] or [`CommandKind::Feature`], and only to a peer that
//! listed its name.
//!
//! [`Message::Features`]: crate::Message::Features
//! [`Message::Feature`]: crate::Message::Feature
//! [`CommandKind::Feature`]: crate::CommandKind::Feature

use std::collections::BTreeSet;

use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::DecodeError;

include!(concat!(env!("OUT_DIR"), "/features.rs"));

/// The first minor whose peers know the envelope. An older one is sent none
/// of its three variants.
pub const FEATURES_MINOR: u16 = 105;

/// Names one [`Message::Features`](crate::Message::Features) lists at most.
pub const MAX_FEATURES: usize = 1024;
/// Longest feature name, in bytes.
pub const MAX_FEATURE_NAME_LEN: usize = 64;
/// Longest encoded payload, in bytes.
pub const MAX_FEATURE_BODY_LEN: usize = 512 * 1024;

const _: () = assert!(FEATURES.len() <= MAX_FEATURES);

/// One named feature's payload.
pub trait Feature: Serialize + DeserializeOwned {
    /// The name on the wire, which is also the file name.
    const NAME: &'static str;

    /// Whether the values are in range. Bound every string and collection
    /// here: [`encode`] and [`decode`] both check it.
    fn is_valid(&self) -> bool;
}

/// A feature's encoded payload. `Debug` shows its length only: it may hold
/// window titles or other private content.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeatureBody(Vec<u8>);

impl FeatureBody {
    /// Wrap bytes that [`encode`] did not make, such as a test's.
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    /// The encoded payload.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl std::fmt::Debug for FeatureBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FeatureBody({} bytes)", self.0.len())
    }
}

/// The names this build sends in its `Features`.
pub fn ours() -> Vec<String> {
    FEATURES.iter().map(|&name| name.to_owned()).collect()
}

fn invalid() -> DecodeError {
    DecodeError::Malformed(postcard::Error::DeserializeBadEncoding)
}

/// Encode `value`, refusing what the peer's [`decode`] would refuse.
pub fn encode<F: Feature>(value: &F) -> Result<FeatureBody, DecodeError> {
    if !value.is_valid() {
        return Err(invalid());
    }
    // Zeroed pages, touched only as far as the payload reaches.
    let mut buffer = vec![0; MAX_FEATURE_BODY_LEN];
    let used = match postcard::to_slice(value, &mut buffer) {
        Ok(used) => used.len(),
        Err(postcard::Error::SerializeBufferFull) => {
            // At least one byte over; the full length is not known.
            return Err(DecodeError::CollectionTooLong {
                len: MAX_FEATURE_BODY_LEN + 1,
                max: MAX_FEATURE_BODY_LEN,
            });
        }
        Err(error) => return Err(error.into()),
    };
    Ok(FeatureBody(buffer[..used].to_vec()))
}

/// Decode and validate the payload of a frame named `F::NAME`. Bytes after
/// the payload are an error: a shipped payload never grows.
pub fn decode<F: Feature>(body: &FeatureBody) -> Result<F, DecodeError> {
    let (value, rest) = postcard::take_from_bytes::<F>(&body.0)?;
    if !rest.is_empty() || !value.is_valid() {
        return Err(invalid());
    }
    Ok(value)
}

/// What the peer of one connection understands. Empty until its `Features`
/// arrives, and for good with a peer that never sends one. Start a new one
/// for a new connection; a resync `Hello` keeps it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PeerFeatures(BTreeSet<String>);

impl PeerFeatures {
    /// The names of a received `Features`.
    pub fn new(names: Vec<String>) -> Self {
        Self(names.into_iter().collect())
    }

    /// Whether the peer listed `F`.
    pub fn supports<F: Feature>(&self) -> bool {
        self.contains(F::NAME)
    }

    /// Whether the peer listed `name`.
    pub fn contains(&self, name: &str) -> bool {
        self.0.contains(name)
    }
}

/// Bounds of a `Features` list.
pub(crate) fn check_names(names: &[String]) -> Result<(), DecodeError> {
    if names.len() > MAX_FEATURES {
        return Err(DecodeError::CollectionTooLong {
            len: names.len(),
            max: MAX_FEATURES,
        });
    }
    names.iter().try_for_each(|name| check_name(name))
}

/// Bounds of a `Feature` message or command.
pub(crate) fn check_frame(name: &str, body: &FeatureBody) -> Result<(), DecodeError> {
    check_name(name)?;
    check_body(body)
}

fn check_name(name: &str) -> Result<(), DecodeError> {
    if name.len() > MAX_FEATURE_NAME_LEN {
        return Err(DecodeError::CollectionTooLong {
            len: name.len(),
            max: MAX_FEATURE_NAME_LEN,
        });
    }
    let valid = !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    valid.then_some(()).ok_or_else(invalid)
}

fn check_body(body: &FeatureBody) -> Result<(), DecodeError> {
    if body.0.len() > MAX_FEATURE_BODY_LEN {
        return Err(DecodeError::CollectionTooLong {
            len: body.0.len(),
            max: MAX_FEATURE_BODY_LEN,
        });
    }
    Ok(())
}
