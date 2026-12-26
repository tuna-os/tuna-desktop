//! The app of G-CLOUDDRIVE-MOUNT-FLATPAK (P-EX-CLOUDDRIVE): what a Flatpak
//! without filesystem permissions does with the files of a cloud drive. It
//! reaches them only through the file chooser portal and the document portal.
//!
//! Usage: flatpak-proof-app choose-open
//!        flatpak-proof-app choose-save NAME CONTENT
//!        flatpak-proof-app read PATH
//!        flatpak-proof-app write PATH CONTENT
//!        flatpak-proof-app serve
//!
//! Prints one line of JSON and exits 0, also when the portal or a file fails:
//! the proof reads the failure from the line. `write` and the save of
//! `choose-save` replace the content, as an app that saves in place does.
//!
//! `serve` stays running: it prints `{"ready": true}`, and then answers each
//! line of standard input, a JSON object, with one line. `{"command": "read",
//! "path": PATH}` and `{"command": "write", "path": PATH, "content": TEXT}`
//! answer as the commands above do; `{"command": "quit"}` ends it. A file that
//! is not answered within `SERVE_LIMIT`, or within the `"timeout"` seconds
//! that the line asks for (at most `SERVE_CEILING`), is answered with
//! `{"timeout": true}` and the next line is taken, so that a read that hangs is told from one that
//! fails. An app that is already running is how the proof shows what a sandbox
//! sees of a mount that was made after it started.

use std::collections::HashMap;
use std::io::BufRead;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use futures_lite::StreamExt;
use serde_json::{json, Value as Json};
use zbus::zvariant::{OwnedVariant, Variant};
use zbus::{Connection, Proxy};

const DESTINATION: &str = "org.freedesktop.portal.Desktop";
const PORTAL: &str = "/org/freedesktop/portal/desktop";
const CHOOSER: &str = "org.freedesktop.portal.FileChooser";
const REQUEST: &str = "org.freedesktop.portal.Request";
const TOKEN: &str = "flatpak_proof";
/// The longest that `serve` waits for a file operation.
const SERVE_LIMIT: Duration = Duration::from_secs(30);
/// The most that a line may ask `serve` to wait with its `"timeout"`.
const SERVE_CEILING: Duration = Duration::from_secs(170);

/// Where this sandbox has a document that the portal named by its path on the
/// host: the portal's folder is at the same place in each, but the host's
/// runtime folder need not be `/run/user/<uid>`.
fn in_the_sandbox(path: &str) -> PathBuf {
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    match path.find("/doc/") {
        Some(at) if !PathBuf::from(path).exists() && !runtime.is_empty() => {
            PathBuf::from(format!("{runtime}{}", &path[at..]))
        }
        _ => PathBuf::from(path),
    }
}

/// The answer of a chooser: its response code and the paths of the files it
/// gave.
async fn choose(
    method: &str,
    options: HashMap<&str, Variant<'_>>,
) -> zbus::Result<(u32, Vec<String>)> {
    let connection = Connection::session().await?;
    let sender = connection
        .unique_name()
        .map(|name| name.trim_start_matches(':').replace('.', "_"))
        .unwrap_or_default();
    let request = format!("{PORTAL}/request/{sender}/{TOKEN}");
    // The answer may come before the call returns.
    let mut answers = Proxy::new(&connection, DESTINATION, request.as_str(), REQUEST)
        .await?
        .receive_signal("Response")
        .await?;
    let proxy = Proxy::new(&connection, DESTINATION, PORTAL, CHOOSER).await?;
    let mut options = options;
    options.insert("handle_token", Variant::from(TOKEN));
    proxy
        .call_method(method, &("", "Cloud drive proof", options))
        .await?;
    let message = answers.next().await.expect("the portal answers");
    let (code, results): (u32, HashMap<String, OwnedVariant>) = message.body().deserialize()?;
    let uris = results
        .get("uris")
        .and_then(|value| Vec::<String>::try_from(value.try_clone().ok()?).ok())
        .unwrap_or_default();
    let paths = uris
        .iter()
        .filter_map(|uri| uri.strip_prefix("file://"))
        .map(|path| {
            let decoded = percent_encoding::percent_decode_str(path).decode_utf8_lossy();
            decoded.into_owned()
        })
        .collect();
    Ok((code, paths))
}

fn read(path: &str) -> Json {
    match std::fs::read_to_string(in_the_sandbox(path)) {
        Ok(content) => json!({ "content": content }),
        Err(error) => json!({ "error": error.to_string(), "errno": error.raw_os_error() }),
    }
}

