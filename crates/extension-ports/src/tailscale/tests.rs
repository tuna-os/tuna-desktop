//! The Tailscale port's state mapping, menu and PATCH bodies, against
//! LocalAPI JSON shaped like tailscaled 1.104's (scrubbed), and its loop
//! against a fake LocalAPI and a real broker session.

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::{Arc, Mutex};

use super::*;
use tuna_extension::broker::{Contribution, Outcome, Session};
use tuna_extension::protocol::{write_frame, FrameReader, MenuItemKind};
use tuna_extension::Manifest;

const STATUS: &str = include_str!("fixtures/status.json");
const PREFS: &str = include_str!("fixtures/prefs.json");

fn poll() -> Poll {
    Poll::Ok {
        status: serde_json::from_str(STATUS).unwrap(),
        prefs: serde_json::from_str(PREFS).unwrap(),
        suggested: String::new(),
    }
}

fn with_prefs(edit: impl Fn(&mut Value)) -> Poll {
    let mut prefs: Value = serde_json::from_str(PREFS).unwrap();
    edit(&mut prefs);
    Poll::Ok {
        status: serde_json::from_str(STATUS).unwrap(),
        prefs,
        suggested: String::new(),
    }
}

fn with_backend(state: &str) -> Poll {
    let mut status: Value = serde_json::from_str(STATUS).unwrap();
    status["BackendState"] = json!(state);
    Poll::Ok {
        status,
        prefs: serde_json::from_str(PREFS).unwrap(),
        suggested: String::new(),
    }
}

fn toggle(view: &View) -> (String, bool, Vec<MenuItem>) {
    match &view.request {
        Request::SetToggle {
            subtitle,
            active,
            items,
            ..
        } => (subtitle.clone(), *active, items.clone()),
        other => panic!("{other:?}"),
    }
}

#[test]
fn connected_operator_gets_a_live_toggle() {
    let v = view(&poll(), "user").unwrap();
    let (subtitle, active, items) = toggle(&v);
    assert_eq!(subtitle, "Connected");
    assert!(active);
    assert!(!v.needs_setup);
    assert!(items.iter().all(|i| i.sensitive));
}

#[test]
fn states_follow_ohios_mapping() {
    for (backend, label, setup) in [
        ("Running", "Connected", false),
        ("Stopped", "Disconnected", false),
        ("Starting", "Connecting", false),
        ("NeedsLogin", "Sign in to Tailscale", true),
        ("NeedsMachineAuth", "Device approval required", true),
        ("NoState", "Set up Tailscale", true),
    ] {
        let v = view(&with_backend(backend), "user").unwrap();
        assert_eq!(toggle(&v).0, label, "{backend}");
        assert_eq!(v.needs_setup, setup, "{backend}");
        assert_eq!(toggle(&v).1, backend == "Running");
    }
}

fn icons(poll: &Poll, user: &str) -> Icons {
    view(poll, user).map(|v| v.icons).unwrap_or_default()
}

const LOGO: Icons = Icons {
    logo: true,
    exit_node: false,
};
const NONE: Icons = Icons {
    logo: false,
    exit_node: false,
};

/// Upstream's `TailscaleIndicator`: the logo while running, the VPN icon
/// too while an exit node is in use, nothing otherwise; `running` as
/// Ohio's patch has it (`WantRunning` and `BackendState` `Running`).
#[test]
fn top_bar_icons_follow_upstreams_indicator() {
    // The fixture: connected, no exit node (himachal today).
    assert_eq!(icons(&poll(), "user"), LOGO);
    let exit = with_prefs(|p| p["ExitNodeID"] = json!("nHome000000CNTRL"));
    assert_eq!(
        icons(&exit, "user"),
        Icons {
            logo: true,
            exit_node: true
        }
    );
    // Turned off: no icons, exit node or not.
    assert_eq!(
        icons(&with_prefs(|p| p["WantRunning"] = json!(false)), "user"),
        NONE
    );
    let off_with_exit = with_prefs(|p| {
        p["WantRunning"] = json!(false);
        p["ExitNodeID"] = json!("nHome000000CNTRL");
    });
    assert_eq!(icons(&off_with_exit, "user"), NONE);
    // Wanted but not running yet, or needing login or approval: none.
    for backend in [
        "Starting",
        "Stopped",
        "NeedsLogin",
        "NeedsMachineAuth",
        "NoState",
    ] {
        assert_eq!(icons(&with_backend(backend), "user"), NONE, "{backend}");
    }
    // Running under another operator still shows (upstream's `running`
    // does not depend on the operator; only the toggle sends to setup).
    assert_eq!(icons(&poll(), "someone-else"), LOGO);
    // No daemon, or one that does not answer: none.
    assert_eq!(icons(&Poll::Missing, "user"), NONE);
    assert_eq!(icons(&Poll::Error("HTTP 403".into()), "user"), NONE);
}

