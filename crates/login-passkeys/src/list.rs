//! The list's text. `pam_u2f` reads one line for each user,
//! `user:key:key:…`, each key being `handle,public key,type,options`. A
//! comment line before it gives each key its name and the day it was added:
//!
//! ```text
//! #name ada 2027-01-01 <handle> Blue key
//! ada:<handle>,<public key>,es256,+presence+pin
//! ```

use std::fmt;

/// `pam_u2f` takes at most 24 for a user.
pub const MAX_KEYS: usize = 16;
/// Longest name of a key, in characters.
pub const MAX_NAME: usize = 64;
/// Longer than any key's line from `pamu2fcfg`.
const MAX_CREDENTIAL: usize = 4096;
const NAME: &str = "#name ";

/// Why the list is not changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Not what `pamu2fcfg` prints for a key that checks its PIN and a touch.
    Credential,
    Name,
    User,
    TooMany,
    Duplicate,
    Missing,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Credential => "this is not a security key that asks for its PIN and a touch",
            Self::Name => "a key needs a name of 1 to 64 characters",
            Self::User => "this user cannot have a passkey",
            Self::TooMany => "there are 16 passkeys already",
            Self::Duplicate => "this passkey was added before",
            Self::Missing => "there is no such passkey",
        })
    }
}

/// One key as `pam_u2f` stores it. It holds no secret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Credential {
    handle: String,
    public: String,
}

fn base64(text: &str) -> bool {
    let body = text.trim_end_matches('=');
    !body.is_empty()
        && text.len() - body.len() <= 2
        && body
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'+' || c == b'/')
}

impl Credential {
    /// What `pamu2fcfg -n -N` prints: an optional `:`, then the key. Only an
    /// ES256 key whose PIN and touch are both checked is taken.
    pub fn parse(text: &str) -> Result<Self, Refused> {
        let text = text.trim();
        let text = text.strip_prefix(':').unwrap_or(text);
        let parts: Vec<_> = text.split(',').collect();
        match parts[..] {
            [handle, public, "es256", "+presence+pin"]
                if text.len() <= MAX_CREDENTIAL && base64(handle) && base64(public) =>
            {
                Ok(Self {
                    handle: handle.to_owned(),
                    public: public.to_owned(),
                })
            }
            _ => Err(Refused::Credential),
        }
    }

    fn line(&self) -> String {
        format!("{},{},es256,+presence+pin", self.handle, self.public)
    }
}

/// One key of a user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    pub name: String,
    /// `2027-01-01`, or empty.
    pub added: String,
    /// As in the list, so that nothing of a line written by hand is lost.
    text: String,
}

impl Key {
    /// What tells it from the user's others.
    pub fn handle(&self) -> &str {
        self.text.split(',').next().unwrap_or_default()
    }
}

/// The list. What belongs to other users stays as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct List {
    lines: Vec<String>,
}

fn user_of(line: &str) -> Option<&str> {
    if let Some(rest) = line.strip_prefix(NAME) {
        return rest.split(' ').next();
    }
    if line.starts_with('#') {
        return None;
    }
    line.split_once(':').map(|(user, _)| user)
}

fn valid_user(user: &str) -> bool {
    !user.is_empty()
        && user.len() <= 256
        && !user.starts_with('#')
        && !user.contains([':', '/'])
        && !user.contains(|c: char| c.is_whitespace() || c.is_control())
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.trim() == name
        && name.chars().count() <= MAX_NAME
        && !name.contains(char::is_control)
}

impl List {
    pub fn parse(text: &str) -> Self {
        Self {
            lines: text.lines().map(str::to_owned).collect(),
        }
    }

