//! The installed binary end to end: an MCP client session over real
//! stdin/stdout, against Tuna's compiled schema and GSettings' memory
//! backend, so the user's own settings are never touched.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{json, Value};

#[test]
fn tuna_mcp_binary_serves_a_client_session_on_stdio() {
    let dir = tempfile::tempdir().unwrap();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::fs::copy(
        repo.join("share/glib-2.0/schemas/org.tuna.shell.gschema.xml"),
        dir.path().join("org.tuna.shell.gschema.xml"),
    )
    .unwrap();
    assert!(Command::new("glib-compile-schemas")
        .arg(dir.path())
        .status()
        .expect("the real schema compiler must run")
        .success());

    let mut child = Command::new(env!("CARGO_BIN_EXE_tuna-mcp"))
        .env("GSETTINGS_SCHEMA_DIR", dir.path())
        .env("GSETTINGS_BACKEND", "memory")
        .env("XDG_DATA_DIRS", repo.join("share"))
        .env("XDG_DATA_HOME", dir.path().join("data"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut request = |v: Value| -> Value {
        stdin.write_all(format!("{v}\n").as_bytes()).unwrap();
        stdin.flush().unwrap();
        serde_json::from_str(&stdout.next().unwrap().unwrap()).unwrap()
    };

    let init = request(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                   "clientInfo": {"name": "stdio-test", "version": "0"}}}));
    assert_eq!(init["result"]["serverInfo"]["name"], "tuna-mcp");
    let tools = request(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
    assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), 8);

    let call = |id: u32, name: &str, arguments: Value| {
        json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
               "params": {"name": name, "arguments": arguments}})
    };
    let set = request(call(
        3,
        "set_setting",
        json!({"schema": "org.tuna.shell.pointer", "key": "shake-to-find", "value": true}),
    ));
    assert_eq!(set["result"]["isError"], false, "{set}");
    assert_eq!(set["result"]["structuredContent"]["old_value"], "false");
    let get = request(call(
        4,
        "get_setting",
        json!({"schema": "org.tuna.shell.pointer", "key": "shake-to-find"}),
    ));
    assert_eq!(get["result"]["structuredContent"]["value"], "true");

    let refused = request(call(
        5,
        "set_setting",
        json!({"schema": "org.tuna.shell.extensions", "key": "disable-user-extensions", "value": true}),
    ));
    assert_eq!(refused["result"]["isError"], true);

    let ext = request(call(
        6,
        "set_extension_enabled",
        json!({"id": "org.tuna.extensions.AgentQuota", "enabled": true}),
    ));
    assert_eq!(ext["result"]["isError"], false, "{ext}");

    let status = request(call(7, "shell_status", json!({})));
    assert_eq!(status["result"]["isError"], false, "{status}");
    assert!(status["result"]["structuredContent"]["tuna_mcp_version"].is_string());

    drop(stdin);
    assert!(child.wait().unwrap().success());
}
