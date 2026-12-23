//! Sync Folder Toggle (bluefin-bling `syncthing-toggle@projectbluefin.io`,
//! GPL-3.0-or-later) as a Tuna extension. Behaviour follows the GNOME
//! extension; the code is written anew.
//!
//! A Quick Settings toggle starts and stops the Syncthing user unit
//! (`service-name`, `syncthing.service` by default) with
//! `systemctl --user`. Its subtitle reports the unit and the REST API's
//! health (`GET /rest/noauth/health` on `127.0.0.1:<port>`, which needs no
//! API key, so the extension never reads or sends the secret: #1657).
//! "Sharing Settings…" opens the web UI. Settings are the
//! upstream schema `org.gnome.shell.extensions.syncthing-toggle`, read
//! in place.
//!
//! Only the `start-stop-only` mode (Dakota's default) is ported: the
//! extension never writes a Quadlet unit, autostart, or the
//! metered-network pause (`resume-when-unmetered` is ignored).
//!
//! All blocking work (systemctl, HTTP) runs on a worker thread, so the
//! event loop always answers the shell's heartbeat.

use std::collections::HashMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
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
            (Rest::Ok, _) => Phase::Running,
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

/// `GET /rest/noauth/health` answers `{"status": "OK"}` without
/// authentication, so no API key is read or sent: whatever listens on the
/// configured loopback port learns nothing it could use (#1657).
pub fn rest_check(port: u16) -> Rest {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let request = http::Request {
        method: "GET",
        path: "/rest/noauth/health",
        host: "127.0.0.1",
        headers: Vec::new(),
        body: None,
    };
    match http::tcp(addr, &request) {
        Ok(r)
            if r.ok()
                && r.json()
                    .is_some_and(|j| j.get("status").and_then(|s| s.as_str()) == Some("OK")) =>
        {
            Rest::Ok
        }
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
        tone: Default::default(),
    }
}

/// The desktop portal's `OpenURI` arguments: no parent window, no options.
fn open_uri_arguments(uri: &str) -> glib::Variant {
    let options = HashMap::<String, glib::Variant>::new();
    ("", uri, options).to_variant()
}

/// Open `uri` through the desktop portal. A browser started from here
/// would inherit the extension's Landlock rules and could not read its
/// own profile; the portal starts it outside them.
fn open_uri(uri: &str) -> Result<(), glib::Error> {
    gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?.call_sync(
        Some("org.freedesktop.portal.Desktop"),
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.OpenURI",
        "OpenURI",
        Some(&open_uri_arguments(uri)),
        None,
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
    )?;
    Ok(())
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
                    rest_check(config.port)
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
                        id: String::new(),
                        actions: Vec::new(),
                    });
                }
            }
            Ok(Work::Event(Event::MenuItem { item, .. })) if item == "settings" => {
                let uri = format!("http://127.0.0.1:{}", config.port);
                if let Err(e) = open_uri(&uri) {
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
        let (port, server) = serve("200 OK", r#"{"status":"OK"}"#);
        assert_eq!(rest_check(port), Rest::Ok);
        let sent = server.join().unwrap();
        assert!(sent.starts_with("GET /rest/noauth/health HTTP/1.1"));
        // #1657: the secret is never sent, whoever listens on the port.
        assert!(
            !sent.to_ascii_lowercase().contains("x-api-key"),
            "no API key in the request: {sent}"
        );
        let (port, server) = serve("200 OK", r#"{"status":"nope"}"#);
        assert_eq!(rest_check(port), Rest::Failed);
        server.join().unwrap();
        let (port, server) = serve("403 Forbidden", "CSRF Error");
        assert_eq!(rest_check(port), Rest::Failed);
        server.join().unwrap();
    }

    #[test]
    fn the_web_ui_opens_with_the_portals_signature() {
        let args = open_uri_arguments("http://127.0.0.1:8384");
        assert_eq!(args.type_().as_str(), "(ssa{sv})");
        assert_eq!(args.child_value(1).str(), Some("http://127.0.0.1:8384"));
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
