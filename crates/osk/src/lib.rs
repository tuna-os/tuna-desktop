//! GNOME 51's on-screen keyboard (gnome-shell 51.0 `js/ui/keyboard.js`)
//! drawn with GTK (#349), shared by `tuna-shell-gtk` and `tuna-greeter`.
//!
//! The keys come from GNOME's own layouts ([`layout`]) and behave as
//! GNOME's `Keyboard` ([`model`]): levels, shift and its long-press latch,
//! long-press extended keys, the number levels, modifiers, the emoji pager
//! and the language menu. [`view::KeyboardView`] draws one keyboard;
//! [`prompt::PromptKeyboard`] is the keyboard of an authentication prompt
//! (the lock screen's and the login screen's), which edits only that
//! prompt. [`session::SessionKeyboard`] is the session keyboard, which
//! types into other clients through the compositor: the shell's, and the
//! greeter's in GNOME Initial Setup's session. [`boxpointer`] is the open
//! motion of the keyboard's popups, which the greeter's menus share. Without
//! the `gtk` feature there is only what draws nothing: [`layout`], [`model`],
//! [`rules`] and [`xkb`].

#[cfg(feature = "gtk")]
pub mod boxpointer;
pub mod layout;
pub mod model;
#[cfg(feature = "gtk")]
pub mod prompt;
pub mod rules;
#[cfg(feature = "gtk")]
pub mod session;
#[cfg(feature = "gtk")]
pub mod view;
pub mod xkb;

use std::sync::Once;

/// The keyboard's style (gnome-shell 51.0 `_keyboard.scss`), for the
/// display's style provider.
pub const STYLE: &str = include_str!("style.css");

/// `include_bytes!` a build-script bundle from `OUT_DIR`, aligned so GLib
/// maps it in place instead of copying it.
macro_rules! bundled_resource {
    ($name:literal) => {{
        #[repr(C, align(16))]
        struct Aligned<T: ?Sized>(T);
        static BUNDLE: &Aligned<[u8]> =
            &Aligned(*include_bytes!(concat!(env!("OUT_DIR"), "/", $name)));
        &BUNDLE.0
    }};
}
#[cfg(test)]
pub(crate) use bundled_resource;

/// Where the keyboard's own icons are in GLib's resources.
#[cfg(any(feature = "gtk", test))]
pub(crate) const ICONS_PATH: &str = "/org/tuna/Osk/icons";

/// Register GNOME Shell's keyboard layouts and emoji list, and the
/// keyboard's icons, with GLib's resources (once per process); the
/// layouts load from there, and [`view::KeyboardView`] adds the icons to its
/// display's icon theme.
pub fn register_layouts() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let bundles: [(&'static [u8], &str); 2] = [
            (
                bundled_resource!("osk-layouts.gresource"),
                "keyboard layouts",
            ),
            (bundled_resource!("osk-icons.gresource"), "keyboard icons"),
        ];
        for (bundle, what) in bundles {
            match gio::Resource::from_data(&glib::Bytes::from_static(bundle)) {
                Ok(resource) => gio::resources_register(&resource),
                Err(error) => eprintln!("tuna-osk: {what} unavailable: {error}"),
            }
        }
    });
}

#[cfg(feature = "gtk")]
/// Put the keyboard's icons in `display`'s icon theme, once. The shell
/// bundles GNOME Shell's icons for itself, but the greeter did not, so
/// its keyboard drew Shift, Backspace, Enter and Hide as missing images.
pub(crate) fn add_icons_to_theme(display: &gtk4::gdk::Display) {
    register_layouts();
    let theme = gtk4::IconTheme::for_display(display);
    if !theme.resource_path().iter().any(|p| p == ICONS_PATH) {
        theme.add_resource_path(ICONS_PATH);
    }
}

#[cfg(test)]
mod tests {
    /// Icons every icon theme has (Adwaita's arrows); everything else the
    /// keyboard draws must be in its own bundle.
    const THEME_ICONS: [&str; 4] = [
        "go-up-symbolic",
        "go-down-symbolic",
        "go-previous-symbolic",
        "go-next-symbolic",
    ];

    /// Every `"…-symbolic"` string literal in `text`.
    fn symbolic_names(text: &str) -> Vec<String> {
        text.split('"')
            .skip(1)
            .step_by(2)
            .filter(|s| s.ends_with("-symbolic") && !s.contains(char::is_whitespace))
            .map(str::to_owned)
            .collect()
    }

    fn bundled(name: &str) -> bool {
        ["status", "actions"].iter().any(|dir| {
            gio::resources_lookup_data(
                &format!("{}/scalable/{dir}/{name}.svg", super::ICONS_PATH),
                gio::ResourceLookupFlags::NONE,
            )
            .is_ok()
        })
    }

    #[test]
    fn every_icon_the_keyboard_draws_is_bundled_or_in_every_theme() {
        super::register_layouts();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("osk-layouts");
        let mut names = symbolic_names(include_str!("view.rs"));
        names.extend(symbolic_names(include_str!("rules.rs")));
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "json") {
                names.extend(symbolic_names(&std::fs::read_to_string(path).unwrap()));
            }
        }
        names.sort();
        names.dedup();
        assert!(names.iter().any(|n| n == "osk-shift-symbolic"));
        let missing: Vec<_> = names
            .iter()
            .filter(|n| !THEME_ICONS.contains(&n.as_str()) && !bundled(n))
            .collect();
        assert!(
            missing.is_empty(),
            "keyboard icons not bundled: {missing:?}"
        );
    }

    /// glib-build-tools registers the manifest as a build-script input, so one
    /// the script has just written makes the next cargo command rebuild (#3190).
    #[test]
    fn osk_resource_manifests_leave_the_build_fresh() {
        for name in ["osk-layouts.gresource.xml", "osk-icons.gresource.xml"] {
            let path = std::path::Path::new(env!("OUT_DIR")).join(name);
            let modified = std::fs::metadata(path).unwrap().modified().unwrap();
            assert_eq!(modified, std::time::UNIX_EPOCH, "{name}");
        }
    }
}