fn write(path: &str, content: &str) -> Json {
    match std::fs::write(in_the_sandbox(path), content) {
        Ok(()) => json!({ "written": path }),
        Err(error) => json!({ "error": error.to_string(), "errno": error.raw_os_error() }),
    }
}

fn answer(chosen: zbus::Result<(u32, Vec<String>)>) -> Json {
    match chosen {
        Ok((code, paths)) => json!({ "response": code, "paths": paths }),
        Err(error) => json!({ "portal_error": error.to_string() }),
    }
}

/// The answer to one line of `serve`'s standard input, or `None` for the end.
/// The line is a JSON object; a line that is not gets an object with `error`.
fn command(line: &str) -> Option<Json> {
    let Ok(Json::Object(request)) = serde_json::from_str::<Json>(line) else {
        return Some(json!({ "error": "not a JSON object" }));
    };
    let text = |name: &str| request.get(name).and_then(Json::as_str);
    Some(match (text("command"), text("path")) {
        (Some("quit"), _) => return None,
        (Some("read"), Some(path)) => read(path),
        (Some("write"), Some(path)) => write(path, text("content").unwrap_or_default()),
        _ => json!({ "error": "no such command" }),
    })
}

/// How long a line lets `serve` wait: its `"timeout"` in seconds, up to
/// `SERVE_CEILING`, else `SERVE_LIMIT`.
fn limit_of(line: &str) -> Duration {
    serde_json::from_str::<Json>(line)
        .ok()
        .and_then(|request| request.get("timeout")?.as_f64())
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
        .map_or(SERVE_LIMIT, |seconds| {
            Duration::from_secs_f64(seconds).min(SERVE_CEILING)
        })
}

/// [`command`] on a thread of its own, so that a hang is an answer.
fn command_within_limit(line: String) -> Option<Json> {
    let limit = limit_of(&line);
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(command(&line));
    });
    match receiver.recv_timeout(limit) {
        Ok(answer) => answer,
        Err(_) => Some(json!({ "timeout": true, "error": "no answer within the limit" })),
    }
}

fn serve() {
    println!("{}", json!({ "ready": true }));
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        match command_within_limit(line) {
            Some(answer) => println!("{answer}"),
            None => break,
        }
    }
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let line = match arguments[..] {
        ["choose-open"] => answer(zbus::block_on(choose("OpenFile", HashMap::new()))),
        ["choose-save", name, content] => {
            let options = HashMap::from([("current_name", Variant::from(name))]);
            let mut line = answer(zbus::block_on(choose("SaveFile", options)));
            let chosen = line["paths"][0].as_str().map(str::to_owned);
            if let Some(path) = chosen {
                line["write"] = write(&path, content);
            }
            line
        }
        ["serve"] => {
            serve();
            return;
        }
        ["read", path] => read(path),
        ["write", path, content] => write(path, content),
        _ => {
            eprintln!("flatpak-proof-app: no such command");
            std::process::exit(2);
        }
    };
    println!("{line}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_may_ask_for_a_longer_wait_up_to_the_ceiling() {
        assert_eq!(limit_of(r#"{"command": "read"}"#), SERVE_LIMIT);
        assert_eq!(limit_of(r#"{"timeout": 100}"#), Duration::from_secs(100));
        assert_eq!(limit_of(r#"{"timeout": 100000}"#), SERVE_CEILING);
        for bad in [r#"{"timeout": -1}"#, r#"{"timeout": "x"}"#, "nonsense"] {
            assert_eq!(limit_of(bad), SERVE_LIMIT);
        }
    }

    #[test]
    fn serve_reads_and_writes_many_times_and_quits() {
        let dir = std::env::temp_dir().join(format!("flatpak-proof-app-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt").display().to_string();
        let ask = |request: Json| command(&request.to_string());
        let written = ask(json!({ "command": "write", "path": file, "content": "one" }));
        assert_eq!(written.unwrap()["written"], file.as_str());
        for _ in 0..2 {
            let read = ask(json!({ "command": "read", "path": file }));
            assert_eq!(read.unwrap()["content"], "one");
        }
        assert!(ask(json!({ "command": "quit" })).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn serve_answers_a_failure_and_a_bad_line_with_an_object() {
        let missing = command(r#"{"command": "read", "path": "/nonexistent/none.txt"}"#).unwrap();
        assert!(missing["error"].is_string());
        assert_eq!(missing["errno"], 2);
        for line in ["", "nonsense", "[1]", "{}", r#"{"command": "read"}"#] {
            let answer = command(line).unwrap();
            assert!(answer["error"].is_string(), "{line}: {answer}");
        }
    }
}
