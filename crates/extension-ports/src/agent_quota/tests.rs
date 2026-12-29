use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use tuna_extension::broker::{Contribution, Outcome, Session};
use tuna_extension::protocol::{write_frame, FrameReader, MenuItemKind};
use tuna_extension::Manifest;

use super::*;

/// Captured from a live `ccleft serve`, account ids and home labels
/// replaced with placeholders.
const FIXTURE: &str = include_str!("fixtures/readings.json");
/// The fixture's `generated_at`, 2026-12-15T15:53:43Z.
const NOW: i64 = 1_797_350_023;

fn fixture() -> Vec<Reading> {
    parse_readings(FIXTURE.as_bytes()).unwrap()
}

fn menu(r: &Request) -> (&str, &str, &str, &[MenuItem]) {
    match r {
        Request::SetPanelMenu {
            icon,
            label,
            tooltip,
            items,
            ..
        } => (icon, label, tooltip, items),
        other => panic!("{other:?}"),
    }
}

#[test]
fn parses_the_captured_readings() {
    let r = fixture();
    assert_eq!(r.len(), 6);
    assert_eq!(
        r.iter().map(|r| r.state).collect::<Vec<_>>(),
        [
            State::RateLimited,
            State::RateLimited,
            State::Ok,
            State::AuthRequired,
            State::Limited,
            State::Ok
        ]
    );
    let claude = &r[2];
    assert_eq!(claude.provider, "claude");
    assert_eq!(claude.homes, ["home-c", "workstation (user)"]);
    assert_eq!(claude.plan, "max");
    assert_eq!(claude.windows.len(), 2);
    assert!(claude.windows[0].binding);
    assert_eq!(claude.windows[0].remaining_pct, 97.0);
    assert_eq!(
        claude.windows[0].resets_at,
        parse_time("2026-12-22T15:00:00Z")
    );
    let agy = &r[4];
    assert_eq!(agy.windows.len(), 4);
    assert_eq!(agy.windows[1].resets_at, None, "no reset time given");
    assert!(r[0].retry_at.is_some());
    assert!(r.iter().all(|r| !r.stale));
    // The bare-array form and a computed percentage.
    let bare = parse_readings(
        br#"[{"provider":"x","state":"ok","stale":true,
              "windows":[{"kind":"weekly","binding":true,"remaining":25,"limit":50}]}]"#,
    )
    .unwrap();
    assert_eq!(bare[0].windows[0].remaining_pct, 50.0);
    assert!(bare[0].stale);
    assert!(parse_readings(b"{}").is_err());
    assert!(parse_readings(b"nope").is_err());
}

