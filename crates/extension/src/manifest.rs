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
//! The shell reads the manifest, never the binary, to decide what to
//! launch and what to grant. Unknown keys are refused, so a typo in a
//! capability or a key never silently grants or drops anything.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;

use crate::capability::Capability;
use crate::tray::SupersedeRule;
use crate::API_VERSION;

/// Largest manifest file read.
pub const MAX_MANIFEST_BYTES: u64 = 16 * 1024;
/// Most tray rules one manifest may carry.
pub const MAX_TRAY_RULES: usize = 8;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct Raw {
    id: String,
    name: String,
    #[serde(default)]
    description: String,
    exec: String,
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
}

/// A validated manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// Reverse-DNS id; the file is `<id>.toml`.
    pub id: String,
    pub name: String,
    pub description: String,
    /// Absolute path of the binary.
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
        let exec = resolve_exec(&raw.exec, path, system)?;
        let mut capabilities = BTreeSet::new();
        for name in &raw.capabilities {
            capabilities.insert(name.parse::<Capability>()?);
        }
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
        })
    }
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
    fn tray_rules_need_their_capability() {
        let bad = GOOD.replace(", \"supersede-tray-items\"", "");
        assert!(Manifest::parse(&bad, &path(), true)
            .unwrap_err()
            .contains("supersede-tray-items"));
    }

    #[test]
    fn api_version_is_checked() {
        let bad = GOOD.replace("api = 1", "api = 2");
        assert!(Manifest::parse(&bad, &path(), true)
            .unwrap_err()
            .contains("api 2"));
    }
}
