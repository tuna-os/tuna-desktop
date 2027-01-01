//! A password or other secret the user asked for in the shell, put on the
//! clipboard without a focused window: an extension that reads a password
//! manager gets it after the overview has closed.
//!
//! The compositor owns the selection, marks it as a secret, keeps it out of
//! the clipboard history and empties the clipboard after `clear_after_secs`
//! or when the session locks, unless something else was copied since.

use serde::{Deserialize, Serialize};

use crate::Secret;

/// Longest text, in bytes.
pub const MAX_SECRET_LEN: usize = 16 * 1024;
/// The longest it may stay.
pub const MAX_CLEAR_AFTER_SECS: u32 = 300;

/// Shipped, so another property is another feature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretClipboard {
    pub text: Secret,
    pub clear_after_secs: u32,
}

impl crate::Feature for SecretClipboard {
    const NAME: &'static str = "secret_clipboard";

    fn is_valid(&self) -> bool {
        (1..=MAX_SECRET_LEN).contains(&self.text.0.len())
            && (1..=MAX_CLEAR_AFTER_SECS).contains(&self.clear_after_secs)
    }
}

#[cfg(test)]
mod tests {
    use super::{SecretClipboard, MAX_CLEAR_AFTER_SECS, MAX_SECRET_LEN};
    use crate::features::{decode, encode};
    use crate::Secret;

    fn secret(len: usize, clear_after_secs: u32) -> SecretClipboard {
        SecretClipboard {
            text: Secret("x".repeat(len)),
            clear_after_secs,
        }
    }

    #[test]
    fn a_secret_round_trips_within_its_bounds_and_prints_without_its_text() {
        for value in [secret(1, 1), secret(MAX_SECRET_LEN, MAX_CLEAR_AFTER_SECS)] {
            let body = encode(&value).unwrap();
            assert_eq!(decode::<SecretClipboard>(&body), Ok(value));
        }
        for bad in [
            secret(0, 1),
            secret(MAX_SECRET_LEN + 1, 1),
            secret(1, 0),
            secret(1, MAX_CLEAR_AFTER_SECS + 1),
        ] {
            assert!(encode(&bad).is_err());
        }
        assert!(!format!("{:?}", secret(8, 1)).contains("xxx"));
    }
}
