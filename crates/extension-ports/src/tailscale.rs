//! Tailscale in Quick Settings (docs/extension-ports.md, "Tailscale").
//!
//! Replaces the GNOME Shell extension `tailscale-gnome-qs@tailscale-qs.github.io`
//! (GPL-3.0) with Ohio's `tailscale-setup.patch` semantics: a user who is not the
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
//! In the top bar it shows upstream's `TailscaleIndicator`, a Quick
//! Settings system indicator ([`IndicatorArea::QuickSettings`]): the
//! Tailscale logo while Tailscale runs, and `network-vpn-symbolic` next
//! to it while traffic also goes through an exit node. Neither shows
//! otherwise ([`Icons`]).
//!
//! The pure part ([`view`], [`toggle_action`], [`menu_action`]) turns
//! LocalAPI JSON into the toggle, the top-bar icons and PATCH bodies;
//! [`run`] is the loop over a [`LocalApi`]. It polls when the daemon's
//! IPN bus reports a change ([`watch`]), after an action, and every
//! [`POLL`] as a safety net.
//!
//! Tailnet files ([`files`]): while Tailscale runs, a "Tailnet" location
//! in Nautilus (Taildrive) and a menu row that shares the Public folder.
//! Both go when Tailscale stops, the daemon goes, or the extension is
//! turned off.
//!
//! Device search ([`search`]): `ts <device>` in the overview finds the
//! tailnet's online devices and opens their files.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
#[cfg(doc)]
use tuna_extension::limits::MAX_MENU_ITEMS;
use tuna_extension::limits::MAX_TEXT;
use tuna_extension::protocol::{
    Event, IndicatorArea, MenuItem, MenuItemKind, NotifyAction, Request,
};
use tuna_extension::sdk::{Extension, Sender};
use tuna_extension::Capability;

use crate::http;
use crate::taildrop::Wake;

pub mod files;
pub mod search;
pub mod watch;
use files::{PublicRow, CAP_DRIVE_ACCESS, CAP_DRIVE_SHARE};

pub const ID: &str = "org.tuna.extensions.Tailscale";
pub const SOCKET: &str = "/run/tailscale/tailscaled.sock";
/// Ohio's setup app: authorizes the user as operator, then logs in.
pub const SETUP_APP: &str = "org.projectbluefin.dakota.TailscaleSetup.desktop";
/// The safety poll; changes come from the bus.
pub const POLL: Duration = Duration::from_secs(60);
/// How long a burst of bus notifications is gathered before one poll.
const SETTLE: Duration = Duration::from_millis(200);
/// The least time between two polls the bus asked for.
const MIN_GAP: Duration = Duration::from_secs(1);
/// The same for news of peers alone, which a busy tailnet sends all day.
const PEER_GAP: Duration = Duration::from_secs(5);
const KEY: &str = "toggle";
/// Upstream's `icons/tailscale-symbolic.svg`, installed in the
/// extensions' icon theme (`share/tuna/extensions/icons`).
pub const LOGO_ICON: &str = "tailscale-symbolic";
/// Upstream's exit-node icon, from the icon theme.
pub const EXIT_NODE_ICON: &str = "network-vpn-symbolic";
/// The indicators' keys: the shell keeps one extension's icons in key
/// order, so the logo comes first, as in upstream's indicator.
pub const LOGO_KEY: &str = "indicator";
pub const EXIT_NODE_KEY: &str = "indicator-exit-node";
const HOST: &str = "local-tailscaled.sock";
const MULLVAD_TAG: &str = "tag:mullvad-exit-node";
/// The Mullvad submenu's row; countries are `mullvad:<code>` inside it
/// and their cities `city:<node id>` inside those.
const MULLVAD_ID: &str = "mullvad";
const DEVICES_ID: &str = "devices";
const PROFILES_ID: &str = "profiles";

/// The switches in the menu: label and LocalAPI preference.
pub const PREFS: [(&str, &str); 5] = [
    ("Accept Routes", "RouteAll"),
    ("Accept DNS", "CorpDNS"),
    ("Allow LAN Access", "ExitNodeAllowLANAccess"),
    ("Shields Up", "ShieldsUp"),
    ("SSH Server", "RunSSH"),
];

