//! The remote of G-CLOUDDRIVE-MOUNT-FLATPAK (P-EX-CLOUDDRIVE): the tests'
//! stand-in for Online Accounts, with one account on their loopback server
//! shaped like Nextcloud. That has `report.txt` and `offline.txt`.
//!
//! Usage: flatpak-proof-server
//!
//! Serves on the session bus, prints "ready", and then answers one line of
//! standard input with one line of JSON:
//!
//! - `read PATH`: `{"content": "..."}`, or `{"content": null}` for no such file;
//! - `paths`: the paths of the files of the server;
//! - `requests`: "METHOD TARGET" of each request so far;
//! - `offline` and `online`: the server closes each connection, or answers again.

// Only part of the tests' stand-ins is used.
#![allow(dead_code)]

#[path = "../tests/support/bus.rs"]
mod bus;
#[path = "../tests/support/goa.rs"]
mod goa;
#[path = "../tests/support/webdav.rs"]
mod webdav;

use std::io::BufRead;

use serde_json::json;

fn main() {
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").expect("a session bus");
    let server = webdav::DavServer::with(&[
        ("report.txt", "the report, as the server has it"),
        ("offline.txt", "kept on the server"),
    ]);
    let _accounts = goa::Goa::start(&address, &[goa::Account::nextcloud("proof", &server)]);
    println!("flatpak-proof-server: ready");
    for line in std::io::stdin().lock().lines() {
        let line = line.unwrap();
        let (command, argument) = line.split_once(' ').unwrap_or((line.as_str(), ""));
        let answer = match command {
            "read" => json!({ "content": server.read(argument) }),
            "paths" => json!(server.paths()),
            "requests" => json!(server.requests()),
            "offline" | "online" => {
                server.set_offline(command == "offline");
                json!({ "offline": command == "offline" })
            }
            _ => json!({ "error": "no such command" }),
        };
        println!("{answer}");
    }
}
