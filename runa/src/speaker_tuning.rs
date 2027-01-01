//! Which speakers get the compressor of `crates/speaker-dsp`, and how PipeWire is told
//! (`docs/speaker-compression.md`). [`audio_filter`](crate::audio_filter) runs it.

use std::path::Path;

use serde_json::{Value, json};

use crate::audio_state::AudioState;

/// The setting, in [`crate::audio_devices::SCHEMA`].
pub const KEY: &str = "compress-built-in-speakers";
/// What PipeWire calls the compressor.
pub const NODE: &str = "tuna.speakers";
/// The library with the plugin.
pub const LIBRARY: &str = "libtuna_speaker_dsp.so";

/// As loud as a sample gets: 1 dB below full scale, as peaks between samples are a little higher.
const CEILING: f64 = 0.89;
/// The plugin's own lower end.
const LOWEST_CEILING: f64 = 0.05;
const BOOST_DB: f64 = 9.0;
const LOW_CUT_HZ: f64 = 120.0;

/// Built-in speakers in use.
#[derive(Clone, Debug, PartialEq)]
pub struct Speakers {
    /// The name of their node.
    pub name: String,
    /// The highest sample the compressor may put out. Amplified sound gets louder after it.
    pub ceiling: f64,
}

/// The default output, if it is a pair of built-in speakers that nothing else tunes.
///
/// Headphones often share a node with the speakers, so the port in use decides, not the node. What
/// can't be told is left alone.
pub fn speakers(state: &AudioState) -> Option<Speakers> {
    let sink = state.default_sink()?;
    let props = &sink["info"]["props"];
    let name = props["node.name"].as_str()?;
    let built_in = match state.route_in_use(sink) {
        Some((device, route)) => {
            let outside = |props: &Value| {
                matches!(props["device.bus"].as_str(), Some("usb" | "bluetooth"))
                    || props["device.api"]
                        .as_str()
                        .is_some_and(|api| api.starts_with("bluez"))
            };
            !outside(props) && !outside(&device["info"]["props"]) && is_speaker(route)
        }
        // An output without a card says it about itself. A card that names no port in use, such as
        // one with the "Pro Audio" profile, could be playing anywhere.
        None => props["device.id"].is_null() && props["device.form-factor"] == "internal",
    };
    let volumes = sink["info"]["params"]["Props"]
        .as_array()?
        .iter()
        .find_map(|p| p["channelVolumes"].as_array())?;
    // The plugin has two channels. What more speakers would play would be lost.
    if !built_in || volumes.len() != 2 || tuned(state, sink) {
        return None;
    }
    let loudest = volumes.iter().filter_map(Value::as_f64).fold(1.0, f64::max);
    Some(Speakers {
        name: name.into(),
        ceiling: (CEILING / loudest).max(LOWEST_CEILING),
    })
}

/// Whether a port is a speaker, as the sound card's driver describes it. External speakers are
/// "line", "analog" or "hdmi".
fn is_speaker(route: &Value) -> bool {
    let info = route["info"].as_array().map_or(&[][..], Vec::as_slice);
    match info.iter().position(|v| v == "port.type") {
        Some(at) => info.get(at + 1).is_some_and(|kind| kind == "speaker"),
        None => false,
    }
}

/// Whether the speakers have a tuning already: one that came with the system (asahi-audio, or a
/// laptop maker's profile), EasyEffects, or a filter of the user's own. Two in a row would sound
/// worse than either.
fn tuned(state: &AudioState, sink: &Value) -> bool {
    let [sink_name, serial] =
        ["node.name", "object.serial"].map(|key| plain(&sink["info"]["props"][key]));
    state.objects().any(|node| {
        let props = &node["info"]["props"];
        let text = |key: &str| props[key].as_str().unwrap_or("");
        let name = text("node.name");
        if name.is_empty() || name.starts_with(NODE) {
            return false;
        }
        if name.starts_with("easyeffects_sink") {
            return true;
        }
        let class = text("media.class");
        let smart = props["filter.smart"] == true || props["filter.smart"] == "true";
        // Without a target a filter goes before whatever is the default.
        let aims_here = props["filter.smart.target"]
            .as_str()
            .is_none_or(|target| target.contains(&sink_name));
        if smart && class.starts_with("Audio/Sink") && aims_here {
            return true;
        }
        let here = |key: &str| [&sink_name, &serial].contains(&&plain(&props[key]));
        !text("node.link-group").is_empty()
            && class.starts_with("Stream/Output/Audio")
            && (here("target.object") || here("node.target"))
    })
}