/// How many rows each list may take. With the fixed rows they stay
/// within [`MAX_MENU_ITEMS`]; what is left out is counted in the menu.
///
/// Exit nodes listed directly: the current one, the suggestion and the
/// tailnet's own.
pub const MAX_EXIT_NODES: usize = 30;
/// Mullvad's countries and cities together (it has about 140).
pub const MAX_MULLVAD_ROWS: usize = 150;
pub const MAX_DEVICES: usize = 40;
pub const MAX_PROFILES: usize = 8;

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
        /// `{"all": […], "current": {…}}` from `profiles/`, or null.
        profiles: Value,
    },
}

/// The top-bar icons upstream's `TailscaleIndicator` shows: the logo
/// while `running` (Ohio's patch: `WantRunning` and `BackendState`
/// `Running`; an unreachable daemon is not running), and the VPN icon
/// while running through an exit node.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Icons {
    pub logo: bool,
    pub exit_node: bool,
}

impl Icons {
    /// Each indicator key with its request, `None` for a hidden one.
    pub fn requests(self) -> [(&'static str, Option<Request>); 2] {
        let icon = |key: &str, show: bool, icon: &str, name: &str| {
            show.then(|| Request::SetIndicator {
                key: key.into(),
                icon: icon.into(),
                label: String::new(),
                // The icon's accessible name: the shell shows no tooltip
                // among Quick Settings' indicators, as GNOME shows none.
                tooltip: name.into(),
                area: IndicatorArea::QuickSettings,
                tone: Default::default(),
            })
        };
        [
            (LOGO_KEY, icon(LOGO_KEY, self.logo, LOGO_ICON, "Tailscale")),
            (
                EXIT_NODE_KEY,
                icon(
                    EXIT_NODE_KEY,
                    self.exit_node,
                    EXIT_NODE_ICON,
                    "Tailscale exit node",
                ),
            ),
        ]
    }
}

/// What the toggle shows and what input means.
#[derive(Debug, Clone, PartialEq)]
pub struct View {
    pub request: Request,
    /// The top-bar icons.
    pub icons: Icons,
    pub needs_setup: bool,
    /// The current exit node's ID, empty for none.
    pub exit_node: String,
    pub prefs: Vec<(String, bool)>,
    /// The Taildrive folder Nautilus's "Tailnet" bookmark should point
    /// at, `None` for no bookmark.
    pub bookmark: Option<String>,
    /// The Public folder's row, and the folder.
    pub public: PublicRow,
    pub public_dir: Option<PathBuf>,
}

/// What the files rows need besides the daemon's status: the user's
/// Public folder and the daemon's Taildrive shares.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FilesInput {
    pub public_dir: Option<PathBuf>,
    pub shares: Value,
}

/// What to do for a user action.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Patch(Value),
    Setup,
    /// Switch to this login profile.
    SwitchProfile(String),
    /// Open this Taildrive folder in the file manager.
    OpenFiles(String),
    /// Share this folder as the Public share, or stop sharing (`None`).
    SharePublic(Option<PathBuf>),
    /// Show files Taildrop saved, selected in their folder.
    ShowReceived(Vec<PathBuf>),
    Nothing,
}

/// The id of Taildrop's notice (a new batch replaces the last one's) and
/// its one button.
pub const TAILDROP_NOTICE: &str = "taildrop";
pub const SHOW_RECEIVED: &str = "show";

/// The notice for a batch Taildrop saved: [`crate::taildrop::notice`]'s
/// words, and a Show in Files button reported back as
/// [`Event::NotificationAction`].
pub fn received_notice(names: &[String]) -> Option<Request> {
    let (title, body) = crate::taildrop::notice(names)?;
    Some(Request::Notify {
        title: clean(&title),
        body: clean(&body),
        icon: LOGO_ICON.into(),
        id: TAILDROP_NOTICE.into(),
        actions: vec![NotifyAction {
            id: SHOW_RECEIVED.into(),
            label: "Show in Files".into(),
        }],
    })
}

/// What a press on one of this extension's notification buttons does:
/// Show in Files on Taildrop's notice shows the last batch saved.
pub fn notification_action(id: &str, action: &str, received: &[PathBuf]) -> Action {
    if id == TAILDROP_NOTICE && action == SHOW_RECEIVED && !received.is_empty() {
        Action::ShowReceived(received.to_vec())
    } else {
        Action::Nothing
    }
}

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_owned()
}