#[test]
fn rfc3339_times() {
    assert_eq!(parse_time("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(
        parse_time("2026-12-15T15:53:43.188045261Z"),
        Some(NOW),
        "fractions dropped"
    );
    assert_eq!(parse_time("2026-12-15T16:53:43+01:00"), Some(NOW));
    assert_eq!(parse_time("2000-02-29T00:00:00Z"), Some(951_782_400));
    assert_eq!(parse_time("garbage"), None);
    assert_eq!(parse_time("2026-13-01T00:00:00Z"), None);
}

#[test]
fn hidden_while_the_endpoint_is_unset() {
    assert_eq!(Config::default().target(), None);
    let blank = Config {
        endpoint: "  ".into(),
        allow_remote: true,
    };
    assert_eq!(blank.target(), None);
    // Nothing fetched yet: nothing shown.
    assert_eq!(Tracker::default().request(NOW), None);
}

/// The common rule: a server on another computer needs its own
/// setting, whose wording says the requests leave this computer.
#[test]
fn another_computer_needs_allow_remote() {
    let remote = |allow_remote| Config {
        endpoint: "http://100.103.187.46:9464".into(),
        allow_remote,
    };
    assert!(matches!(remote(false).target(), Some(Err(_))));
    let ep = remote(true).target().unwrap().unwrap();
    assert_eq!((ep.host.as_str(), ep.port), ("100.103.187.46", 9464));
    assert_eq!(ep.path, "/readings");
    for local in [
        "http://127.0.0.1:9464",
        "http://localhost:9464/",
        "http://[::1]:9464",
        "http://127.0.0.2:1/base/",
    ] {
        let c = Config {
            endpoint: local.into(),
            allow_remote: false,
        };
        assert!(c.target().unwrap().unwrap().is_local(), "{local}");
    }
    let named = Config {
        endpoint: "http://quota.example.ts.net:9464".into(),
        allow_remote: false,
    };
    assert!(matches!(named.target(), Some(Err(_))), "names are remote");
    assert_eq!(
        Endpoint::parse("http://127.0.0.2:1/base/").unwrap().path,
        "/base/readings"
    );
    for bad in [
        "https://x",
        "ftp://x",
        "http://",
        "http://u@x",
        "http://x:y",
    ] {
        assert!(Endpoint::parse(bad).is_err(), "{bad}");
    }
    // The settings say so.
    let schema =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(
            "../../share/tuna/extensions/schemas/org.tuna.extensions.agent-quota.gschema.xml",
        ))
        .unwrap();
    assert!(
        schema.contains("<key name=\"allow-remote\" type=\"b\">\n\t\t\t<default>false</default>")
    );
    assert!(schema.contains("leave this computer"));
    assert!(schema.contains("<key name=\"endpoint\" type=\"s\">\n\t\t\t<default>''</default>"));
}

#[test]
fn shows_the_worst_binding_percentage() {
    let r = fixture();
    let (worst, level) = summary(&r);
    let (p, which) = worst.unwrap();
    // agy's gemini weekly and kiro's plan are both at 0; agy comes first.
    assert_eq!(p, 0.0);
    assert_eq!(which, "agy weekly (gemini)");
    assert_eq!(level, Level::Empty);
    let req = request(&r, NOW, NOW - 60, false).unwrap();
    let (icon, label, tooltip, _) = menu(&req);
    assert_eq!((icon, label), (ICON_EMPTY, "0%"));
    assert_eq!(tooltip, "Agent quota: 0% left (agy weekly (gemini))");

    // Only the healthy claude account: its binding weekly window wins,
    // the non-binding one is ignored.
    let claude: Vec<Reading> = r.iter().filter(|r| r.plan == "max").cloned().collect();
    let req = request(&claude, NOW, NOW, false).unwrap();
    let (icon, label, ..) = menu(&req);
    assert_eq!((icon, label), (ICON_OK, "97%"));

    let mut low = claude.clone();
    low[0].windows[0].remaining_pct = 12.5;
    assert_eq!(menu(&request(&low, NOW, NOW, false).unwrap()).1, "12%");
    assert_eq!(summary(&low).1, Level::Low);

    // Only accounts needing attention: no percentage, a question mark.
    let failing: Vec<Reading> = r.iter().filter(|r| r.windows.is_empty()).cloned().collect();
    let req = request(&failing, NOW, NOW, false).unwrap();
    let (icon, label, ..) = menu(&req);
    assert_eq!((icon, label), (ICON_ATTENTION, ""));
    assert_eq!(request(&[], NOW, NOW, false), None);
}