/// A number or text, as text.
fn plain(v: &Value) -> String {
    v.as_str().map_or_else(|| v.to_string(), str::to_owned)
}

/// What `pipewire -c` runs: the plugin between the apps and the speakers. WirePlumber (0.5 and
/// later) puts a smart filter there by itself and the speakers stay the default output, with their
/// volume. Older ones leave it unused.
///
/// "Internal" keeps both nodes out of every list of outputs and apps.
pub fn config(library: &Path, speakers: &str) -> String {
    let filter = json!({
        "node.description": "Built-in speaker compressor",
        "media.name": "Built-in speaker compressor",
        "filter.graph": {
            "nodes": [{
                "type": "ladspa",
                "name": "speaker",
                "plugin": library,
                "label": "tuna_speaker",
                "control": {
                    "Boost (dB)": BOOST_DB,
                    "Ceiling": CEILING,
                    "Low cut (Hz)": LOW_CUT_HZ,
                },
            }],
            "inputs": ["speaker:In L", "speaker:In R"],
            "outputs": ["speaker:Out L", "speaker:Out R"],
        },
        "audio.channels": 2,
        "audio.position": ["FL", "FR"],
        "capture.props": {
            "node.name": NODE,
            "media.class": "Audio/Sink/Internal",
            "filter.smart": true,
            "filter.smart.name": NODE,
            "filter.smart.target": { "node.name": speakers },
            // The volume is the speakers' own.
            "state.restore-props": false,
        },
        "playback.props": {
            "node.name": format!("{NODE}.output"),
            "media.class": "Stream/Output/Audio/Internal",
            // The speakers may sleep when no app plays.
            "node.passive": true,
            "state.restore-props": false,
        },
    });
    crate::audio_filter::config(&filter)
}

/// The change of a running compressor's ceiling, for `pw-cli set-param ID Props`.
pub fn ceiling_param(ceiling: f64) -> String {
    json!({ "params": ["speaker:Ceiling", ceiling] }).to_string()
}

