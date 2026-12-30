//! Control-channel tests over real Unix sockets (001 R4/R6, ADR 0002).

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::Duration;

use tuna_compositor::control::{
    ControlConn, ControlError, ControlHub, ControlServer, Emitted, Handled, Session,
};
use tuna_compositor::state::{system_millis, StateModel, TokenStore, WindowUpdate, MAX_CHANGE_LOG};
use tuna_compositor::SEAT_NAME;
use tuna_shell_control::{
    decode_frame, encode_frame, ActivationToken, CommandKind, CommandStatus, DecodeError,
    ErrorKind, Message, OutputInfo, ProtocolVersion, StateOp, CURRENT_VERSION,
};

const TIMEOUT: Duration = Duration::from_secs(5);

/// Server end (nonblocking [`ControlConn`]) plus a blocking client stream.
fn pair() -> (ControlConn, UnixStream) {
    let (server, client) = UnixStream::pair().unwrap();
    client
        .set_read_timeout(Some(TIMEOUT))
        .and(client.set_write_timeout(Some(TIMEOUT)))
        .unwrap();
    let conn = ControlConn::new(server).unwrap();
    (conn, client)
}

fn client_write(client: &mut UnixStream, msg: &Message) {
    client.write_all(&encode_frame(msg)).unwrap();
    client.flush().unwrap();
}

fn client_read(client: &mut UnixStream) -> Message {
    let mut prefix = [0u8; 4];
    client.read_exact(&mut prefix).unwrap();
    let len = u32::from_le_bytes(prefix) as usize;
    let mut body = vec![0u8; len];
    client.read_exact(&mut body).unwrap();
    let mut frame = prefix.to_vec();
    frame.extend_from_slice(&body);
    match decode_frame(&frame).unwrap() {
        // Every greeted peer gets it; tests/control_features.rs covers it.
        Message::Features { .. } => client_read(client),
        message => message,
    }
}

fn hello_current() -> Message {
    Message::Hello {
        version: CURRENT_VERSION,
    }
}

/// Drive a full handshake; returns the session and the model's revision.
fn handshake(conn: ControlConn, client: &mut UnixStream, model: &StateModel) -> Session<'static> {
    client_write(client, &hello_current());
    Session::handshake(conn, model).unwrap()
}

#[test]
fn hello_accept_replies_version_and_snapshot() {
    let model = StateModel::new();
    let (conn, mut client) = pair();
    let session = handshake(conn, &mut client, &model);

    let Message::Hello { version } = client_read(&mut client) else {
        panic!("expected Hello reply");
    };
    assert_eq!(version, CURRENT_VERSION);
    let Message::Snapshot {
        revision,
        windows,
        workspaces,
        locked,
    } = client_read(&mut client)
    else {
        panic!("expected Snapshot after Hello");
    };
    assert_eq!(revision, 0);
    assert!(windows.is_empty());
    assert!(!locked);
    // Workspace 0 is always registered and active on an empty model.
    assert_eq!(workspaces.len(), 1);
    assert_eq!(workspaces[0].id, 0);
    assert!(workspaces[0].active);
    assert_eq!(session.last_revision(), 0);
}

