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
//! In the top bar it shows upstream's `TailscaleIndicator`, a Quick
//! Settings system indicator ([`IndicatorArea::QuickSettings`]): the
//! Tailscale logo while Tailscale runs, and `network-vpn-symbolic` next
//! to it while traffic also goes through an exit node. Neither shows
//! otherwise ([`Icons`]).
//!
//! The pure part ([`view`], [`toggle_action`], [`menu_action`]) turns
//! LocalAPI JSON into the toggle, the top-bar icons and PATCH bodies;
//! [`run`] is the polling loop over a [`LocalApi`].
//!
//! Tailnet files ([`files`]): while Tailscale runs, a "Tailnet" location
//! in Nautilus (Taildrive) and a menu row that shares the Public folder.
//! Both go when Tailscale stops, the daemon goes, or the extension is
//! turned off.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tuna_extension::limits::{MAX_MENU_ITEMS, MAX_TEXT};
use tuna_extension::protocol::{Event, IndicatorArea, MenuItem, NotifyAction, Request};
use tuna_extension::sdk::Extension;
use tuna_extension::Capability;

use crate::http;

pub mod files;
use files::{PublicRow, CAP_DRIVE_ACCESS, CAP_DRIVE_SHARE};

pub const ID: &str = "org.tuna.extensions.Tailscale";
pub const SOCKET: &str = "/run/tailscale/tailscaled.sock";
/// Ohio's setup app: authorizes the user as operator, then logs in.
pub const SETUP_APP: &str = "org.projectbluefin.dakota.TailscaleSetup.desktop";
pub const POLL: Duration = Duration::from_secs(5);
const KEY: &str = "toggle";
const ICON: &str = "network-vpn-symbolic";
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

/// The switches in the menu: label and LocalAPI preference.
pub const PREFS: [(&str, &str); 4] = [
    ("Accept Routes", "RouteAll"),
    ("Accept DNS", "CorpDNS"),
    ("Allow LAN Access", "ExitNodeAllowLANAccess"),
    ("Shields Up", "ShieldsUp"),
];

/// Rows besides exit nodes and files: header, None, More, separator,
/// the four switches, separator, setup.
const FIXED_ROWS: usize = 10;
/// Exit nodes listed before "More in Tailscale…", with no files rows.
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
        icon: ICON.into(),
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
    exit_nodes_upto(status, current, suggested, MAX_EXIT_NODES)
}

/// [`exit_nodes`], listing at most `max`.
pub fn exit_nodes_upto(
    status: &Value,
    current: &str,
    suggested: &str,
    max: usize,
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
    let more = nodes.len().saturating_sub(max);
    nodes.truncate(max);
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
    view_with(poll, user, &FilesInput::default())
}

