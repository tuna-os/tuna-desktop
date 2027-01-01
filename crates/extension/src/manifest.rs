//! Extension manifests: `<id>.toml` in an extensions directory
//! ([`crate::discovery`]).
//!
//! ```toml
//! id = "org.tuna.extensions.Tailscale"
//! name = "Tailscale"
//! description = "Connect, disconnect and pick an exit node"
//! exec = "/usr/libexec/tuna-extensions/tuna-ext-tailscale"
//! api = 1
//! capabilities = ["add-quick-settings-toggle", "send-notification", "supersede-tray-items"]
//! license = "GPL-2.0-or-later"
//! gnome-uuid = ["tailscale-gnome-qs@tailscale-qs.github.io"]
//!
//! [[supersedes-tray-item]]
//! id = "tailscale"
//! process = "tailscale"
//! ```
//!
//! An extension with settings names its GSettings schema, and which of
//! its keys the Extensions window shows ([`SettingsSpec`]):
//!
//! ```toml
//! [settings]
//! schema = "org.gnome.shell.extensions.syncthing-toggle"
//!
//! [[settings.row]]
//! key = "start-stop-only"
//! title = "Keep Login Startup"
//! ```
//!
//! An extension's operating-system needs go in `[sandbox]`
//! ([`SandboxSpec`]). Adding `[sandbox]` (even empty) opts in to
//! Landlock, denying everything unless declared; omitting the table
//! leaves the extension unconfined:
//!
//! ```toml
//! [sandbox]
//! fs-read = ["~/.config/syncthing"]
//! fs-write = []
//! net-connect = ["127.0.0.1:8384"]
//! dbus-talk = ["org.freedesktop.UPower"]
//! ```
//!
//! `dbus-talk` filters the session and system buses down to the names it
//! lists; an empty list allows none. Leaving the key out leaves the buses
//! unfiltered.
//!
//! An extension that answers overview searches (`add-search-provider`)
//! declares the word that addresses it, ending in a space. It receives
//! only what is typed after it:
//!
//! ```toml
//! search-prefix = "ts "
//! ```
//!
//! Screenshots describe the extension in a listing, as an app's do in a
//! software store. The first is the primary one. `file` is relative to
//! the `screenshots` directory beside the manifest:
//!
//! ```toml
//! [[screenshot]]
//! file = "org.tuna.extensions.Tailscale/menu.png"
//! caption = "Tailscale in Quick Settings"
//! ```
//!
//! What an extension adds to and changes in Tuna Settings and Tuna Setup
//! is in tables of its own ([`crate::overlay`]). One that does nothing
//! else has no `exec`:
//!
//! ```toml
//! capabilities = ["extend-settings"]
//!
//! [[settings-page]]
//! id = "look"
//! title = "Look"
//! ```
//!
//! The shell reads the manifest, never the binary, to decide what to
//! launch and what to grant. Unknown keys are refused, so a typo in a
//! capability or a key never silently grants or drops anything.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;

use crate::capability::Capability;
use crate::limits::{valid_icon_name, valid_search_prefix, MAX_SEARCH_PREFIX};
use crate::overlay::{Overlay, Rules, SettingsChange, SettingsPage, SetupChange, SetupPage};
use crate::tray::SupersedeRule;
use crate::API_VERSION;

/// Largest manifest file read.
pub const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
/// Most tray rules one manifest may carry.
pub const MAX_TRAY_RULES: usize = 8;
/// Most screenshots one manifest may carry.
pub const MAX_SCREENSHOTS: usize = 8;
/// The directory, beside the manifests, that screenshot files are in.
pub const SCREENSHOTS_DIR: &str = "screenshots";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct Raw {
    id: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    exec: Option<String>,
    api: u32,
    #[serde(default)]
    capabilities: Vec<String>,
    #[serde(default)]
    license: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    gnome_uuid: Vec<String>,
    #[serde(default)]
    supersedes_tray_item: Vec<SupersedeRule>,
    #[serde(default)]
    search_prefix: Option<String>,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    settings: Option<SettingsSpec>,
    #[serde(default)]
    sandbox: Option<SandboxSpec>,
    #[serde(default)]
    screenshot: Vec<Screenshot>,
    #[serde(default)]
    settings_page: Vec<SettingsPage>,
    #[serde(default)]
    settings_change: Vec<SettingsChange>,
    #[serde(default)]
    setup_page: Vec<SetupPage>,
    #[serde(default)]
    setup_change: Vec<SetupChange>,
}

