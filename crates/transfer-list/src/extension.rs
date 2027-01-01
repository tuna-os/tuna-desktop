//! GNOME Shell extensions, and what stands in for each on Tuna.
//!
//! A list only names an extension. What turns on is taken from this table,
//! never from the list.

use crate::{short, Why};

/// How Tuna turns on its equivalent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum On {
    /// A built-in feature: this boolean key, `(schema, key)`.
    Switch(&'static str, &'static str),
    /// One of Tuna's own extensions, by its ID.
    Port(&'static str),
    /// Built in, with nothing to turn on.
    Already,
}

/// Tuna's stand-in for a GNOME Shell extension.
#[derive(Debug, PartialEq, Eq)]
pub struct Equivalent {
    /// The GNOME extensions it stands in for.
    pub uuids: &'static [&'static str],
    /// What the person sees.
    pub title: &'static str,
    pub on: On,
    /// What does not carry over, if anything.
    pub note: &'static str,
    /// The Flatpak it needs, `(ID, remote)`, on the `stable` branch.
    pub app: Option<(&'static str, &'static str)>,
    /// A sensitive permission turning it on grants, which the person must be
    /// told of and choose; empty for none.
    pub consent: &'static str,
}

const fn stand_in(
    uuids: &'static [&'static str],
    title: &'static str,
    on: On,
    note: &'static str,
) -> Equivalent {
    Equivalent {
        uuids,
        title,
        on,
        note,
        app: None,
        consent: "",
    }
}

const fn asking(mut found: Equivalent, consent: &'static str) -> Equivalent {
    found.consent = consent;
    found
}

const fn with_app(mut found: Equivalent, id: &'static str, remote: &'static str) -> Equivalent {
    found.app = Some((id, remote));
    found
}

/// Every GNOME Shell extension Tuna has an equivalent of
/// (`docs/extension-ports.md`).
pub static EQUIVALENTS: [Equivalent; 16] = [
    stand_in(
        &["caffeine@patapon.info"],
        "Caffeine",
        On::Switch("org.tuna.shell.caffeine", "show-toggle"),
        "",
    ),
    stand_in(
        &[
            "appindicatorsupport@rgcjonas.gmail.com",
            "ubuntu-appindicators@ubuntu.com",
        ],
        "Tray icons",
        On::Switch("org.tuna.shell.tray", "enabled"),
        "",
    ),
    stand_in(
        &["dash-to-dock@micxgx.gmail.com", "ubuntu-dock@ubuntu.com"],
        "Dock",
        On::Switch("org.tuna.shell.dock", "enabled"),
        "",
    ),
    stand_in(
        &["blur-my-shell@aunetx"],
        "Blur",
        On::Switch("org.tuna.shell.blur", "enabled"),
        "",
    ),
    stand_in(
        &["fuzzy-application-search@mkhl.codeberg.page"],
        "Fuzzy app search",
        On::Switch("org.tuna.shell.search", "fuzzy-app-search"),
        "",
    ),
    stand_in(
        &["gradia-integration@alexandervanhee.github.io"],
        "Gradia screenshot actions",
        On::Switch("org.tuna.shell.screenshot", "gradia-integration"),
        "",
    ),
    stand_in(
        &["bazaar-integration@kolunmi.github.io"],
        "Store pages in app menus",
        On::Switch("org.tuna.shell.app-menu", "flatpak-store-pages"),
        "",
    ),
    stand_in(
        &[
            "quicksettings-audio-devices-hider@marcinjahn.com",
            "quicksettings-audio-devices-renamer@marcinjahn.com",
        ],
        "Hidden and renamed sound devices",
        On::Already,
        "Hide and rename this computer's devices in Extensions.",
    ),
    stand_in(
        &["tilingshell@ferrarodomenico.com"],
        "Window tiling",
        On::Already,
        "Your layouts don't carry over.",
    ),
    with_app(
        stand_in(
            &["gsconnect@andyholmes.github.io", "valent@andyholmes.ca"],
            "Phone connection (Valent)",
            On::Port("org.tuna.extensions.Valent"),
            "Pair your phone again.",
        ),
        "org.tunaos.valent",
        "flatpark",
    ),
    with_app(
        stand_in(
            &["BudsLink-Companion@maniacx.github.com"],
            "BudsLink",
            On::Port("org.tuna.extensions.BudsLink"),
            "",
        ),
        "io.github.maniacx.BudsLink",
        "flathub",
    ),
    stand_in(
        &["custom-command-list@storageb.github.com"],
        "Custom Command Menu",
        On::Port("org.tuna.extensions.CommandMenu"),
        "Your commands are not transferred. Add them again.",
    ),
    stand_in(
        &["syncthing-toggle@projectbluefin.io"],
        "Sync Folder",
        On::Port("org.tuna.extensions.Syncthing"),
        "",
    ),
    asking(
        stand_in(
            &["tailscale-gnome-qs@tailscale-qs.github.io"],
            "Tailscale",
            On::Port("org.tuna.extensions.Tailscale"),
            "",
        ),
        "Has a sensitive permission: it sees what you type after its search prefix. \
         Tick it to turn it on.",
    ),
    stand_in(
        &["power-status-color@projectbluefin.io"],
        "Power Status",
        On::Port("org.tuna.extensions.PowerStatus"),
        "",
    ),
    stand_in(
        &["user-theme@gnome-shell-extensions.gcampax.github.com"],
        "Shell themes",
        On::Already,
        "Tuna doesn't use GNOME Shell themes.",
    ),
];

/// The longest extension name, in bytes.
const MAX_UUID: usize = 128;

/// An extension named in a list: a checked name, known or not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Extension(String);

impl Extension {
    /// The names GNOME Shell's extensions have: `name@domain`.
    pub fn new(uuid: &str) -> Result<Self, Why> {
        let uuid = short(uuid)?;
        if uuid.len() > MAX_UUID {
            return Err(Why::TooLong);
        }
        let parts = uuid.split_once('@');
        let plain = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
        match parts {
            Some((name, domain))
                if !name.is_empty()
                    && !domain.is_empty()
                    && !name.starts_with('.')
                    && name.chars().all(plain)
                    && domain.chars().all(plain) =>
            {
                Ok(Self(uuid.to_owned()))
            }
            _ => Err(Why::Extension),
        }
    }

    pub fn uuid(&self) -> &str {
        &self.0
    }

    pub fn equivalent(&self) -> Option<&'static Equivalent> {
        EQUIVALENTS
            .iter()
            .find(|found| found.uuids.contains(&self.uuid()))
    }
}
