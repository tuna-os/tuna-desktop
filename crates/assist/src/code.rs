use std::fmt;
use std::str::FromStr;

use rand::rngs::SysRng;
use rand::TryRng;
use zeroize::{Zeroize, Zeroizing};

/// Crockford base32: no I, L, O or U.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/// Ten characters of five bits: 50 bits.
const LEN: usize = 10;

/// The one-time code the host tells the helper.
///
/// There is no `Display` and no `==`: [`reveal`](Self::reveal) is the only way
/// to get the text, and nothing compares two codes. The handshake proves that
/// both sides hold the same one.
///
/// Boxed, so that moving a code leaves no copy behind: there is one buffer,
/// and it is wiped on drop.
pub struct InvitationCode(Box<[u8; LEN]>);

impl Drop for InvitationCode {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl InvitationCode {
    /// Draws a code from the operating system's secure random source.
    pub(crate) fn generate() -> Result<Self, RandomSourceError> {
        let mut code = Self(Box::new([0; LEN]));
        SysRng
            .try_fill_bytes(code.0.as_mut_slice())
            .map_err(|_| RandomSourceError)?;
        code.make_symbols();
        Ok(code)
    }

    /// Turns random bytes into characters, in place. 256 is a multiple of 32,
    /// so every character is equally likely.
    fn make_symbols(&mut self) {
        for byte in self.0.iter_mut() {
            *byte = ALPHABET[usize::from(*byte % 32)];
        }
    }

    /// The code as `XXXXX-XXXXX`, to show to the host. Never log it. The text
    /// is wiped on drop; a copy of it is the caller's to wipe.
    pub fn reveal(&self) -> Zeroizing<String> {
        // The full size at once: growing would leave an unwiped copy.
        let mut text = Zeroizing::new(String::with_capacity(LEN + 1));
        for (at, &symbol) in self.0.iter().enumerate() {
            if at == LEN / 2 {
                text.push('-');
            }
            text.push(char::from(symbol));
        }
        text
    }

    /// The ten canonical characters, without the hyphen: the PAKE password.
    pub(crate) fn password(&self) -> &[u8] {
        self.0.as_slice()
    }
}

/// Reads a code as a person types it: lower case, spaces and hyphens are
/// accepted, O is read as 0, and I and L as 1.
impl FromStr for InvitationCode {
    type Err = InvalidCode;

    fn from_str(text: &str) -> Result<Self, InvalidCode> {
        // A code from the start, so that a refused text is wiped too.
        let mut code = Self(Box::new([0; LEN]));
        let mut len = 0;
        for typed in text.chars().filter(|c| !matches!(c, ' ' | '-')) {
            let symbol = match typed.to_ascii_uppercase() {
                'O' => b'0',
                'I' | 'L' => b'1',
                other => u8::try_from(other).map_err(|_| InvalidCode)?,
            };
            if !ALPHABET.contains(&symbol) {
                return Err(InvalidCode);
            }
            *code.0.get_mut(len).ok_or(InvalidCode)? = symbol;
            len += 1;
        }
        if len == LEN {
            Ok(code)
        } else {
            Err(InvalidCode)
        }
    }
}

impl fmt::Debug for InvitationCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("InvitationCode(***)")
    }
}

/// The text is not an invitation code. It does not repeat the text, which may
/// be a mistyped live code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidCode;

impl fmt::Display for InvalidCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not a valid invitation code")
    }
}

impl std::error::Error for InvalidCode {}

/// The operating system gave no secure random bytes, so there is no code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RandomSourceError;

impl fmt::Display for RandomSourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the system's secure random source failed")
    }
}

impl std::error::Error for RandomSourceError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_invitation_code_is_ten_crockford_characters_in_two_groups() {
        for _ in 0..200 {
            let text = InvitationCode::generate().unwrap().reveal();
            let (left, right) = text.split_once('-').unwrap();
            assert_eq!((left.len(), right.len()), (5, 5));
            assert!((left.to_owned() + right)
                .chars()
                .all(|c| "0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(c)));
        }
    }

    #[test]
    fn every_invitation_code_character_is_equally_likely() {
        let mut seen = std::collections::BTreeMap::new();
        for byte in 0..=u8::MAX {
            let mut code = InvitationCode(Box::new([byte; LEN]));
            code.make_symbols();
            for &symbol in code.password() {
                *seen.entry(symbol).or_insert(0) += 1;
            }
        }
        assert_eq!(seen.len(), 32);
        assert!(seen.values().all(|&count| count == 8 * LEN));
    }

    #[test]
    fn two_invitation_codes_differ() {
        let first = InvitationCode::generate().unwrap();
        let second = InvitationCode::generate().unwrap();
        assert_ne!(first.password(), second.password());
    }

    #[test]
    fn a_typed_invitation_code_is_normalised() {
        for typed in [
            "01ABC-DEFGH",
            "01abcdefgh",
            " 01 abc - def gh ",
            "OIabc-defgh",
            "olABC-DEFGH",
        ] {
            let code: InvitationCode = typed.parse().unwrap();
            assert_eq!(code.reveal().as_str(), "01ABC-DEFGH", "{typed}");
            assert_eq!(code.password(), b"01ABCDEFGH", "{typed}");
        }
    }

    #[test]
    fn a_malformed_invitation_code_is_refused() {
        for typed in [
            "",
            "-----",
            "01ABC-DEFG",
            "01ABC-DEFGHJ",
            "01ABC-DEFGU",
            "01ABC_DEFGH",
            "01ABC-DEFG!",
            "01ABC-DEFG\n",
            "01ABC-DEFG\u{e9}",
            "01ABC-DEFG\u{ff10}",
        ] {
            assert_eq!(typed.parse::<InvitationCode>().err(), Some(InvalidCode));
        }
    }

    #[test]
    fn an_invitation_code_is_not_in_debug_output_or_errors() {
        let code: InvitationCode = "01ABC-DEFGH".parse().unwrap();
        assert_eq!(format!("{code:?}"), "InvitationCode(***)");
        let error = "01ABC-DEFGU".parse::<InvitationCode>().unwrap_err();
        assert!(!format!("{error} {error:?}").contains("ABC"));
    }
}
