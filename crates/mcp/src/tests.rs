//! The tools against Tuna's real schema (compiled by the real schema
//! compiler) and GSettings' memory backend, and the JSON-RPC handshake
//! over an in-memory pipe.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use tuna_extension::discovery::Origin;

use crate::rpc::Server;
use crate::settings::Store;
use crate::tools::Toolbox;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Compile Tuna's shipped schema, plus a stand-in for one GNOME schema
/// from the settings map, into `dir`.
pub(crate) fn compile_schemas(dir: &Path) {
    std::fs::copy(
        repo().join("share/glib-2.0/schemas/org.tuna.shell.gschema.xml"),
        dir.join("org.tuna.shell.gschema.xml"),
    )
    .unwrap();
    std::fs::write(
        dir.join("proof.gschema.xml"),
        "<schemalist>\
         <enum id='proof.ColorScheme'><value nick='default' value='0'/>\
         <value nick='prefer-dark' value='1'/><value nick='prefer-light' value='2'/></enum>\
         <schema id='org.gnome.desktop.interface' path='/org/gnome/desktop/interface/'>\
         <key name='color-scheme' enum='proof.ColorScheme'><default>'default'</default></key>\
         <key name='clock-format' type='s'><default>'24h'</default></key>\
         <key name='text-scaling-factor' type='d'><range min='0.5' max='3.0'/><default>1.0</default></key>\
         </schema>\
         <schema id='org.gnome.desktop.lockdown' path='/org/gnome/desktop/lockdown/'>\
         <key name='disable-lock-screen' type='b'><default>false</default></key>\
         </schema></schemalist>",
    )
    .unwrap();
    let status = std::process::Command::new("timeout")
        .args(["--kill-after=2s", "10s", "glib-compile-schemas"])
        .arg(dir)
        .status()
        .expect("the real schema compiler must run");
    assert!(status.success(), "glib-compile-schemas failed");
}

struct Fixture {
    _dir: tempfile::TempDir,
    server: Server,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    compile_schemas(dir.path());
    let source = gio::SettingsSchemaSource::from_directory(dir.path(), None, false).unwrap();
    let store = Store::with(source, Some(gio::memory_settings_backend_new()));
    let extension_dirs = vec![(repo().join("share/tuna/extensions"), Origin::System)];
    Fixture {
        _dir: dir,
        server: Server {
            toolbox: Toolbox {
                store,
                extension_dirs,
            },
        },
    }
}

impl Fixture {
    /// Call a tool; the result object.
    fn call(&self, name: &str, arguments: Value) -> Value {
        let request = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call",
                             "params": {"name": name, "arguments": arguments}});
        let reply = self.server.handle(&request.to_string()).unwrap();
        assert_eq!(reply["id"], 7);
        reply["result"].clone()
    }

    fn ok(&self, name: &str, arguments: Value) -> Value {
        let result = self.call(name, arguments);
        assert_eq!(result["isError"], false, "{result}");
        result["structuredContent"].clone()
    }

    fn refused(&self, name: &str, arguments: Value) -> String {
        let result = self.call(name, arguments);
        assert_eq!(result["isError"], true, "{result}");
        result["content"][0]["text"].as_str().unwrap().to_owned()
    }
}

#[test]
fn set_setting_writes_an_allowed_key_and_returns_the_undo() {
    let f = fixture();
    let set = f.ok(
        "set_setting",
        json!({"schema": "org.tuna.shell.dock", "key": "enabled", "value": "true"}),
    );
    assert_eq!(set["old_value"], "false");
    assert_eq!(set["new_value"], "true");
    assert_eq!(set["undo"]["tool"], "reset_setting");
    let got = f.ok(
        "get_setting",
        json!({"schema": "org.tuna.shell.dock", "key": "enabled"}),
    );
    assert_eq!(got["value"], "true");
    assert_eq!(got["is_default"], false);

    // A second write's undo restores the first value, not the default.
    let again = f.ok(
        "set_setting",
        json!({"schema": "org.tuna.shell.dock", "key": "enabled", "value": false}),
    );
    assert_eq!(again["undo"]["tool"], "set_setting");
    assert_eq!(again["undo"]["arguments"]["value"], "true");

    let reset = f.ok(
        "reset_setting",
        json!({"schema": "org.tuna.shell.dock", "key": "enabled"}),
    );
    assert_eq!(reset["old_value"], "false");
    let got = f.ok(
        "get_setting",
        json!({"schema": "org.tuna.shell.dock", "key": "enabled"}),
    );
    assert_eq!(got["is_default"], true);
}

