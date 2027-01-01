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
    /// The loudest channel volumes seen of each sink and source whose
    /// channels differ, by node id: near zero the graph has no ratio left.
    balances: BTreeMap<u64, Balance>,
}

struct Balance {
    channels: Vec<f64>,
    /// The device route the volumes belong to: another port behind the same
    /// node has its own.
    route: Option<(u64, u64, u64)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Output {
    pub sink: u64,
    pub device: Option<u64>,
    pub route: Option<(u64, u64)>,
    pub name: String,
    pub selected: bool,
}

/// A connected microphone: PipeWire's `node.name`, which stays the same
/// between sessions, and what people call it.
#[derive(Clone, Debug, PartialEq)]
pub struct Microphone {
    pub node_name: String,
    pub description: String,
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
    /// The same for the default source: an app records from it.
    pub source_running: Option<bool>,
    pub outputs: Vec<Output>,
    /// Input ports of every `Audio/Source`, as `outputs` is for sinks.
    pub inputs: Vec<Output>,
}

/// Whether `pick` is still one of the live `inputs` (same source node and
/// route). A choice made from a stale menu row is refused, not applied.
pub fn still_listed(inputs: &[Output], pick: &Output) -> bool {
    inputs
        .iter()
        .any(|i| i.sink == pick.sink && i.route == pick.route)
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
                    self.balances.remove(&id);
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
            self.remember_balances();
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

    /// Every object of the graph, as pw-dump describes it.
    #[allow(dead_code)] // Runa's filters; the GTK shell has none.
    pub fn objects(&self) -> impl Iterator<Item = &Value> {
        self.objects.values()
    }

    /// The id of the node with this name.
    #[allow(dead_code)] // As above.
    pub fn node_named(&self, name: &str) -> Option<u64> {
        let mut all = self.objects.iter();
        all.find(|(_, o)| o["info"]["props"]["node.name"] == name)
            .map(|(id, _)| *id)
    }

    /// The node that sound goes to unless an app says otherwise.
    #[allow(dead_code)] // As above.
    pub fn default_sink(&self) -> Option<&Value> {
        let name = self.default_name("default.audio.sink")?;
        self.objects.values().find(|o| {
            let props = &o["info"]["props"];
            props["media.class"] == "Audio/Sink" && props["node.name"] == name
        })
    }

    /// The device of an output node, and the port of it that is in use.
    #[allow(dead_code)] // As above.
    pub fn route_in_use(&self, node: &Value) -> Option<(&Value, &Value)> {
        let (device, index, profile_device) = self.active_route(node)?;
        let device = self.objects.get(&device)?;
        let routes = device["info"]["params"]["Route"].as_array()?;
        let route = routes.iter().find(|r| {
            number(&r["index"]) == Some(index) && number(&r["device"]) == Some(profile_device)
        })?;
        Some((device, route))
    }

    /// Whether a stream plays to a node, itself or through a filter: a pair
    /// of nodes of one link group, where what goes into one comes out of the
    /// other.
    fn plays_to(&self, stream: u64, sink: u64) -> bool {
        let links = |from: u64| {
            self.objects.values().filter_map(move |link| {
                let info = &link["info"];
                (number(&info["output-node-id"]) == Some(from) && info["state"] == "active")
                    .then(|| number(&info["input-node-id"]))
                    .flatten()
            })
        };
        let group = |id: &u64| {
            self.objects
                .get(id)
                .and_then(|o| o["info"]["props"]["node.link-group"].as_str())
        };
        links(stream).any(|to| {
            to == sink
                || group(&to).is_some_and(|filter| {
                    self.objects
                        .keys()
                        .filter(|id| **id != to && group(id) == Some(filter))
                        .any(|out| links(*out).any(|to| to == sink))
                })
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
                && self.plays_to(stream, sink)
        })
    }

    /// Fold the current graph against the privacy kill-switches:
    /// which nodes must read muted, what a camera feeds and must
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
            } else if policy.camera_disabled && self.video_stream_captures_camera(id) {
                // Whatever class it says it has.
                scan.destroy.push(id);
            } else if policy.camera_disabled
                && is_video_source(class)
                && !self.is_camera_node(object)
            {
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

    /// The microphones and other sources that are connected. A filter's own
    /// node is an `Audio/Source/Internal`, so it is none of them.
    pub fn microphones(&self) -> Vec<Microphone> {
        let sources = self.objects.values().filter_map(|object| {
            let props = &object["info"]["props"];
            let class = props["media.class"].as_str()?;
            if class != "Audio/Source" && class != "Audio/Source/Virtual" {
                return None;
            }
            let node_name = props["node.name"].as_str().filter(|n| !n.is_empty())?;
            let description = props["node.description"].as_str().unwrap_or(node_name);
            Some(Microphone {
                node_name: node_name.to_owned(),
                description: description.to_owned(),
            })
        });
        sources.collect()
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
                snapshot.source_running = node_running(object);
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
                snapshot.sink_running = node_running(object);
            }
            snapshot
                .outputs
                .extend(self.ports(id, object, default_sink.as_deref(), "Output"));
        }
        snapshot
    }

    /// Bring `balances` up to date with the graph. Channels that are the
    /// remembered ones turned down, to zero or near it, keep them; any others
    /// replace them or, when level, drop them, whoever set them.
    fn remember_balances(&mut self) {
        let mut balances = BTreeMap::new();
        for (&id, node) in &self.objects {
            let class = &node["info"]["props"]["media.class"];
            if class != "Audio/Sink" && class != "Audio/Source" {
                continue;
            }
            let Some(channels) = channel_volumes(node) else {
                continue;
            };
            let loudest = channels.iter().copied().fold(0.0, f64::max);
            let quietest = channels.iter().copied().fold(f64::INFINITY, f64::min);
            let route = self.active_route(node);
            let kept = self
                .balances
                .remove(&id)
                .filter(|kept| kept.route == route && scaled_down(&kept.channels, &channels));
            // Below a thousandth is rounding, not a balance.
            let unbalanced = loudest - quietest > loudest * 1e-3;
            if let Some(balance) =
                kept.or_else(|| unbalanced.then_some(Balance { channels, route }))
            {
                balances.insert(id, balance);
            }
        }
        self.balances = balances;
    }

    /// The active route behind a node: its device, index and profile device.
    fn active_route(&self, node: &Value) -> Option<(u64, u64, u64)> {
        let props = &node["info"]["props"];
        let device = number(&props["device.id"])?;
        let profile_device = number(&props["card.profile.device"])?;
        let index = self.objects.get(&device)?["info"]["params"]["Route"]
            .as_array()?
            .iter()
            .find(|route| number(&route["device"]) == Some(profile_device))
            .and_then(|route| number(&route["index"]))?;
        Some((device, index, profile_device))
    }

    /// The default sink (or source): its id, node and balance. None when its
    /// channels are level or unknown, so there is no balance to keep.
    fn unbalanced_default(&self, output: bool) -> Option<(u64, &Value, &Balance)> {
        let (key, class) = if output {
            ("default.audio.sink", "Audio/Sink")
        } else {
            ("default.audio.source", "Audio/Source")
        };
        let name = self.default_name(key)?;
        let (id, node) = self.objects.iter().find(|(_, object)| {
            let props = &object["info"]["props"];
            props["media.class"] == class && props["node.name"] == name
        })?;
        Some((*id, node, self.balances.get(id)?))
    }

    /// The loudest channel's level in percent when the default sink (or
    /// source) has a balance to keep: exactly when
    /// [`Self::balanced_volume_write`] has a write for it.
    pub fn unbalanced_level(&self, output: bool) -> Option<f64> {
        let (_, node, _) = self.unbalanced_default(output)?;
        node_level(node).map(|(percent, _)| percent)
    }

    /// The `pw-cli` arguments that put the default sink (or source) at
    /// `percent` and keep its balance: every channel is scaled by the same
    /// factor and the loudest lands on the level, as libgvc does with
    /// `pa_cvolume_scale` (`wpctl set-volume` writes one level to all of
    /// them). From zero, where GNOME 51 loses the balance (`pa_cvolume_scale`
    /// levels silent channels), the last audible one returns. None when there
    /// is no balance to keep.
    pub fn balanced_volume_write(&self, output: bool, percent: f64) -> Option<[String; 4]> {
        let (id, node, balance) = self.unbalanced_default(output)?;
        let loudest = balance.channels.iter().copied().reduce(f64::max)?;
        // PipeWire's channel volumes are linear, the slider's level cubic.
        let scale = (percent.max(0.0) / 100.0).powi(3) / loudest;
        let channels = balance
            .channels
            .iter()
            .map(|volume| format!("{:.12}", volume * scale))
            .collect::<Vec<_>>()
            .join(", ");
        let props = format!("{{ channelVolumes: [ {channels} ] }}");
        // A device with a route owns its nodes' volumes and restores them.
        let (target, param, value) = match self.active_route(node) {
            Some((device, index, profile_device)) => (
                device,
                "Route",
                format!(
                    "{{ index: {index}, device: {profile_device}, props: {props}, save: true }}"
                ),
            ),
            None => (id, "Props", props),
        };
        Some(["set-param".into(), target.to_string(), param.into(), value])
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
/// Whether a node is processing audio; None for any other state.
fn node_running(node: &Value) -> Option<bool> {
    match node["info"]["state"].as_str() {
        Some("running") => Some(true),
        Some("idle" | "suspended") => Some(false),
        _ => None,
    }
}
fn number(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.parse().ok())
}
/// A node's linear channel volumes; None when any is unknown.
fn channel_volumes(node: &Value) -> Option<Vec<f64>> {
    node["info"]["params"]["Props"][0]["channelVolumes"]
        .as_array()?
        .iter()
        .map(Value::as_f64)
        .collect()
}
/// Whether `now` can be `before` scaled by one factor of at most 1. pw-dump
/// rounds to six decimals, so near zero it no longer tells the ratio.
fn scaled_down(before: &[f64], now: &[f64]) -> bool {
    const ROUNDING: f64 = 0.51e-6;
    let (mut low, mut high) = (0.0_f64, 1.0_f64);
    for (before, now) in before.iter().zip(now) {
        if *before > 0.0 {
            low = low.max((now - ROUNDING) / before);
            high = high.min((now + ROUNDING) / before);
        } else if *now > ROUNDING {
            return false;
        }
    }
    before.len() == now.len() && low <= high
}
fn node_level(node: &Value) -> Option<(f64, bool)> {
    let props = node["info"]["params"]["Props"].as_array()?.first()?;
    let volume = props["channelVolumes"]
        .as_array()
        .and_then(|channels| {
            // The loudest channel, as libgvc reports a stream's level: a
            // balance lowers only the other side.
            channels.iter().filter_map(Value::as_f64).reduce(f64::max)
        })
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
    fn microphones_are_sources_and_not_their_filters() {
        let mut audio = AudioState::default();
        let node = |id: u64, class: &str, name: &str| {
            serde_json::json!({"id": id, "info": {"props": {
                "media.class": class, "node.name": name, "node.description": "Desk"}}})
        };
        let graph = serde_json::json!([
            node(1, "Audio/Source", "usb"),
            node(2, "Audio/Source/Internal", "tuna-noise-cancel.usb"),
            node(3, "Audio/Sink", "speakers"),
            node(4, "Audio/Source", ""),
        ]);
        audio.feed(graph.to_string().as_bytes()).unwrap();
        let found = audio.microphones();
        assert_eq!(found.len(), 1);
        assert_eq!(
            (found[0].node_name.as_str(), found[0].description.as_str()),
            ("usb", "Desk")
        );
    }

    #[test]
    fn amplified_backend_level_is_not_silently_truncated() {
        let node = json!({"info":{"params":{"Props":[{"channelVolumes":[1.728],"mute":false}]}}});
        let (percent, muted) = node_level(&node).unwrap();
        assert!((percent - 120.0).abs() < 0.000001);
        assert!(!muted);
    }

    /// Settings' Balance lowers one side; GNOME's sliders keep showing the
    /// loudest channel (libgvc's `pa_cvolume_max`), whichever side it is.
    #[test]
    fn an_unbalanced_sink_reads_at_its_loudest_channel() {
        for channels in [json!([0.027, 0.343]), json!([0.343, 0.027])] {
            let node =
                json!({"info":{"params":{"Props":[{"channelVolumes":channels,"mute":false}]}}});
            let (percent, _) = node_level(&node).unwrap();
            assert!((percent - 70.0).abs() < 0.000001, "{channels}: {percent}");
        }
    }

    /// A default sink (48) and source (49) with these channel volumes; the
    /// sink belongs to device 40, whose active routes are `routes`.
    fn mixer(sink: Value, source: Value, routes: Value) -> AudioState {
        let mut state = AudioState::default();
        feed(
            &mut state,
            json!([
                {"id":20,"type":"PipeWire:Interface:Metadata","props":{"metadata.name":"default"},"metadata":[
                    {"subject":0,"key":"default.audio.sink","value":{"name":"main"}},
                    {"subject":0,"key":"default.audio.source","value":{"name":"mic"}}]},
                {"id":40,"info":{"props":{},"params":{"Route":routes}}},
                {"id":47,"info":{"props":{"media.class":"Audio/Sink","node.name":"other"},"params":{"Props":[{"channelVolumes":[0.9,0.1]}]}}},
                {"id":48,"info":{"props":{"media.class":"Audio/Sink","node.name":"main","device.id":"40","card.profile.device":7},"params":{"Props":[{"channelVolumes":sink}]}}},
                {"id":49,"info":{"props":{"media.class":"Audio/Source","node.name":"mic"},"params":{"Props":[{"channelVolumes":source}]}}}
            ]),
        );
        state
    }
    fn written(write: &[String; 4]) -> Vec<f64> {
        let (_, list) = write[3].split_once("channelVolumes: [ ").unwrap();
        let (list, _) = list.split_once(" ]").unwrap();
        list.split(", ").map(|v| v.parse().unwrap()).collect()
    }

    #[test]
    fn a_volume_write_keeps_the_balance_of_an_unbalanced_sink() {
        for old in [[0.117649_f64, 0.343], [0.343, 0.117649]] {
            let state = mixer(json!(old), json!([0.1]), json!([]));
            for percent in [1.0, 35.0, 70.0, 100.0, 150.0] {
                let new = written(&state.balanced_volume_write(true, percent).unwrap());
                let level = new[0].max(new[1]).cbrt() * 100.0;
                assert!((level - percent).abs() < 0.001, "{percent}: {new:?}");
                let ratio = (new[0] / new[1]).cbrt();
                let kept = (old[0] / old[1]).cbrt();
                assert!((ratio - kept).abs() < 0.0001, "{percent}: {new:?}");
            }
            let silent = state.balanced_volume_write(true, 0.0).unwrap();
            assert_eq!(written(&silent), [0.0, 0.0]);
        }
    }

    #[test]
    fn balanced_mono_and_silent_nodes_have_no_balance_to_keep() {
        for channels in [
            json!([0.343, 0.343]),
            json!([0.343, 0.34299]),
            json!([0.343]),
            json!([0.0, 0.0]),
            json!([]),
            json!(null),
        ] {
            let state = mixer(channels.clone(), channels.clone(), json!([]));
            assert_eq!(state.balanced_volume_write(true, 50.0), None, "{channels}");
            assert_eq!(state.balanced_volume_write(false, 50.0), None, "{channels}");
        }
        assert_eq!(
            AudioState::default().balanced_volume_write(true, 50.0),
            None
        );
    }

    /// pw-dump reports a node again with these channel volumes.
    fn set_channels(state: &mut AudioState, id: u64, volumes: Value) {
        let mut node = state.objects[&id].clone();
        node["info"]["params"]["Props"][0]["channelVolumes"] = volumes;
        feed(state, json!([node]));
    }

    /// The slider's own way to zero and back: the ratio is in no channel at
    /// zero, for the output and the microphone alike.
    #[test]
    fn a_volume_write_after_zero_restores_the_balance() {
        for (output, id) in [(true, 48), (false, 49)] {
            for old in [[0.2, 0.8], [0.8, 0.2], [0.0, 0.8]] {
                let mut state = mixer(json!(old), json!(old), json!([]));
                let zero = state.balanced_volume_write(output, 0.0).unwrap();
                set_channels(&mut state, id, json!(written(&zero)));
                assert_eq!(state.unbalanced_level(output), Some(0.0));
                // A second report of the same silence forgets nothing.
                set_channels(&mut state, id, json!([0.0, 0.0]));
                let raised = written(&state.balanced_volume_write(output, 50.0).unwrap());
                assert_eq!(raised, old.map(|v| v / 0.8 * 0.125));
                // Raised, the live channels count again.
                set_channels(&mut state, id, json!(raised));
                let level = state.unbalanced_level(output).unwrap();
                assert!((level - 50.0).abs() < 0.001, "{level}");
            }
        }
    }

    /// pw-dump prints six decimals: near zero its channels no longer tell the
    /// ratio, on the way down and on the way up.
    #[test]
    fn steps_through_rounded_levels_keep_the_balance() {
        for old in [[0.117649, 0.343], [0.343, 0.000343]] {
            let mut state = mixer(json!(old), json!([0.1]), json!([]));
            for percent in (0..70).rev().chain(1..=50) {
                let write = state.balanced_volume_write(true, f64::from(percent));
                let reported = written(&write.unwrap()).into_iter();
                let reported: Vec<f64> = reported.map(|v| (v * 1e6).round() / 1e6).collect();
                set_channels(&mut state, 48, json!(reported));
            }
            let raised = written(&state.balanced_volume_write(true, 70.0).unwrap());
            for (new, old) in raised.iter().zip(old) {
                assert!((new - old).abs() < 1e-5, "{raised:?} is not {old:?}");
            }
        }
        // A balance another client sets at a low level still counts.
        let mut state = mixer(json!([0.2, 0.8]), json!([0.1]), json!([]));
        set_channels(&mut state, 48, json!([0.000125, 0.000125]));
        assert_eq!(state.balanced_volume_write(true, 50.0), None);
    }

    #[test]
    fn a_balanced_node_has_no_balance_after_zero() {
        let mut state = mixer(json!([0.5, 0.5]), json!([0.1]), json!([]));
        set_channels(&mut state, 48, json!([0.0, 0.0]));
        assert_eq!(state.balanced_volume_write(true, 50.0), None);
    }

    #[test]
    fn a_newer_balance_replaces_the_remembered_one() {
        // Another client levels the channels, before or after the zero.
        for reports in [
            vec![json!([0.5, 0.5]), json!([0.0, 0.0])],
            vec![json!([0.0, 0.0]), json!([0.5, 0.5])],
            vec![json!([0.0, 0.0]), json!([0.5, 0.5]), json!([0.0, 0.0])],
            // Other channels than the remembered ones.
            vec![json!([0.0, 0.0, 0.0])],
        ] {
            let mut state = mixer(json!([0.2, 0.8]), json!([0.1]), json!([]));
            for volumes in &reports {
                set_channels(&mut state, 48, volumes.clone());
            }
            assert_eq!(state.balanced_volume_write(true, 50.0), None, "{reports:?}");
        }
        let mut state = mixer(json!([0.2, 0.8]), json!([0.1]), json!([]));
        for volumes in [json!([0.0, 0.0]), json!([0.8, 0.4]), json!([0.0, 0.0])] {
            set_channels(&mut state, 48, volumes);
        }
        let raised = state.balanced_volume_write(true, 50.0).unwrap();
        assert_eq!(written(&raised), [0.125, 0.0625]);
        // Reports that arrive in one read count one by one.
        let mut state = mixer(json!([0.2, 0.8]), json!([0.1]), json!([]));
        let report = |volumes: Value| {
            let mut node = state.objects[&48].clone();
            node["info"]["params"]["Props"][0]["channelVolumes"] = volumes;
            json!([node]).to_string()
        };
        let read = report(json!([0.5, 0.5])) + &report(json!([0.0, 0.0]));
        state.feed(read.as_bytes()).unwrap();
        assert_eq!(state.balanced_volume_write(true, 50.0), None);
    }

    #[test]
    fn a_remembered_balance_stays_with_its_device() {
        let routes = |index: u64| json!([{"index":index,"device":7}]);
        let silent = || {
            let mut state = mixer(json!([0.2, 0.8]), json!([0.1]), routes(5));
            set_channels(&mut state, 48, json!([0.0, 0.0]));
            state
        };
        assert!(silent().balanced_volume_write(true, 50.0).is_some());
        // Another silent sink becomes the default.
        let mut state = silent();
        set_channels(&mut state, 47, json!([0.5, 0.5]));
        set_channels(&mut state, 47, json!([0.0, 0.0]));
        feed(
            &mut state,
            json!([{"id":20,"type":"PipeWire:Interface:Metadata","props":{"metadata.name":"default"},"metadata":[
                {"subject":0,"key":"default.audio.sink","value":{"name":"other"}}]}]),
        );
        assert_eq!(state.balanced_volume_write(true, 50.0), None);
        // The node goes away and its id is used again, in one event.
        let mut state = silent();
        let node = state.objects[&48].clone();
        feed(&mut state, json!([{"id":48,"info":null}, node]));
        assert_eq!(state.balanced_volume_write(true, 50.0), None);
        // The card switches to another port behind the same node.
        let mut state = silent();
        feed(
            &mut state,
            json!([{"id":40,"info":{"props":{},"params":{"Route":routes(6)}}}]),
        );
        assert_eq!(state.balanced_volume_write(true, 50.0), None);
    }

    #[test]
    fn a_balanced_write_targets_the_active_route_else_the_node() {
        let volumes = "channelVolumes: [ 0.125000000000, 0.031250000000 ]";
        let write = |routes| {
            mixer(json!([0.8, 0.2]), json!([0.1]), routes)
                .balanced_volume_write(true, 50.0)
                .unwrap()
        };
        let routes = json!([{"index":3,"device":1},{"index":5,"device":7}]);
        assert_eq!(
            write(routes),
            [
                "set-param",
                "40",
                "Route",
                &format!("{{ index: 5, device: 7, props: {{ {volumes} }}, save: true }}"),
            ]
        );
        // No active route for this node's profile device.
        for routes in [json!([]), json!([{"index":3,"device":1}])] {
            assert_eq!(
                write(routes),
                ["set-param", "48", "Props", &format!("{{ {volumes} }}")]
            );
        }
    }

    #[test]
    fn a_microphone_write_targets_the_default_source() {
        let state = mixer(json!([0.8, 0.2]), json!([0.2, 0.4]), json!([]));
        let write = state.balanced_volume_write(false, 50.0).unwrap();
        assert_eq!(write[1..3], ["49", "Props"]);
        assert_eq!(written(&write), [0.0625, 0.125]);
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
    fn recording_state_follows_the_default_source() {
        let metadata = |name: &str| json!({"id":20,"type":"PipeWire:Interface:Metadata","props":{"metadata.name":"default"},"metadata":[{"subject":0,"key":"default.audio.source","value":{"name":name}}]});
        let source = |id: u64, name: &str, state: &str| json!({"id":id,"info":{"state":state,"props":{"media.class":"Audio/Source","node.name":name}}});
        let mut state = AudioState::default();
        assert_eq!(state.snapshot().source_running, None);
        feed(
            &mut state,
            json!([
                metadata("main"),
                source(1, "other", "idle"),
                source(2, "main", "running"),
                {"id":3,"info":{"state":"idle","props":{"media.class":"Audio/Sink","node.name":"main"}}}
            ]),
        );
        assert_eq!(state.snapshot().source_running, Some(true));
        for (reported, expected) in [
            ("idle", Some(false)),
            ("suspended", Some(false)),
            ("error", None),
            ("running", Some(true)),
        ] {
            feed(&mut state, json!([source(2, "main", reported)]));
            assert_eq!(state.snapshot().source_running, expected, "{reported}");
        }
        // Another source becomes the default: its state counts, not the old one's.
        feed(&mut state, json!([metadata("other")]));
        assert_eq!(state.snapshot().source_running, Some(false));
        feed(&mut state, json!([{"id":1,"info":null}]));
        assert_eq!(state.snapshot().source_running, None);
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

    /// With a filter in front of the speakers, such as Runa's compressor.
    #[test]
    fn a_player_behind_a_filter_plays_on_the_sink_the_filter_feeds() {
        let mut state = AudioState::default();
        feed(
            &mut state,
            json!([
                {"id":20,"type":"PipeWire:Interface:Metadata","props":{"metadata.name":"default"},"metadata":[{"subject":0,"key":"default.audio.sink","value":{"name":"main"}}]},
                {"id":2,"info":{"props":{"media.class":"Audio/Sink","node.name":"main"}}},
                {"id":3,"info":{"props":{"media.class":"Audio/Sink","node.name":"other"}}},
                {"id":4,"info":{"state":"running","props":{"media.class":"Stream/Output/Audio","application.process.id":42}}},
                {"id":6,"info":{"props":{"media.class":"Audio/Sink/Internal","node.name":"f","node.link-group":"g"}}},
                {"id":7,"info":{"props":{"media.class":"Stream/Output/Audio/Internal","node.name":"f.output","node.link-group":"g"}}},
                {"id":8,"info":{"state":"active","output-node-id":4,"input-node-id":6}},
                {"id":9,"info":{"state":"active","output-node-id":7,"input-node-id":2}}
            ]),
        );
        assert!(state.default_sink_has_running_process(42));
        // The filter isn't an output to choose.
        assert_eq!(state.snapshot().outputs.len(), 2);
        feed(
            &mut state,
            json!([{"id":9,"info":{"state":"active","output-node-id":7,"input-node-id":3}}]),
        );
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
        assert_eq!(scan.destroy, vec![60]);
        assert_eq!(
            scan.unclassified_video_sources,
            vec![50, 51, 52, 55, 56, 57]
        );
    }

    #[test]
    fn privacy_scan_cuts_off_what_a_camera_feeds_but_not_screen_shares() {
        let mut s = privacy_graph();
        feed(
            &mut s,
            json!([
                {"id":65,"info":{"state":"running","props":{"media.class":"Video/Filter","node.name":"effects"}}},
                {"id":72,"info":{"state":"active","output-node-id":64,"input-node-id":65}}
            ]),
        );
        let scan = s.privacy_scan(&PrivacyPolicy {
            camera_disabled: true,
            ..PrivacyPolicy::default()
        });
        assert!(scan.mute_required.is_empty());
        // What the cameras feed, whatever class it has. The cameras stay, or
        // they would be missing once the switch is turned back; the stream fed
        // by the video producer and the producer itself are not camera capture.
        assert_eq!(scan.destroy, vec![61, 65]);
        assert!(scan.unclassified_video_sources.is_empty());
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
        assert_eq!(scan.destroy, vec![61]);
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
    fn inputs_list_available_routes_and_fall_back_to_the_bare_node() {
        let mut s = AudioState::default();
        feed(
            &mut s,
            json!([
                {"id":20,"type":"PipeWire:Interface:Metadata","props":{"metadata.name":"default"},"metadata":[
                    {"subject":0,"key":"default.audio.source","value":{"name":"mic"}}]},
                {"id":49,"info":{"props":{"media.class":"Audio/Source","node.name":"mic","node.description":"Built-in Mic","device.id":"40","card.profile.device":1},"params":{"Props":[{"channelVolumes":[0.125],"mute":false}]}}},
                {"id":50,"info":{"props":{"media.class":"Audio/Source","node.name":"usb","node.description":"USB Mic"},"params":{"Props":[{"channelVolumes":[0.125],"mute":false}]}}},
                {"id":40,"type":"PipeWire:Interface:Device","info":{"props":{},"params":{
                    "EnumRoute":[
                        {"index":3,"direction":"Input","description":"Microphone","devices":[1]},
                        {"index":5,"direction":"Input","description":"Line In","available":"no","devices":[1]}],
                    "Route":[{"index":3,"device":1}]}}}
            ]),
        );
        let a = s.snapshot();
        assert_eq!(a.inputs.len(), 2);
        assert!(a.inputs[0].selected);
        assert_eq!(a.inputs[0].route, Some((3, 1)));
        // The unavailable "Line In" route is excluded; the device-less
        // source falls back to its bare node.
        assert!(a.inputs.iter().all(|i| !i.name.contains("Line In")));
        assert_eq!(a.inputs[1].sink, 50);
        assert_eq!(a.inputs[1].route, None);
        assert_eq!(a.inputs[1].name, "USB Mic");
        assert!(!a.inputs[1].selected);
        // A pick whose source vanished is refused.
        assert!(still_listed(&a.inputs, &a.inputs[1]));
        feed(&mut s, json!([{"id":50,"info":null}]));
        assert!(!still_listed(&s.snapshot().inputs, &a.inputs[1]));
    }
}
