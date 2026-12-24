//! Runa's own texts in the user's language. They are GNOME Shell's words where it has them, so its
//! translations say them, as in the GTK shell ([`i18n`]).

use std::ffi::CStr;

use crate::i18n::{dntr, dtr};

pub use crate::i18n::tr;

const DOMAIN: &str = "gnome-shell";

/// Takes the user's language. Before any other thread starts.
pub fn start() {
    // SAFETY: nothing else runs yet that could read the locale.
    unsafe { libc::setlocale(libc::LC_ALL, c"".as_ptr()) };
}

/// A text with a number `n` in it, which stands where `%d` is.
pub fn ntr(one: &str, many: &str, n: u64) -> String {
    let text = dntr(DOMAIN, one, many, n.try_into().unwrap_or(u32::MAX));
    text.replacen("%d", &n.to_string(), 1)
}

/// A text that means different things in different places, such as the letter of a weekday.
pub fn ptr(context: &str, text: &str) -> String {
    glib::dpgettext2(Some(DOMAIN), context, text).into()
}

/// The format of a date or time in the language that dates are in, which may be another than that
/// of the texts (GNOME Shell's `util_translate_time_string`).
pub fn dated(domain: &str, format: &str) -> String {
    // SAFETY: the names are C strings, and what is switched to is switched back and freed.
    unsafe {
        let name = libc::setlocale(libc::LC_TIME, std::ptr::null());
        if name.is_null() {
            return dtr(domain, format);
        }
        let name = CStr::from_ptr(name).to_owned();
        let current = libc::uselocale(std::ptr::null_mut());
        let base = libc::duplocale(current);
        if base.is_null() {
            return dtr(domain, format);
        }
        let locale = libc::newlocale(libc::LC_MESSAGES_MASK, name.as_ptr(), base);
        if locale.is_null() {
            libc::freelocale(base);
            return dtr(domain, format);
        }
        libc::uselocale(locale);
        let text = dtr(domain, format);
        libc::uselocale(current);
        libc::freelocale(locale);
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untranslated_texts_are_english() {
        assert_eq!(tr("Clear"), "Clear");
        assert_eq!(ntr("%d hour ago", "%d hours ago", 1), "1 hour ago");
        assert_eq!(ntr("%d hour ago", "%d hours ago", 5), "5 hours ago");
        assert_eq!(ptr("grid sunday", "S"), "S");
        assert_eq!(dated("gnome-shell", "%B %-d %Y"), "%B %-d %Y");
    }
}
