//! Tailscale in Quick Settings (docs/extension-ports.md, "Tailscale").
//!
//! Replaces the GNOME Shell extension `tailscale-gnome-qs@tailscale-qs.github.io`
//! (GPL-3.0) with Ohio's `tailscale-setup.patch` semantics: the LocalAPI
//! is polled every 5 s instead of watched, a user who is not the
//! daemon's operator (or a daemon that needs login or approval) is sent
//! to "Set up Tailscale" rather than shown a failing switch, and the
//! state names follow that patch. The behaviour is reimplemented here;
//! the state mapping and the `…Set` preference PATCHes follow upstream
//! and the Ohio patch closely (GPL-3.0-or-later).
//!
//! The manifest supersedes `tailscale systray`'s StatusNotifier item, so
//! its tray icon hides while this toggle is shown and returns when the
//! extension stops.
//!
//! The pure part ([`view`], [`toggle_action`], [`menu_action`]) turns
//! LocalAPI JSON into the toggle and user input into PATCH bodies; [`run`]
//! is the polling loop over a [`LocalApi`].

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tuna_extension::limits::{MAX_MENU_ITEMS, MAX_TEXT};
use tuna_extension::protocol::{Event, MenuItem, Request};
use tuna_extension::sdk::Extension;

use crate::http;

pub const ID: &str = "org.tuna.extensions.Tailscale";
pub const SOCKET: &str = "/run/tailscale/tailscaled.sock";
/// Ohio's setup app: authorizes the user as operator, then logs in.
pub const SETUP_APP: &str = "org.projectbluefin.dakota.TailscaleSetup.desktop";
pub const POLL: Duration = Duration::from_secs(5);
const KEY: &str = "toggle";
const ICON: &str = "network-vpn-symbolic";
const HOST: &str = "local-tailscaled.sock";
const MULLVAD_TAG: &str = "tag:mullvad-exit-node";

/// The switches in the menu: label and LocalAPI preference.
pub const PREFS: [(&str, &str); 4] = [
    ("Accept Routes", "RouteAll"),
    ("Accept DNS", "CorpDNS"),
    ("Allow LAN Access", "ExitNodeAllowLANAccess"),
    ("Shields Up", "ShieldsUp"),
];

/// Rows besides exit nodes: header, None, More, separator, the four
/// switches, separator, setup.
const FIXED_ROWS: usize = 10;
/// Exit nodes listed before "More in Tailscale…".
pub const MAX_EXIT_NODES: usize = MAX_MENU_ITEMS - FIXED_ROWS;

/// One poll of the daemon.
#[derive(Debug, Clone, PartialEq)]
pub enum Poll {
    /// No tailscaled on this system: show nothing.
    Missing,
    /// The socket is there but the daemon did not answer usefully.
    Error(String),
    Ok {
        status: Value,
        prefs: Value,
        /// `suggest-exit-node`'s pick (an ID), empty when none.
        suggested: String,
    },
}

/// What the toggle shows and what input means.
#[derive(Debug, Clone, PartialEq)]
pub struct View {
    pub request: Request,
    pub needs_setup: bool,
    /// The current exit node's ID, empty for none.
    pub exit_node: String,
    pub prefs: Vec<(String, bool)>,
}

/// What to do for a user action.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Patch(Value),
    Setup,
    Nothing,
}

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_owned()
}