fn flag(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// Bounded plain text for a label or notification: drops every
/// character the broker refuses (controls, line separators and bidi
/// controls, which a host name may carry).
fn clean(s: &str) -> String {
    let mut buf = [0u8; 4];
    let mut out: String = s
        .chars()
        .filter(|c| tuna_extension::limits::valid_text(c.encode_utf8(&mut buf), 4, false))
        .collect();
    while out.len() > MAX_TEXT {
        out.pop();
    }
    out
}

/// Whether Tailscale is up: wanted by the user, and running.
fn connected(status: &Value, prefs: &Value) -> bool {
    flag(prefs, "WantRunning") && text(status, "BackendState") == "Running"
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

/// A device's name: MagicDNS's, which is unique in the tailnet, else
/// [`peer_label`].
fn device_name(peer: &Value) -> String {
    let dns = text(peer, "DNSName");
    let name = clean(dns.split('.').next().unwrap_or_default());
    if name.is_empty() {
        peer_label(peer)
    } else {
        name
    }
}

fn is_mullvad(peer: &Value) -> bool {
    peer.get("Tags")
        .and_then(Value::as_array)
        .is_some_and(|t| t.iter().any(|t| t.as_str() == Some(MULLVAD_TAG)))
}

fn peers(status: &Value) -> impl Iterator<Item = &Value> {
    status
        .get("Peer")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|p| p.values())
}

fn location(peer: &Value, key: &str) -> String {
    peer.get("Location")
        .map(|l| text(l, key))
        .unwrap_or_default()
}

fn priority(peer: &Value) -> i64 {
    peer.get("Location")
        .and_then(|l| l.get("Priority"))
        .and_then(Value::as_i64)
        .unwrap_or(0)
}

/// A node whose ID fits a row id.
fn node_id(peer: &Value) -> Option<String> {
    let id = text(peer, "ID");
    tuna_extension::limits::valid_key(&format!("exit:{id}")).then_some(id)
}

/// The exit nodes listed directly: the current one first, then the
/// daemon's suggestion, then the tailnet's own nodes by name; offline
/// nodes only when current. Capped at [`MAX_EXIT_NODES`]; the second
/// value counts the rest. Mullvad's other servers are in
/// [`mullvad_rows`].
pub fn exit_nodes(
    status: &Value,
    current: &str,
    suggested: &str,
) -> (Vec<(String, String)>, usize) {
    // (rank, label, id)
    let mut nodes: Vec<(u8, String, String)> = peers(status)
        .filter(|p| flag(p, "ExitNodeOption"))
        .filter_map(|p| {
            let id = node_id(p)?;
            let rank = if id == current {
                0
            } else if !flag(p, "Online") {
                return None;
            } else if id == suggested {
                1
            } else if !is_mullvad(p) {
                2
            } else {
                return None;
            };
            Some((rank, peer_label(p), id))
        })
        .collect();
    nodes.sort();
    let more = nodes.len().saturating_sub(MAX_EXIT_NODES);
    nodes.truncate(MAX_EXIT_NODES);
    (
        nodes
            .into_iter()
            .map(|(_, label, id)| (id, label))
            .collect(),
        more,
    )
}

/// Mullvad's exit nodes as Tailscale's own apps show them: a Mullvad
/// submenu of countries, each a submenu of cities. A city's row is the
/// current node if it is there, else its highest-priority online server,
/// so a tailnet's hundreds of servers stay a choice of place. Empty
/// without Mullvad; the second value counts countries left out.
pub fn mullvad_rows(status: &Value, current: &str) -> (Vec<MenuItem>, usize) {
    use std::cmp::Reverse;
    use std::collections::BTreeMap;
    // country → (code, city → best node)
    type Cities<'a> = BTreeMap<String, &'a Value>;
    let mut countries: BTreeMap<String, (String, Cities)> = BTreeMap::new();
    let score = |p: &Value| {
        (
            text(p, "ID") == current,
            priority(p),
            Reverse(text(p, "HostName")),
        )
    };
    for p in peers(status) {
        if !is_mullvad(p) || !flag(p, "ExitNodeOption") || node_id(p).is_none() {
            continue;
        }
        if !flag(p, "Online") && text(p, "ID") != current {
            continue;
        }
        let country = clean(&location(p, "Country"));
        let city = clean(&location(p, "City"));
        if country.is_empty() || city.is_empty() {
            continue;
        }
        let entry = countries
            .entry(country)
            .or_insert_with(|| (location(p, "CountryCode"), BTreeMap::new()));
        let best = entry.1.entry(city).or_insert(p);
        if score(p) > score(best) {
            *best = p;
        }
    }
    let mut rows = Vec::new();
    let mut selected = String::new();
    let mut left_out = 0;
    for (n, (country, (code, cities))) in countries.into_iter().enumerate() {
        if rows.len() + 1 + cities.len() > MAX_MULLVAD_ROWS {
            left_out += 1;
            continue;
        }
        let mut id = format!("{MULLVAD_ID}:{code}");
        // A missing or repeated code falls back to the position.
        if !tuna_extension::limits::valid_key(&id)
            || code.is_empty()
            || rows.iter().any(|r: &MenuItem| r.id == id)
        {
            id = format!("{MULLVAD_ID}:n{n}");
        }
        let mut row = MenuItem::submenu(&id, &country).inside(MULLVAD_ID);
        let mut below = Vec::new();
        for (city, p) in cities {
            let here = text(p, "ID") == current;
            let mut item = MenuItem::check(&format!("city:{}", text(p, "ID")), &city, here);
            if here {
                selected = country.clone();
                row.detail = city.clone();
                item.detail = clean(&text(p, "HostName"));
            }
            below.push(item.inside(&id));
        }
        rows.push(row);
        rows.extend(below);
    }
    if !rows.is_empty() {
        let mut top = MenuItem::submenu(MULLVAD_ID, "Mullvad").with_icon(EXIT_NODE_ICON);
        top.detail = selected;
        rows.insert(0, top);
    }
    (rows, left_out)
}

/// The tailnet's own devices (upstream's "Nodes"), online ones first and
/// then by name, so that the cap drops offline ones; choosing one copies
/// its address.
pub fn device_rows(status: &Value) -> Vec<MenuItem> {
    let mut devices: Vec<(String, &Value)> = peers(status)
        .filter(|p| !is_mullvad(p))
        .filter_map(|p| {
            node_id(p)?;
            Some((device_name(p), p))
        })
        .collect();
    if devices.is_empty() {
        return Vec::new();
    }
    devices.sort_by_key(|(name, p)| (!flag(p, "Online"), name.clone(), text(p, "ID")));
    let more = devices.len().saturating_sub(MAX_DEVICES);
    devices.truncate(MAX_DEVICES);
    let mut rows = vec![MenuItem::submenu(DEVICES_ID, "Devices").with_icon("computer-symbolic")];
    for (name, p) in devices {
        let icon = if !flag(p, "Online") {
            "network-offline-symbolic"
        } else if matches!(text(p, "OS").as_str(), "android" | "iOS") {
            "phone-symbolic"
        } else {
            "computer-symbolic"
        };
        let ip = p
            .get("TailscaleIPs")
            .and_then(|a| a.get(0))
            .and_then(Value::as_str)
            .map(clean)
            .unwrap_or_default();
        let mut item = MenuItem::action(&format!("device:{}", text(p, "ID")), &name)
            .with_icon(icon)
            .inside(DEVICES_ID);
        if ip.is_empty() {
            item = item.insensitive();
        }
        item.detail = ip.clone();
        item.copy = ip;
        rows.push(item);
    }
    if more > 0 {
        rows.push(
            MenuItem::action("devices:more", &format!("{more} more devices"))
                .insensitive()
                .inside(DEVICES_ID),
        );
    }
    rows
}

/// Login profiles (accounts), the current one checked.
pub fn profile_rows(profiles: &Value) -> Vec<MenuItem> {
    let current = profiles
        .get("current")
        .map(|c| text(c, "ID"))
        .unwrap_or_default();
    let rows: Vec<MenuItem> = profiles
        .get("all")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let id = text(p, "ID");
            let row = format!("profile:{id}");
            if !tuna_extension::limits::valid_key(&row) {
                return None;
            }
            let mut item =
                MenuItem::check(&row, &clean(&text(p, "Name")), id == current).inside(PROFILES_ID);
            item.detail = p
                .get("NetworkProfile")
                .map(|n| clean(&text(n, "DomainName")))
                .unwrap_or_default();
            Some(item)
        })
        .take(MAX_PROFILES)
        .collect();
    if rows.is_empty() {
        return rows;
    }
    let mut top = MenuItem::submenu(PROFILES_ID, "Profiles").with_icon("system-users-symbolic");
    top.detail = rows
        .iter()
        .find(|r| r.checked)
        .map(|r| r.label.clone())
        .unwrap_or_default();
    std::iter::once(top).chain(rows).collect()
}

