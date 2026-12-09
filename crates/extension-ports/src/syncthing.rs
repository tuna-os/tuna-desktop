//! Sync Folder Toggle (bluefin-bling `syncthing-toggle@projectbluefin.io`,
//! GPL-3.0-or-later) as a Tuna extension. Behaviour follows the GNOME
//! extension; the code is written anew.
//!
//! A Quick Settings toggle starts and stops the Syncthing user unit
//! (`service-name`, `syncthing.service` by default) with
//! `systemctl --user`. Its subtitle reports the unit and the REST API's
//! health (`GET /rest/system/status` on `127.0.0.1:<port>` with the GUI
//! API key). "Sharing Settings…" opens the web UI. Settings are the
//! upstream schema `org.gnome.shell.extensions.syncthing-toggle`, read
//! in place.
//!
//! Only the `start-stop-only` mode (Dakota's default) is ported: the
//! extension never writes a Quadlet unit, autostart, or the
//! metered-network pause (`resume-when-unmetered` is ignored).
//!
//! All blocking work (systemctl, HTTP) runs on a worker thread, so the
//! event loop always answers the shell's heartbeat.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gio::prelude::*;
use tuna_extension::limits::valid_icon_name;
use tuna_extension::protocol::{Event, MenuItem, Request};
use tuna_extension::sdk::{Extension, Sender};

use crate::command;
use crate::http;

pub const ID: &str = "org.tuna.extensions.Syncthing";
pub const SCHEMA: &str = "org.gnome.shell.extensions.syncthing-toggle";
const KEY: &str = "toggle";
const POLL: Duration = Duration::from_secs(60);
/// How long a start or stop shows as in progress.
const SETTLE: Duration = Duration::from_secs(30);
const DEFAULT_ICON: &str = "emblem-synchronizing-symbolic";

/// The upstream settings that apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub service_name: String,
    pub port: u16,
    pub icon: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            service_name: "syncthing.service".into(),
            port: 8384,
            icon: DEFAULT_ICON.into(),
        }
    }
}

impl Config {
    fn read() -> Self {
        let Some(s) = crate::settings(SCHEMA) else {
            return Self::default();
        };
        let icon = s.string("icon-name").to_string();
        Self {
            service_name: s.string("service-name").to_string(),
            port: u16::try_from(s.int("port")).unwrap_or(8384),
            icon: if valid_icon_name(&icon) {
                icon
            } else {
                DEFAULT_ICON.into()
            },
        }
    }
}

/// The upstream extension's unit-name rule:
/// `^[a-zA-Z0-9_][a-zA-Z0-9_.:@-]*\.service$`.
pub fn valid_service_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".service") else {
        return false;
    };
    let mut chars = stem.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphanumeric() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '@' | '-'))
}

/// What the toggle shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Loading,
    Starting,
    Stopping,
    Running,
    Stopped,
    Error,
    InvalidName,
    Unavailable,
}

impl Phase {
    pub fn subtitle(self) -> &'static str {
        match self {
            Phase::Loading => "Loading",
            Phase::Starting => "Starting",
            Phase::Stopping => "Stopping",
            Phase::Running => "Running",
            Phase::Stopped => "Stopped",
            Phase::Error => "Error",
            Phase::InvalidName => "Invalid service name",
            Phase::Unavailable => "Service unavailable",
        }
    }

    /// The toggle is on while sharing runs or is starting.
    pub fn active(self) -> bool {
        matches!(self, Phase::Running | Phase::Starting)
    }
}

/// The REST health check's result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rest {
    Ok,
    Failed,
    /// No API key found: the unit's state alone decides.
    NoKey,
}

/// A start or stop the extension asked for, still settling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pending {
    Start,
    Stop,
}

