//! How long the portal runs: as long as its bus.

use futures_lite::StreamExt as _;

/// Wait until `conn` has lost its peer. A portal that outlived its bus could
/// serve no one, and would hold open whatever output it inherited from it.
///
/// The stream also ends if the connection closed before it was made, so a
/// disconnect right after start-up is not missed. Every message is taken off
/// the stream, whose queue would otherwise fill and stop the connection.
pub async fn until_disconnected(conn: &zbus::Connection) {
    let mut messages = zbus::MessageStream::from(conn);
    while let Some(Ok(_)) = messages.next().await {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
    use std::time::Duration;

    /// Both ends of a peer-to-peer connection: no D-Bus daemon needed.
    fn pair() -> (zbus::Connection, zbus::Connection) {
        let (server_end, client_end) = UnixStream::pair().unwrap();
        let server = std::thread::spawn(move || {
            zbus::block_on(
                zbus::connection::Builder::unix_stream(server_end)
                    .server(zbus::Guid::generate())
                    .p2p()
                    .build(),
            )
            .unwrap()
        });
        let client = zbus::block_on(
            zbus::connection::Builder::unix_stream(client_end)
                .p2p()
                .build(),
        )
        .unwrap();
        (client, server.join().unwrap())
    }

    /// Runs the helper on its own thread, so that one that never returns
    /// fails the test's `recv_timeout` instead of hanging it.
    fn watch(conn: zbus::Connection) -> Receiver<()> {
        let (done, finished) = channel();
        std::thread::spawn(move || {
            zbus::block_on(until_disconnected(&conn));
            let _ = done.send(());
        });
        finished
    }

    #[test]
    fn waits_while_connected_and_returns_once_the_peer_closes() {
        let (conn, peer) = pair();
        let finished = watch(conn);
        // A message is traffic, not a disconnect.
        zbus::block_on(peer.emit_signal(None::<&str>, "/t", "org.tunaos.Test", "Ping", &()))
            .unwrap();
        assert_eq!(
            finished.recv_timeout(Duration::from_millis(300)),
            Err(RecvTimeoutError::Timeout),
            "returned while the peer was connected"
        );
        zbus::block_on(peer.close()).unwrap();
        finished
            .recv_timeout(Duration::from_secs(5))
            .expect("still waiting after the peer closed");
    }

    #[test]
    fn a_disconnect_before_the_wait_is_not_missed() {
        let (conn, peer) = pair();
        zbus::block_on(peer.close()).unwrap();
        // Let the reader see the end of the stream before the wait starts.
        std::thread::sleep(Duration::from_millis(200));
        watch(conn)
            .recv_timeout(Duration::from_secs(5))
            .expect("missed a disconnect from before the wait");
    }
}
