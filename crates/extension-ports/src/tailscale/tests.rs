//! The Tailscale port's state mapping, menu and PATCH bodies, against
//! LocalAPI JSON shaped like tailscaled 1.104's (scrubbed), and its loop
//! against a fake LocalAPI and a real broker session.

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::*;
use tuna_extension::broker::{Contribution, Outcome, Session};
use tuna_extension::limits::MAX_MENU_ITEMS;
use tuna_extension::protocol::{write_frame, FrameReader, MenuItemKind};
use tuna_extension::Manifest;

const STATUS: &str = include_str!("fixtures/status.json");
const PREFS: &str = include_str!("fixtures/prefs.json");

fn poll() -> Poll {
    Poll::Ok {
        status: serde_json::from_str(STATUS).unwrap(),
        prefs: serde_json::from_str(PREFS).unwrap(),
        suggested: String::new(),
        profiles: Value::Null,
    }
}

fn with_prefs(edit: impl Fn(&mut Value)) -> Poll {
    let mut prefs: Value = serde_json::from_str(PREFS).unwrap();
    edit(&mut prefs);
    Poll::Ok {
        status: serde_json::from_str(STATUS).unwrap(),
        prefs,
        suggested: String::new(),
        profiles: Value::Null,
    }
}

fn with_backend(state: &str) -> Poll {
    let mut status: Value = serde_json::from_str(STATUS).unwrap();
    status["BackendState"] = json!(state);
    Poll::Ok {
        status,
        prefs: serde_json::from_str(PREFS).unwrap(),
        suggested: String::new(),
        profiles: Value::Null,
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
    assert_eq!(exits, vec!["None", "homeserver"]);
    assert!(items.iter().any(|i| i.id == "exit:none" && i.checked));
    let offered = |name: &str| {
        items
            .iter()
            .any(|i| i.id.starts_with("exit:") && i.label == name)
    };
    assert!(!offered("old-router"));
    assert!(!offered("phone"));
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
        Action::Patch(json!({"RunSSH": true, "RunSSHSet": true}))
    );
    assert_eq!(menu_action(&v, "setup"), Action::Setup);
}

/// `countries` × `cities` × `servers` Mullvad exit nodes on top of the
/// fixture's two.
fn with_mullvad(countries: usize, cities: usize, servers: usize) -> Value {
    let mut status: Value = serde_json::from_str(STATUS).unwrap();
    let peers = status["Peer"].as_object_mut().unwrap();
    for c in 0..countries {
        for t in 0..cities {
            for n in 0..servers {
                let id = format!("nM{c:02}x{t:02}x{n:02}CNTRL");
                peers.insert(
                    format!("nodekey:{id}"),
                    json!({"ID": id, "HostName": format!("c{c:02}-t{t}-wg-{n}"), "Online": true,
                           "ExitNodeOption": true, "Tags": ["tag:mullvad-exit-node"],
                           "Location": {"Country": format!("Country {c:02}"),
                                        "CountryCode": format!("C{c:02}"),
                                        "City": format!("City {t}"), "Priority": n}}),
                );
            }
        }
    }
    status
}

fn menu_of(status: Value, exit: &str) -> (View, Vec<MenuItem>) {
    let mut prefs: Value = serde_json::from_str(PREFS).unwrap();
    prefs["ExitNodeID"] = json!(exit);
    let v = view(
        &Poll::Ok {
            status,
            prefs,
            suggested: String::new(),
            profiles: Value::Null,
        },
        "user",
    )
    .unwrap();
    let items = toggle(&v).2;
    (v, items)
}

fn accepted(request: &Request) {
    let (mut s, now) = session();
    let mut frame = Vec::new();
    write_frame(&mut frame, request).unwrap();
    assert_eq!(
        s.handle_frame(&frame[4..], now),
        Ok(Outcome::Upsert("toggle".into()))
    );
}