#[test]
fn top_bar_icons_are_quick_settings_indicators() {
    let both = Icons {
        logo: true,
        exit_node: true,
    };
    let requests = both.requests();
    let keys: Vec<&str> = requests.iter().map(|(k, _)| *k).collect();
    assert_eq!(keys, [LOGO_KEY, EXIT_NODE_KEY]);
    assert!(
        LOGO_KEY < EXIT_NODE_KEY,
        "the shell orders an extension's icons by key"
    );
    let drawn: Vec<(String, String, String, IndicatorArea)> = requests
        .into_iter()
        .map(|(key, r)| match r {
            Some(Request::SetIndicator {
                key: k,
                icon,
                tooltip,
                area,
                ..
            }) => {
                assert_eq!(k, key);
                (k, icon, tooltip, area)
            }
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        drawn,
        [
            (
                LOGO_KEY.to_string(),
                "tailscale-symbolic".to_string(),
                "Tailscale".to_string(),
                IndicatorArea::QuickSettings
            ),
            (
                EXIT_NODE_KEY.to_string(),
                "network-vpn-symbolic".to_string(),
                "Tailscale exit node".to_string(),
                IndicatorArea::QuickSettings
            ),
        ]
    );
    assert!(NONE.requests().iter().all(|(_, r)| r.is_none()));
    // The broker accepts them as built.
    let (mut s, now) = session();
    for (key, r) in both.requests() {
        let mut frame = Vec::new();
        write_frame(&mut frame, &r.unwrap()).unwrap();
        assert_eq!(
            s.handle_frame(&frame[4..], now),
            Ok(Outcome::Upsert(key.into()))
        );
    }
}

/// The logo is upstream's SVG, installed where the shell finds it.
#[test]
fn logo_ships_in_the_extensions_icon_theme() {
    let svg = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../share/tuna/extensions/icons/hicolor/scalable/status/{LOGO_ICON}.svg"
    ));
    let text = std::fs::read_to_string(&svg).unwrap();
    assert!(
        text.contains("<svg") && text.contains("dot dot-a2"),
        "upstream's logo"
    );
}

#[test]
fn another_operator_is_sent_to_setup_and_rows_are_greyed() {
    let v = view(&poll(), "someone-else").unwrap();
    let (subtitle, _, items) = toggle(&v);
    assert_eq!(subtitle, "Set up Tailscale");
    assert!(v.needs_setup);
    assert_eq!(toggle_action(&v, false), Action::Setup);
    assert_eq!(menu_action(&v, "pref:RouteAll"), Action::Setup);
    let setup = items.iter().find(|i| i.id == "setup").unwrap();
    assert!(setup.sensitive, "setup stays reachable");
    assert!(
        !items
            .iter()
            .find(|i| i.id == "exit:none")
            .unwrap()
            .sensitive
    );
}

#[test]
fn missing_daemon_hides_and_errors_send_to_setup() {
    assert!(view(&Poll::Missing, "user").is_none());
    let v = view(&Poll::Error("HTTP 403".into()), "user").unwrap();
    assert_eq!(toggle(&v).0, "Tailscale unavailable");
    assert_eq!(toggle_action(&v, true), Action::Setup);
}