#[test]
fn control_server_accepts_over_a_bound_socket() {
    let dir = private_tempdir();
    let path = dir.path().join("control.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let server = ControlServer::new(listener).unwrap();

    let mut client = UnixStream::connect(&path).unwrap();
    client
        .set_read_timeout(Some(TIMEOUT))
        .and(client.set_write_timeout(Some(TIMEOUT)))
        .unwrap();

    let conn = server.accept().unwrap();
    let model = StateModel::new();
    let _session = handshake(conn, &mut client, &model);

    let Message::Hello { version } = client_read(&mut client) else {
        panic!("expected Hello reply via accepted conn");
    };
    assert_eq!(version, CURRENT_VERSION);
}

#[test]
fn stale_major_is_rejected_with_typed_error_and_drop() {
    let model = StateModel::new();
    let (conn, mut client) = pair();
    client_write(
        &mut client,
        &Message::Hello {
            version: ProtocolVersion::new(99, 0),
        },
    );
    let err = Session::handshake(conn, &model).unwrap_err();
    assert!(
        matches!(
            err,
            ControlError::Decode(DecodeError::IncompatibleVersion { .. })
        ),
        "unexpected: {err:?}"
    );
    // Typed error first, then the drop (handshake owns the conn, so its
    // Err path already closed the server side).
    let Message::Error { kind, .. } = client_read(&mut client) else {
        panic!("expected typed Error for stale major");
    };
    assert_eq!(kind, ErrorKind::IncompatibleVersion);
    let mut one = [0u8; 1];
    assert_eq!(client.read(&mut one).unwrap(), 0);
}

#[test]
fn snapshot_then_changes_flow() {
    let mut model = StateModel::new();
    let (conn, mut client) = pair();
    client_write(&mut client, &hello_current());
    let mut session = Session::handshake(conn, &model).unwrap();
    // Drain handshake frames: Hello + empty snapshot at rev 0.
    assert!(matches!(client_read(&mut client), Message::Hello { .. }));
    let Message::Snapshot { revision, .. } = client_read(&mut client) else {
        panic!("expected initial snapshot");
    };
    assert_eq!(revision, 0);

    let id = model.insert("term", None, 1);
    let emitted = session.emit_deltas(&model).unwrap();
    assert_eq!(
        emitted,
        Emitted::Changes {
            from: 0,
            to: 1,
            ops: 1
        }
    );
    let Message::Changes {
        from_revision,
        to_revision,
        ops,
    } = client_read(&mut client)
    else {
        panic!("expected Changes after insert");
    };
    assert_eq!((from_revision, to_revision), (0, 1));
    assert_eq!(ops.len(), 1);
    assert!(
        matches!(
            &ops[0],
            StateOp::WindowOpened(w) if w.id == id && w.title == "term" && w.workspace == 1
        ),
        "unexpected ops: {ops:?}"
    );

    assert!(model.set_focused(Some(id)));
    let emitted = session.emit_deltas(&model).unwrap();
    assert_eq!(
        emitted,
        Emitted::Changes {
            from: 1,
            to: 2,
            ops: 1
        }
    );
    let Message::Changes { ops, .. } = client_read(&mut client) else {
        panic!("expected Changes after focus");
    };
    assert_eq!(ops, vec![StateOp::WindowFocused { id }]);
    assert_eq!(session.last_revision(), 2);
}

#[test]
fn unknown_message_kind_gets_typed_error() {
    let mut model = StateModel::new();
    let (conn, mut client) = pair();
    let mut session = handshake(conn, &mut client, &model);
    assert!(matches!(client_read(&mut client), Message::Hello { .. }));
    assert!(matches!(client_read(&mut client), Message::Snapshot { .. }));

    // The shell must never send compositor-to-shell messages.
    client_write(
        &mut client,
        &Message::CommandResult {
            id: 1,
            status: CommandStatus::Applied,
        },
    );
    let handled = session.handle_next(&mut model).unwrap();
    assert_eq!(
        handled,
        Handled::ErrorSent {
            kind: ErrorKind::UnknownCommand
        }
    );
    let Message::Error { kind, message } = client_read(&mut client) else {
        panic!("expected typed Error for unknown kind");
    };
    assert_eq!(kind, ErrorKind::UnknownCommand);
    assert!(!message.is_empty());
}

#[test]
fn oversize_frame_gets_typed_error_and_drop() {
    use tuna_shell_control::MAX_FRAME_BYTES;
    let mut model = StateModel::new();
    let (conn, mut client) = pair();
    let mut session = handshake(conn, &mut client, &model);
    assert!(matches!(client_read(&mut client), Message::Hello { .. }));
    assert!(matches!(client_read(&mut client), Message::Snapshot { .. }));

    // Length prefix alone exceeds the 1 MiB cap; no body follows.
    let evil = (MAX_FRAME_BYTES as u32 + 1).to_le_bytes();
    client.write_all(&evil).unwrap();
    client.flush().unwrap();

    let err = session.handle_next(&mut model).unwrap_err();
    assert!(
        matches!(err, ControlError::Decode(DecodeError::Oversize { .. })),
        "unexpected: {err:?}"
    );
    let Message::Error { kind, .. } = client_read(&mut client) else {
        panic!("expected typed Error for oversize frame");
    };
    assert_eq!(kind, ErrorKind::OversizeFrame);
    drop(session);
    let mut one = [0u8; 1];
    assert_eq!(client.read(&mut one).unwrap(), 0);
}

#[test]
fn revision_gap_triggers_resnapshot() {
    let mut model = StateModel::new();
    let (conn, mut client) = pair();
    client_write(&mut client, &hello_current());
    let mut session = Session::handshake(conn, &model).unwrap();
    assert!(matches!(client_read(&mut client), Message::Hello { .. }));
    assert!(matches!(client_read(&mut client), Message::Snapshot { .. }));

    // Push the change log past its cap so revision 0 is unrecoverable.
    for i in 0..(MAX_CHANGE_LOG as u64 + 10) {
        model.insert(&format!("w{i}"), None, 1);
    }
    let current = model.revision();
    assert!(model.changes_since(0).is_err());

    let emitted = session.emit_deltas(&model).unwrap();
    assert_eq!(emitted, Emitted::Snapshot { revision: current });
    let Message::Snapshot {
        revision, windows, ..
    } = client_read(&mut client)
    else {
        panic!("expected resnapshot on revision gap");
    };
    assert_eq!(revision, current);
    assert_eq!(windows.len() as u64, current);
    assert_eq!(session.last_revision(), current);
}

#[test]
fn activation_token_denied_by_default() {
    let mut model = StateModel::new();
    let id = model.insert("term", None, 1);
    let (conn, mut client) = pair();
    let mut session = handshake(conn, &mut client, &model);
    assert!(matches!(client_read(&mut client), Message::Hello { .. }));
    assert!(matches!(client_read(&mut client), Message::Snapshot { .. }));

    client_write(
        &mut client,
        &Message::Command {
            id: 7,
            kind: CommandKind::ActivateWindow {
                window: id,
                token: ActivationToken::new("forged".to_owned()),
            },
        },
    );
    let handled = session.handle_next(&mut model).unwrap();
    assert_eq!(
        handled,
        Handled::CommandResult {
            id: 7,
            applied: false
        }
    );
    let Message::CommandResult { id, status } = client_read(&mut client) else {
        panic!("expected CommandResult for activation");
    };
    assert_eq!(id, 7);
    let CommandStatus::Denied { reason } = status else {
        panic!("fail-closed default must deny, got {status:?}");
    };
    assert!(!reason.is_empty());
    assert_eq!(model.focused(), None);
}

#[test]
fn activation_token_live_store_allows_once_then_denies_replay() {
    let mut model = StateModel::new();
    let id = model.insert("term", None, 1);
    let store = std::rc::Rc::new(TokenStore::new());
    // Live minter/validator use the system clock, so issue fresh.
    let raw = store.issue("activate", "seat0", None, system_millis());

    // The session validates through the live store (one-use, seat-bound).
    let (conn, mut client) = pair();
    client_write(&mut client, &hello_current());
    let validate = store.clone().validator("seat0".to_owned());
    let validator = move |token: &ActivationToken, app_id: Option<&str>| validate(&token.0, app_id);
    let minter = std::rc::Rc::new(store.clone().minter("seat0".to_owned()));
    let mut session = Session::handshake_with(
        conn,
        &model,
        validator,
        minter,
        std::rc::Rc::new(std::cell::Cell::new(false)),
        std::rc::Rc::new(std::cell::Cell::new(false)),
    )
    .unwrap();
    assert!(matches!(client_read(&mut client), Message::Hello { .. }));
    assert!(matches!(client_read(&mut client), Message::Snapshot { .. }));

    // First presentation applies and focuses the window.
    client_write(
        &mut client,
        &Message::Command {
            id: 1,
            kind: CommandKind::ActivateWindow {
                window: id,
                token: ActivationToken::new(raw.clone()),
            },
        },
    );
    let handled = session.handle_next(&mut model).unwrap();
    assert_eq!(
        handled,
        Handled::CommandResult {
            id: 1,
            applied: true
        }
    );
    let Message::CommandResult { id: back, status } = client_read(&mut client) else {
        panic!("expected CommandResult for activation");
    };
    assert_eq!(back, 1);
    assert_eq!(status, CommandStatus::Applied);
    assert_eq!(model.focused(), Some(id));

    // Replay of the same token is denied; focus is untouched.
    client_write(
        &mut client,
        &Message::Command {
            id: 2,
            kind: CommandKind::ActivateWindow {
                window: id,
                token: ActivationToken::new(raw),
            },
        },
    );
    let handled = session.handle_next(&mut model).unwrap();
    assert_eq!(
        handled,
        Handled::CommandResult {
            id: 2,
            applied: false
        }
    );
    let Message::CommandResult { status, .. } = client_read(&mut client) else {
        panic!("expected CommandResult for replay");
    };
    assert!(matches!(status, CommandStatus::Denied { .. }));
    assert_eq!(model.focused(), Some(id));
}

/// meta_window_activate switches to the window's workspace. Without that
/// the focus is stranded on a hidden window and the compositor's next tick
/// hands it back to the active workspace (#2840).
#[test]
fn activation_switches_to_the_window_workspace() {
    let mut model = StateModel::new();
    let away = model.insert("away", None, 0);
    let sticky = model.insert("sticky", None, 0);
    model.update(
        sticky,
        WindowUpdate {
            on_all_workspaces: Some(true),
            ..WindowUpdate::default()
        },
    );
    model.insert("here", None, 1);
    assert!(model.set_active_workspace(1));

    let store = std::rc::Rc::new(TokenStore::new());
    let (conn, mut client) = pair();
    client_write(&mut client, &hello_current());
    let validate = store.clone().validator("seat0".to_owned());
    let mut session = Session::handshake_with(
        conn,
        &model,
        move |token: &ActivationToken, app_id: Option<&str>| validate(&token.0, app_id),
        std::rc::Rc::new(store.clone().minter("seat0".to_owned())),
        std::rc::Rc::new(std::cell::Cell::new(false)),
        std::rc::Rc::new(std::cell::Cell::new(false)),
    )
    .unwrap();
    let mut activate = |model: &mut StateModel, request: u64, window: u64| {
        let token = store.issue("activate", "seat0", None, system_millis());
        client_write(
            &mut client,
            &Message::Command {
                id: request,
                kind: CommandKind::ActivateWindow {
                    window,
                    token: ActivationToken::new(token),
                },
            },
        );
        assert_eq!(
            session.handle_next(model).unwrap(),
            Handled::CommandResult {
                id: request,
                applied: true
            }
        );
    };

    // A window shown on every workspace is already here.
    activate(&mut model, 1, sticky);
    assert_eq!(model.active_workspace(), 1);
    assert_eq!(model.focused(), Some(sticky));

    activate(&mut model, 2, away);
    assert_eq!(model.active_workspace(), 0);
    assert_eq!(model.focused(), Some(away));
}

#[test]
fn focus_workspace_and_toggle_overview() {
    let mut model = StateModel::new();
    let _ = model.insert("term", None, 1);
    let (conn, mut client) = pair();
    let mut session = handshake(conn, &mut client, &model);
    assert!(matches!(client_read(&mut client), Message::Hello { .. }));
    assert!(matches!(client_read(&mut client), Message::Snapshot { .. }));

    for (id, kind, applied) in [
        (11u64, CommandKind::FocusWorkspace { workspace: 1 }, true),
        // Dynamic workspaces: unknown ids switch (registering if new).
        (12u64, CommandKind::FocusWorkspace { workspace: 999 }, true),
        (13u64, CommandKind::ToggleOverview, true),
        (
            14u64,
            CommandKind::FocusWorkspace {
                workspace: u64::MAX,
            },
            false,
        ),
    ] {
        client_write(&mut client, &Message::Command { id, kind });
        let handled = session.handle_next(&mut model).unwrap();
        assert_eq!(handled, Handled::CommandResult { id, applied });
        let Message::CommandResult { id: back, status } = client_read(&mut client) else {
            panic!("expected CommandResult");
        };
        assert_eq!(back, id);
        assert_eq!(status == CommandStatus::Applied, applied);
    }
    assert_eq!(model.active_workspace(), 999);
}

#[test]
fn focus_workspace_announces_active_and_resnapshots() {
    let mut model = StateModel::new();
    let _ = model.insert("term", None, 0);
    let (conn, mut client) = pair();
    let mut session = handshake(conn, &mut client, &model);
    assert!(matches!(client_read(&mut client), Message::Hello { .. }));
    assert!(matches!(client_read(&mut client), Message::Snapshot { .. }));

    client_write(
        &mut client,
        &Message::Command {
            id: 1,
            kind: CommandKind::FocusWorkspace { workspace: 1 },
        },
    );
    assert_eq!(
        session.handle_next(&mut model).unwrap(),
        Handled::CommandResult {
            id: 1,
            applied: true
        }
    );
    assert!(matches!(
        client_read(&mut client),
        Message::CommandResult { .. }
    ));
    // The switch streams as a single active-exclusive delta op.
    let emitted = session.emit_deltas(&model).unwrap();
    assert!(matches!(emitted, Emitted::Changes { .. }));
    let Message::Changes { ops, .. } = client_read(&mut client) else {
        panic!("expected Changes after FocusWorkspace");
    };
    assert!(
        ops.iter().any(|op| matches!(
            op,
            StateOp::WorkspaceChanged(w) if w.id == 1 && w.active
        )),
        "unexpected ops: {ops:?}"
    );

    // A fresh handshake snapshots the moved active flag.
    let (conn2, mut client2) = pair();
    let _ = handshake(conn2, &mut client2, &model);
    assert!(matches!(client_read(&mut client2), Message::Hello { .. }));
    let Message::Snapshot { workspaces, .. } = client_read(&mut client2) else {
        panic!("expected Snapshot on re-handshake");
    };
    let (zero, one) = (
        workspaces.iter().find(|w| w.id == 0).unwrap(),
        workspaces.iter().find(|w| w.id == 1).unwrap(),
    );
    assert!(!zero.active);
    assert!(one.active);
}

/// Blocking raw client against a bound hub (lock.rs style).
fn hub_client(path: &std::path::Path) -> UnixStream {
    let client = UnixStream::connect(path).unwrap();
    client
        .set_read_timeout(Some(TIMEOUT))
        .and(client.set_write_timeout(Some(TIMEOUT)))
        .unwrap();
    client
}

fn two_output_inventory() -> Vec<OutputInfo> {
    vec![
        OutputInfo {
            name: "left".to_owned(),
            width: 1280,
            height: 800,
            primary: true,
        },
        OutputInfo {
            name: "right".to_owned(),
            width: 1920,
            height: 1080,
            primary: false,
        },
    ]
}

/// Handshake one raw client through the hub, leaving it holding its
/// snapshot plus the handshake overview intent (see lock.rs).
fn hub_handshake(hub: &mut ControlHub, model: &mut StateModel, client: &mut UnixStream) {
    hub.poll(model);
    client_write(client, &hello_current());
    hub.poll(model);
    assert!(matches!(client_read(client), Message::Hello { .. }));
    assert!(matches!(client_read(client), Message::Snapshot { .. }));
    assert!(matches!(client_read(client), Message::Overview { .. }));
}

#[test]
fn hub_broadcasts_changed_outputs_then_stays_quiet() {
    let dir = private_tempdir();
    let path = dir.path().join("control.sock");
    let mut hub =
        ControlHub::bind(path.clone(), std::rc::Rc::new(TokenStore::new()), SEAT_NAME).unwrap();
    let mut model = StateModel::new();

    let mut client = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut client);

    // The runtime refreshes the inventory every tick; the hub emits
    // exactly one frame for the change.
    let inventory = two_output_inventory();
    hub.set_outputs(inventory.clone());
    hub.poll(&mut model);
    let Message::Outputs { outputs } = client_read(&mut client) else {
        panic!("expected Outputs broadcast after set_outputs");
    };
    assert_eq!(outputs, inventory);

    // Steady state sends nothing: the unchanged inventory costs one
    // short comparison, no frame.
    client.set_nonblocking(true).unwrap();
    let mut prefix = [0u8; 4];
    match client.read_exact(&mut prefix) {
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
        other => panic!("expected no further frame, got {other:?}"),
    }
    hub.poll(&mut model);
    match client.read_exact(&mut prefix) {
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
        other => panic!("steady poll must stay quiet, got {other:?}"),
    }
}

