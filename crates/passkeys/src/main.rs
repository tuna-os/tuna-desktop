//! `tuna-passkey-host`: the native messaging host of credentialsd's browser
//! add-on (docs/passkeys.md). A browser starts it for each request, with one
//! message on stdin; it asks credentialsd and answers on stdout.
//!
//! It replaces credentialsd's own Python host, which writes every request and
//! credential to a log in /tmp. This one logs no message contents.

mod credentialsd;
mod message;

use std::io;
use std::sync::mpsc;
use std::thread;

use futures_lite::future::block_on;

use message::{Command, WebError};

fn answer(command: Command) -> Result<serde_json::Value, WebError> {
    match command {
        Command::Capabilities => Ok(message::capabilities()),
        Command::Credential {
            ceremony,
            public_key,
            origin,
            top_origin,
            timeout,
        } => {
            let (sender, receiver) = mpsc::channel();
            thread::spawn(move || {
                let result = block_on(credentialsd::request(
                    ceremony,
                    &public_key,
                    &origin,
                    top_origin.as_deref(),
                ));
                let _ = sender.send(result);
            });
            // Exiting drops the connection, which cancels the request.
            receiver
                .recv_timeout(timeout)
                .unwrap_or_else(|_| Err(WebError::not_allowed("The request timed out")))
        }
    }
}

fn main() -> io::Result<()> {
    let request = message::read(&mut io::stdin().lock())?;
    let result = message::parse(&request).and_then(answer);
    message::write(&mut io::stdout().lock(), &message::reply(&request, result))
}