#[test]
fn exit_nodes_list_own_first_then_mullvad_and_skip_offline() {
    let v = view(&poll(), "user").unwrap();
    let (_, _, items) = toggle(&v);
    let exits: Vec<&str> = items
        .iter()
        .filter(|i| i.id.starts_with("exit:"))
        .map(|i| i.label.as_str())
        .collect();
    assert_eq!(
        exits,
        vec![
            "None",
            "homeserver",
            "ca-tor-wg-204 · Toronto",
            "us-lax-wg-402 · Los Angeles, CA"
        ]
    );
    assert!(items.iter().any(|i| i.id == "exit:none" && i.checked));
    assert!(!items.iter().any(|i| i.label.contains("old-router")));
    assert!(!items.iter().any(|i| i.label == "phone"));
}

#[test]
fn current_exit_node_is_checked_named_and_kept_even_offline() {
    let v = view(
        &with_prefs(|p| p["ExitNodeID"] = json!("nOld0000000CNTRL")),
        "user",
    )
    .unwrap();
    let (subtitle, _, items) = toggle(&v);
    assert_eq!(subtitle, "old-router");
    assert_eq!(items[2].id, "exit:nOld0000000CNTRL", "current first");
    assert!(items[2].checked);
    // Choosing it again turns it off; another one switches.
    assert_eq!(
        menu_action(&v, "exit:nOld0000000CNTRL"),
        Action::Patch(json!({"ExitNodeID": "", "ExitNodeIDSet": true}))
    );
    assert_eq!(
        menu_action(&v, "exit:nHome000000CNTRL"),
        Action::Patch(json!({"ExitNodeID": "nHome000000CNTRL", "ExitNodeIDSet": true}))
    );
}

#[test]
fn patch_bodies_carry_their_set_keys() {
    let v = view(&poll(), "user").unwrap();
    assert_eq!(
        toggle_action(&v, false),
        Action::Patch(json!({"WantRunning": false, "WantRunningSet": true}))
    );
    assert_eq!(
        menu_action(&v, "pref:CorpDNS"),
        Action::Patch(json!({"CorpDNS": false, "CorpDNSSet": true}))
    );
    assert_eq!(
        menu_action(&v, "pref:ShieldsUp"),
        Action::Patch(json!({"ShieldsUp": true, "ShieldsUpSet": true}))
    );
    assert_eq!(
        menu_action(&v, "exit:none"),
        Action::Patch(json!({"ExitNodeID": "", "ExitNodeIDSet": true}))
    );
    assert_eq!(
        menu_action(&v, "pref:RunSSH"),
        Action::Nothing,
        "not offered"
    );
    assert_eq!(menu_action(&v, "setup"), Action::Setup);
}

/// The owner's tailnet offers ~500 Mullvad exit nodes: the menu stays
/// within the broker's row limit and says how many it left out.
#[test]
fn hundreds_of_exit_nodes_are_capped() {
    let mut status: Value = serde_json::from_str(STATUS).unwrap();
    let peers = status["Peer"].as_object_mut().unwrap();
    for n in 0..500 {
        peers.insert(
            format!("nodekey:m{n}"),
            json!({"ID": format!("nM{n:04}CNTRL"), "HostName": format!("xx-{n:03}-wg"), "Online": true,
                   "ExitNodeOption": true, "Tags": ["tag:mullvad-exit-node"],
                   "Location": {"Country": format!("C{:02}", n % 60), "City": "X", "Priority": n % 7}}),
        );
    }
    let v = view(
        &Poll::Ok {
            status,
            prefs: serde_json::from_str(PREFS).unwrap(),
            suggested: String::new(),
        },
        "user",
    )
    .unwrap();
    let (_, _, items) = toggle(&v);
    assert_eq!(items.len(), MAX_MENU_ITEMS);
    let more = items.iter().find(|i| i.id == "more").unwrap();
    // homeserver, Canada, USA and 60 more countries: 63 rows, 22 shown.
    assert_eq!(more.label, "41 more in the Tailscale CLI");
    assert!(!more.sensitive);
    // The broker accepts the toggle as built.
    let (mut s, now) = session();
    let mut frame = Vec::new();
    write_frame(&mut frame, &v.request).unwrap();
    assert_eq!(
        s.handle_frame(&frame[4..], now),
        Ok(Outcome::Upsert("toggle".into()))
    );
}

