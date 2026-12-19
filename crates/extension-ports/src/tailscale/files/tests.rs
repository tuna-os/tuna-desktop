//! Tailnet files: the bookmark, the Public share row, and the loop that
//! ties them to Tailscale's state, against a fake LocalAPI.

use std::collections::BTreeSet;
use std::io::Read;
use std::io::Write;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use std::time::Instant;

use super::super::{
    menu_action, run, view_with, Action, Desktop, FilesInput, Poll, KEY, MAX_EXIT_NODES,
};
use super::*;
use tuna_extension::broker::{Contribution, Outcome, Session};
use tuna_extension::limits::MAX_MENU_ITEMS;
use tuna_extension::protocol::{write_frame, Event, FrameReader, MenuItem, Request};
use tuna_extension::sdk::Extension;
use tuna_extension::Manifest;

const STATUS: &str = include_str!("../fixtures/status.json");
const PREFS: &str = include_str!("../fixtures/prefs.json");

/// The fixture's status with these capabilities and a tailnet name.
fn status_with(caps: &[&str]) -> Value {
    let mut status: Value = serde_json::from_str(STATUS).unwrap();
    let map: serde_json::Map<String, Value> = caps
        .iter()
        .map(|c| ((*c).to_owned(), json!(null)))
        .collect();
    status["Self"]["CapMap"] = Value::Object(map);
    status["CurrentTailnet"] =
        json!({"Name": "user@example.com", "MagicDNSSuffix": "tail1234.ts.net"});
    status
}

fn poll_with(status: Value) -> Poll {
    Poll::Ok {
        status,
        prefs: serde_json::from_str(PREFS).unwrap(),
        suggested: String::new(),
        profiles: Value::Null,
    }
}