    /// The keys of `user`. As in `pam_u2f`, a user's last line counts.
    pub fn keys(&self, user: &str) -> Vec<Key> {
        if !valid_user(user) {
            return Vec::new();
        }
        let Some(keys) = self
            .lines
            .iter()
            .rev()
            .filter(|line| !line.starts_with('#'))
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| *name == user)
            .map(|(_, keys)| keys)
        else {
            return Vec::new();
        };
        keys.split(':')
            .filter(|key| {
                let mut parts = key.split(',');
                let mut filled = || parts.next().is_some_and(|part| !part.trim().is_empty());
                filled() && filled()
            })
            .map(|key| {
                let mut found = Key {
                    name: String::new(),
                    added: String::new(),
                    text: key.to_owned(),
                };
                let named = self.lines.iter().find_map(|line| {
                    let mut parts = line.strip_prefix(NAME)?.splitn(4, ' ');
                    let (who, added) = (parts.next()?, parts.next()?);
                    let (handle, name) = (parts.next()?, parts.next()?);
                    (who == user && handle == found.handle()).then_some((added, name))
                });
                if let Some((added, name)) = named {
                    found.added = added.to_owned();
                    found.name = name.to_owned();
                }
                found
            })
            .collect()
    }

    pub fn add(
        &mut self,
        user: &str,
        name: &str,
        added: &str,
        credential: &Credential,
    ) -> Result<(), Refused> {
        if !valid_user(user) {
            return Err(Refused::User);
        }
        if !valid_name(name) {
            return Err(Refused::Name);
        }
        let mut keys = self.keys(user);
        if keys.iter().any(|key| key.handle() == credential.handle) {
            return Err(Refused::Duplicate);
        }
        if keys.len() >= MAX_KEYS {
            return Err(Refused::TooMany);
        }
        keys.push(Key {
            name: name.to_owned(),
            added: added.to_owned(),
            text: credential.line(),
        });
        self.set(user, &keys);
        Ok(())
    }

    /// Removes the key with that handle.
    pub fn remove(&mut self, user: &str, handle: &str) -> Result<(), Refused> {
        let mut keys = self.keys(user);
        let before = keys.len();
        keys.retain(|key| key.handle() != handle);
        if keys.len() == before {
            return Err(Refused::Missing);
        }
        self.set(user, &keys);
        Ok(())
    }

    /// Removes every key of `user`. Whether there was anything of theirs.
    pub fn forget(&mut self, user: &str) -> bool {
        let before = self.lines.len();
        self.lines.retain(|line| user_of(line) != Some(user));
        self.lines.len() != before
    }

    fn set(&mut self, user: &str, keys: &[Key]) {
        self.forget(user);
        if keys.is_empty() {
            return;
        }
        for key in keys.iter().filter(|key| !key.name.is_empty()) {
            let (added, name) = (&key.added, &key.name);
            let handle = key.handle();
            self.lines
                .push(format!("{NAME}{user} {added} {handle} {name}"));
        }
        let keys: Vec<_> = keys.iter().map(|key| key.text.as_str()).collect();
        self.lines.push(format!("{user}:{}", keys.join(":")));
    }
}

