//! Bounded state from pw-dump's event stream. No GTK or daemon calls.
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use tuna_shell_host::settings::PrivacyPolicy;

pub const MAX_PENDING: usize = 4 * 1024 * 1024;
const MAX_OBJECTS: usize = 4096;
const MAX_STATE: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub struct AudioState {
    objects: BTreeMap<u64, Value>,
    pending: Vec<u8>,
    state_bytes: usize,
    authoritative: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Output {
    pub sink: u64,
    pub device: Option<u64>,
    pub route: Option<(u64, u64)>,
    pub name: String,
    pub selected: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub recording: bool,
    /// A running video capture stream is linked to a camera node
    /// (GNOME's `Shell.CameraMonitor`: any app holding a camera).
    pub camera_in_use: bool,
    pub source: Option<(f64, bool)>,
    pub sink: Option<(f64, bool)>,
    /// None until the default node reports a recognized playback state.
    pub sink_running: Option<bool>,
    pub outputs: Vec<Output>,
    /// Input ports of every `Audio/Source`, as `outputs` is for sinks.
    pub inputs: Vec<Output>,
    /// Card profiles (Settings' mixer profile choice), per device.
    pub profiles: Vec<DeviceProfiles>,
    /// One entry per playing application stream (Settings' per-app volumes).
    pub app_volumes: Vec<AppVolume>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub index: u64,
    pub name: String,
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DeviceProfiles {
    pub device: u64,
    pub name: String,
    pub profiles: Vec<Profile>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AppVolume {
    pub stream: u64,
    pub name: String,
    pub percent: f64,
    pub muted: bool,
}

/// Per-app volume ceiling: Settings' mixer allows no more than the
/// +11 dB over-amplification limit the sliders use (about 120 %).
pub const APP_VOLUME_MAX: f64 = 120.0;

/// Mixer actions. Scope of this slice: card profile and per-app volume only.
/// Restart persistence is PipeWire/WirePlumber's own state (`wpctl` writes
/// are stored by WirePlumber); the shell keeps nothing. Balance, fade,
/// subwoofer, alert selection, feedback sounds and the XWayland bell are
/// later slices.
impl Snapshot {
    /// `wpctl` argv that switches a card profile; None (a no-op) when the
    /// device vanished or the profile is unknown.
    pub fn set_profile_argv(&self, device: u64, index: u64) -> Option<Vec<String>> {
        let (device, index) = self.profile_choice(device, index)?;
        Some(vec![
            "wpctl".into(),
            "set-profile".into(),
            device.to_string(),
            index.to_string(),
        ])
    }

    /// `wpctl` argv that sets one application stream's volume; None (a
    /// no-op) when the stream is gone or the level is not a number.
    pub fn set_app_volume_argv(&self, stream: u64, percent: f64) -> Option<Vec<String>> {
        let (stream, percent) = self.app_volume_choice(stream, percent)?;
        Some(vec![
            "wpctl".into(),
            "set-volume".into(),
            stream.to_string(),
            crate::logic::wpctl_volume_arg_with_limit(percent, APP_VOLUME_MAX),
        ])
    }

    /// The (device, profile index) to apply for a profile choice, or None
    /// when the device vanished or the profile is unknown: an unavailable
    /// choice leaves the card as it is.
    fn profile_choice(&self, device: u64, index: u64) -> Option<(u64, u64)> {
        self.profiles
            .iter()
            .find(|d| d.device == device)?
            .profiles
            .iter()
            .any(|p| p.index == index)
            .then_some((device, index))
    }

    /// Clamp a requested per-app level to the mixer range; None when the
    /// stream is gone or the request is not a number.
    fn app_volume_choice(&self, stream: u64, percent: f64) -> Option<(u64, f64)> {
        (percent.is_finite() && self.app_volumes.iter().any(|a| a.stream == stream))
            .then(|| (stream, percent.clamp(0.0, APP_VOLUME_MAX)))
    }
}

impl AudioState {
    /// pw-dump emits consecutive JSON arrays, split at arbitrary pipe reads.
    /// Reject malformed or oversized streams instead of growing indefinitely.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<bool, &'static str> {
        if self.pending.len().saturating_add(bytes.len()) > MAX_PENDING {
            return Err("audio event exceeds the buffer limit");
        }
        self.pending.extend_from_slice(bytes);
        let mut consumed = 0;
        let mut batches = Vec::new();
        let mut stream = serde_json::Deserializer::from_slice(&self.pending).into_iter::<Value>();
        while let Some(value) = stream.next() {
            match value {
                Ok(Value::Array(batch)) => {
                    batches.push(batch);
                    consumed = stream.byte_offset();
                }
                Ok(_) => return Err("audio event is not an array"),
                Err(e) if e.is_eof() => break,
                Err(_) => return Err("invalid audio event JSON"),
            }
        }
        self.pending.drain(..consumed);
        let changed = !batches.is_empty();
        for batch in batches {
            for mut object in batch {
                let Some(id) = object["id"].as_u64() else {
                    continue;
                };
                if object.get("info").is_some_and(Value::is_null) {
                    if let Some(old) = self.objects.remove(&id) {
                        self.state_bytes = self.state_bytes.saturating_sub(old.to_string().len());
                    }
                    continue;
                }
                // Metadata dumps contain changed entries, unlike node/device
                // info, which contains the complete current cached state.
                if object["type"]
                    .as_str()
                    .is_some_and(|s| s.ends_with(":Metadata"))
                {
                    if let Some(old) = self.objects.get(&id) {
                        let mut entries = old["metadata"].as_array().cloned().unwrap_or_default();
                        for entry in object["metadata"].as_array().into_iter().flatten() {
                            entries.retain(|e| {
                                e["subject"] != entry["subject"] || e["key"] != entry["key"]
                            });
                            if !entry["value"].is_null() {
                                entries.push(entry.clone());
                            }
                        }
                        object["metadata"] = Value::Array(entries);
                    }
                }
                if self.objects.len() >= MAX_OBJECTS && !self.objects.contains_key(&id) {
                    self.authoritative = false;
                    return Err("audio graph exceeds the object-count limit");
                }
                {
                    let previous = self.objects.get(&id).map_or(0, |old| old.to_string().len());
                    let total = self
                        .state_bytes
                        .saturating_sub(previous)
                        .saturating_add(object.to_string().len());
                    if total > MAX_STATE {
                        return Err("audio graph exceeds the retained-state limit");
                    }
                    self.state_bytes = total;
                    self.objects.insert(id, object);
                }
            }
        }
        if changed {
            // The initial pw-dump array is complete only after JSON framing
            // succeeds. A disconnected or partially read cache proves no removals.
            self.authoritative = true;
        }
        Ok(changed)
    }

    fn default_name(&self, key: &str) -> Option<String> {
        self.objects
            .values()
            .filter(|o| o["props"]["metadata.name"] == "default")
            .flat_map(|o| o["metadata"].as_array().into_iter().flatten())
            .find(|e| e["subject"] == 0 && e["key"] == key)
            .and_then(|e| {
                let value = if let Some(s) = e["value"].as_str() {
                    serde_json::from_str::<Value>(s).ok()?
                } else {
                    e["value"].clone()
                };
                value["name"].as_str().map(str::to_owned)
            })
    }

    /// The owned feedback player must actually be running and linked to
    /// the current default sink; an alive player or a different output
    /// does not establish playback on this sink.
    pub fn default_sink_has_running_process(&self, pid: u32) -> bool {
        let Some(name) = self.default_name("default.audio.sink") else {
            return false;
        };
        let Some((&sink, _)) = self.objects.iter().find(|(_, object)| {
            object["info"]["props"]["media.class"] == "Audio/Sink"
                && object["info"]["props"]["node.name"] == name
        }) else {
            return false;
        };
        self.objects.iter().any(|(&stream, object)| {
            object["info"]["state"] == "running"
                && object["info"]["props"]["media.class"] == "Stream/Output/Audio"
                && number(&object["info"]["props"]["application.process.id"])
                    == Some(u64::from(pid))
                && self.objects.values().any(|link| {
                    number(&link["info"]["output-node-id"]) == Some(stream)
                        && number(&link["info"]["input-node-id"]) == Some(sink)
                        && link["info"]["state"] == "active"
                })
        })
    }

    /// Fold the current graph against the privacy kill-switches:
    /// which nodes must read muted, which camera nodes/streams must
    /// not exist, and which nodes are muted right now. A video
    /// capture stream counts as camera capture only while linked to
    /// a `Video/Source` node — an unlinked stream captures nothing,
    /// and a stream wired to anything else (a screen-share feed) is
    /// never the camera's business.
    pub fn privacy_scan(&self, policy: &PrivacyPolicy) -> crate::privacy::PrivacyScan {
        let mut scan = crate::privacy::PrivacyScan {
            authoritative: self.authoritative,
            cookie: self.objects.values().find_map(|object| {
                (object["type"].as_str() == Some("PipeWire:Interface:Core"))
                    .then(|| number(&object["info"]["cookie"]).and_then(|v| u32::try_from(v).ok()))
                    .flatten()
            }),
            serials: BTreeMap::new(),
            audio_present: BTreeSet::new(),
            mute_required: BTreeSet::new(),
            destroy: Vec::new(),
            unclassified_video_sources: Vec::new(),
            muted_now: BTreeSet::new(),
        };
        for (&id, object) in &self.objects {
            let props = &object["info"]["props"];
            let class = props["media.class"].as_str().unwrap_or("");
            if let Some(serial) = number(&props["object.serial"]) {
                scan.serials.insert(id, serial);
            }
            let audio_required = if class == "Audio/Source" {
                Some(policy.microphone_disabled)
            } else if class == "Audio/Sink" {
                Some(policy.sound_output_disabled)
            } else {
                None
            };
            if let Some(required) = audio_required {
                scan.audio_present.insert(id);
                if node_muted(object) {
                    scan.muted_now.insert(id);
                }
                if required {
                    scan.mute_required.insert(id);
                }
            } else if policy.camera_disabled
                && (self.is_camera_node(object)
                    || (class == "Stream/Input/Video" && self.video_stream_captures_camera(id)))
            {
                scan.destroy.push(id);
            } else if policy.camera_disabled && is_video_source(class) {
                scan.unclassified_video_sources.push(id);
            }
        }
        scan
    }

    /// Positive provider evidence avoids destroying desktop sources sharing
    /// Video/Source. These graph properties guide device enforcement; they are
    /// not an access-control boundary (clients may publish properties).
    fn is_camera_node(&self, node: &Value) -> bool {
        let props = &node["info"]["props"];
        if !is_video_source(props["media.class"].as_str().unwrap_or("")) {
            return false;
        }
        let camera_api =
            |props: &Value| matches!(props["device.api"].as_str(), Some("v4l2" | "libcamera"));
        camera_api(props)
            || number(&props["device.id"]).is_some_and(|device| {
                self.objects.get(&device).is_some_and(|parent| {
                    parent["type"].as_str() == Some("PipeWire:Interface:Device")
                        && parent["info"]["props"]["media.class"].as_str() == Some("Video/Device")
                        && camera_api(&parent["info"]["props"])
                })
            })
    }

    /// A video capture stream captures the camera while a link feeds
    /// it from a `Video/Source` node (data flows output node to
    /// input node, as in
    /// [`AudioState::default_sink_has_running_process`]).
    fn video_stream_captures_camera(&self, stream: u64) -> bool {
        self.objects.values().any(|object| {
            let info = &object["info"];
            let output = number(&info["output-node-id"]);
            let input = number(&info["input-node-id"]);
            input == Some(stream)
                && output.is_some_and(|camera| {
                    self.objects
                        .get(&camera)
                        .is_some_and(|node| self.is_camera_node(node))
                })
        })
    }

    pub fn snapshot(&self) -> Snapshot {
        let default_sink = self.default_name("default.audio.sink");
        let default_source = self.default_name("default.audio.source");
        let mut snapshot = Snapshot::default();
        for (&id, object) in &self.objects {
            let props = &object["info"]["props"];
            let class = props["media.class"].as_str().unwrap_or("");
            if class == "Stream/Input/Audio"
                && object["info"]["state"] == "running"
                && !property_bool(&props["stream.monitor"])
                && !property_bool(&props["node.passive"])
                && !["pavucontrol", "gnome-volume-control"].iter().any(|name| {
                    props["application.id"].as_str() == Some(name)
                        || props["application.name"].as_str() == Some("PulseAudio Volume Control")
                })
            {
                snapshot.recording = true;
            }
            if class == "Stream/Input/Video"
                && object["info"]["state"] == "running"
                && self.video_stream_captures_camera(id)
            {
                snapshot.camera_in_use = true;
            }
            let is_default_sink =
                props["node.name"].as_str() == default_sink.as_deref() && default_sink.is_some();
            if class == "Audio/Source"
                && default_source.is_some()
                && props["node.name"].as_str() == default_source.as_deref()
            {
                snapshot.source = node_level(object);
            }
            if class == "Stream/Output/Audio" {
                if let Some((percent, muted)) = node_level(object) {
                    snapshot.app_volumes.push(AppVolume {
                        stream: id,
                        name: props["application.name"]
                            .as_str()
                            .or_else(|| props["media.name"].as_str())
                            .unwrap_or("Application")
                            .to_owned(),
                        percent,
                        muted,
                    });
                }
            }
            if class == "Audio/Source" {
                snapshot
                    .inputs
                    .extend(self.ports(id, object, default_source.as_deref(), "Input"));
            }
            if class != "Audio/Sink" {
                continue;
            }
            if is_default_sink {
                snapshot.sink = node_level(object);
                snapshot.sink_running = match object["info"]["state"].as_str() {
                    Some("running") => Some(true),
                    Some("idle" | "suspended") => Some(false),
                    _ => None,
                };
            }
            snapshot
                .outputs
                .extend(self.ports(id, object, default_sink.as_deref(), "Output"));
        }
        snapshot.profiles = self.device_profiles();
        snapshot
    }

    fn device_profiles(&self) -> Vec<DeviceProfiles> {
        let mut out = Vec::new();
        for (&id, object) in &self.objects {
            let params = &object["info"]["params"];
            if object["type"].as_str() != Some("PipeWire:Interface:Device") {
                continue;
            }
            let current = params["Profile"]
                .as_array()
                .and_then(|p| p.first())
                .and_then(|p| number(&p["index"]));
            let profiles: Vec<Profile> = params["EnumProfile"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|p| p["available"] != "no")
                .filter_map(|p| {
                    let index = number(&p["index"])?;
                    Some(Profile {
                        index,
                        name: p["description"]
                            .as_str()
                            .or_else(|| p["name"].as_str())?
                            .to_owned(),
                        selected: current == Some(index),
                    })
                })
                .collect();
            if !profiles.is_empty() {
                let props = &object["info"]["props"];
                out.push(DeviceProfiles {
                    device: id,
                    name: props["device.description"]
                        .as_str()
                        .or_else(|| props["device.nick"].as_str())
                        .unwrap_or("Audio Device")
                        .to_owned(),
                    profiles,
                });
            }
        }
        out
    }

    /// Ports of one sink or source node: one entry per available route of
    /// its device in `direction`, or the bare node when it has none.
    fn ports(
        &self,
        id: u64,
        object: &Value,
        default: Option<&str>,
        direction: &str,
    ) -> Vec<Output> {
        let props = &object["info"]["props"];
        let is_default = default.is_some() && props["node.name"].as_str() == default;
        let name = props["node.description"]
            .as_str()
            .or_else(|| props["node.nick"].as_str())
            .unwrap_or(if direction == "Input" {
                "Audio Input"
            } else {
                "Audio Output"
            });
        let device_id = number(&props["device.id"]);
        let profile_device = number(&props["card.profile.device"]);
        let mut routes = Vec::new();
        if let (Some(device_id), Some(profile_device)) = (device_id, profile_device) {
            if let Some(device) = self.objects.get(&device_id) {
                let params = &device["info"]["params"];
                for route in params["EnumRoute"].as_array().into_iter().flatten() {
                    if route["direction"] != direction
                        || route["available"] == "no"
                        || !route["devices"].as_array().is_some_and(|ids| {
                            ids.iter().any(|v| number(v) == Some(profile_device))
                        })
                    {
                        continue;
                    }
                    let Some(index) = number(&route["index"]) else {
                        continue;
                    };
                    let selected = is_default
                        && params["Route"].as_array().is_some_and(|r| {
                            r.iter().any(|r| {
                                number(&r["index"]) == Some(index)
                                    && number(&r["device"]) == Some(profile_device)
                            })
                        });
                    let port = route["description"]
                        .as_str()
                        .or_else(|| route["name"].as_str())
                        .unwrap_or(direction);
                    routes.push(Output {
                        sink: id,
                        device: Some(device_id),
                        route: Some((index, profile_device)),
                        name: format!("{port} – {name}"),
                        selected,
                    });
                }
            }
        }
        if routes.is_empty() {
            routes.push(Output {
                sink: id,
                device: None,
                route: None,
                name: name.to_owned(),
                selected: is_default,
            });
        }
        routes
    }
}

fn property_bool(v: &Value) -> bool {
    v.as_bool().unwrap_or(v.as_str() == Some("true"))
}
/// Video source class alone is not camera provenance.
fn is_video_source(class: &str) -> bool {
    class == "Video/Source" || class.starts_with("Video/Source/")
}
/// A node's mixer mute flag. Missing mixer state reads as unmuted,
/// so an unknown node is muted (and re-muted) rather than trusted.
fn node_muted(node: &Value) -> bool {
    node["info"]["params"]["Props"]
        .as_array()
        .and_then(|params| params.first())
        .and_then(|props| props["mute"].as_bool())
        .unwrap_or(false)
}
fn number(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.parse().ok())
}
fn node_level(node: &Value) -> Option<(f64, bool)> {
    let props = node["info"]["params"]["Props"].as_array()?.first()?;
    let volume = props["channelVolumes"]
        .as_array()
        .and_then(|channels| channels.first())
        .and_then(Value::as_f64)
        .or_else(|| props["volume"].as_f64())?;
    // WirePlumber's mixer API exposes the cubic (perceptual) scale.
    Some((
        volume.max(0.0).cbrt().mul_add(100.0, 0.0),
        props["mute"].as_bool().unwrap_or(false),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn amplified_backend_level_is_not_silently_truncated() {
        let node = json!({"info":{"params":{"Props":[{"channelVolumes":[1.728],"mute":false}]}}});
        let (percent, muted) = node_level(&node).unwrap();
        assert!((percent - 120.0).abs() < 0.000001);
        assert!(!muted);
    }

    fn feed(state: &mut AudioState, mut value: Value) {
        if let Some(objects) = value.as_array_mut() {
            for object in objects {
                if object["info"].is_object() && object["info"]["props"].is_object() {
                    object["info"]["props"]["object.serial"] = object["id"].clone();
                }
            }
        }
        state.feed(value.to_string().as_bytes()).unwrap();
    }
    #[test]
    fn oversized_initial_graph_cannot_claim_authority() {
        let mut state = AudioState::default();
        let objects: Vec<Value> = (0..=MAX_OBJECTS)
            .map(|id| json!({"id":id,"info":{"props":{}}}))
            .collect();
        assert_eq!(
            state.feed(Value::Array(objects).to_string().as_bytes()),
            Err("audio graph exceeds the object-count limit")
        );
        assert!(!state.privacy_scan(&PrivacyPolicy::default()).authoritative);
    }

    #[test]
    fn split_events_remove_capture_and_ignore_monitor_streams() {
        let mut s = AudioState::default();
        let event = br#"[{"id":70,"info":{"state":"running","props":{"media.class":"Stream/Input/Audio"}}}]"#;
        assert!(!s.feed(&event[..15]).unwrap());
        assert!(s.feed(&event[15..]).unwrap());
        assert!(s.snapshot().recording);
        feed(&mut s, json!([{"id":70,"info":null}]));
        assert!(!s.snapshot().recording);
        feed(
            &mut s,
            json!([{"id":70,"info":{"state":"running","props":{"media.class":"Stream/Input/Audio","stream.monitor":true}}}]),
        );
        assert!(!s.snapshot().recording);
        assert!(s.feed(b"garbage").is_err());
        assert!(AudioState::default()
            .feed(&vec![b' '; MAX_PENDING + 1])
            .is_err());
    }
    #[test]
    fn playback_state_is_default_sink_scoped_and_unknown_is_conservative() {
        let mut state = AudioState::default();
        feed(
            &mut state,
            json!([
                {"id":20,"type":"PipeWire:Interface:Metadata","props":{"metadata.name":"default"},"metadata":[{"subject":0,"key":"default.audio.sink","value":{"name":"main"}}]},
                {"id":1,"info":{"state":"running","props":{"media.class":"Audio/Sink","node.name":"other"}}},
                {"id":2,"info":{"state":"idle","props":{"media.class":"Audio/Sink","node.name":"main"}}}
            ]),
        );
        assert_eq!(state.snapshot().sink_running, Some(false));
        feed(
            &mut state,
            json!([{"id":2,"info":{"state":"running","props":{"media.class":"Audio/Sink","node.name":"main"}}}]),
        );
        assert_eq!(state.snapshot().sink_running, Some(true));
        feed(
            &mut state,
            json!([{"id":2,"info":{"state":"error","props":{"media.class":"Audio/Sink","node.name":"main"}}}]),
        );
        assert_eq!(state.snapshot().sink_running, None);
        feed(&mut state, json!([{"id":2,"info":null}]));
        assert_eq!(state.snapshot().sink_running, None);
    }

    #[test]
    fn feedback_player_requires_running_stream_on_default_sink() {
        let mut state = AudioState::default();
        feed(
            &mut state,
            json!([
                {"id":20,"type":"PipeWire:Interface:Metadata","props":{"metadata.name":"default"},"metadata":[{"subject":0,"key":"default.audio.sink","value":{"name":"main"}}]},
                {"id":2,"info":{"props":{"media.class":"Audio/Sink","node.name":"main"}}},
                {"id":3,"info":{"props":{"media.class":"Audio/Sink","node.name":"other"}}},
                {"id":4,"info":{"state":"running","props":{"media.class":"Stream/Output/Audio","application.process.id":"42"}}},
                {"id":5,"info":{"state":"active","output-node-id":4,"input-node-id":2}}
            ]),
        );
        assert!(state.default_sink_has_running_process(42));
        assert!(!state.default_sink_has_running_process(43));
        feed(
            &mut state,
            json!([{"id":5,"info":{"state":"active","output-node-id":4,"input-node-id":3}}]),
        );
        assert!(!state.default_sink_has_running_process(42));
        feed(
            &mut state,
            json!([{"id":5,"info":{"state":"paused","output-node-id":4,"input-node-id":2}}]),
        );
        assert!(!state.default_sink_has_running_process(42));
        feed(
            &mut state,
            json!([{"id":5,"info":{"state":"active","output-node-id":4,"input-node-id":2}},
            {"id":4,"info":{"state":"idle","props":{"media.class":"Stream/Output/Audio","application.process.id":42}}}]),
        );
        assert!(!state.default_sink_has_running_process(42));
        feed(&mut state, json!([{"id":4,"info":null}]));
        assert!(!state.default_sink_has_running_process(42));
    }

    #[test]
    fn ports_share_a_sink_but_switch_distinct_routes_and_metadata_is_incremental() {
        let mut s = AudioState::default();
        feed(
            &mut s,
            json!([
                {"id":20,"type":"PipeWire:Interface:Metadata","props":{"metadata.name":"default"},"metadata":[
                    {"subject":0,"key":"default.audio.sink","value":{"name":"analog"}},
                    {"subject":0,"key":"default.audio.source","value":{"name":"mic"}}]},
                {"id":48,"info":{"props":{"media.class":"Audio/Sink","node.name":"analog","node.description":"Built-in Audio","device.id":"40","card.profile.device":0},"params":{"Props":[{"channelVolumes":[0.512,0.125],"mute":false}]}}},
                {"id":49,"info":{"props":{"media.class":"Audio/Source","node.name":"mic"},"params":{"Props":[{"channelVolumes":[0.125],"mute":true}]}}},
                {"id":40,"info":{"params":{"EnumRoute":[
                    {"index":1,"direction":"Output","description":"Speakers","available":"yes","devices":[0]},
                    {"index":2,"direction":"Output","description":"Headphones","available":"unknown","devices":[0]},
                    {"index":3,"direction":"Input","description":"Microphone","devices":[0]},
                    {"index":4,"direction":"Output","available":"no","devices":[0]}],"Route":[{"index":1,"device":0}]}}}
            ]),
        );
        let a = s.snapshot();
        assert_eq!(a.sink, Some((80.0, false)));
        assert_eq!(a.source, Some((50.0, true)));
        assert_eq!(a.outputs.len(), 2);
        assert!(a.outputs[0].selected);
        assert_eq!(a.outputs[1].route, Some((2, 0)));
        feed(
            &mut s,
            json!([{"id":20,"type":"PipeWire:Interface:Metadata","props":{"metadata.name":"default"},"metadata":[{"subject":0,"key":"default.audio.sink","value":{"name":"other"}}]}]),
        );
        assert_eq!(s.snapshot().source, a.source);
        assert!(s.snapshot().sink.is_none());
    }

    #[test]
    fn camera_in_use_needs_a_running_stream_linked_to_a_camera() {
        let mut s = privacy_graph();
        // Stream 61 is running and linked to the v4l2 camera.
        assert!(s.snapshot().camera_in_use);
        // A screen-share feed (linked to a non-camera producer) is not.
        feed(&mut s, json!([{"id":70,"info":null}]));
        assert!(!s.snapshot().camera_in_use);
        // Linked but idle: the app holds no frames.
        feed(
            &mut s,
            json!([
                {"id":61,"info":{"state":"idle","props":{"media.class":"Stream/Input/Video"}}},
                {"id":70,"info":{"state":"active","output-node-id":60,"input-node-id":61}}
            ]),
        );
        assert!(!s.snapshot().camera_in_use);
        feed(
            &mut s,
            json!([{"id":61,"info":{"state":"running","props":{"media.class":"Stream/Input/Video"}}}]),
        );
        assert!(s.snapshot().camera_in_use);
        feed(&mut s, json!([{"id":61,"info":null}]));
        assert!(!s.snapshot().camera_in_use);
    }

    fn privacy_graph() -> AudioState {
        let mut s = AudioState::default();
        feed(
            &mut s,
            json!([
                {"id":48,"info":{"props":{"media.class":"Audio/Sink","node.name":"analog"},"params":{"Props":[{"channelVolumes":[0.512],"mute":false}]}}},
                {"id":49,"info":{"props":{"media.class":"Audio/Sink","node.name":"hdmi"},"params":{"Props":[{"channelVolumes":[0.512],"mute":true}]}}},
                {"id":50,"info":{"props":{"media.class":"Audio/Source","node.name":"mic"},"params":{"Props":[{"channelVolumes":[0.125],"mute":false}]}}},
                {"id":51,"info":{"props":{"media.class":"Audio/Source","node.name":"monitor"},"params":{"Props":[{"mute":true}]}}},
                {"id":60,"info":{"state":"running","props":{"media.class":"Video/Source","device.api":"v4l2","node.name":"camera"}}},
                {"id":61,"info":{"state":"running","props":{"media.class":"Stream/Input/Video","node.name":"capture"}}},
                {"id":62,"info":{"state":"running","props":{"media.class":"Stream/Input/Video","node.name":"share-view"}}},
                {"id":63,"info":{"state":"running","props":{"media.class":"Stream/Output/Video","node.name":"producer"}}},
                {"id":64,"info":{"props":{"media.class":"Video/Source/Custom","device.api":"libcamera","node.name":"doorbell"}}},
                {"id":70,"info":{"state":"active","output-node-id":60,"input-node-id":61}},
                {"id":71,"info":{"state":"active","output-node-id":63,"input-node-id":62}}
            ]),
        );
        s
    }

    #[test]
    fn privacy_scan_is_empty_when_everything_is_allowed() {
        let s = privacy_graph();
        let scan = s.privacy_scan(&PrivacyPolicy::default());
        assert!(scan.mute_required.is_empty());
        assert!(scan.destroy.is_empty());
        assert_eq!(scan.muted_now, BTreeSet::from([49, 51]));
    }

    #[test]
    fn privacy_scan_requires_mute_on_every_unmuted_device() {
        let s = privacy_graph();
        let scan = s.privacy_scan(&PrivacyPolicy {
            microphone_disabled: true,
            sound_output_disabled: true,
            ..PrivacyPolicy::default()
        });
        assert_eq!(scan.mute_required, BTreeSet::from([48, 49, 50, 51]));
        assert!(scan.destroy.is_empty());
    }

    #[test]
    fn camera_provenance_preserves_realistic_desktop_sources_and_consumers() {
        // xdg-desktop-portal-wlr explicitly publishes Video/Source without
        // camera provenance. Mutter51 meta-stream-source.c and Tuna start_cast
        // supply output streams without camera device.api. See docs references.
        let mut graph = AudioState::default();
        feed(
            &mut graph,
            json!([
                {"id":40,"type":"PipeWire:Interface:Device","info":{"props":{"media.class":"Video/Device","device.api":"libcamera"}}},
                {"id":41,"info":{"props":{"media.class":"Video/Source","device.id":"40"}}},
                {"id":42,"info":{"props":{"media.class":"Video/Source","device.api":"v4l2"}}},
                {"id":50,"info":{"props":{"media.class":"Video/Source","node.name":"xdpw-stream-ABCDEF"}}},
                {"id":51,"info":{"props":{"media.class":"Video/Source","media.role":"Screen"}}},
                {"id":52,"info":{"props":{"media.class":"Video/Source","media.role":"Camera"}}},
                {"id":53,"info":{"props":{"media.class":"Stream/Output/Video","node.name":"meta-stream-source-source"}}},
                {"id":54,"info":{"props":{"media.class":"Stream/Output/Video","node.name":"tuna-screen-cast"}}},
                {"id":55,"info":{"props":{"media.class":"Video/Source","device.id":999}}},
            {"id":56,"info":{"props":{"media.class":"Video/Source","device.id":80}}},
            {"id":57,"info":{"props":{"media.class":"Video/Source","device.id":81}}},
            {"id":80,"type":"PipeWire:Interface:Node","info":{"props":{"media.class":"Video/Device","device.api":"libcamera"}}},
            {"id":81,"type":"PipeWire:Interface:Device","info":{"props":{"media.class":"Audio/Device","device.api":"v4l2"}}},
                {"id":60,"info":{"props":{"media.class":"Stream/Input/Video"}}},
                {"id":61,"info":{"props":{"media.class":"Stream/Input/Video"}}},
                {"id":62,"info":{"props":{"media.class":"Stream/Input/Video"}}},
                {"id":70,"info":{"output-node-id":41,"input-node-id":60}},
                {"id":71,"info":{"output-node-id":50,"input-node-id":61}},
                {"id":72,"info":{"output-node-id":54,"input-node-id":62}}
            ]),
        );
        let scan = graph.privacy_scan(&PrivacyPolicy {
            camera_disabled: true,
            ..PrivacyPolicy::default()
        });
        assert_eq!(scan.destroy, vec![41, 42, 60]);
        assert_eq!(
            scan.unclassified_video_sources,
            vec![50, 51, 52, 55, 56, 57]
        );
    }

    #[test]
    fn privacy_scan_destroys_cameras_but_not_screen_shares() {
        let s = privacy_graph();
        let scan = s.privacy_scan(&PrivacyPolicy {
            camera_disabled: true,
            ..PrivacyPolicy::default()
        });
        assert!(scan.mute_required.is_empty());
        // Both camera flavors plus the stream fed by the camera; the
        // stream fed by the video producer and the producer itself
        // are not camera capture.
        assert_eq!(scan.destroy, vec![60, 61, 64]);
    }

    #[test]
    fn privacy_scan_ignores_an_unlinked_capture_stream() {
        let mut s = AudioState::default();
        feed(
            &mut s,
            json!([
                {"id":61,"info":{"state":"running","props":{"media.class":"Stream/Input/Video","node.name":"capture"}}}
            ]),
        );
        let scan = s.privacy_scan(&PrivacyPolicy {
            camera_disabled: true,
            ..PrivacyPolicy::default()
        });
        assert!(scan.destroy.is_empty());
        // Linking it to a camera later makes it camera capture.
        feed(
            &mut s,
            json!([
                {"id":60,"info":{"state":"running","props":{"media.class":"Video/Source","device.api":"v4l2","node.name":"camera"}}},
                {"id":70,"info":{"state":"active","output-node-id":60,"input-node-id":61}}
            ]),
        );
        let scan = s.privacy_scan(&PrivacyPolicy {
            camera_disabled: true,
            ..PrivacyPolicy::default()
        });
        assert_eq!(scan.destroy, vec![60, 61]);
    }

    #[test]
    fn privacy_scan_treats_missing_mixer_state_as_unmuted() {
        let mut s = AudioState::default();
        feed(
            &mut s,
            json!([
                {"id":50,"info":{"props":{"media.class":"Audio/Source","node.name":"mic"}}}
            ]),
        );
        let scan = s.privacy_scan(&PrivacyPolicy {
            microphone_disabled: true,
            ..PrivacyPolicy::default()
        });
        assert_eq!(scan.mute_required, BTreeSet::from([50]));
        assert!(scan.muted_now.is_empty());
    }

    #[test]
    fn mixer_lists_inputs_profiles_and_app_volumes_and_refuses_missing_targets() {
        let mut s = AudioState::default();
        feed(
            &mut s,
            json!([
                {"id":20,"type":"PipeWire:Interface:Metadata","props":{"metadata.name":"default"},"metadata":[
                    {"subject":0,"key":"default.audio.source","value":{"name":"mic"}}]},
                {"id":49,"info":{"props":{"media.class":"Audio/Source","node.name":"mic","node.description":"Built-in Mic","device.id":"40","card.profile.device":1},"params":{"Props":[{"channelVolumes":[0.125],"mute":false}]}}},
                {"id":40,"type":"PipeWire:Interface:Device","info":{"props":{"device.description":"Built-in Audio"},"params":{
                    "EnumRoute":[
                        {"index":3,"direction":"Input","description":"Microphone","devices":[1]},
                        {"index":5,"direction":"Input","description":"Line In","available":"no","devices":[1]}],
                    "Route":[{"index":3,"device":1}],
                    "EnumProfile":[{"index":0,"name":"off"},{"index":1,"description":"Duplex"},{"index":2,"name":"gone","available":"no"}],
                    "Profile":[{"index":1}]}}},
                {"id":70,"info":{"state":"running","props":{"media.class":"Stream/Output/Audio","application.name":"Player"},"params":{"Props":[{"channelVolumes":[0.512],"mute":true}]}}}
            ]),
        );
        let a = s.snapshot();
        assert_eq!(a.inputs.len(), 1);
        assert!(a.inputs[0].selected);
        assert_eq!(a.inputs[0].route, Some((3, 1)));
        assert_eq!(a.profiles.len(), 1);
        let names: Vec<_> = a.profiles[0]
            .profiles
            .iter()
            .map(|p| (p.index, p.selected))
            .collect();
        assert_eq!(names, [(0, false), (1, true)]);
        assert_eq!(a.app_volumes.len(), 1);
        assert_eq!(a.app_volumes[0].name, "Player");
        assert!((a.app_volumes[0].percent - 80.0).abs() < 1e-9 && a.app_volumes[0].muted);
        // Negative controls: unavailable profile, missing device or stream.
        assert_eq!(a.profile_choice(40, 0), Some((40, 0)));
        assert_eq!(a.profile_choice(40, 2), None);
        assert_eq!(a.profile_choice(41, 0), None);
        assert_eq!(a.app_volume_choice(70, 500.0), Some((70, APP_VOLUME_MAX)));
        assert_eq!(a.app_volume_choice(70, -3.0), Some((70, 0.0)));
        assert_eq!(a.app_volume_choice(71, 50.0), None);
        assert_eq!(a.app_volume_choice(70, f64::NAN), None);
        assert_eq!(
            a.set_profile_argv(40, 0),
            Some(vec![
                "wpctl".into(),
                "set-profile".into(),
                "40".into(),
                "0".into()
            ])
        );
        assert_eq!(a.set_profile_argv(40, 2), None);
        assert_eq!(a.set_profile_argv(41, 0), None);
        assert_eq!(a.set_app_volume_argv(70, 500.0).unwrap()[3], "1.2000");
        assert_eq!(a.set_app_volume_argv(71, 50.0), None);
        // The device unplugged: the choice is refused, state is otherwise unchanged.
        feed(&mut s, json!([{"id":40,"info":null}]));
        let b = s.snapshot();
        assert!(b.profiles.is_empty());
        assert_eq!(b.set_profile_argv(40, 0), None);
        assert_eq!(b.app_volumes, a.app_volumes);
    }
}
