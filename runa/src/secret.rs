//! What the user types as an answer, on its way from a field to the service that asked.
//!
//! [`Typed`] is the only type for it. It moves and is never copied, is wiped when it goes, and
//! prints as redacted. As it can be neither cloned nor compared, no `Session` or `Cmd`, which are
//! both, can have one in it.

use std::fmt;

use rune::edit::{Key, KeyEvent};
use rune::*;
use tuna_shell_agents::Secret as NetworkSecret;

/// Text somebody typed as an answer, also when it was not masked.
pub struct Typed(SecretString);

impl Typed {
    /// Lends the text for the length of one call.
    pub fn expose<R>(&self, f: impl FnOnce(&str) -> R) -> R {
        self.0.expose_secret(f)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The last hop, to a service that takes a `String`. That copy is the service's to wipe.
    pub fn into_string(self) -> String {
        self.expose(str::to_owned)
    }
}

impl From<SecretString> for Typed {
    fn from(text: SecretString) -> Self {
        Self(text)
    }
}

/// Shows neither the text nor how long it is.
impl fmt::Debug for Typed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Typed(<redacted>)")
    }
}

/// Doesn't compile when the type has the trait: then both of these have the function.
macro_rules! never {
    ($type:ty: $($bound:tt)+) => {
        const _: () = {
            trait Ambiguous<A> {
                fn check() {}
            }
            struct Has;
            impl<T: ?Sized> Ambiguous<()> for T {}
            impl<T: ?Sized + $($bound)+> Ambiguous<Has> for T {}
            let _ = <$type as Ambiguous<_>>::check;
        };
    };
}
pub(crate) use never;

never!(Typed: Clone);
never!(Typed: PartialEq);
never!(Typed: fmt::Display);
never!(Typed: std::ops::Deref);
#[cfg(test)]
never!(Typed: serde::Serialize);
#[cfg(test)]
never!(Typed: serde::de::DeserializeOwned);

// NetworkManager's agent is shared with the GTK shell, so its secrets are guarded here.
never!(NetworkSecret: Clone);
never!(NetworkSecret: PartialEq);
never!(NetworkSecret: fmt::Display);
never!(NetworkSecret: std::ops::Deref);
#[cfg(test)]
never!(NetworkSecret: serde::Serialize);
#[cfg(test)]
never!(NetworkSecret: serde::de::DeserializeOwned);

/// A field for an answer: masked, or for something anybody may read, such as a user name.
pub enum Entry {
    Secret(SecretInput),
    Plain(TextEdit),
}

impl Default for Entry {
    fn default() -> Self {
        Self::Secret(SecretInput::empty())
    }
}

impl Entry {
    pub fn plain(text: &str) -> Self {
        Self::Plain(TextEdit::new(text))
    }

    pub fn is_secret(&self) -> bool {
        matches!(self, Self::Secret(_))
    }

    /// Lends the text for the length of one call.
    pub fn expose<R>(&self, f: impl FnOnce(&str) -> R) -> R {
        match self {
            Self::Secret(e) => e.expose_secret(f),
            Self::Plain(e) => f(&e.text),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.expose(str::is_empty)
    }

    /// It is masked now.
    pub fn is_hidden(&self) -> bool {
        matches!(self, Self::Secret(e) if !e.is_revealed())
    }

    /// Does nothing where nothing is masked.
    pub fn set_revealed(&mut self, revealed: bool) {
        if let Self::Secret(e) = self {
            e.set_revealed(revealed);
        }
    }

    pub fn insert(&mut self, text: &str) {
        match self {
            Self::Secret(e) => e.insert(text),
            Self::Plain(e) => e.insert_user(text),
        }
    }

    /// Takes away what is before the caret, or what is selected.
    pub fn backspace(&mut self) {
        let key = KeyEvent {
            key: Key::Backspace,
            mods: Mods::NONE,
        };
        match self {
            Self::Secret(e) => _ = e.key(&key, None),
            Self::Plain(e) => _ = e.key(&key, None),
        }
    }

    /// The answer. A secret is moved out, and its field is empty and masked afterwards.
    pub fn answer(&mut self) -> Typed {
        Typed(match self {
            Self::Secret(e) => e.take_secret(),
            Self::Plain(e) => SecretString::from(e.text.as_str()),
        })
    }

    /// Draws it. `find` finds it again in the surface's state, where what is typed goes.
    pub fn input<S: 'static>(
        &self,
        style: TextStyle,
        find: impl for<'a> Fn(&'a mut S) -> Option<&'a mut Entry> + 'static,
    ) -> El {
        let input = match self {
            Self::Secret(e) => {
                secret_input(e, style).on_secret_edit_opt(move |s: &mut S| match find(s)? {
                    Self::Secret(e) => Some(e),
                    Self::Plain(_) => None,
                })
            }
            Self::Plain(e) => text_input(e, style)
                .single_line()
                .on_edit_opt(move |s: &mut S| match find(s)? {
                    Self::Plain(e) => Some(e),
                    Self::Secret(_) => None,
                }),
        };
        // What can be read goes the way it is written, as in GTK: `pass!` isn't shown as `!pass`.
        // What is masked says nothing of that.
        input.dir(Direction::Auto)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_typed_does_not_print() {
        let print = |text: &str| format!("{:?}", Typed::from(SecretString::from(text)));
        assert_eq!(print("hunter2"), "Typed(<redacted>)");
        // Not even how long it is, or whether there is anything.
        assert_eq!(print(""), print("hunter2"));
    }

    #[test]
    fn an_answer_takes_the_secret_out_of_its_field() {
        let mut secret = Entry::default();
        secret.insert("hunter2");
        secret.set_revealed(true);
        assert_eq!(secret.answer().into_string(), "hunter2");
        assert!(secret.is_empty() && secret.is_hidden());
        // A name stays, for when only the password was wrong.
        let mut name = Entry::plain("ada");
        assert_eq!(name.answer().into_string(), "ada");
        assert!(!name.is_empty() && !name.is_hidden());
    }
}
