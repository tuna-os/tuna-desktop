//! Which microphones get the noise cancellation of `crates/mic-dsp`, and how PipeWire is told
//! (`docs/noise-cancellation.md`). [`audio_filter`](crate::audio_filter) runs it.
//!
//! The choice is a list of `node.name`s, which stay the same between sessions.

use std::fmt::Write;
use std::path::Path;

use serde_json::json;

use crate::audio_state::AudioState;

/// The setting, in [`crate::audio_devices::SCHEMA`].
pub const KEY: &str = "noise-cancelled-inputs";
/// The library with the plugin.
pub const LIBRARY: &str = "libtuna_mic_dsp.so";
/// What PipeWire calls a filter, before the microphone's own name.
const NODE: &str = "tuna.microphone";

#[derive(Clone, Debug, PartialEq)]
pub struct Microphone {
    /// PipeWire's name for it, which stays the same between sessions.
    pub node_name: String,
    /// What people call it.
    pub description: String,
}

/// The microphones and other sources that are connected. A filter's own node is an
/// `Audio/Source/Internal`, so it is none of them.
pub fn connected(state: &AudioState) -> Vec<Microphone> {
    let sources = state.objects().filter_map(|object| {
        let props = &object["info"]["props"];
        let class = props["media.class"].as_str()?;
        if class != "Audio/Source" && class != "Audio/Source/Virtual" {
            return None;
        }
        let name = props["node.name"].as_str().filter(|n| !n.is_empty())?;
        Some(Microphone {
            node_name: name.to_owned(),
            description: props["node.description"]
                .as_str()
                .unwrap_or(name)
                .to_owned(),
        })
    });
    sources.collect()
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

/// A name for the filter that is good for a file, and no other microphone's.
pub fn filter_name(mic: &Microphone) -> String {
    let mut name = format!("{NODE}.");
    for byte in mic.node_name.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'-' | b'_' => name.push(byte.into()),
            _ => write!(name, "%{byte:02x}").expect("to a string"),
        }
    }
    name
}

/// What `pipewire -c` runs: the plugin between the microphone and the apps. WirePlumber (0.5 and
/// later) puts a smart filter there by itself: apps go on recording from the microphone they chose.
/// Older ones leave it unused.
///
/// "Internal" keeps both nodes out of every list of microphones and apps.
pub fn config(library: &Path, mic: &Microphone) -> String {
    let name = format!("{NODE}.{}", mic.node_name);
    let filter = json!({
        "node.description": mic.description,
        "media.name": "Microphone noise cancellation",
        "filter.graph": {
            "nodes": [{
                "type": "ladspa",
                "name": "suppressor",
                "plugin": library,
                "label": "tuna_noise_suppressor",
            }],
        },
        "audio.rate": 48000,
        "audio.channels": 1,
        "audio.position": ["MONO"],
        "capture.props": {
            "node.name": format!("{name}.input"),
            "media.class": "Stream/Input/Audio/Internal",
            // The microphone stays off, and the filter idle, until an app records.
            "node.passive": true,
            "state.restore-props": false,
        },
        "playback.props": {
            "node.name": name,
            "media.class": "Audio/Source/Internal",
            "filter.smart": true,
            "filter.smart.name": name,
            "filter.smart.target": { "node.name": mic.node_name },
            // The volume is the microphone's own.
            "state.restore-props": false,
        },
    });
    crate::audio_filter::config(&filter)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn mic(name: &str) -> Microphone {
        Microphone {
            node_name: name.into(),
            description: format!("{name} described"),
        }
    }

    #[test]
    fn microphones_are_sources_and_not_their_filters() {
        let mut state = AudioState::default();
        let node = |id: u64, class: &str, name: &str| {
            json!({"id": id, "info": {"props": {
                "media.class": class, "node.name": name, "node.description": "Desk"}}})
        };
        let graph = json!([
            node(1, "Audio/Source", "usb"),
            node(2, "Audio/Source/Internal", "tuna.microphone.usb"),
            node(3, "Audio/Sink", "speakers"),
            node(4, "Audio/Source", ""),
        ]);
        state.feed(graph.to_string().as_bytes()).unwrap();
        let usb = Microphone {
            node_name: "usb".into(),
            description: "Desk".into(),
        };
        assert_eq!(connected(&state), [usb]);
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
        let odd = "usb\" } evil";
        let config = config(Path::new("/lib/x.so"), &mic(odd));
        let config: Value = serde_json::from_str(&config).expect("JSON");
        let modules = config["context.modules"].as_array().unwrap();
        let filter = &modules.last().unwrap()["args"];
        let target = &filter["playback.props"]["filter.smart.target"];
        assert_eq!(target["node.name"], odd);
        // Otherwise it would keep the microphone on, and the CPU busy.
        assert_eq!(filter["capture.props"]["node.passive"], true);
    }

    #[test]
    fn filter_names_are_file_names_of_their_own() {
        let name = |n: &str| filter_name(&mic(n));
        assert_eq!(
            name("alsa_input.pci-0000_00_1f.3"),
            "tuna.microphone.alsa_input.pci-0000_00_1f.3"
        );
        assert!(!name("../../a").contains('/'));
        assert_ne!(name("a b"), name("a/b"));
        assert_ne!(name("a b"), name("a%20b"));
    }
}