#[test]
fn menu_shape() {
    let (_, _, items) = toggle(&view(&poll(), "user").unwrap());
    assert_eq!(items[0].kind, MenuItemKind::Header);
    let prefs: Vec<&str> = items
        .iter()
        .filter(|i| i.id.starts_with("pref:"))
        .map(|i| i.label.as_str())
        .collect();
    assert_eq!(
        prefs,
        [
            "Accept Routes",
            "Accept DNS",
            "Allow LAN Access",
            "Shields Up"
        ]
    );
    assert_eq!(items.last().unwrap().id, "setup");
}

/// Hundreds of Mullvad servers collapse to one per country (the
/// highest-priority one), and the daemon's suggestion comes first.
#[test]
fn mullvad_is_one_row_per_country_and_the_suggestion_leads() {
    let mut status: Value = serde_json::from_str(STATUS).unwrap();
    let peers = status["Peer"].as_object_mut().unwrap();
    peers.insert(
        "nodekey:06".into(),
        json!({"ID": "nTor2000000CNTRL", "HostName": "ca-tor-wg-205", "Online": true, "ExitNodeOption": true,
               "Tags": ["tag:mullvad-exit-node"],
               "Location": {"Country": "Canada", "City": "Toronto", "Priority": 200}}),
    );
    let poll = Poll::Ok {
        status,
        prefs: serde_json::from_str(PREFS).unwrap(),
        suggested: "nLax0000000CNTRL".into(),
    };
    let (_, _, items) = toggle(&view(&poll, "user").unwrap());
    let exits: Vec<&str> = items
        .iter()
        .filter(|i| i.id.starts_with("exit:") && i.id != "exit:none")
        .map(|i| i.label.as_str())
        .collect();
    assert_eq!(
        exits,
        vec![
            "us-lax-wg-402 · Los Angeles, CA",
            "homeserver",
            "ca-tor-wg-205 · Toronto"
        ]
    );
}

fn manifest() -> Manifest {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../share/tuna/extensions/org.tuna.extensions.Tailscale.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    Manifest::parse(&text, &path, true).unwrap()
}

#[test]
fn shipped_manifest_parses_and_supersedes_the_systray() {
    let m = manifest();
    assert_eq!(m.id, ID);
    assert_eq!(
        m.exec,
        Path::new("/usr/libexec/tuna-extensions/tuna-ext-tailscale")
    );
    let systray = tuna_extension::tray::TrayIdentity {
        id: "tailscale".into(),
        title: "Connected to someone@example.com".into(),
        processes: vec!["tailscale".into()],
    };
    assert!(m.supersedes_tray_items.iter().any(|r| r.matches(&systray)));
    assert!(m.capabilities.contains(&Capability::AddIndicator));
}

fn session() -> (Session, Instant) {
    let now = Instant::now();
    let mut s = Session::new(&manifest(), &BTreeSet::new(), now);
    let mut hello = Vec::new();
    write_frame(
        &mut hello,
        &Request::Hello {
            api: tuna_extension::API_VERSION,
            id: ID.into(),
        },
    )
    .unwrap();
    assert!(matches!(
        s.handle_frame(&hello[4..], now),
        Ok(Outcome::Welcome(_))
    ));
    (s, now)
}