#[test]
fn writes_to_schemas_outside_the_allowlist_are_refused() {
    let f = fixture();
    // Installed, but not a documented settings schema: extensions are
    // switched only by set_extension_enabled, lockdown never.
    for (schema, key, value) in [
        (
            "org.tuna.shell.extensions",
            "enabled-extensions",
            "['org.tuna.extensions.Tailscale']",
        ),
        (
            "org.tuna.shell.extensions",
            "revoked-capabilities",
            "@a{sas} {}",
        ),
        ("org.gnome.desktop.lockdown", "disable-lock-screen", "true"),
        ("org.example.Missing", "anything", "true"),
    ] {
        let why = f.refused(
            "set_setting",
            json!({"schema": schema, "key": key, "value": value}),
        );
        assert!(why.contains("not one Tuna Desktop documents"), "{why}");
        f.refused("reset_setting", json!({"schema": schema, "key": key}));
        f.refused("get_setting", json!({"schema": schema, "key": key}));
    }
    // Nothing reached the backend.
    let store = &f.server.toolbox.store;
    let ext = store.settings(&store.lookup("org.tuna.shell.extensions").unwrap());
    use gio::prelude::*;
    assert!(ext.strv("enabled-extensions").is_empty());
}

#[test]
fn values_are_checked_against_the_key_type_and_range() {
    let f = fixture();
    let blur = |key: &str, value: Value| json!({"schema": "org.tuna.shell.blur", "key": key, "value": value});
    // Wrong type for a boolean.
    let why = f.refused("set_setting", blur("enabled", json!("'yes'")));
    assert!(why.contains("type b"), "{why}");
    f.refused("set_setting", blur("enabled", json!(1)));
    // Unknown key.
    let why = f.refused("set_setting", blur("no-such-key", json!(true)));
    assert!(why.contains("has no key"), "{why}");
    // Enum: only the schema's nicks.
    let filter =
        |v: Value| json!({"schema": "org.tuna.shell.color-filter", "key": "filter", "value": v});
    let why = f.refused("set_setting", filter(json!("'sepia'")));
    assert!(why.contains("grayscale"), "lists the allowed values: {why}");
    f.ok("set_setting", filter(json!("'grayscale'")));
    // A bare word is accepted for a string-typed enum key too.
    f.ok("set_setting", filter(json!("tritanopia-correction")));
    // Numeric range from the schema.
    let scale = |v: Value| json!({"schema": "org.gnome.desktop.interface", "key": "text-scaling-factor", "value": v});
    let why = f.refused("set_setting", scale(json!(9.0)));
    assert!(why.contains("out of range"), "{why}");
    f.ok("set_setting", scale(json!(1.25)));
    // JSON arrays map onto string arrays.
    let names = json!({"schema": "org.tuna.shell.audio-devices", "key": "excluded-output-names",
                       "value": ["HDMI – Monitor"]});
    assert_eq!(
        f.ok("set_setting", names)["new_value"],
        "['HDMI – Monitor']"
    );
    // Bookkeeping keys are read-only even in an allowed schema.
    let why = f.refused(
        "set_setting",
        json!({"schema": "org.tuna.shell.audio-devices", "key": "migrated", "value": true}),
    );
    assert!(why.contains("read-only"), "{why}");
}

#[test]
fn list_settings_shows_the_allowlist_and_typed_keys() {
    let f = fixture();
    let all = f.ok("list_settings", json!({}));
    let schemas = all["schemas"].as_array().unwrap();
    assert!(schemas
        .iter()
        .any(|s| s["schema"] == "org.tuna.shell.dock" && s["installed"] == true));
    assert!(!schemas
        .iter()
        .any(|s| s["schema"] == "org.tuna.shell.extensions"));
    let filter = f.ok(
        "list_settings",
        json!({"schema": "org.tuna.shell.color-filter"}),
    );
    let key = filter["keys"]
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["key"] == "filter")
        .unwrap()
        .clone();
    assert_eq!(key["range"], "enum");
    assert!(key["allowed"].as_str().unwrap().contains("grayscale"));
}

