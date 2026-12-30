//! The tailnet's devices in the overview's search (#1911;
//! docs/extension-ports.md, "Tailscale"): `ts <device>` lists the online
//! devices whose name has every word typed, and choosing one opens its
//! files over SFTP in the file manager.
//!
//! The shell sends only what follows the manifest's prefix
//! (docs/extensions.md, "Answering searches"). Searches are answered from
//! the last poll, so typing never waits for tailscaled.

use std::net::IpAddr;

use serde_json::Value;
use tuna_extension::limits::{valid_key, MAX_SEARCH_RESULTS};
use tuna_extension::protocol::SearchResult;

use super::{clean, device_name, flag, is_mullvad, peers, text, Action, Poll};

const ID_PREFIX: &str = "peer:";

/// A device whose files can be asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// The search result's id: [`ID_PREFIX`] and the node's stable ID.
    id: String,
    name: String,
    /// What the words are looked for in: the MagicDNS name and the
    /// device's own, lowercase.
    names: String,
    address: IpAddr,
}

/// The devices a search can find: online, with an address, while Tailscale
/// is connected. Mullvad's servers have no files, and phones and TVs serve
/// no SFTP.
pub fn devices(poll: &Poll) -> Vec<Device> {
    let Poll::Ok { status, prefs, .. } = poll else {
        return Vec::new();
    };
    if !super::connected(status, prefs) {
        return Vec::new();
    }
    let mut devices: Vec<Device> = peers(status)
        .filter(|p| flag(p, "Online") && !is_mullvad(p))
        .filter(|p| !matches!(text(p, "OS").as_str(), "android" | "iOS" | "tvOS"))
        .filter_map(|p| {
            let id = format!("{ID_PREFIX}{}", text(p, "ID"));
            let name = device_name(p);
            if !valid_key(&id) || name.is_empty() {
                return None;
            }
            Some(Device {
                id,
                names: format!("{name}\n{}", clean(&text(p, "HostName"))).to_lowercase(),
                name,
                address: address(p)?,
            })
        })
        .collect();
    devices.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
    devices
}

fn address(peer: &Value) -> Option<IpAddr> {
    peer.get("TailscaleIPs")?
        .as_array()?
        .iter()
        .find_map(|ip| ip.as_str()?.parse().ok())
}

/// The rows for `terms` (lowercase, from the shell): devices that have
/// every one in a name, those that start with the first one ahead.
pub fn results(devices: &[Device], terms: &[String]) -> Vec<SearchResult> {
    let Some(first) = terms.first() else {
        return Vec::new();
    };
    let mut found: Vec<&Device> = devices
        .iter()
        .filter(|d| terms.iter().all(|t| d.names.contains(t.as_str())))
        .collect();
    // Stable: by name within each half.
    found.sort_by_key(|d| !d.names.lines().any(|n| n.starts_with(first.as_str())));
    found
        .into_iter()
        .take(MAX_SEARCH_RESULTS)
        .map(|d| SearchResult {
            id: d.id.clone(),
            label: d.name.clone(),
            subtitle: "Open files over SFTP".into(),
            icon: "folder-remote-symbolic".into(),
        })
        .collect()
}