impl fmt::Display for List {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.lines.iter().try_for_each(|line| writeln!(f, "{line}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: &str = "2027-01-01";

    fn credential(handle: &str) -> Credential {
        Credential::parse(&format!(":{handle},a2V5,es256,+presence+pin\n")).unwrap()
    }

    #[test]
    fn keys_are_added_named_and_removed_beside_other_users() {
        let others = "# by hand\nbob:eA==,a2V5,es256,+presence+pin\n";
        let mut list = List::parse(others);
        list.add("ada", "Blue key", DAY, &credential("Zmlyc3Q="))
            .unwrap();
        list.add("ada", "Käse: 2, grün", DAY, &credential("c2Vjb25k"))
            .unwrap();
        // As it is read again.
        let mut list = List::parse(&list.to_string());
        let text = list.to_string();
        assert!(text.starts_with(others), "{text}");
        assert!(text.ends_with(
            "\nada:Zmlyc3Q=,a2V5,es256,+presence+pin:c2Vjb25k,a2V5,es256,+presence+pin\n"
        ));
        let keys = list.keys("ada");
        let named: Vec<_> = keys
            .iter()
            .map(|key| (key.handle(), key.name.as_str(), key.added.as_str()))
            .collect();
        assert_eq!(
            named,
            [
                ("Zmlyc3Q=", "Blue key", DAY),
                ("c2Vjb25k", "Käse: 2, grün", DAY)
            ]
        );
        list.remove("ada", "Zmlyc3Q=").unwrap();
        assert_eq!(list.keys("ada"), keys[1..]);
        assert_eq!(list.remove("ada", "Zmlyc3Q="), Err(Refused::Missing));
        assert_eq!(list.remove("bob", "c2Vjb25k"), Err(Refused::Missing));
        list.remove("ada", "c2Vjb25k").unwrap();
        assert_eq!(list.to_string(), others, "nothing of hers is left");
    }

    #[test]
    fn a_deleted_user_leaves_nothing_for_the_next_of_that_name() {
        let mut list = List::default();
        for user in ["ada", "ada2"] {
            list.add(user, "Key", DAY, &credential("Zmlyc3Q=")).unwrap();
        }
        assert!(list.forget("ada"));
        assert!(!list.forget("ada"));
        assert!(!list.to_string().contains("ada "));
        assert!(list.keys("ada").is_empty());
        assert_eq!(list.keys("ada2").len(), 1);
    }

    #[test]
    fn only_a_key_that_checks_its_pin_and_a_touch_is_taken() {
        for wrong in [
            "",
            ":",
            "ada:aGFuZGxl,a2V5,es256,+presence+pin",
            "aGFuZGxl,a2V5,es256,+presence",
            "aGFuZGxl,a2V5,es256,+pin",
            "aGFuZGxl,a2V5,es256,",
            "aGFuZGxl,a2V5,rs256,+presence+pin",
            "aGFuZGxl,,es256,+presence+pin",
            ",a2V5,es256,+presence+pin",
            "*,a2V5,es256,+presence+pin",
            "aGFuZGxl,a2V5,es256,+presence+pin:bW9yZQ==,a2V5,es256,+presence+pin",
            "aGFuZGxl,a2V5,es256,+presence+pin\nroot:bW9yZQ==,a2V5,es256,+presence+pin",
            "aGFu\nZGxl,a2V5,es256,+presence+pin",
        ] {
            assert_eq!(
                Credential::parse(wrong),
                Err(Refused::Credential),
                "{wrong}"
            );
        }
        let long = format!("{},a2V5,es256,+presence+pin", "a".repeat(MAX_CREDENTIAL));
        assert_eq!(Credential::parse(&long), Err(Refused::Credential));
    }

    #[test]
    fn names_users_duplicates_and_too_many_are_refused() {
        let mut list = List::default();
        let key = credential("Zmlyc3Q=");
        for name in ["", " ", " a", "a\nroot:x", "a\u{1b}", &"x".repeat(65)] {
            assert_eq!(list.add("ada", name, DAY, &key), Err(Refused::Name));
        }
        for user in ["", "#a", "a:b", "a b", "a\nb", "../a"] {
            assert_eq!(list.add(user, "Key", DAY, &key), Err(Refused::User));
        }
        assert_eq!(list, List::default());
        list.add("ada", "Key", DAY, &key).unwrap();
        assert_eq!(list.add("ada", "Key", DAY, &key), Err(Refused::Duplicate));
        for i in 1..MAX_KEYS {
            list.add("ada", "Key", DAY, &credential(&format!("a{i}")))
                .unwrap();
        }
        let more = credential("bW9yZQ==");
        assert_eq!(list.add("ada", "Key", DAY, &more), Err(Refused::TooMany));
        list.add("bob", "Key", DAY, &key).unwrap();
    }

    #[test]
    fn only_a_user_with_a_key_has_one_and_their_last_line_counts() {
        const KEY: &str = "aGFuZGxl,a2V5,es256,+presence+pin";
        let list = List::parse(&format!(
            "# ada:{KEY}\nada:{KEY}\nbob:{KEY}:{KEY}\ncy:\ndee:x\neve:{KEY}\neve:\n"
        ));
        for (user, count) in [
            ("ada", 1),
            ("bob", 2),
            ("cy", 0),
            ("dee", 0),
            ("eve", 0),
            ("ad", 0),
            ("ADA", 0),
            ("", 0),
            ("# ada", 0),
        ] {
            assert_eq!(list.keys(user).len(), count, "{user}");
        }
    }
}