/// A validated manifest.
#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    /// Reverse-DNS id; the file is `<id>.toml`.
    pub id: String,
    pub name: String,
    pub description: String,
    /// Absolute path of the binary. Empty when there is none
    /// ([`Manifest::has_program`]).
    pub exec: PathBuf,
    pub api: u32,
    /// Declared capabilities: the most it can ever be granted.
    pub capabilities: BTreeSet<Capability>,
    pub license: String,
    pub url: String,
    /// GNOME Shell extension uuids this one replaces: enabling any of
    /// them in GNOME's `enabled-extensions` carries over (migration).
    pub gnome_uuids: Vec<String>,
    pub supersedes_tray_items: Vec<SupersedeRule>,
    /// What a search starts with for the extension to receive the rest
    /// (`"ts "`). Set exactly when [`Capability::AddSearchProvider`] is
    /// declared.
    pub search_prefix: Option<String>,
    /// The themed icon that stands for the extension beside what it finds.
    pub icon: Option<String>,
    /// What the Extensions window shows as the extension's settings.
    pub settings: Option<SettingsSpec>,
    /// What the extension asks of the OS sandbox beyond the default, or
    /// `None` when the manifest does not opt in to Landlock.
    pub sandbox: Option<SandboxSpec>,
    /// Pictures for a listing, the primary one first; paths are resolved.
    pub screenshots: Vec<Screenshot>,
    /// What it adds to and changes in Tuna Settings and Tuna Setup.
    pub overlay: Overlay,
}

// A validated manifest's numbers are never NaN, so equality is total.
impl Eq for Manifest {}

/// Most entries one `[sandbox]` list may carry.
pub const MAX_SANDBOX_ENTRIES: usize = 32;

/// `[sandbox]`: the needs an extension declares. The default grants
/// read-only system directories and a private read-write directory,
/// and no TCP bind or connect.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct SandboxSpec {
    /// Extra paths readable (absolute, `~/…` or `$XDG_RUNTIME_DIR/…`).
    #[serde(default)]
    pub fs_read: Vec<String>,
    /// Extra paths writable (same forms).
    #[serde(default)]
    pub fs_write: Vec<String>,
    /// `host:port` pairs. Landlock filters by port only; the host
    /// documents intent.
    #[serde(default)]
    pub net_connect: Vec<String>,
    /// The bus names it may talk to, on the session and system buses
    /// ([`crate::bus_proxy`]). `None` leaves the buses unfiltered; an
    /// empty list allows no name.
    #[serde(default)]
    pub dbus_talk: Option<Vec<String>>,
}

impl SandboxSpec {
    /// True when nothing beyond the default is declared.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The TCP ports `net-connect` names.
    pub fn connect_ports(&self) -> Vec<u16> {
        self.net_connect
            .iter()
            .filter_map(|e| parse_host_port(e).map(|(_, p)| p))
            .collect()
    }

    fn validate(&self) -> Result<(), String> {
        let dbus_talk = self.dbus_talk.as_deref().unwrap_or_default();
        for (key, list) in [
            ("fs-read", self.fs_read.as_slice()),
            ("fs-write", &self.fs_write),
            ("net-connect", &self.net_connect),
            ("dbus-talk", dbus_talk),
        ] {
            if list.len() > MAX_SANDBOX_ENTRIES {
                return Err(format!(
                    "sandbox {key}: more than {MAX_SANDBOX_ENTRIES} entries"
                ));
            }
        }
        for path in self.fs_read.iter().chain(&self.fs_write) {
            let ok = (path.starts_with('/')
                || path.starts_with("~/")
                || path.starts_with("$XDG_RUNTIME_DIR/"))
                && path.len() <= 4096
                && !path.contains('\0')
                && !Path::new(path)
                    .components()
                    .any(|c| matches!(c, Component::ParentDir));
            if !ok {
                return Err(format!(
                    "sandbox path `{path}` must be absolute, `~/…` or `$XDG_RUNTIME_DIR/…`, without `..`"
                ));
            }
            if path == "/" {
                return Err("sandbox path `/` grants the whole filesystem".into());
            }
        }
        for entry in &self.net_connect {
            if parse_host_port(entry).is_none() {
                return Err(format!("sandbox net-connect `{entry}` is not host:port"));
            }
        }
        for name in dbus_talk {
            if !valid_bus_name(name) {
                return Err(format!(
                    "sandbox dbus-talk `{name}` is not a well-known bus name"
                ));
            }
            if DBUS_TALK_REFUSED.contains(&name.as_str()) {
                return Err(format!(
                    "sandbox dbus-talk `{name}` can start unconfined programs"
                ));
            }
        }
        Ok(())
    }
}

