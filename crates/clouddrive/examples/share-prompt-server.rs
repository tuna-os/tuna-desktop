//! The drive of G-CLOUDDRIVE-SHARE-PROMPT-SERVICE (P-EX-CLOUDDRIVE): the
//! tests' stand-in for Online Accounts, with one account on their loopback
//! server shaped like Nextcloud. That has `plan.odt`, shared with a person
//! (share 7) and by a public link (share 8).
//!
//! Usage: share-prompt-server LOG
//!
//! Serves on the session bus and appends each signed-in request to LOG as
//! "METHOD TARGET". Prints "ready".

// Only part of the tests' stand-ins is used.
#![allow(dead_code)]

#[path = "../tests/support/bus.rs"]
mod bus;
#[path = "../tests/support/goa.rs"]
mod goa;
#[path = "../tests/support/webdav.rs"]
mod webdav;

use std::io::Write;

fn main() {
    let log = std::env::args_os().nth(1).expect("LOG");
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").expect("a session bus");
    let server = webdav::DavServer::with(&[("plan.odt", "the plan")]);
    server.set_file_id("42");
    server.set_shares("plan.odt", &[(0, 1, "Sam Person"), (3, 1, "")]);
    server.set_sharees(&[(0, "sam7", "Sam Person", true)]);
    server.answer(move |request| {
        let mut log = std::fs::File::options()
            .append(true)
            .create(true)
            .open(&log)
            .unwrap();
        writeln!(log, "{} {}", request.method, request.target).unwrap();
        // The server answers as it does by itself.
        None
    });
    let _accounts = goa::Goa::start(&address, &[goa::Account::nextcloud("proof", &server)]);
    println!("share-prompt-server: ready");
    loop {
        std::thread::park();
    }
}