#[test]
fn extensions_are_switched_through_enabled_extensions() {
    let f = fixture();
    let list = f.ok("list_extensions", json!({}));
    let tailscale = list["extensions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "org.tuna.extensions.Tailscale")
        .expect("shipped manifest is found")
        .clone();
    assert_eq!(tailscale["enabled"], false);

    let on = f.ok(
        "set_extension_enabled",
        json!({"id": "org.tuna.extensions.Tailscale", "enabled": true}),
    );
    assert_eq!(on["was_enabled"], false);
    assert!(on["granted_capabilities"]
        .as_array()
        .unwrap()
        .contains(&json!("send-notification")));
    assert_eq!(on["undo"]["arguments"]["enabled"], false);
    let list = f.ok("list_extensions", json!({}));
    assert!(list["extensions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["id"] == "org.tuna.extensions.Tailscale" && e["enabled"] == true));

    let off = f.ok(
        "set_extension_enabled",
        json!({"id": "org.tuna.extensions.Tailscale", "enabled": false}),
    );
    assert_eq!(
        off["old_enabled_extensions"],
        json!(["org.tuna.extensions.Tailscale"])
    );

    // Only installed ids.
    let why = f.refused(
        "set_extension_enabled",
        json!({"id": "org.evil.Anything", "enabled": true}),
    );
    assert!(why.contains("no installed Tuna extension"), "{why}");
}

#[test]
fn logs_refuse_other_units_and_oversized_reads() {
    let f = fixture();
    f.refused("recent_logs", json!({"unit": "sshd.service"}));
    f.refused(
        "recent_logs",
        json!({"unit": "tuna-identityd.service", "lines": 501}),
    );
}

#[test]
fn jsonrpc_handshake_list_and_call_round_trip_over_a_pipe() {
    let f = fixture();
    let (reader, writer) = std::io::pipe().unwrap();
    let (out_reader, out_writer) = std::io::pipe().unwrap();
    let client = std::thread::spawn(move || {
        let mut replies = BufReader::new(out_reader).lines();
        let writer = std::cell::RefCell::new(writer);
        let send = |v: Value| {
            writer
                .borrow_mut()
                .write_all(format!("{v}\n").as_bytes())
                .unwrap();
        };
        let mut next =
            || -> Value { serde_json::from_str(&replies.next().unwrap().unwrap()).unwrap() };
        send(
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "test", "version": "0"}}}),
        );
        let init = next();
        send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        send(json!({"jsonrpc": "2.0", "id": "two", "method": "tools/list"}));
        let list = next();
        send(
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {
            "name": "set_setting",
            "arguments": {"schema": "org.tuna.shell.wm", "key": "corner-tiling", "value": "true"}}}),
        );
        let call = next();
        send(
            json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {
            "name": "set_setting",
            "arguments": {"schema": "org.tuna.shell.extensions", "key": "gnome-migrated", "value": "true"}}}),
        );
        let refused = next();
        writer.borrow_mut().write_all(b"{not json\n").unwrap();
        let garbage = next();
        send(json!({"jsonrpc": "2.0", "id": 5, "method": "resources/list"}));
        let unknown = next();
        send(
            json!({"jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {"name": "rm_rf"}}),
        );
        let bad_tool = next();
        drop(writer);
        assert!(replies.next().is_none(), "no reply to the notification");
        (init, list, call, refused, garbage, unknown, bad_tool)
    });
    f.server.serve(BufReader::new(reader), out_writer).unwrap();
    let (init, list, call, refused, garbage, unknown, bad_tool) = client.join().unwrap();

    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(init["result"]["serverInfo"]["name"], "tuna-mcp");
    assert!(init["result"]["capabilities"]["tools"].is_object());

    assert_eq!(list["id"], "two");
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "list_settings",
            "get_setting",
            "set_setting",
            "reset_setting",
            "list_extensions",
            "set_extension_enabled",
            "shell_status",
            "recent_logs"
        ]
    );
    for tool in list["result"]["tools"].as_array().unwrap() {
        assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
    }

    assert_eq!(call["id"], 3);
    assert_eq!(call["result"]["isError"], false);
    assert_eq!(call["result"]["structuredContent"]["old_value"], "false");
    let text: Value =
        serde_json::from_str(call["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text["new_value"], "true");

    assert_eq!(refused["result"]["isError"], true);
    assert_eq!(garbage["error"]["code"], -32700);
    assert_eq!(garbage["id"], Value::Null);
    assert_eq!(unknown["error"]["code"], -32601);
    assert_eq!(bad_tool["error"]["code"], -32602);
}

#[test]
fn unknown_protocol_versions_get_the_newest_and_oversized_lines_are_dropped() {
    let f = fixture();
    let reply = f
        .server
        .handle(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}"#)
        .unwrap();
    assert_eq!(reply["result"]["protocolVersion"], "2025-11-25");
    assert!(f
        .server
        .handle(r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#)
        .unwrap()["error"]
        .is_object());
    assert!(f
        .server
        .handle(r#"{"jsonrpc":"1.0","id":1,"method":"ping"}"#)
        .unwrap()["error"]
        .is_object());

    let mut input = vec![b'x'; crate::rpc::MAX_MESSAGE_BYTES + 10];
    input.push(b'\n');
    input.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"ping\"}\n");
    let mut out = Vec::new();
    f.server.serve(&input[..], &mut out).unwrap();
    let replies: Vec<Value> = out
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_slice(l).unwrap())
        .collect();
    assert_eq!(replies.len(), 2);
    assert_eq!(replies[0]["error"]["code"], -32700);
    assert_eq!(replies[1]["id"], 9);
}

/// Sharing needs a person's yes in the shell's dialog, and no program of
/// theirs, a coding agent included, is given a way to ask for it here (ADR
/// 0020).
#[test]
fn no_tool_requests_or_confirms_a_share() {
    for tool in crate::tools::descriptors() {
        let name = tool["name"].as_str().unwrap();
        assert!(!name.contains("share"), "{name}");
        let text = tool.to_string().to_lowercase();
        assert!(!text.contains("clouddrive"), "{name}");
    }
}
