//! Process-level containment (spek 005 test plan, "Faults" and
//! "Adversarial input"): real extension processes launched by
//! `supervisor::launch`, driven by a broker session the way the shell
//! drives them. Each hostile behaviour must end in a [`Fault`] within a
//! bound, never a hang of the host side.

use std::collections::BTreeSet;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::Child;
use std::time::{Duration, Instant};

use tuna_extension::broker::{Fault, Outcome, Session};
use tuna_extension::protocol::{write_frame, Event, FrameError, FrameReader};
use tuna_extension::supervisor::{launch, Launched};
use tuna_extension::{Capability, Manifest};

const HELLO: &str = env!("CARGO_BIN_EXE_tuna-extension-hello");
include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/support/write_executable.rs"
));

fn manifest(name: &str, caps: &[Capability]) -> Manifest {
    let id = format!("org.tuna.test.{name}");
    let prefix = if caps.contains(&Capability::AddSearchProvider) {
        "search-prefix = \"hi \"\n"
    } else {
        ""
    };
    let caps: Vec<String> = caps.iter().map(|c| format!("\"{c}\"")).collect();
    let text = format!(
        "id = \"{id}\"\nname = \"{name}\"\nexec = \"{HELLO}\"\napi = 1\ncapabilities = [{}]\n{prefix}",
        caps.join(", ")
    );
    Manifest::parse(&text, &PathBuf::from(format!("/t/{id}.toml")), true).unwrap()
}

struct Harness {
    session: Session,
    socket: UnixStream,
    frames: FrameReader,
    child: Child,
}

impl Harness {
    fn start(name: &str, caps: &[Capability]) -> Self {
        let m = manifest(name, caps);
        let Launched { child, socket, .. } = launch(&m).expect("launch");
        socket
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        Self {
            session: Session::new(&m, &BTreeSet::new(), Instant::now()),
            socket,
            frames: FrameReader::new(),
            child,
        }
    }

    fn send(&mut self, event: &Event) -> bool {
        write_frame(&mut self.socket, event).is_ok()
    }