/// Mullvad is a tree, country then city, with one row per city.
#[test]
fn mullvad_is_a_tree_by_country_and_city() {
    let (v, items) = menu_of(with_mullvad(2, 2, 3), "");
    let tree: Vec<(&str, &str, &str)> = items
        .iter()
        .filter(|i| i.id == "mullvad" || i.id.starts_with("mullvad:") || i.id.starts_with("city:"))
        .map(|i| (i.id.as_str(), i.label.as_str(), i.parent.as_str()))
        .collect();
    assert_eq!(tree[0], ("mullvad", "Mullvad", ""));
    // Countries by name: Canada first (from the fixture), USA last.
    assert_eq!(tree[1], ("mullvad:CA", "Canada", "mullvad"));
    assert_eq!(tree[2], ("city:nTor0000000CNTRL", "Toronto", "mullvad:CA"));
    assert_eq!(tree[3], ("mullvad:C00", "Country 00", "mullvad"));
    // The highest-priority server of each city.
    assert_eq!(tree[4], ("city:nM00x00x02CNTRL", "City 0", "mullvad:C00"));
    assert_eq!(tree[5], ("city:nM00x01x02CNTRL", "City 1", "mullvad:C00"));
    assert_eq!(tree.last().unwrap().1, "Los Angeles, CA");
    assert_eq!(
        menu_action(&v, "city:nM00x01x02CNTRL"),
        Action::Patch(json!({"ExitNodeID": "nM00x01x02CNTRL", "ExitNodeIDSet": true}))
    );
    accepted(&v.request);
}

/// The current server stands for its city even if another ranks higher,
/// and the tree says where it is.
#[test]
fn the_current_mullvad_server_is_marked_in_the_tree() {
    let id = "nM01x01x00CNTRL";
    let (v, items) = menu_of(with_mullvad(2, 2, 3), id);
    let row = |id: &str| items.iter().find(|i| i.id == id).unwrap();
    assert!(row(&format!("city:{id}")).checked);
    assert_eq!(row(&format!("city:{id}")).detail, "c01-t1-wg-0");
    assert_eq!(row("mullvad:C01").detail, "City 1");
    assert_eq!(row("mullvad").detail, "Country 01");
    assert!(row(&format!("exit:{id}")).checked, "listed on top too");
    assert_eq!(toggle(&v).0, "c01-t1-wg-0 · City 1");
    accepted(&v.request);
}

/// Mullvad's real size (about 50 countries, 90 cities, hundreds of
/// servers) fits whole; past the row budget, countries are counted.
#[test]
fn hundreds_of_mullvad_servers_fit_the_menu() {
    let (v, items) = menu_of(with_mullvad(47, 2, 6), "");
    assert!(!items.iter().any(|i| i.id == "mullvad:more"));
    assert_eq!(
        items.iter().filter(|i| i.id.starts_with("city:")).count(),
        96
    );
    accepted(&v.request);

    let (v, items) = menu_of(with_mullvad(98, 2, 1), "");
    assert!(items.len() <= MAX_MENU_ITEMS);
    let more = items.iter().find(|i| i.id == "mullvad:more").unwrap();
    assert!(more.label.ends_with("more countries in the Tailscale CLI"));
    accepted(&v.request);
}

/// Upstream's "Nodes": the tailnet's devices, choosing one copies its
/// address.
#[test]
fn devices_copy_their_address() {
    let mut status: Value = serde_json::from_str(STATUS).unwrap();
    status["Peer"]["nodekey:04"]["TailscaleIPs"] = json!(["100.64.0.9", "fd7a::9"]);
    status["Peer"]["nodekey:05"]["TailscaleIPs"] = json!([]);
    let (v, items) = menu_of(status, "");
    let devices: Vec<(&str, &str, &str, &str)> = items
        .iter()
        .filter(|i| i.parent == "devices")
        .map(|i| {
            (
                i.label.as_str(),
                i.icon.as_str(),
                i.detail.as_str(),
                i.copy.as_str(),
            )
        })
        .collect();
    assert_eq!(
        devices,
        [
            (
                "homeserver",
                "computer-symbolic",
                "100.64.0.11",
                "100.64.0.11"
            ),
            ("phone", "phone-symbolic", "100.64.0.9", "100.64.0.9"),
            ("old-router", "network-offline-symbolic", "", ""),
        ]
    );
    accepted(&v.request);
}