/// A fake tailscaled: answers status and prefs from the fixtures (with
/// `WantRunning` following PATCHes) and records PATCH bodies.
fn fake_localapi(path: &Path) -> Arc<Mutex<Vec<Value>>> {
    let listener = UnixListener::bind(path).unwrap();
    let patches = Arc::new(Mutex::new(Vec::new()));
    let seen = patches.clone();
    std::thread::spawn(move || {
        let mut prefs: Value = serde_json::from_str(PREFS).unwrap();
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { return };
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            let (head, body) = loop {
                let n = conn.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break (String::new(), Vec::new());
                }
                raw.extend_from_slice(&buf[..n]);
                if let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&raw[..end]).to_string();
                    let len = head
                        .lines()
                        .find_map(|l| l.strip_prefix("Content-Length: "))
                        .and_then(|n| n.parse::<usize>().ok())
                        .unwrap_or(0);
                    while raw.len() < end + 4 + len {
                        let n = conn.read(&mut buf).unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        raw.extend_from_slice(&buf[..n]);
                    }
                    break (head, raw[end + 4..].to_vec());
                }
            };
            let reply = if head.starts_with("GET /localapi/v0/status ") {
                STATUS.to_string()
            } else if head.starts_with("GET /localapi/v0/prefs ") {
                prefs.to_string()
            } else if head.starts_with("PATCH /localapi/v0/prefs ") {
                let patch: Value = serde_json::from_slice(&body).unwrap();
                if let Some(on) = patch.get("WantRunning") {
                    prefs["WantRunning"] = on.clone();
                }
                seen.lock().unwrap().push(patch);
                prefs.to_string()
            } else {
                String::new()
            };
            let _ = conn.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{reply}",
                    reply.len()
                )
                .as_bytes(),
            );
        }
    });
    patches
}

/// The port's loop against the fake daemon, driven by a real broker
/// session as the shell drives it: it shows the toggle, turns a switch
/// off into a PATCH, re-publishes the daemon's new state, and exits on
/// shutdown.
#[test]
fn loop_publishes_patches_and_republishes() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("tailscaled.sock");
    let patches = fake_localapi(&socket);
    let api = LocalApi { socket };
    let (shell, ext_end) = UnixStream::pair().unwrap();
    let desktop = Desktop {
        bookmarks: files::Bookmarks {
            path: dir.path().join("bookmarks"),
        },
        public_dir: None,
        open_folders: false,
    };
    let port = std::thread::spawn(move || {
        let mut ext = Extension::over(ext_end, ID).unwrap();
        run(&mut ext, &api, "user", &desktop)
    });
    let mut s = Session::new(&manifest(), &BTreeSet::new(), Instant::now());
    let mut frames = FrameReader::new();
    shell
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut next = || {
        let frame = frames.read_frame(&mut &shell).unwrap().unwrap();
        s.handle_frame(&frame, Instant::now()).unwrap()
    };
    let welcome = next();
    let Outcome::Welcome(event) = welcome else {
        panic!("{welcome:?}")
    };
    // `next` borrows the session; send through a clone of the socket.
    let mut out = shell.try_clone().unwrap();
    write_frame(&mut out, &event).unwrap();
    assert_eq!(next(), Outcome::Upsert("toggle".into()));
    // Connected without an exit node: the logo alone in the top bar.
    assert_eq!(next(), Outcome::Upsert(LOGO_KEY.into()));
    drop(next);
    match s.contribution(LOGO_KEY) {
        Some(Contribution::Indicator { icon, area, .. }) => {
            assert_eq!(icon, LOGO_ICON);
            assert_eq!(*area, IndicatorArea::QuickSettings);
        }
        other => panic!("{other:?}"),
    }
    assert!(s.contribution(EXIT_NODE_KEY).is_none());
    match s.contribution("toggle") {
        Some(Contribution::Toggle {
            active, subtitle, ..
        }) => {
            assert!(*active);
            assert_eq!(subtitle, "Connected");
        }
        other => panic!("{other:?}"),
    }
    write_frame(&mut out, &s.press("toggle", false).unwrap()).unwrap();
    let frame = frames.read_frame(&mut &shell).unwrap().unwrap();
    assert_eq!(
        s.handle_frame(&frame, Instant::now()),
        Ok(Outcome::Upsert("toggle".into()))
    );
    match s.contribution("toggle") {
        Some(Contribution::Toggle { active, .. }) => assert!(!*active, "daemon's new state"),
        other => panic!("{other:?}"),
    }
    // Disconnected: the logo leaves the top bar.
    let frame = frames.read_frame(&mut &shell).unwrap().unwrap();
    assert_eq!(
        s.handle_frame(&frame, Instant::now()),
        Ok(Outcome::Removed(LOGO_KEY.into()))
    );
    assert_eq!(
        patches.lock().unwrap().as_slice(),
        [json!({"WantRunning": false, "WantRunningSet": true})]
    );
    write_frame(&mut out, &Event::Shutdown).unwrap();
    port.join().unwrap().unwrap();
}

