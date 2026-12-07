//! Whether the AppIndicator tray shows.
//!
//! Stock GNOME Shell 51 has no tray; Ubuntu, Fedora and Dakota add one
//! with the AppIndicator extension. Tuna follows GNOME's defaults, so the
//! tray is off unless `org.tuna.shell.tray enabled` is set (an image such
//! as Ohio sets it for its Dakota heritage) or the user's own GNOME
//! `enabled-extensions` lists the AppIndicator extension, as the dock
//! follows Dash to Dock's (docs/extension-ports.md).
//!
//! Only a list the *user* set counts: an image's default list is the
//! image's choice, not the user's. With GNOME's `org.gnome.shell` schema
//! that is its `user_value`; without it (a Tuna-only image, as on the
//! owner's laptop), `dconf read` compared with `dconf read -d`.
//!
//! This only decides whether the tray is drawn. The StatusNotifier
//! watcher and the item worker run either way, so apps that register
//! while the tray is hidden show at once when it is turned on.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;

pub const SCHEMA: &str = "org.tuna.shell.tray";
pub const UUID: &str = "appindicatorsupport@rgcjonas.gmail.com";

/// What GNOME's own extension settings say, as the user set them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GnomeExtensions {
    /// `enabled-extensions` when the user set it (not an image default).
    pub user_enabled: Option<Vec<String>>,
    pub disabled: Vec<String>,
    pub disable_user_extensions: bool,
}

impl GnomeExtensions {
    fn wants_tray(&self) -> bool {
        !self.disable_user_extensions
            && self
                .user_enabled
                .as_ref()
                .is_some_and(|list| list.iter().any(|e| e == UUID))
            && !self.disabled.iter().any(|e| e == UUID)
    }
}

/// Whether the tray shows.
pub fn shown(tuna_enabled: bool, gnome: &GnomeExtensions) -> bool {
    tuna_enabled || gnome.wants_tray()
}

/// GNOME's `enabled-extensions` as the user set it, from `dconf read`
/// (`read`) and `dconf read -d` (`default`, the system databases'). Unset,
/// or equal to the system default, is the image's choice: `None`.
pub fn user_list(read: &str, default: &str) -> Option<Vec<String>> {
    let read = read.trim();
    if read.is_empty() || read == default.trim() {
        return None;
    }
    strv(read)
}

fn strv(text: &str) -> Option<Vec<String>> {
    glib::Variant::parse(Some(glib::VariantTy::STRING_ARRAY), text.trim())
        .ok()?
        .get::<Vec<String>>()
}

/// Facts from `dconf`, for images without GNOME's schema: the output of
/// [`DCONF_SCRIPT`], four sections separated by `#` lines.
pub fn from_dconf(out: &str) -> GnomeExtensions {
    let parts: Vec<&str> = out.split("#\n").collect();
    let part = |i: usize| parts.get(i).copied().unwrap_or("");
    GnomeExtensions {
        user_enabled: user_list(part(0), part(1)),
        disabled: strv(part(2)).unwrap_or_default(),
        disable_user_extensions: part(3).trim() == "true",
    }
}

const DCONF_SCRIPT: &str = "dconf read /org/gnome/shell/enabled-extensions; echo '#'; \
     dconf read -d /org/gnome/shell/enabled-extensions; echo '#'; \
     dconf read /org/gnome/shell/disabled-extensions; echo '#'; \
     dconf read /org/gnome/shell/disable-user-extensions";

fn from_gsettings(shell: &gio::Settings) -> GnomeExtensions {
    let Some(schema) = shell.settings_schema() else {
        return GnomeExtensions::default();
    };
    let has = |k: &str| schema.has_key(k);
    GnomeExtensions {
        user_enabled: has("enabled-extensions")
            .then(|| shell.user_value("enabled-extensions"))
            .flatten()
            .and_then(|v| v.get::<Vec<String>>()),
        disabled: if has("disabled-extensions") {
            shell
                .strv("disabled-extensions")
                .iter()
                .map(|s| s.to_string())
                .collect()
        } else {
            Vec::new()
        },
        disable_user_extensions: has("disable-user-extensions")
            && shell.boolean("disable-user-extensions"),
    }
}

