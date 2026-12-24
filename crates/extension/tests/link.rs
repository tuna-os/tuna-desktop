//! The split broker (ADR 0014): a shell that goes away and comes back
//! does not restart any extension, and sees its contributions again.
//! The shell here is a connection that is dropped; the extension is a
//! real `tuna-extension-hello` process owned by the broker side.

use std::collections::BTreeSet;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use tuna_extension::broker::{Outcome, Session};
use tuna_extension::link::{
    link_reader, write_link_frame, FromShell, Hub, LinkState, ShellView, ToShell,
};
use tuna_extension::protocol::{write_frame, FrameReader};
use tuna_extension::supervisor::launch;
use tuna_extension::{Capability, Manifest};

const ID: &str = "org.tuna.extensions.Hello";

fn manifest() -> Manifest {
    let caps: Vec<String> = Capability::ALL.iter().map(|c| format!("\"{c}\"")).collect();
    let text = format!(
        "id = \"{ID}\"\nname = \"Hello\"\nexec = \"{}\"\napi = 1\ncapabilities = [{}]\nsearch-prefix = \"hi \"\n",
        env!("CARGO_BIN_EXE_tuna-extension-hello"),
        caps.join(", ")
    );
    Manifest::parse(&text, &PathBuf::from(format!("/t/{ID}.toml")), true).unwrap()
}

/// A shell connecting: the broker writes the snapshot, the shell reads it.
fn connect(hub: &Hub, view: &mut ShellView) {
    let (mut broker_end, mut shell_end) = UnixStream::pair().unwrap();
    for frame in hub.snapshot() {
        write_link_frame(&mut broker_end, &frame).unwrap();
    }
    drop(broker_end);
    let mut reader = link_reader();
    while let Ok(Some(frame)) = reader.read_frame(&mut shell_end) {
        view.apply(serde_json::from_slice::<ToShell>(&frame).unwrap());
    }
}

#[test]
fn extension_outlives_the_shell_and_contributions_reappear() {
    let m = manifest();
    let mut launched = launch(&m).unwrap();
    launched
        .socket
        .set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    let pid = launched.child.id();
    let mut hub = Hub::new();
    hub.insert(
        Session::new(&m, &BTreeSet::new(), Instant::now()),
        launched.sandbox,
    );
    let mut frames = FrameReader::new();

    // The broker pumps the extension until it has drawn its toggle.
    let deadline = Instant::now() + Duration::from_secs(5);
    while hub
        .session_mut(ID)
        .unwrap()
        .contribution("toggle")
        .is_none()
    {
        assert!(Instant::now() < deadline, "no toggle drawn");
        if let Ok(Some(frame)) = frames.read_frame(&mut launched.socket) {
            if let Outcome::Welcome(e) = hub
                .session_mut(ID)
                .unwrap()
                .handle_frame(&frame, Instant::now())
                .unwrap()
            {
                write_frame(&mut launched.socket, &e).unwrap();
            }
        }
    }

    // First shell: sees the contributions, then is killed.
    let mut shell = ShellView::new();
    connect(&hub, &mut shell);
    assert_eq!(shell.state(), LinkState::Connected);
    assert!(shell
        .shown()
        .iter()
        .any(|(_, k, s)| *k == "toggle" && s.sensitive));
    shell.lost(Instant::now());
    assert!(shell.shown().iter().all(|(_, _, s)| !s.sensitive));

    // The extension was not touched.
    assert_eq!(launched.child.id(), pid);
    assert!(
        launched.child.try_wait().unwrap().is_none(),
        "extension died with the shell"
    );

    // The restarted shell gets the same contributions again.
    connect(&hub, &mut shell);
    assert_eq!(shell.state(), LinkState::Connected);
    assert!(shell
        .shown()
        .iter()
        .any(|(_, k, s)| *k == "toggle" && s.sensitive));

    // And a press flows back through the broker to the same process.
    let (id, event) = hub
        .route(&FromShell::Press {
            extension: ID.into(),
            key: "cell".into(),
            active: false,
        })
        .expect("routed");
    assert_eq!(id, ID);
    write_frame(&mut launched.socket, &event).unwrap();
    assert!(launched.child.try_wait().unwrap().is_none());
    assert_eq!(launched.child.id(), pid);

    // A request for a row nobody drew goes nowhere.
    assert!(hub
        .route(&FromShell::MenuItem {
            extension: ID.into(),
            key: "toggle".into(),
            item: "no-such-row".into(),
            value: None,
        })
        .is_none());

    let _ = launched.child.kill();
    let _ = launched.child.wait();
}