#[test]
fn hub_newcomer_handshake_receives_non_empty_inventory() {
    let dir = private_tempdir();
    let path = dir.path().join("control.sock");
    let mut hub =
        ControlHub::bind(path.clone(), std::rc::Rc::new(TokenStore::new()), SEAT_NAME).unwrap();
    let mut model = StateModel::new();

    // The inventory lands before the shell connects: the handshake
    // must still carry it, so a restarting shell never paints from a
    // stale empty list. An empty inventory is never sent.
    let inventory = two_output_inventory();
    hub.set_outputs(inventory.clone());

    let mut client = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut client);
    let Message::Outputs { outputs } = client_read(&mut client) else {
        panic!("newcomer must receive the inventory right after the handshake");
    };
    assert_eq!(outputs, inventory);
}

/// Mutter's seat touch-mode picks the unlock dialog's hint (#502): the
/// hub sends a change once, stays quiet while it holds, gives a newcomer
/// the current value with its handshake, and never sends it to a peer
/// older than 0.46.
#[test]
fn hub_broadcasts_seat_touch_mode_changes_and_hands_newcomers_the_value() {
    let dir = private_tempdir();
    let path = dir.path().join("control.sock");
    let mut hub =
        ControlHub::bind(path.clone(), std::rc::Rc::new(TokenStore::new()), SEAT_NAME).unwrap();
    let mut model = StateModel::new();
    let mut client = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut client);

    hub.set_seat_touch_mode(true);
    hub.poll(&mut model);
    assert_eq!(
        client_read(&mut client),
        Message::SeatTouchMode { touch_mode: true }
    );
    hub.set_seat_touch_mode(true);
    hub.poll(&mut model);
    client.set_nonblocking(true).unwrap();
    let mut prefix = [0u8; 4];
    match client.read_exact(&mut prefix) {
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
        other => panic!("an unchanged touch-mode must stay quiet, got {other:?}"),
    }
    client.set_nonblocking(false).unwrap();

    let mut newcomer = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut newcomer);
    assert_eq!(
        client_read(&mut newcomer),
        Message::SeatTouchMode { touch_mode: true }
    );

    hub.set_seat_touch_mode(false);
    hub.poll(&mut model);
    for client in [&mut client, &mut newcomer] {
        assert_eq!(
            client_read(client),
            Message::SeatTouchMode { touch_mode: false }
        );
    }

    let (conn, mut old) = pair();
    client_write(
        &mut old,
        &Message::Hello {
            version: ProtocolVersion::new(CURRENT_VERSION.major, 45),
        },
    );
    let mut session = Session::handshake(conn, &StateModel::new()).unwrap();
    assert!(matches!(client_read(&mut old), Message::Hello { .. }));
    assert!(matches!(client_read(&mut old), Message::Snapshot { .. }));
    session.send_seat_touch_mode(true).unwrap();
    session.send_overview(true).unwrap();
    assert_eq!(client_read(&mut old), Message::Overview { open: true });
}

/// Whether the lock screen is shown (the curtain landed) decides when the
/// shell reports the screen saver active: the hub sends a change once,
/// stays quiet while it holds, gives a newcomer the value while shown,
/// and never sends it to a peer older than 0.51.
#[test]
fn hub_broadcasts_lock_screen_shown_and_hands_newcomers_the_value() {
    let dir = private_tempdir();
    let path = dir.path().join("control.sock");
    let mut hub =
        ControlHub::bind(path.clone(), std::rc::Rc::new(TokenStore::new()), SEAT_NAME).unwrap();
    let mut model = StateModel::new();
    let mut client = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut client);

    hub.set_lock_screen_shown(true);
    hub.poll(&mut model);
    assert_eq!(
        client_read(&mut client),
        Message::LockScreenShown { shown: true }
    );
    hub.set_lock_screen_shown(true);
    hub.poll(&mut model);
    client.set_nonblocking(true).unwrap();
    let mut prefix = [0u8; 4];
    match client.read_exact(&mut prefix) {
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
        other => panic!("an unchanged lock screen must stay quiet, got {other:?}"),
    }
    client.set_nonblocking(false).unwrap();

    let mut newcomer = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut newcomer);
    assert_eq!(
        client_read(&mut newcomer),
        Message::LockScreenShown { shown: true }
    );

    hub.set_lock_screen_shown(false);
    hub.poll(&mut model);
    for client in [&mut client, &mut newcomer] {
        assert_eq!(
            client_read(client),
            Message::LockScreenShown { shown: false }
        );
    }

    let (conn, mut old) = pair();
    client_write(
        &mut old,
        &Message::Hello {
            version: ProtocolVersion::new(CURRENT_VERSION.major, 50),
        },
    );
    let mut session = Session::handshake(conn, &StateModel::new()).unwrap();
    assert!(matches!(client_read(&mut old), Message::Hello { .. }));
    assert!(matches!(client_read(&mut old), Message::Snapshot { .. }));
    session.send_lock_screen_shown(true).unwrap();
    session.send_overview(true).unwrap();
    assert_eq!(client_read(&mut old), Message::Overview { open: true });
}

/// Mutter's attention flags reach the shell (`WindowAttention`, gnome-shell's
/// "“%s” is ready"): each change once, a window that left the set as both
/// off, nothing while they hold, every flagged window in a newcomer's
/// handshake, and nothing to a peer older than 0.64.
#[test]
fn hub_broadcasts_window_attention_changes_and_hands_newcomers_the_flagged() {
    use std::collections::BTreeMap;
    let dir = private_tempdir();
    let path = dir.path().join("control.sock");
    let mut hub =
        ControlHub::bind(path.clone(), std::rc::Rc::new(TokenStore::new()), SEAT_NAME).unwrap();
    let mut model = StateModel::new();
    let mut client = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut client);
    let attention = |window, demands_attention, urgent| Message::WindowAttention {
        window,
        demands_attention,
        urgent,
    };

    hub.set_window_attention(BTreeMap::from([(4, (true, false))]));
    hub.poll(&mut model);
    assert_eq!(client_read(&mut client), attention(4, true, false));
    hub.set_window_attention(BTreeMap::from([(4, (true, false))]));
    hub.poll(&mut model);
    client.set_nonblocking(true).unwrap();
    let mut prefix = [0u8; 4];
    match client.read_exact(&mut prefix) {
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
        other => panic!("unchanged flags must stay quiet, got {other:?}"),
    }
    client.set_nonblocking(false).unwrap();

    hub.set_window_attention(BTreeMap::from([(4, (true, false)), (9, (false, true))]));
    let mut newcomer = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut newcomer);
    assert_eq!(client_read(&mut newcomer), attention(4, true, false));
    assert_eq!(client_read(&mut newcomer), attention(9, false, true));
    hub.poll(&mut model);
    assert_eq!(client_read(&mut client), attention(9, false, true));

    // Focus cleared window 4.
    hub.set_window_attention(BTreeMap::from([(9, (false, true))]));
    hub.poll(&mut model);
    for client in [&mut client, &mut newcomer] {
        assert_eq!(client_read(client), attention(4, false, false));
    }

    let (conn, mut old) = pair();
    client_write(
        &mut old,
        &Message::Hello {
            version: ProtocolVersion::new(CURRENT_VERSION.major, 63),
        },
    );
    let mut session = Session::handshake(conn, &StateModel::new()).unwrap();
    assert!(matches!(client_read(&mut old), Message::Hello { .. }));
    assert!(matches!(client_read(&mut old), Message::Snapshot { .. }));
    session.send_window_attention(4, (true, false)).unwrap();
    session.send_overview(true).unwrap();
    assert_eq!(client_read(&mut old), Message::Overview { open: true });
}

/// Temp dir with owner-only permissions: the control socket refuses to
/// bind anywhere less private (#30).
fn private_tempdir() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

