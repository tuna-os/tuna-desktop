//! Device listing and settings keys for the recording sources card, shared
//! with Runa without GTK.

use std::process::Command;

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

/// The microphones `pactl` sees right now.
pub fn list_microphones() -> Vec<Choice> {
    let listing = Command::new("pactl")
        .args(["-f", "json", "list", "sources"])
        .output()
        .map(|out| out.stdout)
        .map_err(|e| eprintln!("tuna: microphones were not listed: {e}"))
        .unwrap_or_default();
    microphones(&listing)
}

#[cfg(test)]
mod tests {
    use super::*;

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
