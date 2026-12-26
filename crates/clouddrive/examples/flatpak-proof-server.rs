//! The remote of G-CLOUDDRIVE-MOUNT-FLATPAK (P-EX-CLOUDDRIVE): the tests'
//! stand-in for Online Accounts, with one account on their loopback server
//! shaped like Nextcloud. That has `report.txt` and `offline.txt`.
//!
//! Usage: flatpak-proof-server
//!
//! Serves on the session bus, prints "ready", and then answers one line of
//! standard input with one line of JSON. Every answer is an object, which is
//! what the proof reads:
//!
//! - `read PATH`: `{"content": "..."}`, or `{"content": null}` for no such file;
//! - `paths`: `{"paths": [...]}`, the paths of the files of the server;
//! - `requests`: `{"requests": [...]}`, "METHOD TARGET" of each request so far;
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

/// The answer to one line of standard input. It is always an object.
fn answer(server: &webdav::DavServer, line: &str) -> serde_json::Value {
    let (command, argument) = line.split_once(' ').unwrap_or((line, ""));
    match command {
        "read" => json!({ "content": server.read(argument) }),
        "paths" => json!({ "paths": server.paths() }),
        "requests" => json!({ "requests": server.requests() }),
        "offline" | "online" => {
            server.set_offline(command == "offline");
            json!({ "offline": command == "offline" })
        }
        _ => json!({ "error": "no such command" }),
    }
}

fn main() {
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").expect("a session bus");
    let server = webdav::DavServer::with(&[
        ("report.txt", "the report, as the server has it"),
        ("offline.txt", "kept on the server"),
    ]);
    let _accounts = goa::Goa::start(&address, &[goa::Account::nextcloud("proof", &server)]);
    println!("flatpak-proof-server: ready");
    for line in std::io::stdin().lock().lines() {
        println!("{}", answer(&server, &line.unwrap()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_answer_is_an_object_that_names_what_it_holds() {
        let server = webdav::DavServer::with(&[("report.txt", "the report")]);
        for command in [
            "read report.txt",
            "read none.txt",
            "paths",
            "requests",
            "offline",
            "online",
            "nonsense",
        ] {
            assert!(
                answer(&server, command).is_object(),
                "{command} did not answer with an object"
            );
        }
        assert_eq!(answer(&server, "read report.txt")["content"], "the report");
        assert_eq!(answer(&server, "paths")["paths"], json!(["report.txt"]));
        assert!(answer(&server, "requests")["requests"].is_array());
        assert_eq!(answer(&server, "offline")["offline"], true);
        assert_eq!(answer(&server, "online")["offline"], false);
    }
}