/// Decide the phase from `systemctl`'s `LoadState` and `ActiveState`,
/// the REST check and a recent request.
pub fn phase(load: &str, active: &str, rest: Rest, pending: Option<Pending>) -> Phase {
    if load == "not-found" || load == "masked" {
        return Phase::Unavailable;
    }
    match active {
        "active" | "reloading" => match (rest, pending) {
            (Rest::Ok | Rest::NoKey, _) => Phase::Running,
            (Rest::Failed, Some(Pending::Start)) => Phase::Starting,
            (Rest::Failed, Some(Pending::Stop)) => Phase::Stopping,
            (Rest::Failed, None) => Phase::Error,
        },
        "activating" => Phase::Starting,
        "deactivating" => Phase::Stopping,
        "inactive" => match pending {
            Some(Pending::Start) => Phase::Starting,
            _ => Phase::Stopped,
        },
        "failed" => Phase::Error,
        _ => Phase::Loading,
    }
}

/// `STGUIAPIKEY=` from the toggle's `container.env`.
pub fn api_key_from_env(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let value = line.trim().strip_prefix("STGUIAPIKEY=")?.trim();
        let value = value.trim_matches('"').trim_matches('\'');
        (!value.is_empty()).then(|| value.to_owned())
    })
}

/// `<apikey>` from Syncthing's own `config.xml`.
pub fn api_key_from_config(xml: &str) -> Option<String> {
    let start = xml.find("<apikey>")? + "<apikey>".len();
    let end = start + xml[start..].find("</apikey>")?;
    let key = xml[start..end].trim();
    (!key.is_empty()).then(|| key.to_owned())
}

/// Where the API key may be, in order.
fn key_files() -> Vec<(PathBuf, bool)> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home.as_ref().map(|h| h.join(".local/state")));
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home.as_ref().map(|h| h.join(".config")));
    let mut files = Vec::new();
    if let Some(state) = state {
        files.push((state.join("syncthing/container.env"), true));
        files.push((state.join("syncthing/config.xml"), false));
    }
    if let Some(config) = config {
        files.push((config.join("syncthing/config.xml"), false));
    }
    files
}

pub fn find_api_key(files: &[(PathBuf, bool)]) -> Option<String> {
    files.iter().find_map(|(path, env)| {
        let text = read_small(path)?;
        if *env {
            api_key_from_env(&text)
        } else {
            api_key_from_config(&text)
        }
    })
}

