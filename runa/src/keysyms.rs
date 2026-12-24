//! Key names, for the files shared with the GTK shell, whose own version of this file asks GDK.

use xkbcommon::xkb::{KEYSYM_NO_FLAGS, keysym_from_name, keysym_to_utf32, utf32_to_keysym};

/// The keysym of a key's name, a letter's in lower case.
pub fn from_name(name: &str) -> Option<u32> {
    let mut chars = name.chars();
    let key = match (chars.next(), chars.next()) {
        (Some(letter), None) => {
            keysym_from_name(&letter.to_lowercase().to_string(), KEYSYM_NO_FLAGS)
        }
        _ => keysym_from_name(name, KEYSYM_NO_FLAGS),
    };
    (key.raw() != 0).then_some(key.raw())
}

/// What a key types.
pub fn character(name: &str) -> Option<char> {
    let key = keysym_from_name(name, KEYSYM_NO_FLAGS);
    char::from_u32(keysym_to_utf32(key)).filter(|c| *c != '\0')
}

/// The keysym of what a key types.
pub fn of(character: char) -> u32 {
    utf32_to_keysym(u32::from(character)).raw()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_keys_and_characters() {
        assert_eq!(from_name("A"), Some(u32::from(b'a')));
        assert_eq!(from_name("XF86AudioMute"), Some(0x1008_ff12));
        assert_eq!(from_name("XF86Keyboard"), Some(0x1008_ffb3));
        assert_eq!(from_name("no such key"), None);
        assert_eq!(from_name(""), None);
        assert_eq!(character("question"), Some('?'));
        assert_eq!(character("F1"), None);
        assert_eq!(Some(of('?')), from_name("question"));
    }
}