#[test]
fn screenshot_pointer_command_rejects_negative_local_coordinates() {
    let mut model = StateModel::new();
    let (conn, mut client) = pair();
    let mut session = handshake(conn, &mut client, &model);
    let _ = client_read(&mut client);
    let _ = client_read(&mut client);
    for (id, x, y, valid) in [(1, 475, 399, true), (2, -1, 0, false), (3, 0, -1, false)] {
        client_write(
            &mut client,
            &Message::Command {
                id,
                kind: CommandKind::MoveScreenshotPointer { x, y },
            },
        );
        assert!(matches!(session.handle_next(&mut model).unwrap(),
            Handled::CommandResult { applied, .. } if applied == valid));
        let Message::CommandResult {
            id: reply_id,
            status,
        } = client_read(&mut client)
        else {
            panic!("expected command result");
        };
        assert_eq!(reply_id, id);
        assert_eq!(matches!(status, CommandStatus::Applied), valid);
    }
}

#[test]
fn native_owner_inventory_is_minor_gated_and_empty_revocation_is_real_wire() {
    let owner = tuna_output::NativeOutputInfo {
        name: "eDP-1".into(),
        drm_device: libc::makedev(226, 0),
        connector_id: 39,
        connector_sysfs: "/sys/devices/drm/card0/card0-eDP-1".into(),
        connector_device: 1,
        connector_inode: 2,
    };
    for minor in [35, 36, 37] {
        let (conn, mut client) = pair();
        client_write(
            &mut client,
            &Message::Hello {
                version: ProtocolVersion::new(CURRENT_VERSION.major, minor),
            },
        );
        let mut session = Session::handshake(conn, &StateModel::new()).unwrap();
        assert!(matches!(client_read(&mut client), Message::Hello { .. }));
        assert!(matches!(client_read(&mut client), Message::Snapshot { .. }));
        session
            .send_native_outputs(std::slice::from_ref(&owner))
            .unwrap();
        session.send_native_outputs(&[]).unwrap();
        session.send_overview(true).unwrap();
        if minor >= 37 {
            assert_eq!(
                client_read(&mut client),
                Message::NativeOutputInventory {
                    outputs: vec![owner.clone()]
                }
            );
            assert_eq!(
                client_read(&mut client),
                Message::NativeOutputInventory { outputs: vec![] }
            );
        }
        assert_eq!(client_read(&mut client), Message::Overview { open: true });
    }
}

#[test]
fn pending_accelerator_press_and_release_are_cancelled_before_locked_poll() {
    use tuna_shell_control::MODE_NORMAL;
    let dir = private_tempdir();
    let path = dir.path().join("control.sock");
    let mut hub =
        ControlHub::bind(path.clone(), std::rc::Rc::new(TokenStore::new()), SEAT_NAME).unwrap();
    let mut model = StateModel::new();
    let window = model.insert("private-window", None, 1);
    let mut client = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut client);
    hub.queue_accelerator(13, 5000, MODE_NORMAL);
    hub.queue_accelerator_deactivated(13, 5001, MODE_NORMAL);
    hub.cancel_pending_accelerators();
    hub.set_locked(true);
    hub.poll(&mut model);
    let Message::Snapshot {
        locked, windows, ..
    } = client_read(&mut client)
    else {
        panic!("lock transition must send the privacy snapshot");
    };
    assert!(locked);
    assert!(
        windows.is_empty(),
        "locked snapshot cannot disclose window metadata"
    );
    client.set_nonblocking(true).unwrap();
    let mut prefix = [0u8; 4];
    assert_eq!(
        client.read_exact(&mut prefix).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    // Unlock cannot resurrect a queued pre-lock event either.
    hub.set_locked(false);
    hub.poll(&mut model);
    client.set_nonblocking(false).unwrap();
    let Message::Snapshot {
        locked, windows, ..
    } = client_read(&mut client)
    else {
        panic!("unlock transition must send a fresh snapshot");
    };
    assert!(!locked);
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].id, window);
    client.set_nonblocking(true).unwrap();
    assert_eq!(
        client.read_exact(&mut prefix).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn actual_lock_command_cancels_pending_accelerators_before_broadcast() {
    use tuna_shell_control::MODE_NORMAL;
    let dir = private_tempdir();
    let path = dir.path().join("control.sock");
    let mut hub =
        ControlHub::bind(path.clone(), std::rc::Rc::new(TokenStore::new()), SEAT_NAME).unwrap();
    let mut model = StateModel::new();
    let mut client = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut client);
    hub.queue_accelerator(13, 5000, MODE_NORMAL);
    hub.queue_accelerator_deactivated(13, 5001, MODE_NORMAL);
    client_write(
        &mut client,
        &Message::Command {
            id: 23,
            kind: CommandKind::Lock,
        },
    );
    hub.poll(&mut model);
    assert_eq!(
        client_read(&mut client),
        Message::CommandResult {
            id: 23,
            status: CommandStatus::Applied,
        }
    );
    // Drive the next privacy snapshot as the runtime does, without explicitly
    // cancelling events. Neither this poll nor the Lock poll may send an event.
    hub.poll(&mut model);
    assert!(matches!(
        client_read(&mut client),
        Message::Snapshot { locked: true, .. }
    ));
    client.set_nonblocking(true).unwrap();
    let mut prefix = [0u8; 4];
    assert_eq!(
        client.read_exact(&mut prefix).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

/// The shell forgets its old grabs when new ones are acknowledged, so a key
/// pressed under the old ones has to reach it before that answer, once.
#[test]
fn a_press_under_the_old_grabs_is_sent_before_new_ones_are_acknowledged() {
    use tuna_shell_control::MODE_NORMAL;
    let dir = private_tempdir();
    let path = dir.path().join("control.sock");
    let mut hub =
        ControlHub::bind(path.clone(), std::rc::Rc::new(TokenStore::new()), SEAT_NAME).unwrap();
    let mut model = StateModel::new();
    let mut client = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut client);
    for (id, kind) in [
        (24, CommandKind::SetAcceleratorGrabs { grabs: vec![] }),
        (
            25,
            CommandKind::SetAccelerators {
                accelerators: vec![],
            },
        ),
    ] {
        // The key and the command arrive in the same round.
        hub.queue_accelerator(13, 5000, MODE_NORMAL);
        hub.queue_accelerator_deactivated(13, 5001, MODE_NORMAL);
        client_write(&mut client, &Message::Command { id, kind });
        hub.poll(&mut model);
        assert_eq!(
            client_read(&mut client),
            Message::AcceleratorActivated {
                action: 13,
                time: 5000,
                mode: MODE_NORMAL,
            }
        );
        assert_eq!(
            client_read(&mut client),
            Message::AcceleratorDeactivated {
                action: 13,
                time: 5001,
                mode: MODE_NORMAL,
            }
        );
        assert_eq!(
            client_read(&mut client),
            Message::CommandResult {
                id,
                status: CommandStatus::Applied,
            }
        );
        client.set_nonblocking(true).unwrap();
        assert_eq!(
            client.read_exact(&mut [0u8; 4]).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        client.set_nonblocking(false).unwrap();
    }
}

#[test]
fn accelerator_release_and_typed_grabs_require_minor38() {
    use tuna_shell_control::MODE_NORMAL;
    for minor in [36, 37, 38] {
        let mut model = StateModel::new();
        let (conn, mut client) = pair();
        client_write(
            &mut client,
            &Message::Hello {
                version: ProtocolVersion::new(0, minor),
            },
        );
        let mut session = Session::handshake(conn, &model).unwrap();
        assert!(matches!(client_read(&mut client), Message::Hello { .. }));
        assert!(matches!(client_read(&mut client), Message::Snapshot { .. }));
        session
            .send_accelerator_deactivated(13, 5001, MODE_NORMAL)
            .unwrap();
        session.send_overview(true).unwrap();
        if minor >= 38 {
            assert_eq!(
                client_read(&mut client),
                Message::AcceleratorDeactivated {
                    action: 13,
                    time: 5001,
                    mode: MODE_NORMAL,
                }
            );
        }
        assert_eq!(client_read(&mut client), Message::Overview { open: true });
        client_write(
            &mut client,
            &Message::Command {
                id: 24,
                kind: CommandKind::SetAcceleratorGrabs { grabs: vec![] },
            },
        );
        session.handle_next(&mut model).unwrap();
        if minor >= 38 {
            assert_eq!(
                client_read(&mut client),
                Message::CommandResult {
                    id: 24,
                    status: CommandStatus::Applied,
                }
            );
            assert_eq!(session.take_accelerators(), Some(vec![]));
        } else {
            assert!(matches!(
                client_read(&mut client),
                Message::Error {
                    kind: ErrorKind::UnknownCommand,
                    ..
                }
            ));
            assert_eq!(session.take_accelerators(), None);
        }
    }
}

/// The close dialog over a hung window (#1035): broadcast to live shells,
/// replayed to a shell that (re)connects while it is shown, gone once
/// hidden, and never sent to a peer older than 0.50.
#[test]
fn hub_replays_shown_close_dialogs_to_newcomers_and_gates_minor50() {
    let show = Message::ShowCloseDialog {
        window: 7,
        app_id: Some("org.gnome.TextEditor".into()),
        connector: None,
        x: 0,
        y: 32,
        width: 800,
        height: 600,
    };
    let hide = Message::HideCloseDialog { window: 7 };
    let dir = private_tempdir();
    let path = dir.path().join("control.sock");
    let mut hub =
        ControlHub::bind(path.clone(), std::rc::Rc::new(TokenStore::new()), SEAT_NAME).unwrap();
    let mut model = StateModel::new();
    let mut client = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut client);
    hub.queue_message(show.clone());
    hub.poll(&mut model);
    assert_eq!(client_read(&mut client), show);

    let mut newcomer = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut newcomer);
    assert_eq!(client_read(&mut newcomer), show);

    hub.queue_message(hide.clone());
    hub.poll(&mut model);
    for client in [&mut client, &mut newcomer] {
        assert_eq!(client_read(client), hide);
    }
    let mut late = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut late);
    late.set_nonblocking(true).unwrap();
    let mut prefix = [0u8; 4];
    match late.read_exact(&mut prefix) {
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
        other => panic!("a hidden dialog is not replayed, got {other:?}"),
    }

    let (conn, mut old) = pair();
    client_write(
        &mut old,
        &Message::Hello {
            version: ProtocolVersion::new(CURRENT_VERSION.major, 49),
        },
    );
    let mut session = Session::handshake(conn, &StateModel::new()).unwrap();
    assert!(matches!(client_read(&mut old), Message::Hello { .. }));
    assert!(matches!(client_read(&mut old), Message::Snapshot { .. }));
    session.send_window_menu(&show).unwrap();
    session.send_window_menu(&hide).unwrap();
    session.send_overview(true).unwrap();
    assert_eq!(client_read(&mut old), Message::Overview { open: true });
}

