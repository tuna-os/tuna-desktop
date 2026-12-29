//! `OpenFrames`: the helper's frames on a pipe (ADR 0028, step 6a).

use std::os::fd::OwnedFd;

use tokio::io::AsyncReadExt;
use tokio::net::unix::pipe;

use super::*;
use crate::frames::FrameSender;

impl Client {
    pub(super) async fn open_frames(&self) -> Result<pipe::Receiver, String> {
        let fd: zbus::OwnedFd = self.call("OpenFrames").await?;
        Ok(pipe::Receiver::from_owned_fd(OwnedFd::from(fd)).expect("the read end of a pipe"))
    }
}

async fn send(frames: &FrameSender, frame: Vec<u8>) {
    timeout(WAIT, async {
        loop {
            if let Some(place) = frames.reserve() {
                assert!(place.send(frame));
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("the frame is taken");
}

async fn read_frame(pipe: &mut pipe::Receiver) -> Vec<u8> {
    timeout(WAIT, async {
        let length = pipe.read_u32().await.unwrap();
        let mut frame = vec![0; length as usize];
        pipe.read_exact(&mut frame).await.unwrap();
        frame
    })
    .await
    .expect("a frame arrives")
}

/// Reads what is left, to the end of the pipe.
async fn drain(mut pipe: pipe::Receiver) {
    let mut left = Vec::new();
    timeout(PROMPT, pipe.read_to_end(&mut left))
        .await
        .expect("the write end is closed")
        .unwrap();
}

/// Sends until nothing more is taken, so that a write to the pipe is blocked.
async fn fill(frames: &FrameSender) {
    timeout(WAIT, async {
        let mut refused = 0;
        while refused < 50 {
            match frames.reserve() {
                Some(place) => {
                    assert!(place.send(vec![7; 256 * 1024]));
                    refused = 0;
                }
                None => refused += 1,
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the unread pipe holds up the source");
}

/// A helper with an unread pipe, a write to it blocked.
async fn stalled() -> (Desktop, Client, Session, pipe::Receiver) {
    let desktop = Desktop::start().await;
    let mut client = desktop.client().await;
    let host = Hosting::start().await;
    let (id, ..) = looking(&mut client, &desktop, &host).await;
    let pipe = client.open_frames().await.unwrap();
    client.pair(&id, &host.code).await.unwrap();
    let (_, session) = timeout(WAIT, host.waiting).await.unwrap().unwrap().unwrap();
    fill(&session.frame_sender().unwrap()).await;
    (desktop, client, session, pipe)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_opened_pipe_gets_every_frame_intact_from_the_first() {
    let desktop = Desktop::start().await;
    let mut client = desktop.client().await;
    let host = Hosting::start().await;
    let (id, ..) = looking(&mut client, &desktop, &host).await;
    let mut pipe = client.open_frames().await.unwrap();
    client.pair(&id, &host.code).await.unwrap();
    let (_, session) = timeout(WAIT, host.waiting).await.unwrap().unwrap().unwrap();
    let frames = session.frame_sender().unwrap();
    // Some longer than a pipe holds, and one empty.
    let sent: Vec<Vec<u8>> = [1, 200 * 1024, 0, 3, 70 * 1024, 5]
        .iter()
        .zip(1u8..)
        .map(|(&length, byte)| vec![byte; length])
        .collect();
    let sending = async {
        for frame in &sent {
            send(&frames, frame.clone()).await;
        }
    };
    let receiving = async {
        for frame in &sent {
            assert!(read_frame(&mut pipe).await == *frame);
        }
    };
    tokio::join!(sending, receiving);
    client.end().await.unwrap();
    drain(pipe).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_browsing_caller_opens_the_frames_once_and_before_pairing() {
    let desktop = Desktop::start().await;
    let mut client = desktop.client().await;
    let other = desktop.client().await;
    let denied = client.open_frames().await.unwrap_err();
    assert!(denied.starts_with(&error("AccessDenied")), "{denied}");
    let host = Hosting::start().await;
    let (id, ..) = looking(&mut client, &desktop, &host).await;
    let denied = other.open_frames().await.unwrap_err();
    assert!(denied.starts_with(&error("AccessDenied")), "{denied}");
    let pipe = client.open_frames().await.unwrap();
    let second = client.open_frames().await.unwrap_err();
    assert!(second.starts_with(&error("Failed")), "{second}");
    client.pair(&id, &host.code).await.unwrap();
    let live = client.open_frames().await.unwrap_err();
    assert!(live.starts_with(&error("Failed")), "{live}");
    // Once that session is over, the next one may have a pipe.
    client.end().await.unwrap();
    drain(pipe).await;
    client.open_frames().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stalled_frame_reader_delays_no_ending_by_the_helper() {
    let (_desktop, mut client, mut session, pipe) = stalled().await;
    // The control messages still pass: it is not ended for silence.
    lasts(&mut session, Duration::from_secs(3)).await;
    timeout(PROMPT, client.end()).await.unwrap().unwrap();
    assert_eq!(ended(&mut session).await, BY_PEER);
    assert_eq!(client.session_ended().await, why("helper", "ended"));
    drain(pipe).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stalled_frame_reader_delays_no_ending_by_the_host_or_the_search() {
    let (_desktop, mut client, session, pipe) = stalled().await;
    session.end();
    assert_eq!(
        timeout(PROMPT, client.session_ended()).await.unwrap(),
        why("helper", "ended-by-peer")
    );
    drain(pipe).await;

    let (_desktop, client, mut session, pipe) = stalled().await;
    timeout(PROMPT, client.stop_browsing())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ended(&mut session).await, BY_PEER);
    drain(pipe).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_caller_that_leaves_or_the_service_stopping_closes_the_frames() {
    let (_desktop, client, mut session, pipe) = stalled().await;
    client.connection.close().await.unwrap();
    assert_eq!(ended(&mut session).await, BY_PEER);
    drain(pipe).await;

    let (mut desktop, _client, mut session, pipe) = stalled().await;
    desktop.bus.0.kill().unwrap();
    timeout(PROMPT, &mut desktop.service)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(ended(&mut session).await, BY_PEER);
    drain(pipe).await;

    // Also one that no session has used.
    let desktop = Desktop::start().await;
    let mut client = desktop.client().await;
    let host = Hosting::start().await;
    looking(&mut client, &desktop, &host).await;
    let pipe = client.open_frames().await.unwrap();
    client.stop_browsing().await.unwrap();
    drain(pipe).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_frame_reader_leaves_the_frames_discarded() {
    let (_desktop, mut client, mut session, pipe) = stalled().await;
    drop(pipe);
    let frames = session.frame_sender().unwrap();
    for _ in 0..100 {
        send(&frames, vec![0; 64 * 1024]).await;
    }
    lasts(&mut session, Duration::from_millis(500)).await;
    client.end().await.unwrap();
    assert_eq!(client.session_ended().await, why("helper", "ended"));
}