fn flag(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// Bounded plain text for a label.
fn clean(s: &str) -> String {
    let mut out: String = s.chars().filter(|c| !c.is_control()).collect();
    while out.len() > MAX_TEXT {
        out.pop();
    }
    out
}

/// Ohio's mapping from the daemon's state to the subtitle, and whether
/// the toggle should send the user to setup instead.
pub fn state(backend: &str, unauthorized: bool) -> (&'static str, bool) {
    if unauthorized {
        return ("Set up Tailscale", true);
    }
    match backend {
        "Running" => ("Connected", false),
        "Stopped" => ("Disconnected", false),
        "Starting" => ("Connecting", false),
        "NeedsLogin" => ("Sign in to Tailscale", true),
        "NeedsMachineAuth" => ("Device approval required", true),
        _ => ("Set up Tailscale", true),
    }
}

/// A peer's menu label: its host name, with the city for located
/// (Mullvad) exit nodes.
fn peer_label(peer: &Value) -> String {
    let host = text(peer, "HostName");
    let host = if host.is_empty() {
        text(peer, "DNSName").trim_end_matches('.').to_owned()
    } else {
        host
    };
    let city = peer
        .get("Location")
        .map(|l| text(l, "City"))
        .unwrap_or_default();
    if city.is_empty() {
        clean(&host)
    } else {
        clean(&format!("{host} · {city}"))
    }
}

fn is_mullvad(peer: &Value) -> bool {
    peer.get("Tags")
        .and_then(Value::as_array)
        .is_some_and(|t| t.iter().any(|t| t.as_str() == Some(MULLVAD_TAG)))
}

/// Exit-node rows: the current one first, then the daemon's suggestion,
/// then the tailnet's own nodes by name, then one located (Mullvad) node
/// per country (its highest-priority server) by country; offline nodes
/// only when current. Capped at [`MAX_EXIT_NODES`]; the second value
/// counts the rest. A tailnet can offer hundreds of Mullvad servers, so
/// one per country keeps the menu a choice of place.
pub fn exit_nodes(
    status: &Value,
    current: &str,
    suggested: &str,
) -> (Vec<(String, String)>, usize) {
    let priority = |p: &Value| {
        p.get("Location")
            .and_then(|l| l.get("Priority"))
            .and_then(Value::as_i64)
            .unwrap_or(0)
    };
    let mut candidates: Vec<&Value> = status
        .get("Peer")
        .and_then(Value::as_object)
        .map(|peers| {
            peers
                .values()
                .filter(|p| flag(p, "ExitNodeOption"))
                .collect()
        })
        .unwrap_or_default();
    // Highest priority first, so each country keeps its best server.
    candidates.sort_by_key(|p| (std::cmp::Reverse(priority(p)), text(p, "HostName")));
    let mut countries = std::collections::BTreeSet::new();
    // (rank, sort key, label, id)
    let mut nodes: Vec<(u8, String, String, String)> = Vec::new();
    for p in candidates {
        let id = text(p, "ID");
        if !tuna_extension::limits::valid_key(&format!("exit:{id}")) {
            continue;
        }
        let label = peer_label(p);
        let country = p
            .get("Location")
            .map(|l| text(l, "Country"))
            .unwrap_or_default();
        let (rank, sort) = if id == current {
            (0, String::new())
        } else if !flag(p, "Online") {
            continue;
        } else if id == suggested {
            (1, String::new())
        } else if !is_mullvad(p) {
            (2, label.clone())
        } else if countries.insert(country.clone()) {
            (3, country)
        } else {
            continue;
        };
        nodes.push((rank, sort, label, id));
    }
    nodes.sort();
    let more = nodes.len().saturating_sub(MAX_EXIT_NODES);
    nodes.truncate(MAX_EXIT_NODES);
    (
        nodes
            .into_iter()
            .map(|(_, _, label, id)| (id, label))
            .collect(),
        more,
    )
}

/// The toggle for one poll; `None` hides it (no tailscaled here).
pub fn view(poll: &Poll, user: &str) -> Option<View> {
    let (status, prefs, suggested) = match poll {
        Poll::Missing => return None,
        Poll::Error(_) => {
            return Some(build(
                "Tailscale unavailable",
                false,
                true,
                "",
                &Value::Null,
                &Value::Null,
                "",
            ))
        }
        Poll::Ok {
            status,
            prefs,
            suggested,
        } => (status, prefs, suggested.as_str()),
    };
    let backend = text(status, "BackendState");
    let unauthorized = text(prefs, "OperatorUser") != user;
    let (label, needs_setup) = state(&backend, unauthorized);
    let active = flag(prefs, "WantRunning") && backend == "Running";
    let exit = text(prefs, "ExitNodeID");
    Some(build(
        label,
        active,
        needs_setup,
        &exit,
        status,
        prefs,
        suggested,
    ))
}

fn build(
    label: &str,
    active: bool,
    needs_setup: bool,
    exit: &str,
    status: &Value,
    prefs: &Value,
    suggested: &str,
) -> View {
    let (nodes, more) = exit_nodes(status, exit, suggested);
    let exit_name = nodes
        .iter()
        .find(|(id, _)| id == exit)
        .map(|(_, name)| name.clone());
    let subtitle = match exit_name {
        Some(name) if active && !needs_setup => name,
        _ => label.to_owned(),
    };
    let ready = !needs_setup;
    let gate = |item: MenuItem| if ready { item } else { item.insensitive() };
    let mut items = vec![MenuItem::header("Exit Node")];
    items.push(gate(MenuItem::check("exit:none", "None", exit.is_empty())));
    for (id, name) in &nodes {
        items.push(gate(MenuItem::check(
            &format!("exit:{id}"),
            name,
            id == exit,
        )));
    }
    if more > 0 {
        items.push(
            MenuItem::action("more", &format!("{more} more in the Tailscale CLI")).insensitive(),
        );
    }
    items.push(MenuItem::separator());
    let mut values = Vec::new();
    for (name, key) in PREFS {
        let on = flag(prefs, key);
        values.push((key.to_owned(), on));
        items.push(gate(MenuItem::check(&format!("pref:{key}"), name, on)));
    }
    items.push(MenuItem::separator());
    items.push(MenuItem::action("setup", "Set up Tailscale…"));
    View {
        request: Request::SetToggle {
            key: KEY.into(),
            title: "Tailscale".into(),
            subtitle,
            icon: ICON.into(),
            active,
            menu_title: "Tailscale".into(),
            items,
        },
        needs_setup,
        exit_node: exit.to_owned(),
        prefs: values,
    }
}

/// The user switched the toggle to `active`.
pub fn toggle_action(view: &View, active: bool) -> Action {
    if view.needs_setup {
        Action::Setup
    } else {
        Action::Patch(json!({"WantRunning": active, "WantRunningSet": true}))
    }
}

/// The user chose menu row `item`.
pub fn menu_action(view: &View, item: &str) -> Action {
    if item == "setup" {
        return Action::Setup;
    }
    if view.needs_setup {
        return Action::Setup;
    }
    if item == "exit:none" {
        return Action::Patch(json!({"ExitNodeID": "", "ExitNodeIDSet": true}));
    }
    if let Some(id) = item.strip_prefix("exit:") {
        // Choosing the current exit node again turns it off (upstream).
        let next = if id == view.exit_node { "" } else { id };
        return Action::Patch(json!({"ExitNodeID": next, "ExitNodeIDSet": true}));
    }
    if let Some(key) = item.strip_prefix("pref:") {
        if let Some((key, on)) = view.prefs.iter().find(|(k, _)| k == key) {
            let mut body = serde_json::Map::new();
            body.insert(key.clone(), Value::Bool(!on));
            body.insert(format!("{key}Set"), Value::Bool(true));
            return Action::Patch(Value::Object(body));
        }
    }
    Action::Nothing
}

/// tailscaled's LocalAPI over its Unix socket.
#[derive(Debug, Clone)]
pub struct LocalApi {
    pub socket: PathBuf,
}

impl LocalApi {
    /// `$TUNA_TAILSCALE_SOCKET` when set (tests), else [`SOCKET`].
    pub fn from_env() -> Self {
        let socket = std::env::var_os("TUNA_TAILSCALE_SOCKET")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(SOCKET));
        Self { socket }
    }

    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> io::Result<http::Response> {
        http::unix(
            &self.socket,
            &http::Request {
                method,
                path,
                host: HOST,
                body: body.map(|b| b.to_string().into_bytes()),
                ..Default::default()
            },
        )
    }

    fn get(&self, path: &str) -> Result<Value, String> {
        let r = self.call("GET", path, None).map_err(|e| e.to_string())?;
        if !r.ok() {
            return Err(format!("HTTP {}", r.status));
        }
        r.json().ok_or_else(|| "not JSON".to_string())
    }

    pub fn poll(&self) -> Poll {
        if !Path::new(&self.socket).exists() {
            return Poll::Missing;
        }
        let status = match self.get("/localapi/v0/status") {
            Ok(v) => v,
            Err(e) => return Poll::Error(e),
        };
        match self.get("/localapi/v0/prefs") {
            Ok(prefs) => Poll::Ok {
                status,
                prefs,
                // Optional (tailscaled 1.66+); a failure just means none.
                suggested: self
                    .get("/localapi/v0/suggest-exit-node")
                    .map(|v| text(&v, "ID"))
                    .unwrap_or_default(),
            },
            Err(e) => Poll::Error(e),
        }
    }

    /// `PATCH /localapi/v0/prefs`; `Err` carries the user-facing reason.
    pub fn patch(&self, body: &Value) -> Result<(), String> {
        match self.call("PATCH", "/localapi/v0/prefs", Some(body)) {
            Ok(r) if r.ok() => Ok(()),
            Ok(r) => Err(format!(
                "Tailscale request failed (HTTP {}). Use Set up Tailscale to authorize desktop control.",
                r.status
            )),
            Err(e) => Err(format!("Tailscale is unavailable: {e}")),
        }
    }
}