/// The ceiling that a compressor starts with.
pub fn first_ceiling() -> f64 {
    CEILING
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A laptop whose speakers and headphones share a node, as `pw-dump` tells it.
    fn laptop(port: &str, volumes: Value, more: Value) -> AudioState {
        let mut graph = json!([
            {"id":20,"type":"PipeWire:Interface:Metadata","props":{"metadata.name":"default"},
             "metadata":[{"subject":0,"key":"default.audio.sink","value":{"name":"analog"}}]},
            {"id":40,"type":"PipeWire:Interface:Device","info":{
                "props":{"device.api":"alsa","device.bus":"pci"},
                "params":{"Route":[
                    {"index":0,"direction":"Input","device":9,"info":[1,"port.type","mic"]},
                    {"index":3,"direction":"Output","device":8,"info":[1,"port.type","hdmi"]},
                    {"index":1,"direction":"Output","device":7,"info":[2,"port.type",port,"card","0"]}]}}},
            {"id":48,"type":"PipeWire:Interface:Node","info":{
                "props":{"media.class":"Audio/Sink","node.name":"analog","object.serial":148,
                    "device.id":40,"card.profile.device":7},
                "params":{"Props":[{"channelVolumes":volumes}]}}}
        ]);
        let more = more.as_array().unwrap().clone();
        graph.as_array_mut().unwrap().extend(more);
        let mut state = AudioState::default();
        state.feed(graph.to_string().as_bytes()).unwrap();
        state
    }

    fn found(port: &str, more: Value) -> bool {
        speakers(&laptop(port, json!([0.2, 0.2]), more)).is_some()
    }

    #[test]
    fn only_the_speaker_port_counts() {
        assert!(found("speaker", json!([])));
        for port in ["headphones", "headset", "line", "analog", "hdmi", ""] {
            assert!(!found(port, json!([])), "{port}");
        }
    }

    #[test]
    fn external_devices_do_not_count() {
        for props in [
            json!({"device.api":"alsa","device.bus":"usb"}),
            json!({"device.api":"bluez5","device.bus":"bluetooth"}),
            json!({"device.api":"bluez5"}),
        ] {
            let mut state = laptop("speaker", json!([0.2, 0.2]), json!([]));
            let route = json!([{"index":1,"direction":"Output","device":7,
                "info":[1,"port.type","speaker"]}]);
            let new = json!([{"id":40,"type":"PipeWire:Interface:Device",
                "info":{"props":props,"params":{"Route":route}}}]);
            state.feed(new.to_string().as_bytes()).unwrap();
            assert_eq!(speakers(&state), None, "{props}");
        }
    }

    #[test]
    fn an_output_without_a_card_says_whether_it_is_built_in() {
        let none = Value::Null;
        for (form, card, is) in [
            ("internal", &none, true),
            ("internal", &json!(41), false),
            ("speaker", &none, false),
            ("headset", &none, false),
        ] {
            let new = json!([{"id":48,"info":{
                "props":{"media.class":"Audio/Sink","node.name":"analog","device.form-factor":form,
                    "device.id":card},
                "params":{"Props":[{"channelVolumes":[1.0,1.0]}]}}}]);
            let state = laptop("speaker", json!([1.0, 1.0]), new);
            assert_eq!(speakers(&state).is_some(), is, "{form} {card}");
        }
    }

    #[test]
    fn amplified_speakers_get_a_ceiling_that_makes_up_for_it() {
        let ceiling = |volumes| {
            let state = laptop("speaker", volumes, json!([]));
            speakers(&state).unwrap().ceiling
        };
        assert_eq!(ceiling(json!([0.2, 0.1])), CEILING);
        assert_eq!(ceiling(json!([1.0, 1.0])), CEILING);
        // GNOME's most, 150% or so.
        for most in [1.728, 3.375] {
            let after = ceiling(json!([0.5, most])) * most;
            assert!((after - CEILING).abs() < 1e-9, "{after}");
        }
        assert_eq!(ceiling(json!([1000.0, 1.0])), LOWEST_CEILING);
    }

    #[test]
    fn more_or_fewer_than_two_channels_are_left_alone() {
        for volumes in [json!([0.5]), json!([0.5, 0.5, 0.5, 0.5])] {
            assert_eq!(speakers(&laptop("speaker", volumes, json!([]))), None);
        }
    }

    #[test]
    fn speakers_that_something_else_tunes_are_left_alone() {
        let node = |props: Value| found("speaker", json!([{"id":60,"info":{"props":props}}]));
        // A tuning that plays to them, by name and by number.
        for target in [json!("analog"), json!(148), json!("148")] {
            assert!(!node(json!({"node.name":"framework-dsp.output",
                "node.link-group":"filter-chain-1","media.class":"Stream/Output/Audio",
                "target.object":target})));
        }
        assert!(!node(
            json!({"node.name":"easyeffects_sink","media.class":"Audio/Sink"})
        ));
        let smart = |target: Value| {
            node(
                json!({"node.name":"eq","media.class":"Audio/Sink","filter.smart":true,
                "filter.smart.target":target}),
            )
        };
        assert!(!smart(Value::Null));
        assert!(!smart(json!("{\"node.name\":\"analog\"}")));
        assert!(smart(json!("{\"node.name\":\"hdmi\"}")));
        // An app that plays there, another device's tuning, and ours.
        assert!(node(
            json!({"node.name":"app","media.class":"Stream/Output/Audio",
            "target.object":"analog"})
        ));
        assert!(node(json!({"node.name":"x","node.link-group":"g",
            "media.class":"Stream/Output/Audio","target.object":"hdmi"})));
        assert!(node(
            json!({"node.name":NODE,"media.class":"Audio/Sink/Internal",
            "filter.smart":true,"filter.smart.target":"{\"node.name\":\"analog\"}"})
        ));
    }

    #[test]
    fn a_tuning_that_is_the_default_output_itself_is_left_alone() {
        // As on a Mac with asahi-audio: no port and no form factor.
        let new = json!([{"id":48,"info":{
            "props":{"media.class":"Audio/Sink","node.name":"analog","node.link-group":"g"},
            "params":{"Props":[{"channelVolumes":[1.0,1.0]}]}}}]);
        assert_eq!(speakers(&laptop("speaker", json!([1.0, 1.0]), new)), None);
    }
}