    /// Run the shell side until a fault, or `deadline` passes. Pings
    /// every `heartbeat`. Returns the outcomes seen and the fault.
    fn run(&mut self, deadline: Duration, heartbeat: Duration) -> (Vec<Outcome>, Option<Fault>) {
        let start = Instant::now();
        let mut next_ping = start + heartbeat;
        let mut seen = Vec::new();
        while start.elapsed() < deadline {
            if Instant::now() >= next_ping && self.session.welcomed() {
                next_ping += heartbeat;
                match self.session.ping() {
                    Ok(ping) => {
                        self.send(&ping);
                    }
                    Err(fault) => return (seen, Some(fault)),
                }
            }
            match self.frames.read_frame(&mut self.socket) {
                Ok(Some(frame)) => match self.session.handle_frame(&frame, Instant::now()) {
                    Ok(Outcome::Welcome(event)) => {
                        self.send(&event);
                        seen.push(Outcome::Welcome(event));
                    }
                    Ok(Outcome::Reply(event)) => {
                        self.send(&event);
                        seen.push(Outcome::Reply(event));
                    }
                    Ok(other) => seen.push(other),
                    Err(fault) => return (seen, Some(fault)),
                },
                Ok(None) => {}
                Err(FrameError::Closed) => return (seen, Some(Fault::Exited("closed".into()))),
                Err(FrameError::TooLarge(_)) => return (seen, Some(Fault::FrameTooLarge)),
                Err(FrameError::Io(e)) => return (seen, Some(Fault::Exited(e.to_string()))),
            }
        }
        (seen, None)
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

const ALL: [Capability; 11] = Capability::ALL;

#[test]
fn sample_runs_reacts_and_exits_on_shutdown() {
    let mut h = Harness::start("Hello", &ALL);
    let (seen, fault) = h.run(Duration::from_millis(800), Duration::from_secs(60));
    assert_eq!(fault, None, "{seen:?}");
    assert!(seen.contains(&Outcome::Upsert("cell".into())));
    assert!(seen.contains(&Outcome::Upsert("toggle".into())));
    // A press updates the cell; turning the toggle on notifies.
    let press = h.session.press("cell", false).unwrap();
    h.send(&press);
    let on = h.session.press("toggle", true).unwrap();
    h.send(&on);
    let (seen, fault) = h.run(Duration::from_millis(800), Duration::from_secs(60));
    assert_eq!(fault, None);
    assert!(
        seen.iter().any(|o| matches!(o, Outcome::Notify { .. })),
        "{seen:?}"
    );
    match h.session.contribution("cell") {
        Some(tuna_extension::broker::Contribution::Indicator { label, .. }) => {
            assert_eq!(label, "Hello ×1")
        }
        other => panic!("{other:?}"),
    }
    // Its switch row reports, and the answer moves the switch and the bar.
    let row = |h: &Harness, id: &str| {
        let toggle = serde_json::to_value(h.session.contribution("toggle").unwrap()).unwrap();
        let rows = toggle["Toggle"]["items"].as_array().unwrap().clone();
        rows.into_iter().find(|r| r["id"] == id).unwrap()
    };
    assert_eq!(row(&h, "loud")["checked"], false);
    assert_eq!(row(&h, "loudness")["fraction"], 0.25);
    let choose = h.session.menu_item("toggle", "loud", None).unwrap();
    h.send(&choose);
    let (_, fault) = h.run(Duration::from_millis(800), Duration::from_secs(60));
    assert_eq!(fault, None);
    assert_eq!(row(&h, "loud")["checked"], true);
    assert_eq!(row(&h, "loudness")["fraction"], 1.0);
    // Shutdown: the process exits by itself.
    h.send(&Event::Shutdown);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = h.child.try_wait().unwrap() {
            assert!(status.success(), "{status}");
            break;
        }
        assert!(Instant::now() < deadline, "did not exit on shutdown");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// G-EXTENSIONS steps the sample through these with one press each.
#[test]
fn the_tone_sample_tones_all_three_contributions_and_its_toggle_keeps_the_tone() {
    let mut h = Harness::start("Tone", &ALL);
    let settle = |h: &mut Harness| {
        let (seen, fault) = h.run(Duration::from_millis(400), Duration::from_secs(60));
        assert_eq!(fault, None, "{seen:?}");
    };
    // The tone of the indicator, the menu and the toggle, and whether the
    // toggle is on.
    let shown = |h: &Harness| {
        let drawn = |key: &str, kind: &str| {
            serde_json::to_value(h.session.contribution(key).unwrap()).unwrap()[kind].clone()
        };
        let toggle = drawn("toggle", "Toggle");
        let tones = [
            drawn("cell", "Indicator"),
            drawn("menu", "PanelMenu"),
            toggle.clone(),
        ]
        .map(|c| c["tone"].as_str().unwrap().to_owned());
        (tones, toggle["active"].as_bool().unwrap())
    };
    let all = |tone: &str| [tone; 3].map(str::to_owned);
    settle(&mut h);
    for tone in ["normal", "accent", "warning", "error", "normal"] {
        assert_eq!(shown(&h), (all(tone), false));
        if tone == "accent" {
            for on in [true, false] {
                let press = h.session.press("toggle", on).unwrap();
                h.send(&press);
                settle(&mut h);
                assert_eq!(shown(&h), (all(tone), on));
            }
        }
        let press = h.session.press("cell", false).unwrap();
        h.send(&press);
        settle(&mut h);
    }
}

#[test]
fn a_search_reaches_the_process_and_its_row_reports_back() {
    let mut h = Harness::start("Search", &ALL);
    let settle = |h: &mut Harness| h.run(Duration::from_millis(500), Duration::from_secs(60));
    let label = |h: &Harness| match h.session.contribution("cell") {
        Some(tuna_extension::broker::Contribution::Indicator { label, .. }) => label.clone(),
        other => panic!("{other:?}"),
    };
    settle(&mut h);
    assert_eq!(h.session.search("wor"), None, "no prefix, nothing sent");
    let search = h.session.search("hi Wor ld").unwrap();
    h.send(&search);
    let (seen, fault) = settle(&mut h);
    assert_eq!(fault, None);
    let rows = seen.iter().find_map(|o| match o {
        Outcome::SearchResults(rows) => Some(rows.clone()),
        _ => None,
    });
    assert_eq!(rows.expect("an answer")[0].label, "Greet wor+ld");
    let choose = h.session.activate_result("greet:1").unwrap();
    h.send(&choose);
    settle(&mut h);
    assert_eq!(label(&h), "searches=1 last=wor+ld chosen=greet");
}

#[test]
fn heartbeat_is_answered_by_a_healthy_extension() {
    let mut h = Harness::start("Hello", &ALL);
    let (_, fault) = h.run(Duration::from_millis(1500), Duration::from_millis(200));
    assert_eq!(fault, None, "a live extension keeps up with 5 pings/s");
}

#[test]
fn crash_is_seen_as_the_connection_closing() {
    let mut h = Harness::start("Crash", &[]);
    let (_, fault) = h.run(Duration::from_secs(5), Duration::from_secs(60));
    assert!(matches!(fault, Some(Fault::Exited(_))), "{fault:?}");
}

#[test]
fn hang_misses_the_heartbeat() {
    let mut h = Harness::start("Hang", &[]);
    let (_, fault) = h.run(Duration::from_secs(5), Duration::from_millis(200));
    assert_eq!(fault, Some(Fault::MissedHeartbeat));
}

#[test]
fn spoofed_identity_is_refused() {
    let mut h = Harness::start("Spoof", &ALL);
    let (_, fault) = h.run(Duration::from_secs(5), Duration::from_secs(60));
    assert_eq!(
        fault,
        Some(Fault::WrongId("org.tuna.extensions.Tailscale".into()))
    );
}

#[test]
fn undeclared_capability_is_a_violation() {
    let mut h = Harness::start("Undeclared", &[Capability::SendNotification]);
    let (_, fault) = h.run(Duration::from_secs(5), Duration::from_secs(60));
    assert_eq!(fault, Some(Fault::Undeclared(Capability::AddIndicator)));
}

#[test]
fn flood_is_cut_off() {
    let mut h = Harness::start("Flood", &[Capability::AddIndicator]);
    let (_, fault) = h.run(Duration::from_secs(5), Duration::from_secs(60));
    assert_eq!(fault, Some(Fault::Flood));
}

#[test]
fn an_orphaned_child_does_not_hold_the_connection_open() {
    let mut h = Harness::start("Orphan", &[]);
    let (_, fault) = h.run(Duration::from_secs(5), Duration::from_secs(60));
    assert!(
        matches!(fault, Some(Fault::Exited(_))),
        "the SDK hands children /dev/null, not the socket: {fault:?}"
    );
}

#[test]
fn an_oversized_frame_from_a_raw_process_is_refused() {
    // Not through the SDK (which refuses to send it): a shell script
    // writes a length prefix over the limit.
    let text = "id = \"org.tuna.test.Raw\"\nname = \"Raw\"\nexec = \"/bin/sh\"\napi = 1\n";
    let m = Manifest::parse(text, &PathBuf::from("/t/org.tuna.test.Raw.toml"), true).unwrap();
    // `exec` cannot carry arguments, so drive the same pieces by hand.
    let (ours, theirs) = UnixStream::pair().unwrap();
    let mut child = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg("printf '\\001\\000\\000\\000'")
        .stdout(std::process::Stdio::from(std::os::fd::OwnedFd::from(
            theirs,
        )))
        .spawn()
        .unwrap();
    child.wait().unwrap();
    let mut frames = FrameReader::new();
    ours.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    assert!(matches!(
        frames.read_frame(&mut &ours),
        Err(FrameError::TooLarge(_))
    ));
    drop(m);
}

/// Run a probe extension to completion: its exit code.
fn probe(id_last: &str, sandbox: &str) -> i32 {
    let id = format!("org.tuna.test.{id_last}");
    let text = format!("id = \"{id}\"\nname = \"p\"\nexec = \"{HELLO}\"\napi = 1\n{sandbox}");
    let m = Manifest::parse(&text, &PathBuf::from(format!("/t/{id}.toml")), true).unwrap();
    let Launched { mut child, .. } = launch(&m).expect("launch");
    child.wait().unwrap().code().unwrap_or(-1)
}

fn landlock_net() -> bool {
    tuna_extension::sandbox::landlock_abi() >= 4
}

/// Skip when the kernel lacks the Landlock ABI a test needs, unless
/// `TUNA_REQUIRE_LANDLOCK=1`, which makes the missing ABI a failure.
fn skip_without_landlock(have: bool, what: &str) -> bool {
    if have {
        return false;
    }
    assert!(
        std::env::var("TUNA_REQUIRE_LANDLOCK").as_deref() != Ok("1"),
        "TUNA_REQUIRE_LANDLOCK=1 but the kernel lacks {what}"
    );
    eprintln!("skipped: no {what}");
    true
}

#[test]
fn home_is_unreadable_without_fs_read_and_readable_with_it() {
    if skip_without_landlock(tuna_extension::sandbox::landlock_abi() >= 1, "Landlock") {
        return;
    }
    if std::env::var_os("HOME").is_none() {
        return;
    }
    assert_eq!(probe("ReadHome", "[sandbox]\n"), 3);
    assert_eq!(probe("ReadHome", "[sandbox]\nfs-read = [\"~/\"]\n"), 0);
}

/// Landlock does not filter `stat`, so an extension that only checks
/// whether a file exists (Power Status) needs no `fs-read` for it.
#[test]
fn a_path_can_be_checked_for_existence_without_fs_read() {
    if skip_without_landlock(tuna_extension::sandbox::landlock_abi() >= 1, "Landlock") {
        return;
    }
    if std::env::var_os("HOME").is_none() {
        return;
    }
    assert_eq!(probe("StatHome", "[sandbox]\n"), 0);
}

#[test]
fn an_extension_without_a_sandbox_table_is_not_confined() {
    if std::env::var_os("HOME").is_none() {
        return;
    }
    assert_eq!(probe("ReadHome", ""), 0);
}

#[test]
fn loopback_connect_needs_net_connect() {
    if skip_without_landlock(landlock_net(), "Landlock TCP rules (ABI 4)") {
        return;
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let id = format!("Connect{port}");
    assert_eq!(probe(&id, "[sandbox]\n"), 3);
    let allow = format!("[sandbox]\nnet-connect = [\"127.0.0.1:{port}\"]\n");
    assert_eq!(probe(&id, &allow), 0);
}

#[test]
fn a_wrapper_needs_fs_read_for_what_it_execs() {
    if skip_without_landlock(tuna_extension::sandbox::landlock_abi() >= 1, "Landlock") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let wrapper = dir.path().join("wrapper");
    write_executable(&wrapper, &format!("#!/bin/sh\nexec \"{HELLO}\"\n"));
    let bin_dir = std::path::Path::new(HELLO).parent().unwrap();
    // `Connect0` exits 3 once it runs (nothing listens on port 0), so 3
    // means the wrapper got to exec it and 126 means the exec was refused.
    let run = |sandbox: &str| {
        let id = "org.tuna.test.Connect0";
        let text = format!(
            "id = \"{id}\"\nname = \"p\"\nexec = \"{}\"\napi = 1\n{sandbox}",
            wrapper.display()
        );
        let m = Manifest::parse(&text, &PathBuf::from(format!("/t/{id}.toml")), true).unwrap();
        let Launched { mut child, .. } = launch(&m).expect("launch");
        child.wait().unwrap().code().unwrap_or(-1)
    };
    assert_eq!(run("[sandbox]\n"), 126);
    let allow = format!("[sandbox]\nfs-read = [\"{}\"]\n", bin_dir.display());
    assert_eq!(run(&allow), 3);
}

/// #3276: a script a test writes must run at once, while other threads
/// fork.
#[test]
fn a_script_just_written_runs_while_other_threads_fork() {
    use std::os::unix::process::CommandExt;
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = tempfile::tempdir().unwrap();
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    let mut child = Command::new("true");
                    // SAFETY: does nothing; forces a real fork, as `launch` does.
                    unsafe { child.pre_exec(|| Ok(())) };
                    child.status().unwrap();
                }
            });
        }
        let failed = (0..300).find_map(|n| {
            let path = dir.path().join(n.to_string());
            write_executable(&path, "#!/bin/sh\n");
            Command::new(&path).status().err()
        });
        done.store(true, Ordering::Relaxed);
        assert!(failed.is_none(), "{failed:?}");
    });
}
