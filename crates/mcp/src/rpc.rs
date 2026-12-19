//! MCP's stdio transport: JSON-RPC 2.0, one message per line.
//!
//! A tools-only server answers `initialize`, `ping`, `tools/list` and
//! `tools/call`, and takes the `notifications/*` the client sends. Nothing
//! but protocol messages is written to stdout; diagnostics go to stderr.

use std::io::{self, BufRead, Write};

use serde_json::{json, Map, Value};

use crate::system::release_version;
use crate::tools::{descriptors, Toolbox, UnknownTool};

/// MCP revisions this server speaks, newest last. A client asking for one
/// gets it back; any other gets the newest.
pub const PROTOCOL_VERSIONS: &[&str] = &["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];

/// Longest message accepted; a longer line is discarded with a parse error.
pub const MAX_MESSAGE_BYTES: usize = 1 << 20;

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

const INSTRUCTIONS: &str = "Tuna Desktop's settings, extensions, status and logs. \
Before set_setting, reset_setting or set_extension_enabled, tell the user what will change \
and wait for their confirmation. Every write returns old_value and an undo call; keep them \
to offer an undo. Never edit dconf databases or the user's config files directly.";

pub struct Server {
    pub toolbox: Toolbox,
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn ok(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

impl Server {
    /// Answer one message; `None` for a notification.
    pub fn handle(&self, line: &str) -> Option<Value> {
        let message: Value = match serde_json::from_str(line) {
            Ok(m) => m,
            Err(e) => {
                return Some(error(
                    Value::Null,
                    PARSE_ERROR,
                    &format!("parse error: {e}"),
                ))
            }
        };
        let Some(object) = message.as_object() else {
            // Batches left JSON-RPC in MCP 2025-06-18.
            return Some(error(
                Value::Null,
                INVALID_REQUEST,
                "expected one JSON-RPC object",
            ));
        };
        let id = object.get("id").cloned();
        let valid_id = matches!(id, None | Some(Value::String(_)) | Some(Value::Number(_)));
        let method = object.get("method").and_then(Value::as_str);
        if object.get("jsonrpc") != Some(&json!("2.0")) || !valid_id {
            return Some(error(
                id.unwrap_or(Value::Null),
                INVALID_REQUEST,
                "not a JSON-RPC 2.0 message",
            ));
        }
        let Some(method) = method else {
            // A response to a request we never send; ignore it.
            return None;
        };
        let id = id?; // Notifications get no answer.
        let empty = Map::new();
        let params = match object.get("params") {
            None => &empty,
            Some(Value::Object(p)) => p,
            Some(_) => return Some(error(id, INVALID_PARAMS, "params must be an object")),
        };
        Some(match method {
            "initialize" => {
                let asked = params.get("protocolVersion").and_then(Value::as_str);
                let version = asked
                    .filter(|v| PROTOCOL_VERSIONS.contains(v))
                    .unwrap_or(PROTOCOL_VERSIONS[PROTOCOL_VERSIONS.len() - 1]);
                ok(
                    id,
                    json!({
                        "protocolVersion": version,
                        "capabilities": {"tools": {"listChanged": false}},
                        "serverInfo": {"name": "tuna-mcp", "title": "Tuna Desktop",
                                       "version": release_version()},
                        "instructions": INSTRUCTIONS,
                    }),
                )
            }
            "ping" => ok(id, json!({})),
            "tools/list" => ok(id, json!({"tools": descriptors()})),
            "tools/call" => {
                let Some(name) = params.get("name").and_then(Value::as_str) else {
                    return Some(error(id, INVALID_PARAMS, "tools/call needs a tool name"));
                };
                let args = match params.get("arguments") {
                    None | Some(Value::Null) => &empty,
                    Some(Value::Object(a)) => a,
                    Some(_) => {
                        return Some(error(id, INVALID_PARAMS, "arguments must be an object"))
                    }
                };
                match self.toolbox.call(name, args) {
                    Err(UnknownTool) => error(id, INVALID_PARAMS, &format!("unknown tool {name}")),
                    Ok(Ok(value)) => ok(
                        id,
                        json!({
                            "content": [{"type": "text", "text": value.to_string()}],
                            "structuredContent": value,
                            "isError": false,
                        }),
                    ),
                    Ok(Err(e)) => ok(
                        id,
                        json!({"content": [{"type": "text", "text": e.0}], "isError": true}),
                    ),
                }
            }
            _ => error(id, METHOD_NOT_FOUND, &format!("method {method} not found")),
        })
    }

    /// Serve until `input` closes.
    pub fn serve(&self, mut input: impl BufRead, mut output: impl Write) -> io::Result<()> {
        let mut buf = Vec::new();
        loop {
            buf.clear();
            let read = io::Read::take(&mut input, MAX_MESSAGE_BYTES as u64 + 1)
                .read_until(b'\n', &mut buf)?;
            if read == 0 {
                return Ok(());
            }
            let reply = if buf.len() > MAX_MESSAGE_BYTES && buf.last() != Some(&b'\n') {
                // Drop the rest of the oversized line.
                let mut rest = Vec::new();
                input.read_until(b'\n', &mut rest)?;
                Some(error(Value::Null, PARSE_ERROR, "message too long"))
            } else {
                let line = String::from_utf8_lossy(&buf);
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                self.handle(line)
            };
            if let Some(reply) = reply {
                serde_json::to_writer(&mut output, &reply)?;
                output.write_all(b"\n")?;
                output.flush()?;
            }
        }
    }
}
