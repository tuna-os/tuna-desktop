//! Device listing and settings keys for the recording sources card, shared
//! with Runa without GTK.

use std::io::{self, Read};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

pub const SCHEMA: &str = "org.tuna.shell.screenshot";
pub const CAMERA_KEY: &str = "webcam-device";
pub const MICROPHONE_KEY: &str = "microphone-device";

/// A choice: what is saved and passed on, and what is shown. The first of
/// each list is saved as nothing: leave it to the system.
pub type Choice = (String, String);

/// The microphones of `pactl -f json list sources`: every source that is not
/// the monitor of an output.
pub fn microphones(listing: &[u8]) -> Vec<Choice> {
    let sources: Vec<serde_json::Value> = serde_json::from_slice(listing).unwrap_or_default();
    sources
        .iter()
        .filter_map(|source| {
            let name = source["name"].as_str()?;
            let shown = source["description"].as_str().unwrap_or(name);
            (!name.ends_with(".monitor")).then(|| (name.to_owned(), shown.to_owned()))
        })
        .collect()
}

/// What `command` prints, unless it takes longer than `limit`.
fn output_within(command: &mut Command, limit: Duration) -> io::Result<Vec<u8>> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let stdout = child.stdout.take();
    let (send, receive) = mpsc::channel();
    // Read while it runs, so that a long listing can't fill the pipe and stall it.
    std::thread::spawn(move || {
        let mut printed = Vec::new();
        let read = stdout.map_or(Ok(0), |mut out| out.read_to_end(&mut printed));
        let _ = send.send(read.map(|_| printed));
    });
    let printed = receive
        .recv_timeout(limit)
        .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()));
    if printed.is_err() {
        let _ = child.kill();
    }
    let _ = child.wait();
    printed
}

/// The microphones `pactl` sees right now, none if the audio server doesn't answer.
pub fn list_microphones() -> Vec<Choice> {
    let mut pactl = Command::new("pactl");
    pactl.args(["-f", "json", "list", "sources"]);
    let listing = output_within(&mut pactl, Duration::from_secs(2))
        .map_err(|e| eprintln!("tuna: microphones were not listed: {e}"))
        .unwrap_or_default();
    microphones(&listing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wedged_program_is_given_up_on() {
        let started = std::time::Instant::now();
        let listed = output_within(Command::new("sleep").arg("5"), Duration::from_millis(100));
        assert_eq!(listed.map_err(|e| e.kind()), Err(io::ErrorKind::TimedOut));
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn a_program_that_answers_is_heard() {
        let listed = output_within(Command::new("echo").arg("[]"), Duration::from_secs(5));
        assert_eq!(listed.unwrap(), b"[]\n");
    }

    #[test]
    fn output_monitors_are_not_microphones() {
        let listing = br#"[
            {"name": "alsa_output.pci.monitor", "description": "Monitor of Speakers"},
            {"name": "alsa_input.usb", "description": "Insta360 Link 2C"}
        ]"#;
        assert_eq!(
            microphones(listing),
            [("alsa_input.usb".to_owned(), "Insta360 Link 2C".to_owned())]
        );
        assert!(microphones(b"not json").is_empty());
    }
}
