//! Key names, as GDK reads them. The shell drawn without GTK has its own
//! version of this file; everything that parses keys calls one of the two.

use gtk4::gdk;
use gtk4::glib::translate::IntoGlib;

/// The keysym of a key's name, a letter's in lower case, as GTK and Mutter
/// parse them. Names GDK lacks (XF86Keyboard) come from xkbcommon, as
/// Mutter's.
pub fn from_name(name: &str) -> Option<u32> {
    match gdk::Key::from_name(name) {
        Some(key) => Some(key.to_lower().into_glib()),
        None => {
            let sym = xkbcommon::xkb::keysym_from_name(name, xkbcommon::xkb::KEYSYM_NO_FLAGS);
            (sym.raw() != 0).then(|| sym.raw())
        }
    }
}

/// What a key types.
pub fn character(name: &str) -> Option<char> {
    gdk::Key::from_name(name)?.to_unicode()
}