/// What GNOME's switch-monitor popup reads (#1195): broadcast when it
/// changes, replayed to a newcomer, never sent to a peer older than 0.77;
/// the popup's choice reaches the runtime.
#[test]
fn hub_carries_the_switch_monitor_state_and_choices() {
    use tuna_compositor::control::MonitorSwitchState;
    use tuna_shell_control::MonitorSwitchConfig;
    let state = MonitorSwitchState {
        can_switch: true,
        has_builtin: true,
        current: Some(MonitorSwitchConfig::External),
    };
    let wire = Message::MonitorSwitch {
        can_switch: true,
        has_builtin: true,
        current: Some(MonitorSwitchConfig::External),
    };
    let dir = private_tempdir();
    let path = dir.path().join("control.sock");
    let mut hub =
        ControlHub::bind(path.clone(), std::rc::Rc::new(TokenStore::new()), SEAT_NAME).unwrap();
    let mut model = StateModel::new();
    let mut client = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut client);
    // Nothing to switch is what a shell assumes: no frame for it.
    hub.set_monitor_switch(MonitorSwitchState::default());
    hub.poll(&mut model);
    hub.set_monitor_switch(state);
    hub.poll(&mut model);
    assert_eq!(client_read(&mut client), wire);

    let mut newcomer = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut newcomer);
    assert_eq!(client_read(&mut newcomer), wire);

    // The choice arrives, in order, as one applied command each.
    for (id, config) in [
        (1, MonitorSwitchConfig::AllMirror),
        (2, MonitorSwitchConfig::Builtin),
    ] {
        client_write(
            &mut client,
            &Message::Command {
                id,
                kind: CommandKind::SwitchMonitor { config },
            },
        );
        assert_eq!(hub.poll(&mut model).switch_monitor, vec![config]);
        assert_eq!(
            client_read(&mut client),
            Message::CommandResult {
                id,
                status: CommandStatus::Applied,
            }
        );
    }

    let (conn, mut old) = pair();
    client_write(
        &mut old,
        &Message::Hello {
            version: ProtocolVersion::new(CURRENT_VERSION.major, 68),
        },
    );
    let mut session = Session::handshake(conn, &StateModel::new()).unwrap();
    assert!(matches!(client_read(&mut old), Message::Hello { .. }));
    assert!(matches!(client_read(&mut old), Message::Snapshot { .. }));
    session.send_monitor_switch(state).unwrap();
    session.send_overview(true).unwrap();
    assert_eq!(client_read(&mut old), Message::Overview { open: true });
}

/// What the resize popup shows (#1946): broadcast when it changes, replayed
/// to a newcomer only while it shows, never sent to a peer older than 0.104.
#[test]
fn hub_carries_the_resize_popup_and_replays_it() {
    let popup = tuna_shell_control::ResizePopup {
        connector: Some("winit".into()),
        x: 100,
        y: 50,
        width: 800,
        height: 480,
        columns: 80,
        rows: 24,
    };
    let shown = Message::ResizePopup {
        popup: Some(popup.clone()),
    };
    let dir = private_tempdir();
    let path = dir.path().join("control.sock");
    let mut hub =
        ControlHub::bind(path.clone(), std::rc::Rc::new(TokenStore::new()), SEAT_NAME).unwrap();
    let mut model = StateModel::new();
    let mut client = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut client);
    // No popup is what a shell assumes: the next frame is the shown one.
    hub.set_resize_popup(None);
    hub.poll(&mut model);
    hub.set_resize_popup(Some(popup.clone()));
    hub.poll(&mut model);
    assert_eq!(client_read(&mut client), shown);

    let mut newcomer = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut newcomer);
    assert_eq!(client_read(&mut newcomer), shown);

    hub.set_resize_popup(None);
    hub.poll(&mut model);
    for peer in [&mut client, &mut newcomer] {
        assert_eq!(client_read(peer), Message::ResizePopup { popup: None });
    }

    let (conn, mut old) = pair();
    client_write(
        &mut old,
        &Message::Hello {
            version: ProtocolVersion::new(CURRENT_VERSION.major, 103),
        },
    );
    let mut session = Session::handshake(conn, &StateModel::new()).unwrap();
    assert!(matches!(client_read(&mut old), Message::Hello { .. }));
    assert!(matches!(client_read(&mut old), Message::Snapshot { .. }));
    session.send_resize_popup(&Some(popup)).unwrap();
    session.send_overview(true).unwrap();
    assert_eq!(client_read(&mut old), Message::Overview { open: true });
}

/// `rotate-monitor` (#1536) requires negotiated minor 79, is denied while
/// locked, and reaches the runtime poll outcome when unlocked.
#[test]
fn hub_carries_rotate_monitor_and_gates_lock_and_minor() {
    let dir = private_tempdir();
    let path = dir.path().join("control.sock");
    let mut hub =
        ControlHub::bind(path.clone(), std::rc::Rc::new(TokenStore::new()), SEAT_NAME).unwrap();
    let mut model = StateModel::new();
    let mut client = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut client);

    client_write(
        &mut client,
        &Message::Command {
            id: 1,
            kind: CommandKind::RotateMonitor,
        },
    );
    assert_eq!(hub.poll(&mut model).rotate_monitor, 1);
    assert_eq!(
        client_read(&mut client),
        Message::CommandResult {
            id: 1,
            status: CommandStatus::Applied,
        }
    );

    hub.set_locked(true);
    hub.poll(&mut model);
    assert!(matches!(
        client_read(&mut client),
        Message::Snapshot { locked: true, .. }
    ));
    client_write(
        &mut client,
        &Message::Command {
            id: 2,
            kind: CommandKind::RotateMonitor,
        },
    );
    assert_eq!(hub.poll(&mut model).rotate_monitor, 0);
    assert_eq!(
        client_read(&mut client),
        Message::CommandResult {
            id: 2,
            status: CommandStatus::Denied {
                reason: "locked".into()
            },
        }
    );

    let (conn, mut old) = pair();
    client_write(
        &mut old,
        &Message::Hello {
            version: ProtocolVersion::new(CURRENT_VERSION.major, 78),
        },
    );
    let mut session = Session::handshake(conn, &StateModel::new()).unwrap();
    assert!(matches!(client_read(&mut old), Message::Hello { .. }));
    assert!(matches!(client_read(&mut old), Message::Snapshot { .. }));
    let mut old_model = StateModel::new();
    client_write(
        &mut old,
        &Message::Command {
            id: 3,
            kind: CommandKind::RotateMonitor,
        },
    );
    assert!(matches!(
        session.handle_next(&mut old_model),
        Ok(Handled::ErrorSent {
            kind: ErrorKind::UnknownCommand
        })
    ));
    assert!(matches!(
        client_read(&mut old),
        Message::Error {
            kind: ErrorKind::UnknownCommand,
            ..
        }
    ));
}

/// `power-off-monitors` (#2031) requires negotiated minor 93, is denied while
/// locked, and reaches the runtime poll outcome when unlocked.
#[test]
fn hub_carries_power_off_monitors_and_gates_lock_and_minor() {
    let dir = private_tempdir();
    let path = dir.path().join("control.sock");
    let mut hub =
        ControlHub::bind(path.clone(), std::rc::Rc::new(TokenStore::new()), SEAT_NAME).unwrap();
    let mut model = StateModel::new();
    let mut client = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut client);

    client_write(
        &mut client,
        &Message::Command {
            id: 1,
            kind: CommandKind::PowerOffMonitors,
        },
    );
    assert!(hub.poll(&mut model).power_off_monitors);
    assert_eq!(
        client_read(&mut client),
        Message::CommandResult {
            id: 1,
            status: CommandStatus::Applied,
        }
    );

    hub.set_locked(true);
    hub.poll(&mut model);
    assert!(matches!(
        client_read(&mut client),
        Message::Snapshot { locked: true, .. }
    ));
    client_write(
        &mut client,
        &Message::Command {
            id: 2,
            kind: CommandKind::PowerOffMonitors,
        },
    );
    assert!(!hub.poll(&mut model).power_off_monitors);
    assert_eq!(
        client_read(&mut client),
        Message::CommandResult {
            id: 2,
            status: CommandStatus::Denied {
                reason: "locked".into()
            },
        }
    );

    let (conn, mut old) = pair();
    client_write(
        &mut old,
        &Message::Hello {
            version: ProtocolVersion::new(CURRENT_VERSION.major, 92),
        },
    );
    let mut session = Session::handshake(conn, &StateModel::new()).unwrap();
    assert!(matches!(client_read(&mut old), Message::Hello { .. }));
    assert!(matches!(client_read(&mut old), Message::Snapshot { .. }));
    let mut old_model = StateModel::new();
    client_write(
        &mut old,
        &Message::Command {
            id: 3,
            kind: CommandKind::PowerOffMonitors,
        },
    );
    assert!(matches!(
        session.handle_next(&mut old_model),
        Ok(Handled::ErrorSent {
            kind: ErrorKind::UnknownCommand
        })
    ));
    assert!(matches!(
        client_read(&mut old),
        Message::Error {
            kind: ErrorKind::UnknownCommand,
            ..
        }
    ));
}