/// Show `slot` (the box holding the tray) only while the tray is on, and
/// follow both settings live.
pub fn bind(slot: &gtk::Box) {
    let tuna = crate::settings(SCHEMA);
    let shell = crate::settings("org.gnome.shell");
    let gnome = Rc::new(RefCell::new(
        shell.as_ref().map(from_gsettings).unwrap_or_default(),
    ));
    let apply = {
        let (slot, tuna, gnome) = (slot.clone(), tuna.clone(), gnome.clone());
        Rc::new(move || {
            let on = tuna.as_ref().is_some_and(|s| s.boolean("enabled"));
            slot.set_visible(shown(on, &gnome.borrow()));
        })
    };
    apply();
    if let Some(tuna) = tuna.as_ref() {
        let apply = apply.clone();
        tuna.connect_changed(Some("enabled"), move |_, _| apply());
    }
    match shell {
        Some(shell) => {
            let (apply, gnome) = (apply.clone(), gnome.clone());
            shell.connect_changed(None, move |shell, _| {
                *gnome.borrow_mut() = from_gsettings(shell);
                apply();
            });
            // Keep the watched settings for the session.
            std::mem::forget(shell);
        }
        None => {
            // No GNOME schema: read the user's list once from dconf.
            if let Ok(process) = gio::Subprocess::newv(
                &[
                    std::ffi::OsStr::new("/bin/sh"),
                    std::ffi::OsStr::new("-c"),
                    std::ffi::OsStr::new(DCONF_SCRIPT),
                ],
                gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE,
            ) {
                let apply = apply.clone();
                process.communicate_utf8_async(None, gio::Cancellable::NONE, move |result| {
                    if let Ok((Some(out), _)) = result {
                        *gnome.borrow_mut() = from_dconf(&out);
                        apply();
                    }
                });
            }
        }
    }
    if let Some(tuna) = tuna {
        std::mem::forget(tuna);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The owner's laptop (himachal): no GNOME schema, and a list the user
    /// set long ago under GNOME that includes AppIndicator, so the tray
    /// stays without any Tuna setting.
    const HIMACHAL: &str = "['caffeine@patapon.info', 'appindicatorsupport@rgcjonas.gmail.com', \
        'dash-to-dock@micxgx.gmail.com', 'gsconnect@andyholmes.github.io']\n#\n\n#\n\n#\nfalse\n";

    #[test]
    fn off_by_default_as_in_gnome() {
        assert!(!shown(false, &GnomeExtensions::default()));
        assert!(!shown(false, &from_dconf("\n#\n\n#\n\n#\n\n")));
    }

    #[test]
    fn the_tuna_switch_turns_it_on() {
        assert!(shown(true, &GnomeExtensions::default()));
    }

    #[test]
    fn himachal_keeps_its_tray_through_its_own_gnome_list() {
        let gnome = from_dconf(HIMACHAL);
        assert!(gnome.user_enabled.is_some());
        assert!(shown(false, &gnome));
    }

    #[test]
    fn an_image_default_list_is_not_the_users_choice() {
        let list = "['appindicatorsupport@rgcjonas.gmail.com']";
        let image = format!("{list}\n#\n{list}\n#\n\n#\n\n");
        assert!(!shown(false, &from_dconf(&image)));
    }

    #[test]
    fn disabled_or_user_extensions_off_keep_it_hidden() {
        let mut gnome = from_dconf(HIMACHAL);
        gnome.disabled = vec![UUID.into()];
        assert!(!shown(false, &gnome));
        let mut gnome = from_dconf(HIMACHAL);
        gnome.disable_user_extensions = true;
        assert!(!shown(false, &gnome));
        // The Tuna switch still wins: it is not a GNOME extension.
        assert!(shown(true, &gnome));
    }
}