fn items(view: &super::super::View) -> Vec<MenuItem> {
    match &view.request {
        Request::SetToggle { items, .. } => items.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn bookmark_is_added_and_removed_leaving_other_lines_alone() {
    let dir = tempfile::tempdir().unwrap();
    let b = Bookmarks {
        path: dir.path().join("gtk-3.0/bookmarks"),
    };
    // Nothing to remove and no file: no file is created.
    b.set(None).unwrap();
    assert!(!b.path.exists());
    let theirs =
        "file:///home/u/Documents\nsftp://box/srv Box\ndav://100.100.100.100:8080/x Mine\n";
    fs::create_dir_all(b.path.parent().unwrap()).unwrap();
    fs::write(&b.path, theirs).unwrap();
    let uri = "dav://100.100.100.100:8080/user@example.com/";
    b.set(Some(uri)).unwrap();
    assert_eq!(
        fs::read_to_string(&b.path).unwrap(),
        format!("{theirs}{uri} Tailnet\n")
    );
    // Setting it again changes nothing; a new tailnet replaces the line.
    b.set(Some(uri)).unwrap();
    let other = "dav://100.100.100.100:8080/other/";
    b.set(Some(other)).unwrap();
    assert_eq!(
        fs::read_to_string(&b.path).unwrap(),
        format!("{theirs}{other} Tailnet\n")
    );
    // Removed: the user's own lines, byte for byte, including their own
    // Taildrive bookmark under another label.
    b.set(None).unwrap();
    assert_eq!(fs::read_to_string(&b.path).unwrap(), theirs);
    assert!(!b.path.with_file_name(".bookmarks.tuna-tailscale").exists());
}

#[test]
fn drive_uri_names_the_tailnet_or_falls_back_to_the_root() {
    assert_eq!(
        drive_uri(&status_with(&[])),
        "dav://100.100.100.100:8080/user@example.com/"
    );
    assert_eq!(
        drive_uri(&json!({"CurrentTailnet": {"Name": "a b/c"}})),
        "dav://100.100.100.100:8080/a%20b%2Fc/"
    );
    assert_eq!(drive_uri(&json!({})), DRIVE_ROOT);
    assert_eq!(
        drive_uri(&json!({"CurrentTailnet": {"Name": ".."}})),
        DRIVE_ROOT
    );
}

#[test]
fn public_row_follows_the_share_and_leaves_the_users_own_alone() {
    let public = Path::new("/home/u/Public");
    let none = Value::Null;
    let ours = json!([{"name": "public", "path": "/home/u/Public", "who": "u"}]);
    let theirs = json!([{"name": "public", "path": "/srv/www"}]);
    assert_eq!(public_row(false, Some(public), &none), PublicRow::Hidden);
    assert_eq!(public_row(true, None, &none), PublicRow::Hidden);
    assert_eq!(
        public_row(true, Some(public), &none),
        PublicRow::Shared(false)
    );
    assert_eq!(
        public_row(true, Some(public), &ours),
        PublicRow::Shared(true)
    );
    assert_eq!(public_row(true, Some(public), &theirs), PublicRow::Taken);
}

#[test]
fn files_rows_show_only_while_connected_with_the_capabilities() {
    let input = FilesInput {
        public_dir: Some("/home/u/Public".into()),
        shares: Value::Null,
    };
    let all = [CAP_DRIVE_ACCESS, CAP_DRIVE_SHARE];
    let v = view_with(&poll_with(status_with(&all)), "user", &input).unwrap();
    let ids: Vec<String> = items(&v).iter().map(|i| i.id.clone()).collect();
    let open = ids.iter().position(|i| i == "files:open").unwrap();
    assert_eq!(ids[open + 1], "files:public");
    assert_eq!(ids.last().unwrap(), "setup");
    assert_eq!(
        v.bookmark.as_deref(),
        Some("dav://100.100.100.100:8080/user@example.com/")
    );
    assert_eq!(
        menu_action(&v, "files:public"),
        Action::SharePublic(Some("/home/u/Public".into()))
    );
    assert_eq!(
        menu_action(&v, "files:open"),
        Action::OpenFiles("dav://100.100.100.100:8080/user@example.com/".into())
    );
    // Shared already: the row is checked and stops sharing.
    let shared = FilesInput {
        shares: json!([{"name": "public", "path": "/home/u/Public"}]),
        ..input.clone()
    };
    let v = view_with(&poll_with(status_with(&all)), "user", &shared).unwrap();
    assert!(items(&v)
        .iter()
        .any(|i| i.id == "files:public" && i.checked));
    assert_eq!(menu_action(&v, "files:public"), Action::SharePublic(None));
    // No capabilities (the fixture's tailnet): none of it.
    let v = view_with(&poll_with(status_with(&[])), "user", &input).unwrap();
    assert!(!items(&v).iter().any(|i| i.id.starts_with("files:")));
    assert_eq!(v.bookmark, None);
    // Disconnected, or not the operator: none of it either.
    let mut off = poll_with(status_with(&all));
    if let Poll::Ok { prefs, .. } = &mut off {
        prefs["WantRunning"] = json!(false);
    }
    for (poll, user) in [(&off, "user"), (&poll_with(status_with(&all)), "someone")] {
        let v = view_with(poll, user, &input).unwrap();
        assert!(!items(&v).iter().any(|i| i.id.starts_with("files:")));
        assert_eq!(v.bookmark, None);
    }
    // No daemon: no view, so no bookmark.
    assert!(view_with(&Poll::Missing, "user", &input).is_none());
}

/// A long list of the tailnet's own exit nodes leaves room for the files
/// rows.
#[test]
fn files_rows_survive_a_long_exit_node_list() {
    let mut status = status_with(&[CAP_DRIVE_ACCESS, CAP_DRIVE_SHARE]);
    let peers = status["Peer"].as_object_mut().unwrap();
    for n in 0..100 {
        peers.insert(
            format!("nodekey:x{n}"),
            json!({"ID": format!("nX{n:04}CNTRL"), "HostName": format!("exit-{n:03}"),
                   "Online": true, "ExitNodeOption": true}),
        );
    }
    let input = FilesInput {
        public_dir: Some("/home/u/Public".into()),
        shares: Value::Null,
    };
    let v = view_with(&poll_with(status), "user", &input).unwrap();
    let rows = items(&v);
    assert!(rows.len() <= MAX_MENU_ITEMS);
    let exits = rows
        .iter()
        .filter(|i| i.id.starts_with("exit:") && i.id != "exit:none")
        .count();
    assert_eq!(exits, MAX_EXIT_NODES);
    assert!(rows.iter().any(|i| i.id == "files:open"));
    assert!(rows.iter().any(|i| i.id == "files:public"));
}

/// A fake tailscaled for the files endpoints: status (`status`),
/// prefs and drive shares.
struct Fake {
    status: Value,
    shares: Value,
}

fn serve(path: &Path, fake: Fake) -> Arc<Mutex<Fake>> {
    let listener = UnixListener::bind(path).unwrap();
    let state = Arc::new(Mutex::new(fake));
    let shared = state.clone();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { return };
            let (method, path, body) = read_request(&mut conn);
            let mut f = shared.lock().unwrap();
            let (status, reply): (u16, Vec<u8>) = match (method.as_str(), path.as_str()) {
                ("GET", "/localapi/v0/status") => (200, f.status.to_string().into_bytes()),
                ("GET", "/localapi/v0/prefs") => (200, PREFS.as_bytes().to_vec()),
                ("GET", "/localapi/v0/drive/shares") => (200, f.shares.to_string().into_bytes()),
                ("PUT", "/localapi/v0/drive/shares") => {
                    let share: Value = serde_json::from_slice(&body).unwrap();
                    f.shares = json!([share]);
                    (200, Vec::new())
                }
                ("DELETE", "/localapi/v0/drive/shares") => {
                    assert_eq!(body, b"public");
                    f.shares = Value::Null;
                    (200, Vec::new())
                }
                _ => (404, Vec::new()),
            };
            drop(f);
            let head = format!(
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                reply.len()
            );
            let _ = conn.write_all(head.as_bytes());
            let _ = conn.write_all(&reply);
        }
    });
    state
}

