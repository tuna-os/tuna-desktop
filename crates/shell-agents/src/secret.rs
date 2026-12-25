//! The secret type of ADR 0024 part 3.

use zeroize::Zeroizing;

/// A stored or typed secret: wiped when dropped and redacted when printed.
/// It is deliberately not `Clone`, `PartialEq`, `Display`, `Deref` or
/// serialisable, so each copy has to go through [`Secret::expose`]. Copies
/// made by GLib (entries, variants, key files, D-Bus messages) are outside
/// its reach.
#[derive(Default)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn new(value: String) -> Self {
        Self(Zeroizing::new(value))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Move the text out, still wiped when dropped.
    pub fn into_inner(self) -> Zeroizing<String> {
        self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fails to compile when `$type` implements `$trait`: both impls of
    /// `Ambiguous` then apply and the marker cannot be inferred.
    macro_rules! assert_not_impl {
        ($type:ty, $trait:path) => {{
            trait Ambiguous<Marker> {
                fn check() {}
            }
            impl<T: ?Sized> Ambiguous<()> for T {}
            struct Implemented;
            impl<T: ?Sized + $trait> Ambiguous<Implemented> for T {}
            let _ = <$type as Ambiguous<_>>::check;
        }};
    }

    #[test]
    fn debug_is_redacted() {
        let secret = Secret::new("hunter2-typed".into());
        assert_eq!(format!("{secret:?}"), "Secret(<redacted>)");
        assert_eq!(format!("{secret:#?}"), "Secret(<redacted>)");
        assert_eq!(secret.expose(), "hunter2-typed");
    }

    /// A compile-time check: building this test is what proves it.
    #[test]
    fn a_secret_cannot_be_cloned_compared_or_serialised() {
        assert_not_impl!(Secret, Clone);
        assert_not_impl!(Secret, PartialEq);
        assert_not_impl!(Secret, std::fmt::Display);
        assert_not_impl!(Secret, serde::Serialize);
    }
}