/// What choosing row `id` does, by the newest poll: a device that went
/// away since it was listed is `None`.
pub fn activate(devices: &[Device], id: &str) -> Option<Action> {
    let device = devices.iter().find(|d| d.id == id)?;
    Some(Action::OpenFiles(match device.address {
        IpAddr::V4(ip) => format!("sftp://{ip}/"),
        IpAddr::V6(ip) => format!("sftp://[{ip}]/"),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn poll(peers: Value) -> Poll {
        Poll::Ok {
            status: json!({"BackendState": "Running", "Peer": peers}),
            prefs: json!({"WantRunning": true}),
            suggested: String::new(),
            profiles: Value::Null,
        }
    }

    fn peer(id: &str, host: &str, dns: &str) -> Value {
        json!({"ID": id, "HostName": host, "DNSName": format!("{dns}.example.ts.net."),
               "OS": "linux", "Online": true, "TailscaleIPs": ["100.64.0.2"]})
    }

    fn found(devices: &[Device], terms: &[&str]) -> Vec<String> {
        let terms: Vec<String> = terms.iter().map(|t| (*t).to_owned()).collect();
        results(devices, &terms)
            .into_iter()
            .map(|r| r.label)
            .collect()
    }

    #[test]
    fn device_search_matches_every_word_in_either_name() {
        let d = devices(&poll(json!({
            "a": peer("n1", "Living Room PC", "den"),
            "b": peer("n2", "den-old", "den-old"),
        })));
        assert_eq!(found(&d, &["den"]), ["den", "den-old"]);
        assert_eq!(found(&d, &["room", "liv"]), ["den"]);
        assert!(found(&d, &["den", "kitchen"]).is_empty());
        // The tailnet's own name is in every DNS name: not a match.
        assert!(found(&d, &["example"]).is_empty());
        assert!(found(&d, &[]).is_empty());
    }

    #[test]
    fn device_search_is_bounded_with_names_that_start_with_the_word_first() {
        let mut peers = serde_json::Map::new();
        for n in 0..8 {
            let name = format!("a{n}-nas");
            peers.insert(name.clone(), peer(&format!("n{n}"), &name, &name));
        }
        peers.insert("z".into(), peer("nz", "nas", "nas"));
        let rows = found(&devices(&poll(Value::Object(peers))), &["nas"]);
        assert_eq!(rows, ["nas", "a0-nas", "a1-nas", "a2-nas", "a3-nas"]);
    }

    #[test]
    fn device_search_leaves_out_what_has_no_files_to_open() {
        let with = |key: &str, value: Value| {
            let mut p = peer("n1", "box", "box");
            p[key] = value;
            devices(&poll(json!({ "a": p }))).len()
        };
        assert_eq!(with("OS", json!("linux")), 1);
        assert_eq!(with("OS", json!("windows")), 1);
        assert_eq!(with("OS", json!("android")), 0);
        assert_eq!(with("OS", json!("iOS")), 0);
        assert_eq!(with("Online", json!(false)), 0);
        assert_eq!(with("Tags", json!(["tag:mullvad-exit-node"])), 0);
        assert_eq!(with("TailscaleIPs", Value::Null), 0);
        assert_eq!(with("TailscaleIPs", json!(["100.64.0.5/etc", "box"])), 0);
        assert_eq!(with("ID", json!("n/1")), 0);
    }

    #[test]
    fn device_search_finds_nothing_unless_connected() {
        let off = |backend: &str, want: bool| {
            devices(&Poll::Ok {
                status: json!({"BackendState": backend, "Peer": {"a": peer("n1", "box", "box")}}),
                prefs: json!({"WantRunning": want}),
                suggested: String::new(),
                profiles: Value::Null,
            })
            .len()
        };
        assert_eq!(off("Running", true), 1);
        assert_eq!(off("Running", false), 0);
        assert_eq!(off("NeedsLogin", true), 0);
        assert!(devices(&Poll::Missing).is_empty());
        assert!(devices(&Poll::Error("no".into())).is_empty());
    }

    #[test]
    fn a_chosen_device_opens_over_sftp_at_its_current_address() {
        let at = |ips: Value| {
            let mut p = peer("n1", "box", "box");
            p["TailscaleIPs"] = ips;
            activate(&devices(&poll(json!({ "a": p }))), "peer:n1")
        };
        let open = |uri: &str| Some(Action::OpenFiles(uri.into()));
        assert_eq!(
            at(json!(["100.64.0.2", "fd7a:115c:a1e0::2"])),
            open("sftp://100.64.0.2/")
        );
        assert_eq!(
            at(json!(["fd7a:115c:a1e0::2"])),
            open("sftp://[fd7a:115c:a1e0::2]/")
        );
        assert_eq!(at(json!([])), None);
        assert_eq!(activate(&[], "peer:n1"), None);
    }
}