/// `FocusStripColumn` (#2010) requires negotiated minor 97, is denied for 0
/// and while locked, and otherwise adds its sign to the poll outcome.
#[test]
fn hub_adds_up_strip_column_steps_and_gates_zero_lock_and_minor() {
    let dir = private_tempdir();
    let path = dir.path().join("control.sock");
    let mut hub =
        ControlHub::bind(path.clone(), std::rc::Rc::new(TokenStore::new()), SEAT_NAME).unwrap();
    let mut model = StateModel::new();
    let mut client = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut client);
    let command = |id, step| Message::Command {
        id,
        kind: CommandKind::FocusStripColumn { step },
    };
    let denied = |id, reason: &str| Message::CommandResult {
        id,
        status: CommandStatus::Denied {
            reason: reason.into(),
        },
    };

    // Steps between two polls add up, by their sign alone.
    for (id, step) in [(1, 1), (2, 5), (3, 1), (4, -7)] {
        client_write(&mut client, &command(id, step));
    }
    let mut steps = 0;
    for _ in 0..4 {
        steps += hub.poll(&mut model).strip_column_steps;
    }
    assert_eq!(steps, 2);
    for id in 1..=4 {
        assert_eq!(
            client_read(&mut client),
            Message::CommandResult {
                id,
                status: CommandStatus::Applied,
            }
        );
    }
    assert_eq!(
        hub.poll(&mut model).strip_column_steps,
        0,
        "handed over once"
    );

    client_write(&mut client, &command(5, 0));
    assert_eq!(hub.poll(&mut model).strip_column_steps, 0);
    assert_eq!(
        client_read(&mut client),
        denied(5, "focus strip column needs a direction")
    );

    hub.set_locked(true);
    hub.poll(&mut model);
    assert!(matches!(
        client_read(&mut client),
        Message::Snapshot { locked: true, .. }
    ));
    client_write(&mut client, &command(6, 1));
    assert_eq!(hub.poll(&mut model).strip_column_steps, 0);
    assert_eq!(client_read(&mut client), denied(6, "locked"));

    let (conn, mut old) = pair();
    client_write(
        &mut old,
        &Message::Hello {
            version: ProtocolVersion::new(CURRENT_VERSION.major, 96),
        },
    );
    let mut session = Session::handshake(conn, &StateModel::new()).unwrap();
    assert!(matches!(client_read(&mut old), Message::Hello { .. }));
    assert!(matches!(client_read(&mut old), Message::Snapshot { .. }));
    client_write(&mut old, &command(7, 1));
    assert!(matches!(
        session.handle_next(&mut StateModel::new()),
        Ok(Handled::ErrorSent {
            kind: ErrorKind::UnknownCommand
        })
    ));
    assert_eq!(session.take_strip_column_steps(), 0);
    assert!(matches!(
        client_read(&mut old),
        Message::Error {
            kind: ErrorKind::UnknownCommand,
            ..
        }
    ));
}

/// The background menu (#1184) reaches live shells of minor 105 and is
/// never sent to an older peer, which could not decode it.
#[test]
fn background_menu_reaches_current_peers_and_is_gated_at_minor105() {
    let menu = Message::BackgroundMenu {
        connector: Some("DP-1".into()),
        x: 40,
        y: 60,
    };
    let dir = private_tempdir();
    let path = dir.path().join("control.sock");
    let mut hub =
        ControlHub::bind(path.clone(), std::rc::Rc::new(TokenStore::new()), SEAT_NAME).unwrap();
    let mut model = StateModel::new();
    let mut client = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut client);
    hub.queue_message(menu.clone());
    hub.poll(&mut model);
    assert_eq!(client_read(&mut client), menu);

    let (conn, mut old) = pair();
    client_write(
        &mut old,
        &Message::Hello {
            version: ProtocolVersion::new(CURRENT_VERSION.major, 104),
        },
    );
    let mut session = Session::handshake(conn, &StateModel::new()).unwrap();
    assert!(matches!(client_read(&mut old), Message::Hello { .. }));
    assert!(matches!(client_read(&mut old), Message::Snapshot { .. }));
    session.send_window_menu(&menu).unwrap();
    session.send_overview(true).unwrap();
    assert_eq!(client_read(&mut old), Message::Overview { open: true });
}

/// Force Quit and Wait reach the window manager for a known window only.
#[test]
fn close_dialog_answers_reach_the_hub_outcome_for_known_windows() {
    use tuna_shell_control::CloseDialogResponse;
    let dir = private_tempdir();
    let path = dir.path().join("control.sock");
    let mut hub =
        ControlHub::bind(path.clone(), std::rc::Rc::new(TokenStore::new()), SEAT_NAME).unwrap();
    let mut model = StateModel::new();
    let window = model.insert("editor", Some("org.gnome.TextEditor"), 1);
    let mut client = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut client);
    for (id, target, response, applied) in [
        (1, window, CloseDialogResponse::ForceClose, true),
        (2, window + 1000, CloseDialogResponse::Wait, false),
        (3, window, CloseDialogResponse::Wait, true),
    ] {
        client_write(
            &mut client,
            &Message::Command {
                id,
                kind: CommandKind::RespondCloseDialog {
                    window: target,
                    response,
                },
            },
        );
        let outcome = hub.poll(&mut model);
        let expected = if applied {
            vec![(target, response)]
        } else {
            Vec::new()
        };
        assert_eq!(outcome.close_dialog_responses, expected);
        let Message::CommandResult { id: reply, status } = client_read(&mut client) else {
            panic!("expected command result");
        };
        assert_eq!(reply, id);
        assert_eq!(matches!(status, CommandStatus::Applied), applied);
    }
}

fn portal_share(id: u64) -> tuna_shell_control::RemoteAccessHandle {
    tuna_shell_control::RemoteAccessHandle {
        kind: tuna_shell_control::RemoteAccessKind::ScreenCast,
        id,
        owner: tuna_shell_control::RemoteAccessOwner::Portal,
        owner_name: ":1.9".into(),
        recording: false,
        targets: vec![tuna_shell_control::RemoteAccessTarget::Monitor {
            connector: "Virtual-1".into(),
        }],
    }
}

/// #1162 F2: the active remote access grants reach every live shell whole
/// whenever they change (an empty list once the last ends), a shell that
/// (re)connects gets them with its handshake, and a peer older than 0.54
/// gets nothing.
#[test]
fn hub_publishes_remote_access_grants_and_hands_newcomers_the_list() {
    let dir = private_tempdir();
    let path = dir.path().join("control.sock");
    let mut hub =
        ControlHub::bind(path.clone(), std::rc::Rc::new(TokenStore::new()), SEAT_NAME).unwrap();
    let mut model = StateModel::new();
    let mut client = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut client);

    hub.set_remote_access(vec![portal_share(3)]);
    hub.poll(&mut model);
    let shown = Message::RemoteAccess {
        handles: vec![portal_share(3)],
    };
    assert_eq!(client_read(&mut client), shown);
    hub.set_remote_access(vec![portal_share(3)]);
    hub.poll(&mut model);
    client.set_nonblocking(true).unwrap();
    let mut prefix = [0u8; 4];
    match client.read_exact(&mut prefix) {
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
        other => panic!("unchanged grants must stay quiet, got {other:?}"),
    }
    client.set_nonblocking(false).unwrap();

    let mut newcomer = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut newcomer);
    assert_eq!(client_read(&mut newcomer), shown);

    hub.set_remote_access(Vec::new());
    hub.poll(&mut model);
    for client in [&mut client, &mut newcomer] {
        assert_eq!(
            client_read(client),
            Message::RemoteAccess {
                handles: Vec::new()
            }
        );
    }
    let mut late = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut late);
    late.set_nonblocking(true).unwrap();
    match late.read_exact(&mut prefix) {
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
        other => panic!("no grant, nothing to hand over, got {other:?}"),
    }

    let (conn, mut old) = pair();
    client_write(
        &mut old,
        &Message::Hello {
            version: ProtocolVersion::new(CURRENT_VERSION.major, 53),
        },
    );
    let mut session = Session::handshake(conn, &StateModel::new()).unwrap();
    assert!(matches!(client_read(&mut old), Message::Hello { .. }));
    assert!(matches!(client_read(&mut old), Message::Snapshot { .. }));
    session.send_remote_access(&[portal_share(3)]).unwrap();
    session.send_overview(true).unwrap();
    assert_eq!(client_read(&mut old), Message::Overview { open: true });
}