/// Services that start programs outside the sandbox for any caller.
const DBUS_TALK_REFUSED: &[&str] = &["org.freedesktop.systemd1", "org.freedesktop.Flatpak"];

/// Whether `name` is a well-known D-Bus name: no unique name (`:1.5`)
/// and no wildcard.
fn valid_bus_name(name: &str) -> bool {
    name.len() <= 255
        && name.contains('.')
        && name.split('.').all(|element| {
            element.starts_with(|c: char| !c.is_ascii_digit())
                && element
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        })
}

/// Split `host:port` (`[::1]:80` for IPv6); the port is 1-65535.
fn parse_host_port(entry: &str) -> Option<(&str, u16)> {
    let (host, port) = entry.rsplit_once(':')?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host.is_empty()
        || !host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'))
    {
        return None;
    }
    let port: u16 = port.parse().ok()?;
    (port != 0).then_some((host, port))
}

/// One `[[screenshot]]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Screenshot {
    /// A PNG; relative to [`SCREENSHOTS_DIR`] in the file, absolute in a
    /// parsed [`Manifest`]. Not checked to exist: a missing picture never
    /// stops an extension running.
    pub file: PathBuf,
    /// One line on what the picture shows, also its accessible name.
    pub caption: String,
}

/// Most rows one `[settings]` table may list.
pub const MAX_SETTINGS_ROWS: usize = 64;
/// Most choices one row may list.
pub const MAX_SETTINGS_CHOICES: usize = 32;

/// The widgets a settings row may ask for. Without one the Extensions
/// window picks by the key's type (booleans switch, enums choose, numbers
/// spin, strings take text, string arrays are lists).
pub const SETTINGS_WIDGETS: &[&str] = &[
    "switch",
    "combo",
    "spin",
    "entry",
    "string-list",
    // Custom Command Menu's `command1`...`command99` `(sssb)` slots and
    // `command-order`, edited as one list; the row names no key.
    "command-list",
];

/// `[settings]`: the extension's GSettings schema and, optionally, the
/// keys to show. The schema is looked up in the extensions' private
/// schema directory (`/usr/share/tuna/extensions/schemas`), then the
/// system's. With no rows, every key the window can edit is shown.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsSpec {
    pub schema: String,
    #[serde(default, rename = "row")]
    pub rows: Vec<SettingsRow>,
}

/// One `[[settings.row]]`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsRow {
    /// The key; every widget but `command-list` needs one.
    #[serde(default)]
    pub key: Option<String>,
    /// Header Case row title.
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    /// Rows with the same group, one after another, share a titled
    /// group; rows without one share an untitled group.
    #[serde(default)]
    pub group: String,
    /// One of [`SETTINGS_WIDGETS`]; by the key's type when absent.
    #[serde(default)]
    pub widget: Option<String>,
    /// Labels for an enum, a string with choices, or an integer used as
    /// one (`value` is the nick or the number).
    #[serde(default)]
    pub choices: Vec<SettingsChoice>,
    /// Bounds for a spin row, inside the key's own range.
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
    #[serde(default)]
    pub step: Option<f64>,
}

// A validated row's numbers are never NaN, so equality is total.
impl Eq for SettingsRow {}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsChoice {
    pub value: String,
    pub label: String,
}