fn read_request(conn: &mut UnixStream) -> (String, String, Vec<u8>) {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = conn.read(&mut buf).unwrap_or(0);
        if n == 0 {
            return (String::new(), String::new(), Vec::new());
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
            let mut words = head.split_whitespace();
            let method = words.next().unwrap_or("").to_owned();
            let path = words.next().unwrap_or("").to_owned();
            return (method, path, raw[end + 4..end + 4 + len].to_vec());
        }
    }
}

fn manifest() -> Manifest {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../share/tuna/extensions/org.tuna.extensions.Tailscale.toml");
    Manifest::parse(&fs::read_to_string(&path).unwrap(), &path, true).unwrap()
}

/// The whole loop, as the shell drives it: connected with Taildrive, the
/// bookmark appears, the Public row shares, and on shutdown the bookmark
/// goes.
#[test]
fn loop_keeps_the_bookmark_shares_public_and_cleans_up() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("t.sock");
    let status = status_with(&[CAP_DRIVE_ACCESS, CAP_DRIVE_SHARE]);
    let state = serve(
        &socket,
        Fake {
            status,
            shares: Value::Null,
        },
    );
    let public = dir.path().join("Public");
    fs::create_dir_all(&public).unwrap();
    let desktop = Desktop {
        bookmarks: Bookmarks {
            path: dir.path().join("config/gtk-3.0/bookmarks"),
        },
        public_dir: Some(public.clone()),
        open_folders: false,
    };
    let api = LocalApi { socket };
    let (shell, ext_end) = UnixStream::pair().unwrap();
    let port_desktop = desktop.clone();
    let port = std::thread::spawn(move || {
        let mut ext = Extension::over(ext_end, super::super::ID).unwrap();
        run(&mut ext, &api, "user", &port_desktop)
    });
    let mut s = Session::new(&manifest(), &BTreeSet::new(), Instant::now());
    let mut frames = FrameReader::new();
    shell
        .set_read_timeout(Some(Duration::from_secs(15)))
        .unwrap();
    let mut out = shell.try_clone().unwrap();
    let mut notices: Vec<String> = Vec::new();
    // Read frames until `done` holds, answering the welcome and noting
    // notifications on the way.
    let mut until =
        |s: &mut Session, notices: &mut Vec<String>, done: &dyn Fn(&Session, &[String]) -> bool| {
            while !done(s, notices) {
                let frame = frames.read_frame(&mut &shell).unwrap().unwrap();
                match s.handle_frame(&frame, Instant::now()).unwrap() {
                    Outcome::Notify { title, .. } => notices.push(title),
                    Outcome::Welcome(event) => write_frame(&mut out, &event).unwrap(),
                    _ => {}
                }
            }
        };
    until(&mut s, &mut notices, &|s, _| s.contribution(KEY).is_some());
    // The bookmark follows the first poll.
    let bookmark = "dav://100.100.100.100:8080/user@example.com/ Tailnet\n";
    let deadline = Instant::now() + Duration::from_secs(10);
    while fs::read_to_string(&desktop.bookmarks.path).ok().as_deref() != Some(bookmark)
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        fs::read_to_string(&desktop.bookmarks.path).unwrap(),
        bookmark
    );
    // Share the Public folder from the menu: the row comes back checked.
    let mut ctl = shell.try_clone().unwrap();
    write_frame(&mut ctl, &s.menu_item(KEY, "files:public", None).unwrap()).unwrap();
    until(&mut s, &mut notices, &|s, _| {
        matches!(s.contribution(KEY), Some(Contribution::Toggle { items, .. })
            if items.iter().any(|i| i.id == "files:public" && i.checked))
    });
    assert_eq!(
        state.lock().unwrap().shares,
        json!([{"name": "public", "path": public.to_string_lossy()}])
    );
    write_frame(&mut ctl, &Event::Shutdown).unwrap();
    port.join().unwrap().unwrap();
    // Off: the bookmark is gone.
    assert_eq!(fs::read_to_string(&desktop.bookmarks.path).unwrap(), "");
}