/// [`view`] with the files rows.
pub fn view_with(poll: &Poll, user: &str, files: &FilesInput) -> Option<View> {
    let (status, prefs, suggested) = match poll {
        Poll::Missing => return None,
        Poll::Error(_) => {
            return Some(build(
                "Tailscale unavailable",
                false,
                true,
                &Value::Null,
                &Value::Null,
                "",
                files,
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
    let view = build(label, active, needs_setup, status, prefs, suggested, files);
    Some(view)
}

fn build(
    label: &str,
    active: bool,
    needs_setup: bool,
    status: &Value,
    prefs: &Value,
    suggested: &str,
    files: &FilesInput,
) -> View {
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
    let (nodes, more) = exit_nodes_upto(
        status,
        exit,
        suggested,
        MAX_EXIT_NODES - files_rows - usize::from(files_rows > 0),
    );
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
            icon: ICON.into(),
            active,
            menu_title: "Tailscale".into(),
            items,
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
        id: String::new(),
        actions: Vec::new(),
    })
}

/// Show, update or remove the top-bar icons that changed.
fn publish_icons(ext: &Extension, old: Icons, new: Icons) -> io::Result<()> {
    if !ext.granted(Capability::AddIndicator) {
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
}

/// What the daemon thread found.
enum Found {
    Polled(Poll, Value),
    /// An action failed: tell the user.
    Failed(String),
}

/// How often the loop looks for the daemon thread's results between
/// events from the shell.
const TICK: Duration = Duration::from_millis(100);

/// The extension's loop: publish the toggle and the top-bar icons when
/// they change and act on input. Everything that talks to tailscaled
/// (the poll every [`POLL`], PATCHes, shares, opening folders) runs on a
/// thread of its own, so a slow or wedged daemon never holds up the
/// shell's heartbeat (a missed ping counts as a hang, and three in a
/// minute turn the extension off). Whatever way the loop ends, the
/// bookmark goes.
pub fn run(ext: &mut Extension, api: &LocalApi, user: &str, desktop: &Desktop) -> io::Result<()> {
    use std::sync::{mpsc, Arc, Mutex};
    let (jobs, job_rx) = mpsc::channel();
    let (found_tx, found) = mpsc::channel();
    {
        let (api, desktop) = (api.clone(), desktop.clone());
        std::thread::spawn(move || daemon_thread(&api, &desktop, &job_rx, &found_tx));
    }
    // Taildrop's inbox is emptied on its own thread ([`crate::taildrop`]),
    // which keeps the last batch's paths for its notice's button; dropping
    // `_stop` when the loop ends stops it.
    let received: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
    let (_stop, stopped) = mpsc::channel::<()>();
    if ext.granted(Capability::SendNotification) {
        let sender = ext.sender();
        let last = received.clone();
        crate::taildrop::watch(api.socket.clone(), POLL, stopped, move |names, dir| {
            if let Ok(mut last) = last.lock() {
                *last = names.iter().map(|n| dir.join(n)).collect();
            }
            if let Some(notice) = received_notice(names) {
                let _ = sender.send(&notice);
            }
        });
    }
    let result = run_loop(ext, user, desktop, &jobs, &found, &received);
    // Dropping the job sender ends the daemon thread after its call.
    drop(jobs);
    if let Err(e) = desktop.bookmarks.set(None) {
        eprintln!("tuna-ext-tailscale: removing the Tailnet bookmark: {e}");
    }
    result
}

/// Poll every [`POLL`] and carry out jobs, reporting to the loop; ends
/// when the loop goes.
fn daemon_thread(
    api: &LocalApi,
    desktop: &Desktop,
    jobs: &std::sync::mpsc::Receiver<Job>,
    found: &std::sync::mpsc::Sender<Found>,
) {
    use std::sync::mpsc::RecvTimeoutError;
    let mut next = Instant::now();
    loop {
        if Instant::now() >= next {
            let poll = api.poll();
            let shares = match &poll {
                Poll::Ok { status, .. } if files::has_cap(status, CAP_DRIVE_SHARE) => api.shares(),
                _ => Value::Null,
            };
            if found.send(Found::Polled(poll, shares)).is_err() {
                return;
            }
            next = Instant::now() + POLL;
        }
        match jobs.recv_timeout(next.saturating_duration_since(Instant::now())) {
            Ok(Job::Act(action)) => {
                let failed = match action {
                    Action::Patch(body) => api.patch(&body).err(),
                    Action::OpenFiles(uri) => desktop
                        .open_folders
                        .then(|| files::show_folder(&uri).err())
                        .flatten()
                        .map(|e| format!("Could not open the tailnet's files: {e}")),
                    Action::SharePublic(dir) => api.set_public_share(dir.as_deref()).err(),
                    Action::ShowReceived(paths) => desktop
                        .open_folders
                        .then(|| files::show_items(&paths).err())
                        .flatten()
                        .map(|e| format!("Could not show the received files: {e}")),
                    Action::Setup | Action::Nothing => None,
                };
                if let Some(why) = failed {
                    if found.send(Found::Failed(why)).is_err() {
                        return;
                    }
                }
                // Re-poll now: the shell flipped the switch optimistically
                // and must see the daemon's real state.
                next = Instant::now();
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn run_loop(
    ext: &mut Extension,
    user: &str,
    desktop: &Desktop,
    jobs: &std::sync::mpsc::Sender<Job>,
    found: &std::sync::mpsc::Receiver<Found>,
    received: &std::sync::Mutex<Vec<PathBuf>>,
) -> io::Result<()> {
    let mut shown: Option<View> = None;
    // `Some(None)` would be "known to be absent"; start unknown, so a
    // bookmark a crashed run left behind is cleaned on the first poll.
    let mut bookmarked: Option<Option<String>> = None;
    let mut force = false;
    loop {
        while let Ok(result) = found.try_recv() {
            let (poll, shares) = match result {
                Found::Polled(poll, shares) => (poll, shares),
                Found::Failed(why) => {
                    ext.send(&Request::Notify {
                        title: "Tailscale".into(),
                        body: clean(&why),
                        icon: ICON.into(),
                        id: String::new(),
                        actions: Vec::new(),
                    })?;
                    continue;
                }
            };
            let input = FilesInput {
                public_dir: desktop.public_dir.clone(),
                shares,
            };
            let view = view_with(&poll, user, &input);
            match (&view, &shown) {
                (Some(v), Some(old)) if v.request == old.request && !force => {}
                (Some(v), _) => ext.send(&v.request)?,
                (None, Some(_)) => ext.send(&Request::Remove { key: KEY.into() })?,
                (None, None) => {}
            }
            let icons = |v: &Option<View>| v.as_ref().map(|v| v.icons).unwrap_or_default();
            publish_icons(ext, icons(&shown), icons(&view))?;
            let want = view.as_ref().and_then(|v| v.bookmark.clone());
            if bookmarked.as_ref() != Some(&want) {
                match desktop.bookmarks.set(want.as_deref()) {
                    Ok(()) => bookmarked = Some(want),
                    Err(e) => eprintln!("tuna-ext-tailscale: Tailnet bookmark: {e}"),
                }
            }
            shown = view;
            force = false;
        }
        let event = match ext.next_event_timeout(TICK)? {
            None => return Ok(()),
            Some(None) => continue,
            Some(Some(event)) => event,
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
            action => {
                if jobs.send(Job::Act(action)).is_err() {
                    return Err(io::Error::other("the daemon thread stopped"));
                }
            }
        }
        // Always re-send the next poll's view (see `daemon_thread`).
        force = true;
    }
}

#[cfg(test)]
mod tests;