impl SettingsSpec {
    fn validate(&self) -> Result<(), String> {
        if !valid_id(&self.schema) {
            return Err(format!(
                "settings schema `{}` is not a schema id",
                self.schema
            ));
        }
        if self.rows.len() > MAX_SETTINGS_ROWS {
            return Err(format!("more than {MAX_SETTINGS_ROWS} settings rows"));
        }
        for row in &self.rows {
            let what = row.key.as_deref().unwrap_or(row.title.as_str());
            if row.title.trim().is_empty() || row.title.len() > 64 {
                return Err(format!("settings row `{what}`: title must be 1-64 bytes"));
            }
            if row.subtitle.len() > 256 || row.group.len() > 64 {
                return Err(format!("settings row `{what}`: subtitle or group too long"));
            }
            if let Some(widget) = row.widget.as_deref() {
                if !SETTINGS_WIDGETS.contains(&widget) {
                    return Err(format!("settings row `{what}`: unknown widget `{widget}`"));
                }
            }
            let list = row.widget.as_deref() == Some("command-list");
            match row.key.as_deref() {
                None if !list => return Err(format!("settings row `{what}` names no key")),
                Some(_) if list => {
                    return Err(format!("settings row `{what}`: command-list takes no key"))
                }
                Some(key)
                    if key.is_empty()
                        || key.len() > 64
                        || !key
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') =>
                {
                    return Err(format!("settings row: `{key}` is not a key name"))
                }
                _ => {}
            }
            if row.choices.len() > MAX_SETTINGS_CHOICES {
                return Err(format!(
                    "settings row `{what}`: more than {MAX_SETTINGS_CHOICES} choices"
                ));
            }
            if row
                .choices
                .iter()
                .any(|c| c.label.trim().is_empty() || c.label.len() > 64 || c.value.len() > 64)
            {
                return Err(format!(
                    "settings row `{what}`: a choice is empty or too long"
                ));
            }
            if let (Some(min), Some(max)) = (row.min, row.max) {
                if min > max {
                    return Err(format!("settings row `{what}`: min is above max"));
                }
            }
            if [row.min, row.max, row.step]
                .into_iter()
                .flatten()
                .any(|n| !n.is_finite())
            {
                return Err(format!(
                    "settings row `{what}`: min, max and step must be finite"
                ));
            }
            if row.step.is_some_and(|s| s <= 0.0) {
                return Err(format!("settings row `{what}`: step must be positive"));
            }
        }
        Ok(())
    }
}

/// Whether `id` is a reverse-DNS extension id.
pub fn valid_id(id: &str) -> bool {
    let parts: Vec<&str> = id.split('.').collect();
    id.len() <= 128
        && parts.len() >= 2
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        })
        && parts[0].as_bytes()[0].is_ascii_alphabetic()
}

impl Manifest {
    /// Parse `text` read from `path`. `system` manifests (read-only
    /// system data dirs) need an absolute `exec`; a user manifest may
    /// name a binary relative to its own directory.
    pub fn parse(text: &str, path: &Path, system: bool) -> Result<Self, String> {
        let raw: Raw = toml::from_str(text).map_err(|e| e.to_string())?;
        if !valid_id(&raw.id) {
            return Err(format!("`{}` is not a reverse-DNS id", raw.id));
        }
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        if stem != raw.id {
            return Err(format!("file name `{stem}` does not match id `{}`", raw.id));
        }
        if raw.api != API_VERSION {
            return Err(format!(
                "api {} is not supported (this shell speaks {API_VERSION})",
                raw.api
            ));
        }
        if raw.name.trim().is_empty() || raw.name.len() > 64 {
            return Err("name must be 1-64 bytes".into());
        }
        if raw.description.len() > 512 {
            return Err("description is longer than 512 bytes".into());
        }
        let mut capabilities = BTreeSet::new();
        for name in &raw.capabilities {
            capabilities.insert(name.parse::<Capability>()?);
        }
        let exec = match &raw.exec {
            Some(exec) => resolve_exec(exec, path, system)?,
            // Nothing to run: the manifest is the whole extension.
            None if !capabilities.is_empty() && capabilities.iter().all(|c| c.declarative()) => {
                PathBuf::new()
            }
            None => return Err("exec is missing".into()),
        };
        if raw.supersedes_tray_item.len() > MAX_TRAY_RULES {
            return Err(format!(
                "more than {MAX_TRAY_RULES} supersedes-tray-item rules"
            ));
        }
        if !raw.supersedes_tray_item.is_empty()
            && !capabilities.contains(&Capability::SupersedeTrayItems)
        {
            return Err("supersedes-tray-item needs the supersede-tray-items capability".into());
        }
        for rule in &raw.supersedes_tray_item {
            rule.validate()?;
        }
        match &raw.search_prefix {
            None if capabilities.contains(&Capability::AddSearchProvider) => {
                return Err("add-search-provider needs a search-prefix".into());
            }
            Some(_) if !capabilities.contains(&Capability::AddSearchProvider) => {
                return Err("search-prefix needs the add-search-provider capability".into());
            }
            Some(prefix) if !valid_search_prefix(prefix) => {
                return Err(format!(
                    "search-prefix must be a word of 2-{MAX_SEARCH_PREFIX} lowercase letters, digits or `-`, then one space"
                ));
            }
            _ => {}
        }
        if raw.icon.as_deref().is_some_and(|i| !valid_icon_name(i)) {
            return Err("icon must be a themed icon name, not a path".into());
        }
        if let Some(settings) = &raw.settings {
            settings.validate()?;
        }
        if let Some(sandbox) = &raw.sandbox {
            sandbox.validate()?;
        }
        let overlay = Overlay {
            settings_pages: raw.settings_page,
            settings_changes: raw.settings_change,
            setup_pages: raw.setup_page,
            setup_changes: raw.setup_change,
        };
        for (capability, used) in [
            (Capability::ExtendSettings, overlay.for_settings()),
            (Capability::ExtendSetup, overlay.for_setup()),
        ] {
            if used && !capabilities.contains(&capability) {
                return Err(format!("its pages and changes need `{capability}`"));
            }
        }
        overlay.validate(Rules {
            system,
            sandboxed: raw.sandbox.is_some(),
            schema: raw.settings.as_ref().map(|s| s.schema.as_str()),
        })?;
        let screenshots = resolve_screenshots(raw.screenshot, path)?;
        Ok(Self {
            id: raw.id,
            name: raw.name,
            description: raw.description,
            exec,
            api: raw.api,
            capabilities,
            license: raw.license,
            url: raw.url,
            gnome_uuids: raw.gnome_uuid,
            supersedes_tray_items: raw.supersedes_tray_item,
            search_prefix: raw.search_prefix,
            icon: raw.icon,
            settings: raw.settings,
            sandbox: raw.sandbox,
            screenshots,
            overlay,
        })
    }