/// #1162 F2: the indicator's Stop reaches the runtime for a published
/// grant only, and needs a 0.54 peer.
#[test]
fn remote_access_stops_reach_the_hub_outcome_for_published_grants() {
    use tuna_shell_control::RemoteAccessKind;
    let dir = private_tempdir();
    let path = dir.path().join("control.sock");
    let mut hub =
        ControlHub::bind(path.clone(), std::rc::Rc::new(TokenStore::new()), SEAT_NAME).unwrap();
    let mut model = StateModel::new();
    let mut client = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut client);
    hub.set_remote_access(vec![portal_share(3)]);
    hub.poll(&mut model);
    assert!(matches!(
        client_read(&mut client),
        Message::RemoteAccess { .. }
    ));
    for (id, kind, grant, applied) in [
        (1, RemoteAccessKind::ScreenCast, 3, true),
        // The same id of another kind, and an id never published.
        (2, RemoteAccessKind::RemoteDesktop, 3, false),
        (3, RemoteAccessKind::ScreenCast, 4, false),
    ] {
        client_write(
            &mut client,
            &Message::Command {
                id,
                kind: CommandKind::StopRemoteAccess { kind, id: grant },
            },
        );
        let outcome = hub.poll(&mut model);
        let expected = if applied {
            vec![(kind, grant)]
        } else {
            Vec::new()
        };
        assert_eq!(outcome.remote_access_stops, expected);
        let Message::CommandResult { id: reply, status } = client_read(&mut client) else {
            panic!("expected command result");
        };
        assert_eq!(reply, id);
        assert_eq!(matches!(status, CommandStatus::Applied), applied);
    }

    let (conn, mut old) = pair();
    client_write(
        &mut old,
        &Message::Hello {
            version: ProtocolVersion::new(CURRENT_VERSION.major, 53),
        },
    );
    let mut session = Session::handshake(conn, &model).unwrap();
    assert!(matches!(client_read(&mut old), Message::Hello { .. }));
    assert!(matches!(client_read(&mut old), Message::Snapshot { .. }));
    client_write(
        &mut old,
        &Message::Command {
            id: 9,
            kind: CommandKind::StopRemoteAccess {
                kind: RemoteAccessKind::ScreenCast,
                id: 3,
            },
        },
    );
    assert!(matches!(
        session.handle_next(&mut model),
        Ok(Handled::ErrorSent {
            kind: ErrorKind::UnknownCommand
        })
    ));
}

/// #503: a hub round reports whether anything arrived on its sockets, so
/// the runtime's idle tick can tell a round that read something (which may
/// change what is drawn) from one that only looked.
#[test]
fn hub_round_reports_whether_anything_arrived_on_its_sockets() {
    let dir = private_tempdir();
    let path = dir.path().join("control.sock");
    let mut hub =
        ControlHub::bind(path.clone(), std::rc::Rc::new(TokenStore::new()), SEAT_NAME).unwrap();
    let mut model = StateModel::new();
    assert!(!hub.poll(&mut model).received, "nobody is connected");

    let mut client = hub_client(&path);
    assert!(hub.poll(&mut model).received, "a peer connected");
    client_write(&mut client, &hello_current());
    assert!(hub.poll(&mut model).received, "its handshake was due");
    assert!(matches!(client_read(&mut client), Message::Hello { .. }));
    assert!(matches!(client_read(&mut client), Message::Snapshot { .. }));
    assert!(matches!(client_read(&mut client), Message::Overview { .. }));
    for _ in 0..3 {
        assert!(
            !hub.poll(&mut model).received,
            "a silent session is not an arrival"
        );
    }

    client_write(
        &mut client,
        &Message::Command {
            id: 1,
            kind: CommandKind::ToggleOverview,
        },
    );
    assert!(hub.poll(&mut model).received, "a command frame was read");
    assert!(!hub.poll(&mut model).received, "and only once");

    // Hang up with shutdown, not close alone: a concurrent test's child
    // spawn (ControlHub::bind runs gsettings) holds a duplicate of this
    // descriptor until its exec, so dropping ours may not release the
    // socket before the next round looks.
    client.shutdown(std::net::Shutdown::Both).unwrap();
    drop(client);
    assert!(hub.poll(&mut model).received, "the hang-up was read");
    assert!(!hub.poll(&mut model).received);
}

/// #1193: the shell's app launches reach the hub outcome as startup
/// sequences (mutter's `MetaLaunchContext`); empty or oversized ids are
/// denied and nothing is queued.
#[test]
fn app_launch_startup_sequences_reach_the_hub_outcome() {
    let dir = private_tempdir();
    let path = dir.path().join("control.sock");
    let mut hub =
        ControlHub::bind(path.clone(), std::rc::Rc::new(TokenStore::new()), SEAT_NAME).unwrap();
    let mut model = StateModel::new();
    let mut client = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut client);
    let long = "x".repeat(tuna_shell_control::MAX_TITLE_LEN + 1);
    for (id, app_id, wm_class, applied) in [
        (1, "org.gnome.TextEditor", Some("gnome-text-editor"), true),
        (2, "", None, false),
        (3, long.as_str(), None, false),
        (4, "xterm", Some(long.as_str()), false),
        (5, "xterm", None, true),
    ] {
        client_write(
            &mut client,
            &Message::Command {
                id,
                kind: CommandKind::BeginStartupSequence {
                    app_id: app_id.into(),
                    wm_class: wm_class.map(Into::into),
                },
            },
        );
        let outcome = hub.poll(&mut model);
        let expected = if applied {
            vec![(app_id.to_owned(), wm_class.map(str::to_owned))]
        } else {
            Vec::new()
        };
        assert_eq!(outcome.startup_sequences, expected);
        let Message::CommandResult { id: reply, status } = client_read(&mut client) else {
            panic!("expected command result");
        };
        assert_eq!(reply, id);
        assert_eq!(matches!(status, CommandStatus::Applied), applied);
    }
}

/// A 0.90 shell's blur commands reach the runtime without a refraction. The
/// refracted ones are new in 0.91: a 0.90 peer gets `UnknownCommand`.
#[test]
fn a_0_90_shell_sets_blur_and_refraction_requires_minor91() {
    use tuna_shell_control::{BlurEffects, BlurPart, BlurPartStyle, BlurRefraction};
    let refracted = BlurEffects {
        noise_milli: 100,
        refraction: BlurRefraction {
            strength_milli: 1000,
            edge_size: 32,
            tint_rgba_milli: [714, 714, 714, 100],
        },
        ..BlurEffects::NEUTRAL
    };
    let plain = BlurEffects {
        refraction: BlurRefraction::NEUTRAL,
        ..refracted
    };
    let style = |effects| BlurPartStyle {
        part: BlurPart::Applications,
        sigma: 15,
        brightness_milli: 600,
        effects,
    };
    for minor in [90, 91] {
        let dir = private_tempdir();
        let path = dir.path().join("control.sock");
        let mut hub =
            ControlHub::bind(path.clone(), std::rc::Rc::new(TokenStore::new()), SEAT_NAME).unwrap();
        let mut model = StateModel::new();
        let mut client = hub_client(&path);
        client_write(
            &mut client,
            &Message::Hello {
                version: ProtocolVersion::new(0, minor),
            },
        );
        for _ in 0..3 {
            hub.poll(&mut model);
        }
        while !matches!(client_read(&mut client), Message::Snapshot { .. }) {}

        let mut send = |id, kind| {
            client_write(&mut client, &Message::Command { id, kind });
            let outcome = hub.poll(&mut model);
            let reply = loop {
                let reply = client_read(&mut client);
                if matches!(reply, Message::CommandResult { .. } | Message::Error { .. }) {
                    break reply;
                }
            };
            (outcome.blur_effects, outcome.blur_part_styles, reply)
        };
        let applied = |id| Message::CommandResult {
            id,
            status: CommandStatus::Applied,
        };
        assert_eq!(
            send(
                1,
                CommandKind::SetBlurEffects {
                    effects: refracted.without_refraction(),
                }
            ),
            (Some(plain), vec![], applied(1))
        );
        assert_eq!(
            send(
                2,
                CommandKind::SetBlurPartStyle {
                    style: style(refracted).without_refraction(),
                }
            ),
            (None, vec![style(plain)], applied(2))
        );
        let effects = send(
            3,
            CommandKind::SetRefractedBlurEffects { effects: refracted },
        );
        let part = send(
            4,
            CommandKind::SetRefractedBlurPartStyle {
                style: style(refracted),
            },
        );
        if minor >= 91 {
            assert_eq!(effects, (Some(refracted), vec![], applied(3)));
            assert_eq!(part, (None, vec![style(refracted)], applied(4)));
        } else {
            for (effects, styles, reply) in [effects, part] {
                assert_eq!((effects, styles), (None, vec![]));
                assert!(matches!(
                    reply,
                    Message::Error {
                        kind: ErrorKind::UnknownCommand,
                        ..
                    }
                ));
            }
        }
    }
}

/// `BeginStartupSequence` is new in 0.53: a 0.52 peer gets
/// `UnknownCommand`, a 0.53 peer's launch is applied.
#[test]
fn startup_sequences_require_minor53() {
    for minor in [52, 53] {
        let mut model = StateModel::new();
        let (conn, mut client) = pair();
        client_write(
            &mut client,
            &Message::Hello {
                version: ProtocolVersion::new(0, minor),
            },
        );
        let mut session = Session::handshake(conn, &model).unwrap();
        assert!(matches!(client_read(&mut client), Message::Hello { .. }));
        assert!(matches!(client_read(&mut client), Message::Snapshot { .. }));
        client_write(
            &mut client,
            &Message::Command {
                id: 31,
                kind: CommandKind::BeginStartupSequence {
                    app_id: "org.gnome.TextEditor".into(),
                    wm_class: None,
                },
            },
        );
        session.handle_next(&mut model).unwrap();
        if minor >= 53 {
            assert_eq!(
                client_read(&mut client),
                Message::CommandResult {
                    id: 31,
                    status: CommandStatus::Applied,
                }
            );
        } else {
            assert!(matches!(
                client_read(&mut client),
                Message::Error {
                    kind: ErrorKind::UnknownCommand,
                    ..
                }
            ));
        }
    }
}