/// A wedged tailscaled (it accepts and never answers) must not cost the
/// heartbeat: the shell counts an unanswered ping as a hang, and three in
/// a minute turn the extension off. The daemon is talked to on a thread
/// of its own, so the ping is answered at once.
#[test]
fn a_wedged_daemon_does_not_stop_the_heartbeat() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("tailscaled.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for conn in listener.incoming().flatten() {
            held.push(conn);
        }
    });
    let api = LocalApi { socket };
    let desktop = Desktop {
        bookmarks: files::Bookmarks {
            path: dir.path().join("bookmarks"),
        },
        public_dir: None,
        open_folders: false,
    };
    let (shell, ext_end) = UnixStream::pair().unwrap();
    std::thread::spawn(move || {
        let mut ext = Extension::over(ext_end, ID).unwrap();
        let _ = run(&mut ext, &api, "user", &desktop);
    });
    let mut s = Session::new(&manifest(), &BTreeSet::new(), Instant::now());
    let mut frames = FrameReader::new();
    shell
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let frame = frames.read_frame(&mut &shell).unwrap().unwrap();
    let Ok(Outcome::Welcome(welcome)) = s.handle_frame(&frame, Instant::now()) else {
        panic!("no hello")
    };
    let mut out = shell.try_clone().unwrap();
    write_frame(&mut out, &welcome).unwrap();
    // Let the first poll start and wedge, then ping.
    std::thread::sleep(Duration::from_millis(300));
    let sent = Instant::now();
    write_frame(&mut out, &Event::Ping { serial: 7 }).unwrap();
    loop {
        let frame = frames
            .read_frame(&mut &shell)
            .expect("the ping went unanswered while the daemon was wedged")
            .unwrap();
        if tuna_extension::protocol::decode_request(&frame).ok()
            == Some(Request::Pong { serial: 7 })
        {
            break;
        }
    }
    assert!(
        sent.elapsed() < Duration::from_secs(1),
        "{:?}",
        sent.elapsed()
    );
    write_frame(&mut out, &Event::Shutdown).unwrap();
}

#[test]
fn taildrop_notice_offers_show_in_files() {
    let names = vec!["photo.jpg".to_owned()];
    let notice = received_notice(&names).unwrap();
    let Request::Notify {
        ref title,
        ref id,
        ref actions,
        ..
    } = notice
    else {
        panic!("{notice:?}");
    };
    assert_eq!(title, "Received photo.jpg");
    assert_eq!(id, TAILDROP_NOTICE);
    assert_eq!(actions.len(), 1);
    assert_eq!(
        (actions[0].id.as_str(), actions[0].label.as_str()),
        (SHOW_RECEIVED, "Show in Files")
    );
    // The broker takes it as sent, button and all.
    let (mut s, now) = session();
    let mut frame = Vec::new();
    write_frame(&mut frame, &notice).unwrap();
    assert!(matches!(
        s.handle_frame(&frame[4..], now),
        Ok(Outcome::Notify { ref actions, .. }) if actions.len() == 1
    ));
    // Nothing saved, no notice.
    assert!(received_notice(&[]).is_none());
    // The button shows the last batch; anything else does nothing.
    let saved = vec![PathBuf::from("/home/u/Downloads/photo.jpg")];
    assert_eq!(
        notification_action(TAILDROP_NOTICE, SHOW_RECEIVED, &saved),
        Action::ShowReceived(saved.clone())
    );
    assert_eq!(
        notification_action(TAILDROP_NOTICE, SHOW_RECEIVED, &[]),
        Action::Nothing
    );
    assert_eq!(
        notification_action("other", SHOW_RECEIVED, &saved),
        Action::Nothing
    );
    assert_eq!(
        notification_action(TAILDROP_NOTICE, "open", &saved),
        Action::Nothing
    );
}

#[test]
fn the_quick_settings_tile_wears_the_tailscale_logo() {
    let view = view(&Poll::Error("no answer".into()), "me").expect("a tile");
    match view.request {
        Request::SetToggle { icon, .. } => assert_eq!(icon, LOGO_ICON),
        other => panic!("{other:?}"),
    }
}
