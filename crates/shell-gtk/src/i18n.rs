//! The shell's strings that are gnome-shell's, through gettext in
//! gnome-shell's own domain, so GNOME's catalogs (`gnome-shell.mo`, which
//! the image installs with GNOME) translate them. GTK sets the locale at
//! startup; the system catalog directory is gettext's default.

/// gnome-shell's gettext domain.
const DOMAIN: &str = "gnome-shell";

/// `_()`.
pub fn tr(msgid: &str) -> String {
    glib::dgettext(Some(DOMAIN), msgid).into()
}

/// `ngettext()`, with the number `n` where `%d` is.
pub fn ntr(singular: &str, plural: &str, n: usize) -> String {
    let text = dntr(DOMAIN, singular, plural, n.try_into().unwrap_or(u32::MAX));
    text.replacen("%d", &n.to_string(), 1)
}

/// `_()` in another GNOME module's domain, for strings the shell shows
/// in that module's words (GNOME Settings' battery row).
pub fn dtr(domain: &str, msgid: &str) -> String {
    glib::dgettext(Some(domain), msgid).into()
}

/// `ngettext()` in another GNOME module's domain.
pub fn dntr(domain: &str, singular: &str, plural: &str, n: u32) -> String {
    glib::dngettext(Some(domain), singular, plural, n.into()).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untranslated_strings_are_the_msgids() {
        assert_eq!(tr("“%s” is ready"), "“%s” is ready");
        assert_eq!(ntr("%d hour", "%d hours", 1), "1 hour");
        assert_eq!(ntr("%d hour", "%d hours", 2), "2 hours");
    }
}