    /// Whether there is a program to run. One that only extends Settings
    /// and Setup needs none.
    pub fn has_program(&self) -> bool {
        !self.exec.as_os_str().is_empty()
    }

    /// What granting `cap` allows this extension, for the permission list:
    /// [`Capability::describe`], naming the search prefix.
    pub fn describe(&self, cap: Capability) -> String {
        match (cap, &self.search_prefix) {
            (Capability::AddSearchProvider, Some(prefix)) => {
                format!("See what you type in search after “{prefix}”")
            }
            _ => cap.describe().to_owned(),
        }
    }
}

fn resolve_screenshots(list: Vec<Screenshot>, manifest: &Path) -> Result<Vec<Screenshot>, String> {
    if list.len() > MAX_SCREENSHOTS {
        return Err(format!("more than {MAX_SCREENSHOTS} screenshots"));
    }
    let dir = manifest
        .parent()
        .ok_or_else(|| "manifest has no directory".to_string())?
        .join(SCREENSHOTS_DIR);
    list.into_iter()
        .map(|shot| {
            let name = shot.file.display();
            // Only plain names: a listing never reads outside the directory.
            let plain = shot
                .file
                .components()
                .all(|c| matches!(c, Component::Normal(_)));
            if !plain || shot.file.extension().is_none_or(|e| e != "png") {
                return Err(format!("screenshot `{name}` is not a relative .png path"));
            }
            if shot.caption.trim().is_empty() || shot.caption.len() > 128 {
                return Err(format!("screenshot `{name}`: caption must be 1-128 bytes"));
            }
            Ok(Screenshot {
                file: dir.join(&shot.file),
                caption: shot.caption,
            })
        })
        .collect()
}

