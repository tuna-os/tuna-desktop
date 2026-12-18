//! The tools `tools/list` advertises and `tools/call` runs.

use serde_json::{json, Map, Value};

use crate::extensions::{self, Dirs};
use crate::settings::{Store, ToolError, ToolResult};
use crate::system;

/// Everything the tools act on.
pub struct Toolbox {
    pub store: Store,
    pub extension_dirs: Dirs,
}

fn read_only() -> Value {
    json!({"readOnlyHint": true, "openWorldHint": false})
}

fn write(idempotent: bool) -> Value {
    json!({"readOnlyHint": false, "destructiveHint": false, "idempotentHint": idempotent,
           "openWorldHint": false})
}

/// The tool descriptors, as `tools/list` returns them.
pub fn descriptors() -> Vec<Value> {
    let schema_key = json!({
        "type": "object",
        "properties": {
            "schema": {"type": "string", "description": "GSettings schema id, e.g. org.tuna.shell.dock"},
            "key": {"type": "string", "description": "Key name, e.g. enabled"},
        },
        "required": ["schema", "key"],
        "additionalProperties": false,
    });
    vec![
        json!({
            "name": "list_settings",
            "title": "List Tuna Desktop settings",
            "description": "Without a schema: the GSettings schemas Tuna Desktop documents and these tools accept. With a schema: every key with its type, current value, default, allowed values and whether it can be written.",
            "inputSchema": {"type": "object",
                "properties": {"schema": {"type": "string", "description": "An allowed schema id"}},
                "additionalProperties": false},
            "annotations": read_only(),
        }),
        json!({
            "name": "get_setting",
            "title": "Read a setting",
            "description": "One key of an allowed schema: type, value, default and allowed values.",
            "inputSchema": schema_key,
            "annotations": read_only(),
        }),
        json!({
            "name": "set_setting",
            "title": "Change a setting",
            "description": "Set a key of an allowed schema. Propose the change and get the user's confirmation first. The value is GVariant text as `gsettings set` takes it (true, 42, 'dark', ['a', 'b']) and is checked against the key's type and range. Returns old_value and an undo call.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "schema": {"type": "string"},
                    "key": {"type": "string"},
                    "value": {"description": "GVariant text, or a JSON boolean, number, string array or string map"},
                },
                "required": ["schema", "key", "value"],
                "additionalProperties": false,
            },
            "annotations": write(true),
        }),
        json!({
            "name": "reset_setting",
            "title": "Reset a setting to its default",
            "description": "Reset a key of an allowed schema to the schema default. Confirm with the user first. Returns old_value and an undo call.",
            "inputSchema": schema_key,
            "annotations": write(true),
        }),
        json!({
            "name": "list_extensions",
            "title": "List Tuna extensions",
            "description": "Installed Tuna extensions (docs/extensions.md): id, name, whether enabled, and the capabilities enabling it grants.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
            "annotations": read_only(),
        }),
        json!({
            "name": "set_extension_enabled",
            "title": "Turn a Tuna extension on or off",
            "description": "Enable or disable an installed Tuna extension through org.tuna.shell.extensions enabled-extensions, as the Extensions app does. Enabling grants the capabilities the extension declares: tell the user which and confirm first. Returns the old state and an undo call.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "Extension id from list_extensions"},
                    "enabled": {"type": "boolean"},
                },
                "required": ["id", "enabled"],
                "additionalProperties": false,
            },
            "annotations": write(true),
        }),
        json!({
            "name": "shell_status",
            "title": "Tuna Desktop status",
            "description": "Versions, the session type and desktop, the Tuna processes running and the state of the session's user units.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
            "annotations": read_only(),
        }),
        json!({
            "name": "recent_logs",
            "title": "Recent session logs",
            "description": "The last lines of this boot's journal. Without a unit: Tuna Desktop's own tuna-* lines (compositor, shell). With a unit: that user unit (tuna-*, org.gnome.SettingsDaemon.*, xdg-desktop-portal*, pipewire, wireplumber, gnome-session*).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "unit": {"type": "string", "description": "User unit, e.g. tuna-identityd.service"},
                    "lines": {"type": "integer", "minimum": 1, "maximum": system::MAX_LOG_LINES,
                              "default": system::DEFAULT_LOG_LINES},
                },
                "additionalProperties": false,
            },
            "annotations": read_only(),
        }),
    ]
}

/// A tools/call name no tool has.
#[derive(Debug)]
pub struct UnknownTool;

fn string<'a>(args: &'a Map<String, Value>, name: &str) -> Result<&'a str, ToolError> {
    args.get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::new(format!("argument {name} (a string) is required")))
}

impl Toolbox {
    /// Run tool `name`.
    pub fn call(&self, name: &str, args: &Map<String, Value>) -> Result<ToolResult, UnknownTool> {
        Ok(match name {
            "list_settings" => match args.get("schema").and_then(Value::as_str) {
                None => Ok(self.store.list_schemas()),
                Some(schema) => self.store.list(schema),
            },
            "get_setting" => string(args, "schema")
                .and_then(|s| Ok((s, string(args, "key")?)))
                .and_then(|(s, k)| self.store.get(s, k)),
            "set_setting" => string(args, "schema")
                .and_then(|s| Ok((s, string(args, "key")?)))
                .and_then(|(s, k)| {
                    let value = args
                        .get("value")
                        .ok_or_else(|| ToolError::new("argument value is required"))?;
                    self.store.set(s, k, value)
                }),
            "reset_setting" => string(args, "schema")
                .and_then(|s| Ok((s, string(args, "key")?)))
                .and_then(|(s, k)| self.store.reset(s, k)),
            "list_extensions" => extensions::list(&self.store, &self.extension_dirs),
            "set_extension_enabled" => string(args, "id").and_then(|id| {
                let enabled = args
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| ToolError::new("argument enabled (a boolean) is required"))?;
                extensions::set_enabled(&self.store, &self.extension_dirs, id, enabled)
            }),
            "shell_status" => system::status(),
            "recent_logs" => {
                system::recent_logs(args.get("unit").and_then(Value::as_str), args.get("lines"))
            }
            _ => return Err(UnknownTool),
        })
    }
}