/// The toggle for one poll; `None` hides it (no tailscaled here).
pub fn view(poll: &Poll, user: &str) -> Option<View> {
    view_with(poll, user, &FilesInput::default())
}

/// [`view`] with the files rows.
pub fn view_with(poll: &Poll, user: &str, files: &FilesInput) -> Option<View> {
    let (status, prefs, suggested, profiles) = match poll {
        Poll::Missing => return None,
        Poll::Error(_) => {
            return Some(build(
                "Tailscale unavailable",
                false,
                true,
                Daemon {
                    status: &Value::Null,
                    prefs: &Value::Null,
                    suggested: "",
                    profiles: &Value::Null,
                },
                files,
            ))
        }
        Poll::Ok {
            status,
            prefs,
            suggested,
            profiles,
        } => (status, prefs, suggested.as_str(), profiles),
    };
    let backend = text(status, "BackendState");
    let unauthorized = text(prefs, "OperatorUser") != user;
    let (label, needs_setup) = state(&backend, unauthorized);
    let active = connected(status, prefs);
    Some(build(
        label,
        active,
        needs_setup,
        Daemon {
            status,
            prefs,
            suggested,
            profiles,
        },
        files,
    ))
}

/// What one poll read from tailscaled.
#[derive(Clone, Copy)]
struct Daemon<'a> {
    status: &'a Value,
    prefs: &'a Value,
    suggested: &'a str,
    profiles: &'a Value,
}