fn resolve_exec(exec: &str, manifest: &Path, system: bool) -> Result<PathBuf, String> {
    let path = Path::new(exec);
    if exec.is_empty() {
        return Err("exec is empty".into());
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("exec may not contain `..`".into());
    }
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    if system {
        return Err("a system manifest needs an absolute exec".into());
    }
    let dir = manifest
        .parent()
        .ok_or_else(|| "manifest has no directory".to_string())?;
    Ok(dir.join(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"
id = "org.tuna.extensions.Tailscale"
name = "Tailscale"
description = "VPN"
exec = "/usr/libexec/tuna-extensions/tuna-ext-tailscale"
api = 1
capabilities = ["add-quick-settings-toggle", "supersede-tray-items"]
gnome-uuid = ["tailscale-gnome-qs@tailscale-qs.github.io"]

[[supersedes-tray-item]]
id = "tailscale"
process = "tailscale"
"#;

    fn path() -> PathBuf {
        PathBuf::from("/usr/share/tuna/extensions/org.tuna.extensions.Tailscale.toml")
    }

    #[test]
    fn parses_a_complete_manifest() {
        let m = Manifest::parse(GOOD, &path(), true).unwrap();
        assert_eq!(m.id, "org.tuna.extensions.Tailscale");
        assert!(m.capabilities.contains(&Capability::SupersedeTrayItems));
        assert_eq!(m.supersedes_tray_items.len(), 1);
        assert_eq!(m.gnome_uuids, ["tailscale-gnome-qs@tailscale-qs.github.io"]);
    }

    #[test]
    fn sandbox_needs_parse_and_validate() {
        let base = "id = \"org.t.A\"\nname = \"A\"\nexec = \"/bin/a\"\napi = 1\n";
        let p = PathBuf::from("/t/org.t.A.toml");
        let ok = format!(
            "{base}[sandbox]\nfs-read = [\"~/.config/syncthing\"]\nnet-connect = [\"127.0.0.1:8384\"]\n"
        );
        let m = Manifest::parse(&ok, &p, true).unwrap();
        assert_eq!(m.sandbox.unwrap().connect_ports(), vec![8384]);
        assert!(Manifest::parse(base, &p, true).unwrap().sandbox.is_none());
        let empty = format!("{base}[sandbox]\n");
        assert!(Manifest::parse(&empty, &p, true)
            .unwrap()
            .sandbox
            .is_some_and(|s| s.is_empty()));
        // Undeclared leaves the buses alone; an empty list allows no name.
        let talk = |line: &str| {
            Manifest::parse(&format!("{base}[sandbox]\n{line}\n"), &p, true)
                .map(|m| m.sandbox.unwrap().dbus_talk)
        };
        assert_eq!(talk("").unwrap(), None);
        assert_eq!(talk("dbus-talk = []").unwrap(), Some(Vec::new()));
        assert_eq!(
            talk("dbus-talk = [\"org.freedesktop.UPower\", \"ca.desrt.dconf\", \"a-b._c9\"]")
                .unwrap(),
            Some(vec![
                "org.freedesktop.UPower".to_owned(),
                "ca.desrt.dconf".to_owned(),
                "a-b._c9".to_owned()
            ])
        );
        let entries = |n: usize| format!("dbus-talk = [{}]", "\"a.b\", ".repeat(n));
        assert!(talk(&entries(MAX_SANDBOX_ENTRIES)).is_ok());
        assert!(talk(&entries(MAX_SANDBOX_ENTRIES + 1)).is_err());
        let long = |n: usize| format!("dbus-talk = [\"a.{}\"]", "b".repeat(n - 2));
        assert!(talk(&long(255)).is_ok());
        assert!(talk(&long(256)).is_err());
        for bad in [
            "fs-read = [\"relative\"]",
            "fs-read = [\"/a/../b\"]",
            "fs-write = [\"/\"]",
            "net-connect = [\"host\"]",
            "net-connect = [\"h:0\"]",
            "dbus-talk = [\"\"]",
            "dbus-talk = [\"UPower\"]",
            "dbus-talk = [\"org..UPower\"]",
            "dbus-talk = [\"org.freedesktop.UPower.\"]",
            "dbus-talk = [\"org.freedesktop.*\"]",
            "dbus-talk = [\"org.1password\"]",
            "dbus-talk = [\":1.5\"]",
            "dbus-talk = [\"org.a.B=c\"]",
            "dbus-talk = [\"org.freedesktop.systemd1\"]",
            "dbus-talk = [\"org.freedesktop.Flatpak\"]",
            "dbus-talk = \"org.freedesktop.UPower\"",
            "typo = []",
        ] {
            assert!(
                Manifest::parse(&format!("{base}[sandbox]\n{bad}\n"), &p, true).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn refuses_unknown_capabilities_and_keys() {
        let bad = GOOD.replace(
            "\"supersede-tray-items\"]",
            "\"supersede-tray-items\", \"capture\"]",
        );
        assert!(Manifest::parse(&bad, &path(), true)
            .unwrap_err()
            .contains("capture"));
        let bad = format!("{GOOD}\nsandbox = false\n");
        assert!(Manifest::parse(&bad, &path(), true).is_err());
    }

    #[test]
    fn overlays_need_their_capability_and_no_program() {
        let with = |caps: &str, rest: &str, system| {
            let text =
                format!("id = \"org.t.A\"\nname = \"A\"\napi = 1\ncapabilities = [{caps}]\n{rest}");
            Manifest::parse(&text, Path::new("/t/org.t.A.toml"), system)
        };
        let page = "[[settings-page]]\nid = \"look\"\ntitle = \"Look\"\n";
        let m = with("\"extend-settings\"", page, false).unwrap();
        assert!(!m.has_program());
        assert_eq!(m.overlay.settings_pages[0].id, "look");
        assert!(with("", page, true).is_err());
        assert!(with("\"extend-setup\"", page, true)
            .unwrap_err()
            .contains("extend-settings"));
        // Anything drawn by the shell needs a program to send it.
        assert!(with("\"extend-settings\", \"add-indicator\"", page, true)
            .unwrap_err()
            .contains("exec"));
        let setup = "[[setup-page]]\nid = \"look\"\ntitle = \"Look\"\n";
        assert!(with("\"extend-setup\"", setup, true).is_ok());
        assert!(with("\"extend-setup\"", setup, false).is_err());
        let exec = "exec = \"/bin/a\"\n";
        assert!(with("\"extend-settings\"", &format!("{exec}{page}"), true)
            .unwrap()
            .has_program());
    }

    #[test]
    fn the_example_for_settings_and_setup_is_valid() {
        let text = include_str!("../../../docs/examples/org.example.Welcome.toml");
        let path = Path::new("/t/org.example.Welcome.toml");
        let m = Manifest::parse(text, path, true).unwrap();
        assert!(m.overlay.for_settings() && m.overlay.for_setup() && !m.has_program());
        // It renames a page and changes Setup, which a person's own may not.
        assert!(Manifest::parse(text, path, false).is_err());
    }

    #[test]
    fn id_must_match_file_and_be_reverse_dns() {
        let other = PathBuf::from("/usr/share/tuna/extensions/org.other.Thing.toml");
        assert!(Manifest::parse(GOOD, &other, true).is_err());
        for id in ["tailscale", ".a.b", "a..b", "1a.b", "a.b/c", "a.b c"] {
            assert!(!valid_id(id), "{id}");
        }
        assert!(valid_id("io.github.foo.Bar-baz"));
    }

    #[test]
    fn exec_rules() {
        let rel = GOOD.replace("/usr/libexec/tuna-extensions/tuna-ext-tailscale", "bin/ext");
        assert!(Manifest::parse(&rel, &path(), true).is_err());
        let user = PathBuf::from(
            "/home/u/.local/share/tuna/extensions/org.tuna.extensions.Tailscale.toml",
        );
        let m = Manifest::parse(&rel, &user, false).unwrap();
        assert_eq!(
            m.exec,
            PathBuf::from("/home/u/.local/share/tuna/extensions/bin/ext")
        );
        let up = GOOD.replace(
            "/usr/libexec/tuna-extensions/tuna-ext-tailscale",
            "/usr/../tmp/x",
        );
        assert!(Manifest::parse(&up, &path(), true).is_err());
    }

    #[test]
    fn screenshots_resolve_beside_the_manifest_and_are_checked() {
        let shot = |file: &str, caption: &str| {
            format!("{GOOD}\n[[screenshot]]\nfile = \"{file}\"\ncaption = \"{caption}\"\n")
        };
        let m = Manifest::parse(&shot("ts/menu.png", "Menu"), &path(), true).unwrap();
        assert_eq!(
            m.screenshots[0].file,
            PathBuf::from("/usr/share/tuna/extensions/screenshots/ts/menu.png")
        );
        for bad in ["/etc/passwd.png", "../x.png", "a/../../x.png", "x.jpg", ""] {
            assert!(
                Manifest::parse(&shot(bad, "Menu"), &path(), true).is_err(),
                "{bad}"
            );
        }
        assert!(Manifest::parse(&shot("x.png", " "), &path(), true).is_err());
        let many = format!(
            "{GOOD}{}",
            "\n[[screenshot]]\nfile = \"x.png\"\ncaption = \"c\"\n".repeat(MAX_SCREENSHOTS + 1)
        );
        assert!(Manifest::parse(&many, &path(), true).is_err());
    }

    #[test]
    fn tray_rules_need_their_capability() {
        let bad = GOOD.replace(", \"supersede-tray-items\"", "");
        assert!(Manifest::parse(&bad, &path(), true)
            .unwrap_err()
            .contains("supersede-tray-items"));
    }

    #[test]
    fn an_icon_is_a_themed_name() {
        let with = |icon: &str| {
            let text =
                format!("id = \"org.t.A\"\nname = \"A\"\nexec = \"/bin/a\"\napi = 1\n{icon}\n");
            Manifest::parse(&text, Path::new("/t/org.t.A.toml"), true)
        };
        assert_eq!(with("").unwrap().icon, None);
        let named = with("icon = \"tailscale-symbolic\"").unwrap();
        assert_eq!(named.icon.as_deref(), Some("tailscale-symbolic"));
        for bad in ["", "/etc/a.svg", "../a", "file:a"] {
            assert!(with(&format!("icon = \"{bad}\"")).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn search_is_granted_only_with_a_fixed_prefix() {
        let with = |caps: &str, prefix: &str| {
            let text = format!(
                "id = \"org.t.A\"\nname = \"A\"\nexec = \"/bin/a\"\napi = 1\ncapabilities = [{caps}]\n{prefix}\n"
            );
            Manifest::parse(&text, Path::new("/t/org.t.A.toml"), true)
        };
        let cap = "\"add-search-provider\"";
        for good in ["ts ", "note-2 ", "abcdefghijklmnop "] {
            let m = with(cap, &format!("search-prefix = \"{good}\""));
            assert!(m.is_ok(), "{good:?}: {m:?}");
        }
        assert!(with(cap, "").unwrap_err().contains("search-prefix"));
        assert!(with("", "search-prefix = \"ts \"")
            .unwrap_err()
            .contains("add-search-provider"));
        // Nothing that ordinary typing would match: a whole word of at
        // least two characters, ended by the space.
        for bad in [
            "",
            " ",
            "t ",
            "ts",
            " ts ",
            "ts  ",
            "t s ",
            "TS ",
            "é ",
            "éé ",
            "-- ",
            "-t ",
            "*? ",
            "ts\\t",
            "abcdefghijklmnopq ",
        ] {
            assert!(
                with(cap, &format!("search-prefix = \"{bad}\"")).is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn settings_rows_parse_and_are_checked() {
        let with = format!(
            r#"{GOOD}
[settings]
schema = "org.gnome.shell.extensions.custom-command-list"

[[settings.row]]
key = "menuoptions-setting"
title = "Top Bar Button"
group = "Button"
choices = [{{ value = "0", label = "Commands" }}, {{ value = "2", label = "Icon" }}]

[[settings.row]]
widget = "command-list"
title = "Commands"
"#
        );
        let m = Manifest::parse(&with, &path(), true).unwrap();
        let spec = m.settings.unwrap();
        assert_eq!(
            spec.schema,
            "org.gnome.shell.extensions.custom-command-list"
        );
        assert_eq!(spec.rows.len(), 2);
        assert_eq!(spec.rows[0].choices[1].label, "Icon");
        assert_eq!(spec.rows[1].widget.as_deref(), Some("command-list"));
        assert!(Manifest::parse(GOOD, &path(), true)
            .unwrap()
            .settings
            .is_none());

        let schema_only = format!("{GOOD}\n[settings]\nschema = \"org.example.Thing\"\n");
        assert!(Manifest::parse(&schema_only, &path(), true)
            .unwrap()
            .settings
            .unwrap()
            .rows
            .is_empty());

        for (bad, why) in [
            ("schema = \"no\"", "schema"),
            ("schema = \"a.b\"\n[[settings.row]]\ntitle = \"T\"", "names no key"),
            (
                "schema = \"a.b\"\n[[settings.row]]\nkey = \"k\"\ntitle = \"T\"\nwidget = \"slider\"",
                "unknown widget",
            ),
            (
                "schema = \"a.b\"\n[[settings.row]]\nkey = \"k\"\ntitle = \"T\"\nwidget = \"command-list\"",
                "takes no key",
            ),
            ("schema = \"a.b\"\n[[settings.row]]\nkey = \"Bad Key\"\ntitle = \"T\"", "key name"),
            ("schema = \"a.b\"\n[[settings.row]]\nkey = \"k\"\ntitle = \"\"", "title"),
            (
                "schema = \"a.b\"\n[[settings.row]]\nkey = \"k\"\ntitle = \"T\"\nmin = 5.0\nmax = 1.0",
                "min",
            ),
        ] {
            let text = format!("{GOOD}\n[settings]\n{bad}\n");
            let err = Manifest::parse(&text, &path(), true).unwrap_err();
            assert!(err.contains(why), "{bad}: {err}");
        }
        let typo = format!("{GOOD}\n[settings]\nschema = \"a.b\"\nsecret = true\n");
        assert!(Manifest::parse(&typo, &path(), true).is_err());
    }

    #[test]
    fn api_version_is_checked() {
        let bad = GOOD.replace("api = 1", "api = 2");
        assert!(Manifest::parse(&bad, &path(), true)
            .unwrap_err()
            .contains("api 2"));
    }
}
