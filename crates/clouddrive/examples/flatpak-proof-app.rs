//! The app of G-CLOUDDRIVE-MOUNT-FLATPAK (P-EX-CLOUDDRIVE): what a Flatpak
//! without filesystem permissions does with the files of a cloud drive. It
//! reaches them only through the file chooser portal and the document portal.
//!
//! Usage: flatpak-proof-app choose-open
//!        flatpak-proof-app choose-save NAME CONTENT
//!        flatpak-proof-app read PATH
//!        flatpak-proof-app write PATH CONTENT
//!
//! Prints one line of JSON and exits 0, also when the portal or a file fails:
//! the proof reads the failure from the line. `write` and the save of
//! `choose-save` replace the content, as an app that saves in place does.

use std::collections::HashMap;
use std::path::PathBuf;

use futures_lite::StreamExt;
use serde_json::{json, Value as Json};
use zbus::zvariant::{OwnedVariant, Variant};
use zbus::{Connection, Proxy};

const DESTINATION: &str = "org.freedesktop.portal.Desktop";
const PORTAL: &str = "/org/freedesktop/portal/desktop";
const CHOOSER: &str = "org.freedesktop.portal.FileChooser";
const REQUEST: &str = "org.freedesktop.portal.Request";
const TOKEN: &str = "flatpak_proof";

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
        ["read", path] => read(path),
        ["write", path, content] => write(path, content),
        _ => {
            eprintln!("flatpak-proof-app: no such command");
            std::process::exit(2);
        }
    };
    println!("{line}");
}