fn build(
    label: &str,
    active: bool,
    needs_setup: bool,
    daemon: Daemon<'_>,
    files: &FilesInput,
) -> View {
    let Daemon {
        status,
        prefs,
        suggested,
        profiles,
    } = daemon;
    let exit = text(prefs, "ExitNodeID");
    let exit = exit.as_str();
    // Files rows only while connected and set up.
    let live = active && !needs_setup;
    let bookmark =
        (live && files::has_cap(status, CAP_DRIVE_ACCESS)).then(|| files::drive_uri(status));
    let public = if live {
        files::public_row(
            files::has_cap(status, CAP_DRIVE_SHARE),
            files.public_dir.as_deref(),
            &files.shares,
        )
    } else {
        PublicRow::Hidden
    };
    let files_rows = usize::from(bookmark.is_some()) + usize::from(public != PublicRow::Hidden);
    let (nodes, more) = exit_nodes(status, exit, suggested);
    let (mullvad, countries_left_out) = mullvad_rows(status, exit);
    let exit_name = peers(status)
        .find(|p| !exit.is_empty() && text(p, "ID") == exit)
        .map(peer_label);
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
    items.extend(mullvad.into_iter().map(|row| match row.kind {
        // The tree opens whatever the state; only choosing is gated.
        MenuItemKind::Submenu => row,
        _ => gate(row),
    }));
    if countries_left_out > 0 {
        items.push(
            MenuItem::action(
                "mullvad:more",
                &format!("{countries_left_out} more countries in the Tailscale CLI"),
            )
            .insensitive()
            .inside(MULLVAD_ID),
        );
    }
    items.push(MenuItem::separator());
    let devices = device_rows(status);
    if !devices.is_empty() {
        items.extend(devices);
        items.push(MenuItem::separator());
    }
    let mut values = Vec::new();
    for (name, key) in PREFS {
        let on = flag(prefs, key);
        values.push((key.to_owned(), on));
        items.push(gate(MenuItem::check(&format!("pref:{key}"), name, on)));
    }
    items.extend(
        profile_rows(profiles)
            .into_iter()
            .map(|row| match row.kind {
                MenuItemKind::Submenu => row,
                _ => gate(row),
            }),
    );
    items.push(MenuItem::separator());
    if bookmark.is_some() {
        items.push(
            MenuItem::action("files:open", "Open Tailnet Files")
                .with_icon("folder-remote-symbolic"),
        );
    }
    match &public {
        PublicRow::Hidden => {}
        PublicRow::Shared(on) => {
            items.push(MenuItem::check("files:public", "Share Public Folder", *on))
        }
        PublicRow::Taken => {
            items.push(MenuItem::check("files:public", "Share Public Folder", false).insensitive())
        }
    }
    if files_rows > 0 {
        items.push(MenuItem::separator());
    }
    items.push(MenuItem::action("setup", "Set up Tailscale…"));
    View {
        icons: Icons {
            logo: active,
            exit_node: active && !exit.is_empty(),
        },
        request: Request::SetToggle {
            key: KEY.into(),
            title: "Tailscale".into(),
            subtitle,
            icon: LOGO_ICON.into(),
            active,
            menu_title: "Tailscale".into(),
            items,
            tone: Default::default(),
        },
        needs_setup,
        exit_node: exit.to_owned(),
        prefs: values,
        bookmark,
        public,
        public_dir: files.public_dir.clone(),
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
    if item == "files:open" {
        return view
            .bookmark
            .clone()
            .map_or(Action::Nothing, Action::OpenFiles);
    }
    if item == "files:public" {
        return match view.public {
            PublicRow::Shared(on) => {
                Action::SharePublic(if on { None } else { view.public_dir.clone() })
            }
            PublicRow::Hidden | PublicRow::Taken => Action::Nothing,
        };
    }
    if item == "exit:none" {
        return Action::Patch(json!({"ExitNodeID": "", "ExitNodeIDSet": true}));
    }
    if let Some(id) = item.strip_prefix("profile:") {
        return Action::SwitchProfile(id.to_owned());
    }
    if let Some(id) = item
        .strip_prefix("exit:")
        .or_else(|| item.strip_prefix("city:"))
    {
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
        self.call_raw(method, path, body.map(|b| b.to_string().into_bytes()))
    }

    fn call_raw(
        &self,
        method: &str,
        path: &str,
        body: Option<Vec<u8>>,
    ) -> io::Result<http::Response> {
        http::unix(
            &self.socket,
            &http::Request {
                method,
                path,
                host: HOST,
                body,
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
                profiles: self.profiles(),
            },
            Err(e) => Poll::Error(e),
        }
    }

    /// The login profiles; a failure just means no Profiles menu.
    fn profiles(&self) -> Value {
        match (
            self.get("/localapi/v0/profiles/"),
            self.get("/localapi/v0/profiles/current"),
        ) {
            (Ok(all), Ok(current)) => json!({"all": all, "current": current}),
            _ => Value::Null,
        }
    }

    /// `POST /localapi/v0/profiles/<id>`.
    pub fn switch_profile(&self, id: &str) -> Result<(), String> {
        // The id is a path segment: nothing that could leave it.
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err("not a profile id".into());
        }
        match self.call("POST", &format!("/localapi/v0/profiles/{id}"), None) {
            Ok(r) if r.ok() => Ok(()),
            Ok(r) => Err(format!("Switching profiles failed (HTTP {}).", r.status)),
            Err(e) => Err(format!("Tailscale is unavailable: {e}")),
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
fn setup(ext: &Sender) -> io::Result<()> {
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
        icon: LOGO_ICON.into(),
        id: String::new(),
        actions: Vec::new(),
    })
}

/// Show, update or remove the top-bar icons that changed.
fn publish_icons(ext: &Sender, granted: bool, old: Icons, new: Icons) -> io::Result<()> {
    if !granted {
        return Ok(());
    }
    for ((key, was), (_, now)) in old.requests().into_iter().zip(new.requests()) {
        match (was, now) {
            (was, Some(now)) if was.as_ref() != Some(&now) => ext.send(&now)?,
            (Some(_), None) => ext.send(&Request::Remove { key: key.into() })?,
            _ => {}
        }
    }
    Ok(())
}

/// The user's folders the files features use.
#[derive(Debug, Clone)]
pub struct Desktop {
    pub bookmarks: files::Bookmarks,
    pub public_dir: Option<PathBuf>,
    /// Whether to open folders in the file manager (off in tests).
    pub open_folders: bool,
}

impl Desktop {
    pub fn from_env() -> Self {
        Self {
            bookmarks: files::Bookmarks::from_env(),
            public_dir: files::public_dir(),
            open_folders: true,
        }
    }
}

/// Work for the daemon thread.
enum Job {
    /// Carry out this action, then poll at once.
    Act(Action),
    /// The bus has news: poll soon.
    Changed(watch::News),
    /// The loop ended.
    Stop,
}

/// What the daemon thread found.
enum Found {
    /// A poll, the Taildrive shares, and whether it answers an action.
    Polled(Poll, Value, bool),
    /// An action failed: tell the user.
    Failed(String),
}

/// What the loop sleeps on: the daemon thread's results and the shell's
/// events.
enum Message {
    Found(Found),
    Shell(io::Result<Option<Event>>),
}

/// The extension's loop: publish the toggle and the top-bar icons when
/// they change and act on input. Everything that talks to tailscaled
/// (polls, PATCHes, shares, opening folders, and the IPN bus) runs on
/// threads of their own, so a slow or wedged daemon never holds up the
/// shell's heartbeat (a missed ping counts as a hang, and repeated hangs
/// turn the extension off). Whatever way the loop ends, the
/// bookmark goes.
pub fn run(ext: Extension, api: &LocalApi, user: &str, desktop: &Desktop) -> io::Result<()> {
    use std::sync::{mpsc, Arc, Mutex};
    let (jobs, job_rx) = mpsc::channel();
    let (found_tx, messages) = mpsc::channel();
    let shell_tx = found_tx.clone();
    {
        let (api, desktop) = (api.clone(), desktop.clone());
        std::thread::spawn(move || daemon_thread(&api, &desktop, &job_rx, &found_tx));
    }
    // Taildrop's inbox is emptied on its own thread ([`crate::taildrop`]),
    // which keeps the last batch's paths for its notice's button.
    let received: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
    let mut inbox = None;
    if ext.granted(Capability::SendNotification) {
        let (wake, woken) = mpsc::channel();
        inbox = Some(wake);
        let sender = ext.sender();
        let last = received.clone();
        crate::taildrop::watch(api.socket.clone(), POLL, woken, move |names, dir| {
            if let Ok(mut last) = last.lock() {
                *last = names.iter().map(|n| dir.join(n)).collect();
            }
            if let Some(notice) = received_notice(names) {
                let _ = sender.send(&notice);
            }
        });
    }
    {
        let (socket, jobs, inbox) = (api.socket.clone(), jobs.clone(), inbox.clone());
        std::thread::spawn(move || {
            watch::watch(&socket, |news| {
                // Waiting files are never news of peers alone.
                if let (watch::News::Now, Some(inbox)) = (news, &inbox) {
                    let _ = inbox.send(Wake::Check);
                }
                jobs.send(Job::Changed(news)).is_ok()
            })
        });
    }
    let sender = ext.sender();
    let indicators = ext.granted(Capability::AddIndicator);
    crate::forward_events(ext, move |event| {
        shell_tx.send(Message::Shell(event)).is_ok()
    });
    let result = run_loop(
        &sender, indicators, user, desktop, &jobs, &messages, &received,
    );
    // Both threads end after their current call.
    let _ = jobs.send(Job::Stop);
    if let Some(inbox) = &inbox {
        let _ = inbox.send(Wake::Stop);
    }
    if let Err(e) = desktop.bookmarks.set(None) {
        eprintln!("tuna-ext-tailscale: removing the Tailnet bookmark: {e}");
    }
    result
}

/// Poll when asked (and every [`POLL`]) and carry out jobs, reporting to
/// the loop; ends when the loop goes.
fn daemon_thread(
    api: &LocalApi,
    desktop: &Desktop,
    jobs: &std::sync::mpsc::Receiver<Job>,
    found: &std::sync::mpsc::Sender<Message>,
) {
    use std::sync::mpsc::RecvTimeoutError;
    let mut next = Instant::now();
    let mut last = next;
    let mut acted = false;
    loop {
        if Instant::now() >= next {
            let poll = api.poll();
            let shares = match &poll {
                Poll::Ok { status, .. } if files::has_cap(status, CAP_DRIVE_SHARE) => api.shares(),
                _ => Value::Null,
            };
            if found
                .send(Message::Found(Found::Polled(
                    poll,
                    shares,
                    std::mem::take(&mut acted),
                )))
                .is_err()
            {
                return;
            }
            last = Instant::now();
            next = last + POLL;
        }
        match jobs.recv_timeout(next.saturating_duration_since(Instant::now())) {
            Ok(Job::Act(action)) => {
                let failed = match action {
                    Action::Patch(body) => api.patch(&body).err(),
                    Action::SwitchProfile(id) => api.switch_profile(&id).err(),
                    Action::OpenFiles(uri) => desktop
                        .open_folders
                        .then(|| files::show_folder(&uri).err())
                        .flatten()
                        .map(|e| format!("Could not open the files: {e}")),
                    Action::SharePublic(dir) => api.set_public_share(dir.as_deref()).err(),
                    Action::ShowReceived(paths) => desktop
                        .open_folders
                        .then(|| files::show_items(&paths).err())
                        .flatten()
                        .map(|e| format!("Could not show the received files: {e}")),
                    Action::Setup | Action::Nothing => None,
                };
                if let Some(why) = failed {
                    if found.send(Message::Found(Found::Failed(why))).is_err() {
                        return;
                    }
                }
                // Re-poll now: the shell flipped the switch optimistically
                // and must see the daemon's real state.
                next = Instant::now();
                acted = true;
            }
            // Only ever sooner, so a steady stream cannot put it off.
            Ok(Job::Changed(news)) => {
                let gap = match news {
                    watch::News::Now => MIN_GAP,
                    watch::News::Peers => PEER_GAP,
                };
                next = next.min((Instant::now() + SETTLE).max(last + gap));
            }
            Ok(Job::Stop) => return,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn run_loop(
    ext: &Sender,
    indicators: bool,
    user: &str,
    desktop: &Desktop,
    jobs: &std::sync::mpsc::Sender<Job>,
    messages: &std::sync::mpsc::Receiver<Message>,
    received: &std::sync::Mutex<Vec<PathBuf>>,
) -> io::Result<()> {
    let mut shown: Option<View> = None;
    // `Some(None)` would be "known to be absent"; start unknown, so a
    // bookmark a crashed run left behind is cleaned on the first poll.
    let mut bookmarked: Option<Option<String>> = None;
    let mut devices: Vec<search::Device> = Vec::new();
    loop {
        // Blocks: nothing to do until the daemon or the shell says so.
        let event = match messages.recv() {
            Ok(Message::Shell(event)) => match event? {
                None => return Ok(()),
                Some(event) => event,
            },
            Ok(Message::Found(Found::Failed(why))) => {
                ext.send(&Request::Notify {
                    title: "Tailscale".into(),
                    body: clean(&why),
                    icon: LOGO_ICON.into(),
                    id: String::new(),
                    actions: Vec::new(),
                })?;
                continue;
            }
            Ok(Message::Found(Found::Polled(poll, shares, acted))) => {
                let input = FilesInput {
                    public_dir: desktop.public_dir.clone(),
                    shares,
                };
                let view = view_with(&poll, user, &input);
                devices = search::devices(&poll);
                match (&view, &shown) {
                    // After an action, re-send even an unchanged view.
                    (Some(v), Some(old)) if v.request == old.request && !acted => {}
                    (Some(v), _) => ext.send(&v.request)?,
                    (None, Some(_)) => ext.send(&Request::Remove { key: KEY.into() })?,
                    (None, None) => {}
                }
                let icons = |v: &Option<View>| v.as_ref().map(|v| v.icons).unwrap_or_default();
                publish_icons(ext, indicators, icons(&shown), icons(&view))?;
                let want = view.as_ref().and_then(|v| v.bookmark.clone());
                if bookmarked.as_ref() != Some(&want) {
                    match desktop.bookmarks.set(want.as_deref()) {
                        Ok(()) => bookmarked = Some(want),
                        Err(e) => eprintln!("tuna-ext-tailscale: Tailnet bookmark: {e}"),
                    }
                }
                shown = view;
                continue;
            }
            Err(_) => return Err(io::Error::other("the event threads stopped")),
        };
        // A notice's button works whatever the toggle shows.
        if let Event::NotificationAction { id, action } = &event {
            let last = received.lock().map(|r| r.clone()).unwrap_or_default();
            if let Action::ShowReceived(paths) = notification_action(id, action, &last) {
                if jobs.send(Job::Act(Action::ShowReceived(paths))).is_err() {
                    return Err(io::Error::other("the daemon thread stopped"));
                }
            }
            continue;
        }
        // Every search is answered, with no rows when nothing matches.
        if let Event::Search { serial, terms } = &event {
            ext.send(&Request::SearchResults {
                serial: *serial,
                results: search::results(&devices, terms),
            })?;
            continue;
        }
        if let Event::ActivateResult { id } = &event {
            match search::activate(&devices, id) {
                Some(open) => {
                    if jobs.send(Job::Act(open)).is_err() {
                        return Err(io::Error::other("the daemon thread stopped"));
                    }
                }
                None => ext.send(&Request::Notify {
                    title: "Tailscale".into(),
                    body: "That device is no longer online.".into(),
                    icon: LOGO_ICON.into(),
                    id: String::new(),
                    actions: Vec::new(),
                })?,
            }
            continue;
        }
        let Some(current) = shown.as_ref() else {
            continue;
        };
        let action = match &event {
            Event::Activate { key, active } if key == KEY => toggle_action(current, *active),
            Event::MenuItem { key, item, .. } if key == KEY => menu_action(current, item),
            _ => Action::Nothing,
        };
        match action {
            Action::Nothing => continue,
            action => {
                if action == Action::Setup {
                    setup(ext)?;
                }
                // Setup too: the poll after it puts the switch right.
                if jobs.send(Job::Act(action)).is_err() {
                    return Err(io::Error::other("the daemon thread stopped"));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