fn read_small(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > 1024 * 1024 {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// `GET /rest/system/status` answers with this instance's `myID`.
pub fn rest_check(port: u16, key: Option<&str>) -> Rest {
    let Some(key) = key else {
        return Rest::NoKey;
    };
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let request = http::Request {
        method: "GET",
        path: "/rest/system/status",
        host: "127.0.0.1",
        headers: vec![("X-API-Key", key.to_owned())],
        body: None,
    };
    match http::tcp(addr, &request) {
        Ok(r) if r.ok() && r.json().is_some_and(|j| j.get("myID").is_some()) => Rest::Ok,
        _ => Rest::Failed,
    }
}

fn systemctl(args: &[&str], timeout: Duration) -> Option<command::Output> {
    let mut full = vec!["--user"];
    full.extend_from_slice(args);
    command::run("systemctl", &full, timeout)
}

fn unit_state(unit: &str) -> (String, String) {
    let out = systemctl(
        &["show", "-p", "LoadState", "-p", "ActiveState", unit],
        Duration::from_secs(10),
    );
    let mut load = String::new();
    let mut active = String::new();
    if let Some(out) = out {
        for line in out.stdout.lines() {
            if let Some(v) = line.strip_prefix("LoadState=") {
                load = v.trim().to_owned();
            } else if let Some(v) = line.strip_prefix("ActiveState=") {
                active = v.trim().to_owned();
            }
        }
    }
    (load, active)
}

fn toggle_request(config: &Config, phase: Phase) -> Request {
    Request::SetToggle {
        key: KEY.into(),
        title: "Sync Folder".into(),
        subtitle: phase.subtitle().into(),
        icon: config.icon.clone(),
        active: phase.active(),
        menu_title: "Sync Folder".into(),
        items: vec![MenuItem::action("settings", "Sharing Settings…")],
    }
}

enum Work {
    Event(Event),
    Quit,
}

/// The worker: owns state, does all blocking calls.
fn worker(sender: Sender, rx: mpsc::Receiver<Work>) {
    let mut config = Config::read();
    let mut pending: Option<(Pending, Instant)> = None;
    let mut shown: Option<Request> = None;
    let mut refresh = true;
    loop {
        if refresh {
            refresh = false;
            config = Config::read();
            let phase = if !valid_service_name(&config.service_name) {
                Phase::InvalidName
            } else {
                if pending.is_some_and(|(_, at)| at.elapsed() > SETTLE) {
                    pending = None;
                }
                let (load, active) = unit_state(&config.service_name);
                let rest = if active == "active" {
                    rest_check(config.port, find_api_key(&key_files()).as_deref())
                } else {
                    Rest::Failed
                };
                let p = phase(&load, &active, rest, pending.map(|(p, _)| p));
                if matches!(p, Phase::Running | Phase::Stopped | Phase::Error) {
                    pending = None;
                }
                p
            };
            let request = toggle_request(&config, phase);
            if shown.as_ref() != Some(&request) {
                if sender.send(&request).is_err() {
                    return;
                }
                shown = Some(request);
            }
        }
        let wait = if pending.is_some() {
            Duration::from_secs(2)
        } else {
            POLL
        };
        match rx.recv_timeout(wait) {
            Ok(Work::Quit) | Err(mpsc::RecvTimeoutError::Disconnected) => return,
            Err(mpsc::RecvTimeoutError::Timeout) => refresh = true,
            Ok(Work::Event(Event::Activate { key, active })) if key == KEY => {
                refresh = true;
                if !valid_service_name(&config.service_name) {
                    continue;
                }
                let verb = if active { "start" } else { "stop" };
                pending = Some((
                    if active {
                        Pending::Start
                    } else {
                        Pending::Stop
                    },
                    Instant::now(),
                ));
                let ok = systemctl(&[verb, &config.service_name], Duration::from_secs(120))
                    .is_some_and(|o| o.success);
                if !ok {
                    pending = None;
                    let _ = sender.send(&Request::Notify {
                        title: "Unable to Change File Sharing".into(),
                        body: format!("Could not {verb} {}.", config.service_name),
                        icon: config.icon.clone(),
                    });
                }
            }
            Ok(Work::Event(Event::MenuItem { item, .. })) if item == "settings" => {
                let uri = format!("http://127.0.0.1:{}", config.port);
                if let Err(e) =
                    gio::AppInfo::launch_default_for_uri(&uri, None::<&gio::AppLaunchContext>)
                {
                    eprintln!("tuna-ext-syncthing: {uri}: {e}");
                }
            }
            Ok(Work::Event(_)) => {}
        }
    }
}

pub fn main() -> io::Result<()> {
    let mut ext = Extension::connect(ID)?;
    let (tx, rx) = mpsc::channel();
    let sender = ext.sender();
    let handle = std::thread::spawn(move || worker(sender, rx));
    while let Some(event) = ext.next_event()? {
        if tx.send(Work::Event(event)).is_err() {
            break;
        }
    }
    let _ = tx.send(Work::Quit);
    let _ = handle.join();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn service_names_follow_the_upstream_rule() {
        for ok in [
            "syncthing.service",
            "syncthing@user.service",
            "a_b-c:d.service",
        ] {
            assert!(valid_service_name(ok), "{ok}");
        }
        for bad in [
            "",
            ".service",
            "-x.service",
            "syncthing",
            "a b.service",
            "../x.service",
            "x;rm -rf.service",
        ] {
            assert!(!valid_service_name(bad), "{bad}");
        }
    }

    #[test]
    fn phases_match_the_upstream_subtitles() {
        assert_eq!(
            phase("not-found", "inactive", Rest::Failed, None),
            Phase::Unavailable
        );
        assert_eq!(phase("loaded", "active", Rest::Ok, None), Phase::Running);
        assert_eq!(phase("loaded", "active", Rest::NoKey, None), Phase::Running);
        assert_eq!(phase("loaded", "active", Rest::Failed, None), Phase::Error);
        assert_eq!(
            phase("loaded", "active", Rest::Failed, Some(Pending::Start)),
            Phase::Starting
        );
        assert_eq!(
            phase("loaded", "activating", Rest::Failed, None),
            Phase::Starting
        );
        assert_eq!(
            phase("loaded", "deactivating", Rest::Failed, None),
            Phase::Stopping
        );
        assert_eq!(
            phase("loaded", "inactive", Rest::Failed, None),
            Phase::Stopped
        );
        assert_eq!(
            phase("loaded", "inactive", Rest::Failed, Some(Pending::Start)),
            Phase::Starting
        );
        assert_eq!(phase("loaded", "failed", Rest::Failed, None), Phase::Error);
        assert_eq!(phase("", "", Rest::Failed, None), Phase::Loading);
        assert!(Phase::Running.active() && Phase::Starting.active());
        assert!(!Phase::Stopped.active() && !Phase::Unavailable.active());
        assert_eq!(Phase::InvalidName.subtitle(), "Invalid service name");
    }

    #[test]
    fn api_keys_from_both_formats() {
        let env = "STGUIADDRESS=http://127.0.0.1:8384\nSTGUIAPIKEY=abc123\nBLING_GUI_PASSWORD=x\n";
        assert_eq!(api_key_from_env(env).as_deref(), Some("abc123"));
        assert_eq!(api_key_from_env("STGUIAPIKEY=\n"), None);
        let xml = "<configuration><gui enabled=\"true\">\n  <address>127.0.0.1:8384</address>\n  <apikey>KEY-xyz</apikey>\n</gui></configuration>";
        assert_eq!(api_key_from_config(xml).as_deref(), Some("KEY-xyz"));
        assert_eq!(api_key_from_config("<gui></gui>"), None);
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config.xml");
        std::fs::write(&cfg, xml).unwrap();
        let files = vec![(dir.path().join("missing.env"), true), (cfg, false)];
        assert_eq!(find_api_key(&files).as_deref(), Some("KEY-xyz"));
    }

    /// A fake Syncthing REST API on loopback.
    fn serve(status: &'static str, body: &'static str) -> (u16, std::thread::JoinHandle<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = conn.read(&mut buf).unwrap();
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            conn.write_all(reply.as_bytes()).unwrap();
            String::from_utf8_lossy(&buf[..n]).into_owned()
        });
        (port, handle)
    }

    #[test]
    fn rest_check_against_a_fake_server() {
        let (port, server) = serve("200 OK", r#"{"myID":"ABCD-1234"}"#);
        assert_eq!(rest_check(port, Some("secret")), Rest::Ok);
        let sent = server.join().unwrap();
        assert!(sent.starts_with("GET /rest/system/status HTTP/1.1"));
        assert!(sent.contains("X-API-Key: secret"));
        let (port, server) = serve("403 Forbidden", "CSRF Error");
        assert_eq!(rest_check(port, Some("wrong")), Rest::Failed);
        server.join().unwrap();
        assert_eq!(rest_check(1, None), Rest::NoKey);
    }

    #[test]
    fn toggle_shows_phase_and_settings_row() {
        let Request::SetToggle {
            subtitle,
            active,
            items,
            ..
        } = toggle_request(&Config::default(), Phase::Running)
        else {
            panic!()
        };
        assert_eq!(subtitle, "Running");
        assert!(active);
        assert_eq!(items[0].id, "settings");
    }
}
