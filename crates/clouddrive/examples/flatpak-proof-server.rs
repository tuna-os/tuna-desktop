//! The remote of G-CLOUDDRIVE-MOUNT-FLATPAK (P-EX-CLOUDDRIVE): the tests'
//! stand-in for Online Accounts, with one account on their loopback server
//! shaped like Nextcloud. That has `report.txt`, `offline.txt` and `slow.txt`.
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
//! - `offline` and `online`: the server closes each connection, or answers again;
//! - `hold PATH`: from now on each `GET` of the file waits, and the answer is
//!   `{"held": "PATH"}`. A `GET` that waits for [`HOLD_LIMIT`] is answered as
//!   if it had not been held, so that a proof that stops early leaves nothing
//!   waiting;
//! - `waiting PATH`: `{"waiting": N}`, the `GET`s of the file that wait now;
//! - `release PATH`: the `GET`s that wait, and the later ones, are answered, and
//!   the answer is `{"released": "PATH"}`.

// Only part of the tests' stand-ins is used.
#![allow(dead_code)]

#[path = "../tests/support/bus.rs"]
mod bus;
#[path = "../tests/support/goa.rs"]
mod goa;
#[path = "../tests/support/webdav.rs"]
mod webdav;

use std::io::BufRead;
use std::time::Duration;

use serde_json::json;

/// The longest that a held `GET` waits for `release`.
const HOLD_LIMIT: Duration = Duration::from_secs(180);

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
        "hold" => {
            server.hold_gets(argument, HOLD_LIMIT);
            json!({ "held": argument })
        }
        "waiting" => json!({ "waiting": server.waiting_gets(argument) }),
        "release" => {
            server.release_gets(argument);
            json!({ "released": argument })
        }
        _ => json!({ "error": "no such command" }),
    }
}

fn main() {
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").expect("a session bus");
    let server = webdav::DavServer::with(&[
        ("report.txt", "the report, as the server has it"),
        ("offline.txt", "kept on the server"),
        ("slow.txt", "the slow file, as the server has it"),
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
            "hold slow.txt",
            "waiting slow.txt",
            "release slow.txt",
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
        assert_eq!(answer(&server, "hold slow.txt")["held"], "slow.txt");
        assert_eq!(answer(&server, "waiting slow.txt")["waiting"], 0);
        assert_eq!(answer(&server, "release slow.txt")["released"], "slow.txt");
    }

    #[test]
    fn a_held_file_is_answered_after_the_release_and_the_others_at_once() {
        let server = webdav::DavServer::with(&[("report.txt", "r"), ("slow.txt", "s")]);
        assert_eq!(answer(&server, "hold slow.txt")["held"], "slow.txt");
        let engine = std::sync::Arc::new(server.engine());
        let waiter = {
            let engine = std::sync::Arc::clone(&engine);
            std::thread::spawn(move || {
                let mut got = Vec::new();
                tuna_clouddrive::engine::Engine::fetch(&*engine, "slow.txt", &mut got).unwrap();
                got
            })
        };
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while answer(&server, "waiting slow.txt")["waiting"] == 0 {
            assert!(std::time::Instant::now() < until, "no GET arrived");
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut other = Vec::new();
        tuna_clouddrive::engine::Engine::fetch(&*engine, "report.txt", &mut other).unwrap();
        assert_eq!(other, b"r");
        assert!(!waiter.is_finished());
        answer(&server, "release slow.txt");
        assert_eq!(waiter.join().unwrap(), b"s");
    }
}