/// The cap drops offline devices before online ones.
#[test]
fn online_devices_come_first() {
    let mut peers = serde_json::Map::new();
    for n in 0..MAX_DEVICES + 1 {
        let online = n == MAX_DEVICES;
        peers.insert(
            format!("nodekey:{n}"),
            json!({"ID": format!("n{n}"), "DNSName": format!("d{n:02}.ts.net."), "Online": online}),
        );
    }
    let rows = device_rows(&json!({"Peer": peers}));
    assert_eq!(rows[1].label, format!("d{MAX_DEVICES:02}"));
    assert_eq!(rows[2].label, "d00");
    assert_eq!(rows.last().unwrap().label, "1 more devices");
}

#[test]
fn profiles_are_listed_and_switched() {
    let profiles = json!({
        "all": [
            {"ID": "ab12", "Name": "me@example.com", "NetworkProfile": {"DomainName": "home.ts.net"}},
            {"ID": "cd34", "Name": "me@work.example", "NetworkProfile": {"DomainName": "work.ts.net"}},
        ],
        "current": {"ID": "cd34"},
    });
    let rows = profile_rows(&profiles);
    assert_eq!(rows[0].label, "Profiles");
    assert_eq!(rows[0].detail, "me@work.example");
    assert_eq!(
        (rows[1].id.as_str(), rows[1].checked),
        ("profile:ab12", false)
    );
    assert_eq!(
        (rows[2].id.as_str(), rows[2].checked),
        ("profile:cd34", true)
    );
    assert!(profile_rows(&Value::Null).is_empty());
    assert_eq!(
        menu_action(&view(&poll(), "user").unwrap(), "profile:ab12"),
        Action::SwitchProfile("ab12".into())
    );
    let api = LocalApi {
        socket: "/nonexistent".into(),
    };
    assert_eq!(
        api.switch_profile("../prefs"),
        Err("not a profile id".into())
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
            "Shields Up",
            "SSH Server"
        ]
    );
    assert_eq!(items.last().unwrap().id, "setup");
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
    assert_eq!(m.search_prefix.as_deref(), Some("ts "));
    assert_eq!(m.icon.as_deref(), Some(LOGO_ICON));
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
        let ext = Extension::over(ext_end, ID).unwrap();
        run(ext, &api, "user", &desktop)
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
    // A device is found by its name, and nothing is sent without `ts `.
    assert_eq!(s.search("homes"), None);
    let mut search = |s: &mut Session, query: &str| {
        write_frame(&mut out, &s.search(query).unwrap()).unwrap();
        let frame = frames.read_frame(&mut &shell).unwrap().unwrap();
        match s.handle_frame(&frame, Instant::now()) {
            Ok(Outcome::SearchResults(rows)) => rows,
            other => panic!("{other:?}"),
        }
    };
    let rows = search(&mut s, "ts Homes");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].label, "homeserver");
    assert!(search(&mut s, "ts nothing").is_empty());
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
    // And its devices leave the search.
    write_frame(&mut out, &s.search("ts homes").unwrap()).unwrap();
    let frame = frames.read_frame(&mut &shell).unwrap().unwrap();
    assert_eq!(
        s.handle_frame(&frame, Instant::now()),
        Ok(Outcome::SearchResults(Vec::new()))
    );
    assert_eq!(
        patches.lock().unwrap().as_slice(),
        [json!({"WantRunning": false, "WantRunningSet": true})]
    );
    write_frame(&mut out, &Event::Shutdown).unwrap();
    port.join().unwrap().unwrap();
}