#[test]
fn the_menu_lists_every_account_and_window() {
    let req = request(&fixture(), NOW, NOW - 120, false).unwrap();
    let (_, _, _, items) = menu(&req);
    let headers: Vec<&str> = items
        .iter()
        .filter(|i| i.kind == tuna_extension::protocol::MenuItemKind::Header)
        .map(|i| i.label.as_str())
        .collect();
    assert_eq!(
        headers,
        [
            "agy · home-d, workstation (user)",
            "claude · home-a",
            "claude · home-b",
            "claude · home-c, workstation (user) (max)",
            "codex · workstation (user) (prolite)",
            "kiro · env (KIRO PRO)",
        ]
    );
    let row = |label: &str| items.iter().find(|i| i.label == label).unwrap();
    assert_eq!(row("Weekly (gemini)").detail, "0% left · resets in 3d 11h");
    assert_eq!(row("5-hour (gemini)").detail, "99% left");
    assert_eq!(row("Weekly").detail, "97% left · resets in 6d 23h");
    assert_eq!(row("Sign-in required").detail, "");
    assert_eq!(row("Not checked: rate limited").detail, "retry in 29m");
    assert_eq!(row("Updated 2m ago").kind, MenuItemKind::Action);
    assert_eq!(items.last().unwrap().id, REFRESH);
    assert!(items
        .iter()
        .all(|i| i.id == REFRESH || !i.sensitive || i.id.is_empty()));

    // A reading the server marks stale says so.
    let mut r = fixture();
    r[3].stale = true;
    let req = request(&r, NOW, NOW, false).unwrap();
    let (_, _, _, items) = menu(&req);
    assert!(items
        .iter()
        .any(|i| i.label == "Sign-in required" && i.detail == "out of date"));
}

#[test]
fn many_accounts_are_capped() {
    let one = fixture().remove(2);
    let many: Vec<Reading> = (0..40)
        .map(|i| Reading {
            homes: vec![format!("home-{i:02}")],
            ..one.clone()
        })
        .collect();
    let req = request(&many, NOW, NOW, false).unwrap();
    let (_, _, _, items) = menu(&req);
    assert!(items.len() <= MAX_MENU_ITEMS);
    // Whole accounts only: nine of three rows each.
    assert_eq!(items.len(), 9 * 3 + 4);
    assert!(items.iter().any(|i| i.label == "31 more accounts"));
}

#[test]
fn a_down_server_shows_old_readings_then_hides() {
    let mut t = Tracker::default();
    t.record(Ok(fixture()), NOW);
    let fresh = t.request(NOW + 30).unwrap();
    assert!(!menu(&fresh).2.contains("unreachable"));
    t.record(Err("connection refused".into()), NOW + 60);
    let old = t.request(NOW + 300).unwrap();
    let (_, label, tooltip, items) = menu(&old);
    assert_eq!(label, "0%", "the last readings stay");
    assert!(tooltip.ends_with("server unreachable, from 5m ago"));
    assert!(items
        .iter()
        .any(|i| i.label == "Server unreachable · from 5m ago"));
    let limit = HIDE_AFTER.as_secs() as i64;
    assert!(t.request(NOW + limit).is_some());
    assert_eq!(t.request(NOW + limit + 1), None);
    t.record(Ok(fixture()), NOW + limit + 60);
    assert!(
        t.request(NOW + limit + 60).is_some(),
        "back when it answers"
    );
}

#[test]
fn countdowns() {
    assert_eq!(countdown(-5), "<1m");
    assert_eq!(countdown(59), "<1m");
    assert_eq!(countdown(12 * 60), "12m");
    assert_eq!(countdown(5 * 3600 + 12 * 60), "5h 12m");
    assert_eq!(countdown(3 * 86_400 + 4 * 3600 + 59), "3d 4h");
}

fn manifest() -> Manifest {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../share/tuna/extensions/org.tuna.extensions.AgentQuota.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    Manifest::parse(&text, &path, true).unwrap()
}

fn frame(r: &Request) -> Vec<u8> {
    let mut wire = Vec::new();
    write_frame(&mut wire, r).unwrap();
    wire[4..].to_vec()
}

#[test]
fn the_broker_accepts_the_menu() {
    let m = manifest();
    assert_eq!(m.id, ID);
    assert_eq!(m.settings.as_ref().unwrap().schema, SCHEMA);
    let now = Instant::now();
    let mut s = Session::new(&m, &BTreeSet::new(), now);
    let hello = Request::Hello {
        api: tuna_extension::API_VERSION,
        id: ID.into(),
    };
    s.handle_frame(&frame(&hello), now).unwrap();
    let mut t = Tracker::default();
    t.record(Ok(fixture()), NOW);
    t.record(Err("down".into()), NOW + 60);
    for r in [request(&fixture(), NOW, NOW, false), t.request(NOW + 600)] {
        assert_eq!(
            s.handle_frame(&frame(&r.unwrap()), now),
            Ok(Outcome::Upsert(KEY.into()))
        );
    }
}

