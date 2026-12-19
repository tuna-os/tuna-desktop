//! GSettings access for the settings tools: allowlisted, typed and undoable.
//!
//! Every value goes through GSettings, never dconf directly, so the
//! schema's type, range and enum choices are checked by the same code GNOME
//! Settings uses, administrator locks (`is_writable`) are honoured and the
//! running shell sees the change through its usual change notification.

use gio::prelude::*;
use serde_json::{json, Value};

use crate::allowlist;

/// A tool failure the agent is shown (`isError: true`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolError(pub String);

impl ToolError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

pub type ToolResult = Result<Value, ToolError>;

/// The schemas and the backend every read and write goes through.
pub struct Store {
    source: gio::SettingsSchemaSource,
    backend: Option<gio::SettingsBackend>,
}

impl Store {
    /// The session's installed schemas and its default backend (dconf).
    pub fn system() -> Result<Self, String> {
        let source = gio::SettingsSchemaSource::default()
            .ok_or_else(|| "no GSettings schemas are installed".to_owned())?;
        Ok(Self {
            source,
            backend: None,
        })
    }

    /// A store over the given schemas and backend (tests: a compiled
    /// schema directory and the memory backend).
    pub fn with(source: gio::SettingsSchemaSource, backend: Option<gio::SettingsBackend>) -> Self {
        Self { source, backend }
    }

    /// Look up an installed, non-relocatable schema, with no allowlist
    /// check: for the fixed keys the crate itself writes (extensions).
    pub(crate) fn lookup(&self, id: &str) -> Result<gio::SettingsSchema, ToolError> {
        let schema = self
            .source
            .lookup(id, true)
            .ok_or_else(|| ToolError::new(format!("schema {id} is not installed")))?;
        if schema.path().is_none() {
            return Err(ToolError::new(format!(
                "schema {id} is relocatable; only fixed-path schemas are supported"
            )));
        }
        Ok(schema)
    }

    /// An allowlisted schema.
    fn allowed(&self, id: &str) -> Result<gio::SettingsSchema, ToolError> {
        if !allowlist::schema_allowed(id) {
            return Err(ToolError::new(format!(
                "schema {id} is not one Tuna Desktop documents (docs/settings-map.md); \
                 the tools do not read or change it. Call list_settings with no schema \
                 for the allowed ones"
            )));
        }
        self.lookup(id)
    }

    pub(crate) fn settings(&self, schema: &gio::SettingsSchema) -> gio::Settings {
        gio::Settings::new_full(schema, self.backend.as_ref(), None)
    }

    /// The allowed schemas, and whether each is installed.
    pub fn list_schemas(&self) -> Value {
        let schemas: Vec<Value> = allowlist::SETTINGS_SCHEMAS
            .iter()
            .map(|id| json!({"schema": id, "installed": self.lookup(id).is_ok()}))
            .collect();
        json!({ "schemas": schemas })
    }

    /// Every key of an allowed schema with its type, value, default and range.
    pub fn list(&self, id: &str) -> ToolResult {
        let schema = self.allowed(id)?;
        let settings = self.settings(&schema);
        let mut names = schema.list_keys();
        names.sort();
        let keys: Vec<Value> = names
            .iter()
            .map(|name| describe(id, &schema, &settings, name))
            .collect();
        Ok(json!({ "schema": id, "keys": keys }))
    }

    /// One key, described as `list` describes it.
    pub fn get(&self, id: &str, key: &str) -> ToolResult {
        let schema = self.allowed(id)?;
        require_key(&schema, id, key)?;
        Ok(describe(id, &schema, &self.settings(&schema), key))
    }

    /// Set a key from GVariant text (as `gsettings set` takes it), after
    /// checking its type and range. Returns the old value for undo.
    pub fn set(&self, id: &str, key: &str, value: &Value) -> ToolResult {
        let schema = self.allowed(id)?;
        require_key(&schema, id, key)?;
        let settings = self.settings(&schema);
        writable(id, key, &settings)?;
        let schema_key = schema.key(key);
        let new = parse_value(&schema_key, value)?;
        let old = settings.value(key);
        let old_was_default = settings.user_value(key).is_none();
        settings
            .set_value(key, &new)
            .map_err(|e| ToolError::new(format!("{id} {key}: {e}")))?;
        gio::Settings::sync();
        Ok(json!({
            "schema": id,
            "key": key,
            "old_value": old.print(false).as_str(),
            "new_value": settings.value(key).print(false).as_str(),
            "undo": undo(id, key, &old, old_was_default),
        }))
    }