/// Strip actions reach the window manager only from an unlocked 0.99 peer
/// and with a focused column; the strip's columns are broadcast on change,
/// handed to newcomers and withheld while locked (#2014).
#[test]
fn hub_carries_strip_actions_and_layout_and_gates_lock_and_minor() {
    use tuna_shell_control::{StripAction, StripColumn, StripLayout};

    let dir = private_tempdir();
    let path = dir.path().join("control.sock");
    let mut hub =
        ControlHub::bind(path.clone(), std::rc::Rc::new(TokenStore::new()), SEAT_NAME).unwrap();
    let mut model = StateModel::new();
    let mut client = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut client);
    let action = StripAction::SetColumnWidth { width: 700 };
    let ask = |hub: &mut ControlHub, model: &mut StateModel, client: &mut UnixStream| {
        client_write(
            client,
            &Message::Command {
                id: 1,
                kind: CommandKind::StripAction { action },
            },
        );
        let actions = hub.poll(model).strip_actions;
        let Message::CommandResult { id: 1, status } = client_read(client) else {
            panic!("no result");
        };
        (actions, status)
    };
    let denied = |reason: &str| CommandStatus::Denied {
        reason: reason.into(),
    };

    // No strip: nothing was sent, and there is no column to act on.
    assert_eq!(
        ask(&mut hub, &mut model, &mut client),
        (vec![], denied("no focused strip column"))
    );

    let strip = StripLayout {
        workspace: 1,
        columns: vec![StripColumn {
            windows: vec![7, 8],
            width: 616,
        }],
        focused_column: Some(0),
    };
    let shown = Message::StripLayout {
        layout: Some(strip.clone()),
    };
    let none = Message::StripLayout { layout: None };
    hub.set_strip_layout(Some(strip));
    hub.flush(&model);
    assert_eq!(client_read(&mut client), shown);
    // Unchanged: the result is the next message.
    assert_eq!(
        ask(&mut hub, &mut model, &mut client),
        (vec![action], CommandStatus::Applied)
    );

    let mut newcomer = hub_client(&path);
    hub_handshake(&mut hub, &mut model, &mut newcomer);
    assert_eq!(client_read(&mut newcomer), shown);

    // A 0.98 peer is sent no layout and cannot send actions.
    let mut old = hub_client(&path);
    hub.poll(&mut model);
    client_write(
        &mut old,
        &Message::Hello {
            version: ProtocolVersion::new(CURRENT_VERSION.major, 98),
        },
    );
    hub.poll(&mut model);
    client_write(
        &mut old,
        &Message::Command {
            id: 1,
            kind: CommandKind::StripAction { action },
        },
    );
    assert_eq!(hub.poll(&mut model).strip_actions, vec![]);
    assert!(matches!(client_read(&mut old), Message::Hello { .. }));
    assert!(matches!(client_read(&mut old), Message::Snapshot { .. }));
    assert!(matches!(client_read(&mut old), Message::Overview { .. }));
    assert!(matches!(
        client_read(&mut old),
        Message::Error {
            kind: ErrorKind::UnknownCommand,
            ..
        }
    ));

    hub.set_locked(true);
    hub.flush(&model);
    assert!(matches!(
        client_read(&mut client),
        Message::Snapshot { locked: true, .. }
    ));
    assert_eq!(client_read(&mut client), none);
    assert_eq!(
        ask(&mut hub, &mut model, &mut client),
        (vec![], denied("locked"))
    );
    hub.set_locked(false);
    hub.flush(&model);
    assert!(matches!(
        client_read(&mut client),
        Message::Snapshot { locked: false, .. }
    ));
    assert_eq!(client_read(&mut client), shown);
}

/// The sandboxed windows' apps: sent on change, to a shell joining
/// mid-state, none while locked, and never to a peer older than 0.102.
#[test]
fn window_sandboxes_are_sent_on_change_and_to_newcomers_from_minor_102() {
    let rio = || std::collections::BTreeMap::from([(7, "com.rioterm.Rio".to_owned())]);
    for minor in [101, 102] {
        let dir = private_tempdir();
        let path = dir.path().join("control.sock");
        let mut hub =
            ControlHub::bind(path.clone(), std::rc::Rc::new(TokenStore::new()), SEAT_NAME).unwrap();
        let mut model = StateModel::new();
        hub.set_window_sandboxes(rio());
        let mut client = hub_client(&path);
        client_write(
            &mut client,
            &Message::Hello {
                version: ProtocolVersion::new(0, minor),
            },
        );
        for _ in 0..3 {
            hub.poll(&mut model);
        }
        hub.set_locked(true);
        hub.poll(&mut model);
        hub.set_locked(false);
        hub.poll(&mut model);
        hub.set_window_sandboxes(Default::default());
        hub.poll(&mut model);
        // Unchanged: nothing more is sent.
        hub.poll(&mut model);
        // The answer to a command marks the end of what was sent.
        client_write(
            &mut client,
            &Message::Command {
                id: 1,
                kind: CommandKind::WakeUpScreen,
            },
        );
        hub.poll(&mut model);
        let mut lists = Vec::new();
        loop {
            match client_read(&mut client) {
                Message::WindowSandboxes { windows } => lists.push(windows),
                Message::CommandResult { .. } | Message::Error { .. } => break,
                _ => {}
            }
        }
        let expected = if minor < 102 {
            Vec::new()
        } else {
            let rio: Vec<_> = rio().into_iter().collect();
            vec![rio.clone(), Vec::new(), rio, Vec::new()]
        };
        assert_eq!(lists, expected, "0.{minor}");
    }
}

/// The position bar's view (#2010): sent on change, to a shell joining
/// mid-state, and never to a peer older than 0.94.
#[test]
fn strip_view_is_sent_on_change_and_to_newcomers_from_minor_94() {
    let view = Some(tuna_shell_control::StripView {
        columns: 3,
        focused: Some(0),
        start: 0,
        end: 669,
    });
    for minor in [93, 94] {
        let dir = private_tempdir();
        let path = dir.path().join("control.sock");
        let mut hub =
            ControlHub::bind(path.clone(), std::rc::Rc::new(TokenStore::new()), SEAT_NAME).unwrap();
        let mut model = StateModel::new();
        hub.set_strip_view(view);
        let mut client = hub_client(&path);
        client_write(
            &mut client,
            &Message::Hello {
                version: ProtocolVersion::new(0, minor),
            },
        );
        for _ in 0..3 {
            hub.poll(&mut model);
        }
        hub.set_strip_view(None);
        hub.poll(&mut model);
        // Unchanged: nothing more is sent.
        hub.poll(&mut model);
        // The answer to a command marks the end of what was sent.
        client_write(
            &mut client,
            &Message::Command {
                id: 1,
                kind: CommandKind::WakeUpScreen,
            },
        );
        hub.poll(&mut model);
        let mut views = Vec::new();
        loop {
            match client_read(&mut client) {
                Message::StripView { view } => views.push(view),
                Message::CommandResult { .. } | Message::Error { .. } => break,
                _ => {}
            }
        }
        let expected = if minor >= 94 {
            vec![view, None]
        } else {
            vec![]
        };
        assert_eq!(views, expected, "minor {minor}");
    }
}

/// The strip's minimap (#2010): sent on change, to a shell joining while
/// Super is held, and never to a peer older than 0.106.
#[test]
fn strip_minimap_is_sent_on_change_and_to_newcomers_from_minor_106() {
    let column = |start, end, window| tuna_shell_control::StripMinimapColumn {
        start,
        end,
        windows: vec![window],
    };
    let map = |focused| {
        Some(tuna_shell_control::StripMinimap {
            view: tuna_shell_control::StripView {
                columns: 2,
                focused: Some(focused),
                start: 0,
                end: 1000,
            },
            columns: vec![column(13, 494, 7), column(506, 988, 9)],
        })
    };
    for minor in [105, 106] {
        let dir = private_tempdir();
        let path = dir.path().join("control.sock");
        let mut hub =
            ControlHub::bind(path.clone(), std::rc::Rc::new(TokenStore::new()), SEAT_NAME).unwrap();
        let mut model = StateModel::new();
        hub.set_strip_minimap(map(0));
        let mut client = hub_client(&path);
        client_write(
            &mut client,
            &Message::Hello {
                version: ProtocolVersion::new(0, minor),
            },
        );
        for _ in 0..3 {
            hub.poll(&mut model);
        }
        for next in [map(1), None, None] {
            hub.set_strip_minimap(next);
            hub.poll(&mut model);
        }
        // The answer to a command marks the end of what was sent.
        client_write(
            &mut client,
            &Message::Command {
                id: 1,
                kind: CommandKind::WakeUpScreen,
            },
        );
        hub.poll(&mut model);
        let mut maps = Vec::new();
        loop {
            match client_read(&mut client) {
                Message::StripMinimap { map } => maps.push(map),
                Message::CommandResult { .. } | Message::Error { .. } => break,
                _ => {}
            }
        }
        let expected = if minor >= 106 {
            vec![map(0), map(1), None]
        } else {
            vec![]
        };
        assert_eq!(maps, expected, "minor {minor}");
    }
}
