//! `WorkspaceEdge`: the shell's report that a workspace key ran into the
//! first or last workspace (#1726).

use std::cell::Cell;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::time::Duration;

use tuna_compositor::control::{deny_all_tokens, ControlConn, Handled, Session};
use tuna_compositor::state::StateModel;
use tuna_shell_control::{
    decode_frame, encode_frame, CommandKind, CommandStatus, Message, CURRENT_VERSION,
};

const TIMEOUT: Duration = Duration::from_secs(5);

/// Blocking raw client plus framed read/write helpers (control.rs style).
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

fn hello() -> Message {
    Message::Hello {
        version: CURRENT_VERSION,
    }
}

#[test]
fn workspace_edge_sets_the_edge_by_sign_and_denies_zero() {
    let mut model = StateModel::new();
    model.insert("Terminal", Some("org.example.Terminal"), 1);
    let (server, mut client) = UnixStream::pair().unwrap();
    client
        .set_read_timeout(Some(TIMEOUT))
        .and(client.set_write_timeout(Some(TIMEOUT)))
        .unwrap();
    let conn = ControlConn::new(server).unwrap();
    client_write(&mut client, &hello());
    let mut session = Session::handshake_with(
        conn,
        &model,
        deny_all_tokens,
        Rc::new(|_| String::new()),
        Rc::new(Cell::new(false)),
        Rc::new(Cell::new(false)),
    )
    .unwrap();
    assert!(matches!(client_read(&mut client), Message::Hello { .. }));
    assert!(matches!(client_read(&mut client), Message::Snapshot { .. }));

    let mut edge = |id, direction| {
        client_write(
            &mut client,
            &Message::Command {
                id,
                kind: CommandKind::WorkspaceEdge { direction },
            },
        );
        let handled = session.handle_next(&mut model).unwrap();
        let Message::CommandResult { status, .. } = client_read(&mut client) else {
            panic!("expected CommandResult for WorkspaceEdge");
        };
        (handled, status, session.take_workspace_edge())
    };
    let (handled, status, taken) = edge(1, 0);
    assert!(matches!(
        handled,
        Handled::CommandResult { applied: false, .. }
    ));
    assert!(matches!(status, CommandStatus::Denied { .. }), "{status:?}");
    assert_eq!(taken, None);
    let (handled, status, taken) = edge(2, -3);
    assert!(matches!(
        handled,
        Handled::CommandResult { applied: true, .. }
    ));
    assert_eq!(status, CommandStatus::Applied);
    assert_eq!(taken, Some(-1));
    let (_, _, taken) = edge(3, 1);
    assert_eq!(taken, Some(1));
    assert_eq!(session.take_workspace_edge(), None, "handed over once");
}
