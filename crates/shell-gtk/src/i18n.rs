//! The shell's strings that are gnome-shell's, through gettext in
//! gnome-shell's own domain, so GNOME's catalogs (`gnome-shell.mo`, which
//! the image installs with GNOME) translate them. GTK sets the locale at
//! startup; the system catalog directory is gettext's default.

use gtk4::glib;

/// gnome-shell's gettext domain.
const DOMAIN: &str = "gnome-shell";

/// `_()`.
pub fn tr(msgid: &str) -> String {
    glib::dgettext(Some(DOMAIN), msgid).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untranslated_strings_are_the_msgids() {
        assert_eq!(tr("“%s” is ready"), "“%s” is ready");
    }
}