    /// Reset a key to its schema default. Returns the old value for undo.
    pub fn reset(&self, id: &str, key: &str) -> ToolResult {
        let schema = self.allowed(id)?;
        require_key(&schema, id, key)?;
        let settings = self.settings(&schema);
        writable(id, key, &settings)?;
        let old = settings.value(key);
        let old_was_default = settings.user_value(key).is_none();
        settings.reset(key);
        gio::Settings::sync();
        Ok(json!({
            "schema": id,
            "key": key,
            "old_value": old.print(false).as_str(),
            "new_value": settings.value(key).print(false).as_str(),
            "undo": undo(id, key, &old, old_was_default),
        }))
    }
}

fn require_key(schema: &gio::SettingsSchema, id: &str, key: &str) -> Result<(), ToolError> {
    if schema.has_key(key) {
        Ok(())
    } else {
        Err(ToolError::new(format!("schema {id} has no key {key}")))
    }
}

fn writable(id: &str, key: &str, settings: &gio::Settings) -> Result<(), ToolError> {
    if !allowlist::key_writable(id, key) {
        return Err(ToolError::new(format!(
            "{id} {key} is the desktop's own bookkeeping, not a preference; it is read-only here"
        )));
    }
    if !settings.is_writable(key) {
        return Err(ToolError::new(format!(
            "{id} {key} is locked by the system administrator (dconf lockdown)"
        )));
    }
    Ok(())
}

/// The call that puts the old value back.
fn undo(id: &str, key: &str, old: &glib::Variant, old_was_default: bool) -> Value {
    if old_was_default {
        json!({"tool": "reset_setting", "arguments": {"schema": id, "key": key}})
    } else {
        json!({"tool": "set_setting",
               "arguments": {"schema": id, "key": key, "value": old.print(false).as_str()}})
    }
}

/// Turn the tool's `value` into a variant of the key's type.
///
/// A JSON string is GVariant text (`true`, `'dark'`, `['a', 'b']`); for a
/// string-typed key a bare word that is not GVariant text is taken as the
/// string itself. Any other JSON value is read as GVariant text through its
/// JSON spelling, which GVariant's text format shares for booleans,
/// numbers, string arrays and string dictionaries.
pub fn parse_value(
    key: &gio::SettingsSchemaKey,
    value: &Value,
) -> Result<glib::Variant, ToolError> {
    let ty = key.value_type();
    let text = match value {
        Value::String(s) => s.clone(),
        Value::Null => return Err(ToolError::new("value is required")),
        other => other.to_string(),
    };
    let parsed = glib::Variant::parse(Some(&ty), &text).or_else(|e| match value {
        Value::String(s) if ty.as_str() == "s" => Ok(s.to_variant()),
        _ => Err(e),
    });
    let variant = parsed.map_err(|e| {
        ToolError::new(format!(
            "{} {}: {text:?} is not a GVariant of type {} ({}); strings are quoted, \
             e.g. 'dark', arrays ['a', 'b']",
            key.name(),
            range_hint(key),
            ty.as_str(),
            e.message()
        ))
    })?;
    if !key.range_check(&variant) {
        return Err(ToolError::new(format!(
            "{}: {} is out of range; allowed: {}",
            key.name(),
            variant.print(false),
            range_hint(key)
        )));
    }
    Ok(variant)
}

/// `type`, `enum ['a', 'b']`, `flags [...]` or `range (min, max)`.
fn range_hint(key: &gio::SettingsSchemaKey) -> String {
    let (kind, detail) = range(key);
    match detail {
        Some(detail) => format!("{kind} {detail}"),
        None => format!("any {}", key.value_type().as_str()),
    }
}

fn range(key: &gio::SettingsSchemaKey) -> (String, Option<String>) {
    let range = key.range();
    let kind = range
        .try_child_value(0)
        .and_then(|v| v.str().map(str::to_owned))
        .unwrap_or_else(|| "type".to_owned());
    let detail = range
        .try_child_value(1)
        .and_then(|v| v.as_variant())
        .filter(|_| kind != "type")
        .map(|v| v.print(false).to_string());
    (kind, detail)
}

fn describe(id: &str, schema: &gio::SettingsSchema, settings: &gio::Settings, name: &str) -> Value {
    let key = schema.key(name);
    let (kind, allowed) = range(&key);
    json!({
        "key": name,
        "type": key.value_type().as_str(),
        "value": settings.value(name).print(false).as_str(),
        "default": key.default_value().print(false).as_str(),
        "is_default": settings.user_value(name).is_none(),
        "range": kind,
        "allowed": allowed,
        "writable": allowlist::key_writable(id, name) && settings.is_writable(name),
        "summary": key.summary().map(|s| s.to_string()),
    })
}