/// A wedged tailscaled (it accepts and never answers) must not cost the
/// heartbeat: the shell counts an unanswered ping as a hang, and repeated
/// hangs turn the extension off. The daemon is talked to on a thread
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
        let ext = Extension::over(ext_end, ID).unwrap();
        let _ = run(ext, &api, "user", &desktop);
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

/// A tailscaled with an IPN bus: each connection to `watch-ipn-bus` is
/// held open and sent the lines written to the returned channel; status
/// and prefs answer the fixtures, `WantRunning` following `running`.
fn bus_localapi(path: &Path, running: Arc<AtomicBool>) -> std::sync::mpsc::Sender<&'static str> {
    let listener = UnixListener::bind(path).unwrap();
    let (lines, rx) = std::sync::mpsc::channel::<&'static str>();
    let rx = Arc::new(Mutex::new(rx));
    std::thread::spawn(move || {
        for mut conn in listener.incoming().flatten() {
            let (running, rx) = (running.clone(), rx.clone());
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                let n = conn.read(&mut buf).unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_string();
                if head.starts_with("GET /localapi/v0/watch-ipn-bus?") {
                    // As tailscaled 1.104: two bits are no longer taken.
                    let mask: u64 = head
                        .split_once("mask=")
                        .and_then(|(_, m)| m.split(' ').next()?.parse().ok())
                        .unwrap_or(0);
                    if mask & (1 << 8 | 1 << 3) != 0 {
                        let _ = conn
                            .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n");
                        return;
                    }
                    let _ =
                        conn.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
                    let rx = rx.lock().unwrap();
                    for line in rx.iter() {
                        let chunk = format!("{:x}\r\n{line}\n\r\n", line.len() + 1);
                        if conn.write_all(chunk.as_bytes()).is_err() {
                            return;
                        }
                    }
                    return;
                }
                let reply = if head.starts_with("GET /localapi/v0/status ") {
                    STATUS.to_string()
                } else if head.starts_with("GET /localapi/v0/prefs ") {
                    let mut prefs: Value = serde_json::from_str(PREFS).unwrap();
                    prefs["WantRunning"] = json!(running.load(Ordering::SeqCst));
                    prefs.to_string()
                } else {
                    String::new()
                };
                let _ = conn.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{reply}",
                        reply.len()
                    )
                    .as_bytes(),
                );
            });
        }
    });
    lines
}

/// A change the daemon announces on its bus shows at once, long before
/// the safety poll.
#[test]
fn a_bus_notification_republishes_before_the_safety_poll() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("tailscaled.sock");
    let running = Arc::new(AtomicBool::new(true));
    let bus = bus_localapi(&socket, running.clone());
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
        let ext = Extension::over(ext_end, ID).unwrap();
        let _ = run(ext, &api, "user", &desktop);
    });
    let mut s = Session::new(&manifest(), &BTreeSet::new(), Instant::now());
    let mut frames = FrameReader::new();
    shell
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let frame = frames.read_frame(&mut &shell).unwrap().unwrap();
    let Ok(Outcome::Welcome(welcome)) = s.handle_frame(&frame, Instant::now()) else {
        panic!("no hello")
    };
    let mut out = shell.try_clone().unwrap();
    write_frame(&mut out, &welcome).unwrap();
    let mut next = |s: &mut Session| {
        let frame = frames
            .read_frame(&mut &shell)
            .expect("nothing was published")
            .unwrap();
        s.handle_frame(&frame, Instant::now()).unwrap()
    };
    assert_eq!(next(&mut s), Outcome::Upsert("toggle".into()));
    assert_eq!(next(&mut s), Outcome::Upsert(LOGO_KEY.into()));
    // Past the polls the connection itself asked for.
    std::thread::sleep(Duration::from_millis(1500));
    running.store(false, Ordering::SeqCst);
    bus.send(r#"{"Prefs":{}}"#).unwrap();
    assert_eq!(next(&mut s), Outcome::Upsert("toggle".into()));
    assert_eq!(next(&mut s), Outcome::Removed(LOGO_KEY.into()));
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
