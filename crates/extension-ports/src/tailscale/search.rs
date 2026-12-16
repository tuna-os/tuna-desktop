use std::borrow::Cow;
use std::collections::BTreeMap;
use std::net::IpAddr;

use glib::variant::ToVariant;
use serde_json::Value;
use tuna_extension::limits::{valid_key, valid_text, MAX_KEY, MAX_SEARCH_RESULTS, MAX_TEXT};
use tuna_extension::protocol::{Request, SearchResult};

use super::{connected, flag, is_mullvad, Poll, LOGO_ICON};

const ID_PREFIX: &str = "peer:";
const TITLE_PREFIX: &str = "Open files on ";
const FILE_MANAGER_TIMEOUT_MS: i32 = 2000;

#[derive(Default)]
pub(super) struct Provider {
    status: Option<Value>,
    offered: BTreeMap<String, IpAddr>,
}

impl Provider {
    pub(super) fn active(&self) -> bool {
        self.status.is_some()
    }

    pub(super) fn refresh(&mut self, poll: Poll, granted: bool) -> Option<Request> {
        let was_active = self.active();
        self.status = match poll {
            Poll::Ok { status, prefs, .. } if granted && connected(&status, &prefs) => Some(status),
            _ => None,
        };
        if let Some(status) = &self.status {
            // Keep an offered address only while it still belongs to the same
            // online peer. A routine poll must not invalidate a visible row.
            self.offered.retain(|id, ip| {
                peers(status).any(|peer| {
                    field(peer, "ID") == id.as_str()
                        && available_peer(peer)
                        && peer_ips(peer).any(|current| current == *ip)
                })
            });
        } else {
            self.offered.clear();
        }
        let active = self.active();
        (active != was_active).then_some(Request::SetSearchProvider { active })
    }

    pub(super) fn results(&mut self, terms: &[String]) -> Vec<SearchResult> {
        self.offered.clear();
        let Some(status) = &self.status else {
            return Vec::new();
        };
        let terms: Vec<_> = terms
            .iter()
            .map(|term| term.trim())
            .filter(|term| !term.is_empty())
            .map(lowercase)
            .collect();
        if terms.is_empty() {
            return Vec::new();
        }

        // Keep only the first few (label, stable ID) pairs, independent of
        // LocalAPI's peer map order. Build strings only for displayed rows.
        let mut hits: Vec<(&str, &str, IpAddr)> = Vec::new();
        for peer in peers(status).filter(|peer| available_peer(peer)) {
            let id = field(peer, "ID");
            if id.len() > MAX_KEY - ID_PREFIX.len() || !valid_key(id) {
                continue;
            }
            let host = label(field(peer, "HostName"));
            let dns = label(field(peer, "DNSName").split('.').next().unwrap_or_default());
            let Some(display) = host.or(dns) else {
                continue;
            };
            let host = lowercase(host.unwrap_or_default());
            let dns = lowercase(dns.unwrap_or_default());
            if !terms
                .iter()
                .all(|term| host.contains(term.as_ref()) || dns.contains(term.as_ref()))
            {
                continue;
            }
            let Some(ip) = peer_ips(peer).next() else {
                continue;
            };
            let index =
                hits.partition_point(|&(name, stable_id, _)| (name, stable_id) < (display, id));
            if index < MAX_SEARCH_RESULTS {
                if hits.len() == MAX_SEARCH_RESULTS {
                    hits.pop();
                }
                hits.insert(index, (display, id, ip));
            }
        }
        hits.into_iter()
            .map(|(display, id, ip)| {
                self.offered.insert(id.to_owned(), ip);
                SearchResult {
                    id: format!("{ID_PREFIX}{id}"),
                    title: format!("{TITLE_PREFIX}{display}"),
                    description: "Browse over SFTP".into(),
                    icon: LOGO_ICON.into(),
                }
            })
            .collect()
    }

    pub(super) fn target(&self, id: &str) -> Option<IpAddr> {
        self.offered.get(id.strip_prefix(ID_PREFIX)?).copied()
    }
}

fn field<'a>(peer: &'a Value, key: &str) -> &'a str {
    peer.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn peers(status: &Value) -> impl Iterator<Item = &Value> {
    status
        .get("Peer")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|map| map.values())
}

fn available_peer(peer: &Value) -> bool {
    flag(peer, "Online")
        && !is_mullvad(peer)
        && !lowercase(field(peer, "DNSName"))
            .trim_end_matches('.')
            .ends_with(".mullvad.ts.net")
}

fn label(text: &str) -> Option<&str> {
    let text = text.trim();
    (!text.is_empty() && valid_text(text, MAX_TEXT - TITLE_PREFIX.len(), false)).then_some(text)
}

fn lowercase(text: &str) -> Cow<'_, str> {
    if text.chars().any(char::is_uppercase) {
        text.to_lowercase().into()
    } else {
        text.into()
    }
}

fn peer_ips(peer: &Value) -> impl Iterator<Item = IpAddr> + '_ {
    peer.get("TailscaleIPs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.as_str()?.parse().ok())
        .filter(|ip| match ip {
            // Tailscale's address ranges, excluding its built-in resolver.
            IpAddr::V4(ip) => {
                let [a, b, c, d] = ip.octets();
                a == 100 && (64..128).contains(&b) && [b, c, d] != [100, 100, 100]
            }
            IpAddr::V6(ip) => {
                let segments = ip.segments();
                segments[..3] == [0xfd7a, 0x115c, 0xa1e0] && segments[3..] != [0, 0, 0, 0, 0x53]
            }
        })
}

pub(super) fn folder_uri(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(ip) => format!("sftp://{ip}/"),
        IpAddr::V6(ip) => format!("sftp://[{ip}]/"),
    }
}

pub(super) fn open_folder(ip: IpAddr) -> Result<(), glib::Error> {
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?;
    bus.call_sync(
        Some("org.freedesktop.FileManager1"),
        "/org/freedesktop/FileManager1",
        "org.freedesktop.FileManager1",
        "ShowFolders",
        Some(&([folder_uri(ip)].as_slice(), "").to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        FILE_MANAGER_TIMEOUT_MS,
        gio::Cancellable::NONE,
    )?;
    Ok(())
}