/// A stand-in `ccleft serve`: answers `GET /readings` with the fixture
/// and counts requests.
fn fake_server() -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let seen = hits.clone();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { return };
            let mut buf = [0u8; 4096];
            let n = conn.read(&mut buf).unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]).to_string();
            assert!(head.starts_with("GET /readings HTTP/1.1\r\n"), "{head}");
            assert!(!head.to_ascii_lowercase().contains("authorization"));
            seen.fetch_add(1, Ordering::SeqCst);
            let _ = conn.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{FIXTURE}",
                    FIXTURE.len()
                )
                .as_bytes(),
            );
        }
    });
    (port, hits)
}

#[test]
fn fetches_from_a_local_server() {
    let (port, hits) = fake_server();
    let ep = Endpoint::parse(&format!("http://127.0.0.1:{port}")).unwrap();
    assert_eq!(ep.fetch().unwrap().len(), 6);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let dead = closed.local_addr().unwrap().port();
    drop(closed);
    assert!(Endpoint::parse(&format!("http://127.0.0.1:{dead}"))
        .unwrap()
        .fetch()
        .is_err());
}

/// The loop against the stand-in server, driven by a broker session as
/// the shell drives it: it publishes the menu, fetches again on
/// Refresh, removes the menu when the endpoint is cleared, and exits on
/// shutdown.
#[test]
fn loop_publishes_refreshes_and_hides_when_unset() {
    let (port, hits) = fake_server();
    let endpoint = Arc::new(std::sync::Mutex::new(format!("http://127.0.0.1:{port}")));
    let shared = endpoint.clone();
    let (shell, ext_end) = UnixStream::pair().unwrap();
    let ext = std::thread::spawn(move || {
        let mut ext = Extension::over(ext_end, ID).unwrap();
        run(&mut ext, move || Config {
            endpoint: shared.lock().unwrap().clone(),
            allow_remote: false,
        })
    });
    let mut s = Session::new(&manifest(), &BTreeSet::new(), Instant::now());
    let mut frames = FrameReader::new();
    shell
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    let mut out = shell.try_clone().unwrap();
    let mut next = |s: &mut Session| {
        let frame = frames.read_frame(&mut &shell).unwrap().unwrap();
        s.handle_frame(&frame, Instant::now()).unwrap()
    };
    let Outcome::Welcome(event) = next(&mut s) else {
        panic!()
    };
    write_frame(&mut out, &event).unwrap();
    assert_eq!(next(&mut s), Outcome::Upsert(KEY.into()));
    match s.contribution(KEY) {
        Some(Contribution::PanelMenu { label, icon, .. }) => {
            assert_eq!(label, "0%");
            assert_eq!(icon, ICON_EMPTY);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    write_frame(
        &mut out,
        &Event::MenuItem {
            key: KEY.into(),
            item: REFRESH.into(),
            value: None,
        },
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while hits.load(Ordering::SeqCst) < 2 {
        assert!(Instant::now() < deadline, "refresh fetched again");
        std::thread::sleep(Duration::from_millis(20));
    }
    endpoint.lock().unwrap().clear();
    assert_eq!(next(&mut s), Outcome::Removed(KEY.into()));
    write_frame(&mut out, &Event::Shutdown).unwrap();
    ext.join().unwrap().unwrap();
}

#[test]
fn waits_for_the_settings_check_without_a_target() {
    assert_eq!(wait_for_events(false, Duration::ZERO), SETTINGS_CHECK);
    assert_eq!(
        wait_for_events(true, Duration::ZERO),
        Duration::from_millis(100)
    );
    assert_eq!(
        wait_for_events(true, Duration::from_secs(60)),
        SETTINGS_CHECK
    );
}
