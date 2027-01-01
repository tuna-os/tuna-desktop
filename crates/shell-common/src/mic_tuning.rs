//! Which microphones get noise cancellation, and the PipeWire filter for each.
//!
//! The choice is `noise-cancelled-inputs` in `org.tuna.shell.audio-devices`:
//! the `node.name`s of microphones, which stay the same between sessions. Each
//! one that is connected gets a filter-chain with WirePlumber's "smart filter"
//! properties: apps go on recording from the microphone they chose, and
//! WirePlumber puts the filter in between. The filter takes no CPU until an app
//! records, since its own recording is passive.

use serde_json::{json, Value};

pub const KEY: &str = "noise-cancelled-inputs";

/// The LADSPA plugin's file and label (`crates/mic-dsp`).
pub const PLUGIN: &str = "libtuna_mic_dsp.so";
pub const LABEL: &str = "tuna_noise_suppressor";

/// A connected microphone: PipeWire's `node.name` and what people call it.
#[derive(Clone, Debug, PartialEq)]
pub struct Microphone {
    pub node_name: String,
    pub description: String,
}

/// The connected microphones to clean, once each.
pub fn wanted<'a>(connected: &'a [Microphone], chosen: &[String]) -> Vec<&'a Microphone> {
    let mut all: Vec<&Microphone> = Vec::new();
    for mic in connected {
        if chosen.contains(&mic.node_name) && all.iter().all(|m| m.node_name != mic.node_name) {
            all.push(mic);
        }
    }
    all
}

/// `libpipewire-module-filter-chain`'s arguments for one microphone. PipeWire
/// reads JSON, so a device's name can't break out of its text.
pub fn filter_args(mic: &Microphone, plugin: &str) -> Value {
    let name = format!("tuna-noise-cancel.{}", mic.node_name);
    json!({
        "node.description": mic.description,
        "media.name": mic.description,
        "filter.graph": {
            "nodes": [{
                "type": "ladspa",
                "name": "suppressor",
                "plugin": plugin,
                "label": LABEL,
            }],
        },
        "audio.rate": 48000,
        "audio.channels": 1,
        "audio.position": ["MONO"],
        "capture.props": {
            "node.name": format!("{name}.capture"),
            "node.passive": true,
            "stream.dont-remix": false,
        },
        "playback.props": {
            "node.name": name,
            // Internal: lists of microphones leave it out.
            "media.class": "Audio/Source/Internal",
            "filter.smart": true,
            "filter.smart.name": name,
            "filter.smart.target": { "node.name": mic.node_name },
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mic(name: &str) -> Microphone {
        Microphone {
            node_name: name.into(),
            description: format!("{name} described"),
        }
    }

    #[test]
    fn only_chosen_microphones_that_are_connected_are_cleaned() {
        let connected = [mic("usb"), mic("built-in"), mic("usb")];
        let chosen = ["usb".to_owned(), "unplugged".to_owned()];
        assert_eq!(wanted(&connected, &chosen), [&mic("usb")]);
        assert!(wanted(&connected, &[]).is_empty());
    }

    #[test]
    fn a_filter_belongs_to_its_own_microphone() {
        let args = filter_args(&mic("usb\" } evil"), "/lib/x.so");
        let text = args.to_string();
        let back: Value = serde_json::from_str(&text).expect("JSON");
        let source = &back["playback.props"];
        assert_eq!(source["filter.smart.target"]["node.name"], "usb\" } evil");
        assert_eq!(source["filter.smart"], true);
        assert_eq!(source["media.class"], "Audio/Source/Internal");
        // Otherwise it would keep the microphone on, and the CPU busy.
        assert_eq!(back["capture.props"]["node.passive"], true);
        let other = filter_args(&mic("built-in"), "/lib/x.so");
        assert_ne!(source["node.name"], other["playback.props"]["node.name"]);
    }
}
