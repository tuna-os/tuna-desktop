//! Tuna extensions, through the same switch the shell and the Extensions
//! window use: `org.tuna.shell.extensions enabled-extensions`
//! (docs/extensions.md). The shell watches the key and starts or stops the
//! extension at once. Only installed extensions with a valid manifest can
//! be enabled, so an agent can never name an arbitrary id into the list.

use std::path::PathBuf;

use gio::prelude::*;
use serde_json::{json, Value};
use tuna_extension::discovery::{self, Origin};

use crate::settings::{Store, ToolError, ToolResult};

pub const SCHEMA: &str = "org.tuna.shell.extensions";
const ENABLED: &str = "enabled-extensions";
const NO_USER: &str = "disable-user-extensions";

/// Where to look for manifests.
pub type Dirs = Vec<(PathBuf, Origin)>;

fn origin(origin: Origin) -> &'static str {
    match origin {
        Origin::System => "system",
        Origin::User => "user",
    }
}

/// Every installed extension, whether it is enabled and what enabling it grants.
pub fn list(store: &Store, dirs: &Dirs) -> ToolResult {
    let settings = store.settings(&store.lookup(SCHEMA)?);
    let enabled: Vec<String> = settings
        .strv(ENABLED)
        .iter()
        .map(|s| s.to_string())
        .collect();
    let no_user = settings.boolean(NO_USER);
    let found = discovery::discover(dirs);
    let extensions: Vec<Value> = found
        .extensions
        .values()
        .map(|ext| {
            let m = &ext.manifest;
            json!({
                "id": m.id,
                "name": m.name,
                "description": m.description,
                "origin": origin(ext.origin),
                "enabled": enabled.contains(&m.id),
                "blocked_by_disable_user_extensions": no_user && ext.origin == Origin::User,
                "capabilities": m.capabilities.iter().map(|c| c.as_str()).collect::<Vec<_>>(),
            })
        })
        .collect();
    let problems: Vec<Value> = found
        .problems
        .iter()
        .map(|(path, why)| json!({"path": path.display().to_string(), "problem": why}))
        .collect();
    Ok(json!({
        "extensions": extensions,
        "disable_user_extensions": no_user,
        "invalid_manifests": problems,
    }))
}

/// Turn one installed extension on or off. Returns the old list for undo.
pub fn set_enabled(store: &Store, dirs: &Dirs, id: &str, enabled: bool) -> ToolResult {
    let found = discovery::discover(dirs);
    let Some(ext) = found.extensions.get(id) else {
        return Err(ToolError::new(format!(
            "no installed Tuna extension has id {id}; call list_extensions"
        )));
    };
    let settings = store.settings(&store.lookup(SCHEMA)?);
    if !settings.is_writable(ENABLED) {
        return Err(ToolError::new(format!(
            "{SCHEMA} {ENABLED} is locked by the system administrator"
        )));
    }
    let old: Vec<String> = settings
        .strv(ENABLED)
        .iter()
        .map(|s| s.to_string())
        .collect();
    let was = old.iter().any(|e| e == id);
    let mut new: Vec<String> = old.iter().filter(|e| *e != id).cloned().collect();
    if enabled {
        new.push(id.to_owned());
    }
    if was != enabled {
        settings
            .set_strv(ENABLED, new.iter().map(String::as_str).collect::<Vec<_>>())
            .map_err(|e| ToolError::new(format!("{SCHEMA} {ENABLED}: {e}")))?;
        gio::Settings::sync();
    }
    let caps: Vec<&str> = ext
        .manifest
        .capabilities
        .iter()
        .map(|c| c.as_str())
        .collect();
    Ok(json!({
        "id": id,
        "was_enabled": was,
        "enabled": enabled,
        "changed": was != enabled,
        "granted_capabilities": if enabled { caps } else { Vec::new() },
        "blocked_by_disable_user_extensions":
            enabled && ext.origin == Origin::User && settings.boolean(NO_USER),
        "old_enabled_extensions": old,
        "undo": {"tool": "set_extension_enabled", "arguments": {"id": id, "enabled": was}},
    }))
}