/// Open Ohio's setup app, or say how to set up by hand.
fn setup(ext: &Extension) -> io::Result<()> {
    use gio::prelude::*;
    // gio 0.22 has no DesktopAppInfo: find the app among the installed.
    let launched = gio::AppInfo::all()
        .into_iter()
        .find(|app| app.id().as_deref() == Some(SETUP_APP))
        .is_some_and(|app| app.launch(&[], gio::AppLaunchContext::NONE).is_ok());
    if launched {
        return Ok(());
    }
    ext.send(&Request::Notify {
        title: "Tailscale needs setup".into(),
        body: "Allow desktop control with `sudo tailscale set --operator=$USER`, then sign in with `tailscale up`.".into(),
        icon: ICON.into(),
    })
}

/// The extension's loop: poll every [`POLL`], publish the toggle when
/// it changes, act on input and re-poll at once.
pub fn run(ext: &mut Extension, api: &LocalApi, user: &str) -> io::Result<()> {
    let mut shown: Option<View> = None;
    let mut force = false;
    let mut next = Instant::now();
    loop {
        let now = Instant::now();
        if now >= next {
            let view = view(&api.poll(), user);
            match (&view, &shown) {
                (Some(v), Some(old)) if v.request == old.request && !force => {}
                (Some(v), _) => ext.send(&v.request)?,
                (None, Some(_)) => ext.send(&Request::Remove { key: KEY.into() })?,
                (None, None) => {}
            }
            shown = view;
            force = false;
            next = now + POLL;
        }
        let event = match ext.next_event_timeout(next.saturating_duration_since(Instant::now()))? {
            None => return Ok(()),
            Some(None) => continue,
            Some(Some(event)) => event,
        };
        let Some(current) = shown.as_ref() else {
            continue;
        };
        let action = match &event {
            Event::Activate { key, active } if key == KEY => toggle_action(current, *active),
            Event::MenuItem { key, item } if key == KEY => menu_action(current, item),
            _ => Action::Nothing,
        };
        match action {
            Action::Nothing => continue,
            Action::Setup => setup(ext)?,
            Action::Patch(body) => {
                if let Err(why) = api.patch(&body) {
                    ext.send(&Request::Notify {
                        title: "Tailscale".into(),
                        body: why,
                        icon: ICON.into(),
                    })?;
                }
            }
        }
        // Re-poll now, and always re-send: the shell flipped the switch
        // optimistically and must see the daemon's real state.
        force = true;
        next = Instant::now();
    }
}

#[cfg(test)]
mod tests;
