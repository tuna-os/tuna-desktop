//! The helper's input handoff (ADR 0030, step 4b-i): `OpenInput` on a private
//! bus, two services over loopback, and the stand-in EIS server on the host.

use std::os::fd::OwnedFd;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::net::unix::pipe;
use tokio::time::{sleep, timeout};

use super::control::{grant_control, next_frame, paired_viewing, PairedDesktops};
use super::*;
use crate::input::InputMessage;

impl Client {
    async fn open_input(&self) -> Result<pipe::Sender, String> {
        let fd: zbus::OwnedFd = self.call("OpenInput").await?;
        Ok(pipe::Sender::from_owned_fd(OwnedFd::from(fd)).expect("the write end of a pipe"))
    }
}

const A_DOWN: InputMessage = InputMessage::Key {
    code: 30,
    pressed: true,
};
const B_DOWN: InputMessage = InputMessage::Key {
    code: 48,
    pressed: true,
};

/// A host that may be asked for control again at once.
async fn pair() -> PairedDesktops {
    let host = Desktop::controlling(CONTROL_ANSWER, Duration::from_millis(1)).await;
    paired_viewing(host, Desktop::start().await).await
}

fn frame(message: InputMessage) -> Vec<u8> {
    let bytes = message.encode();
    [&(bytes.len() as u16).to_be_bytes()[..], &bytes].concat()
}

async fn write(input: &mut pipe::Sender, bytes: &[u8]) {
    timeout(WAIT, input.write_all(bytes))
        .await
        .expect("the service reads")
        .expect("the pipe is open");
}

/// The service's end is closed now.
async fn assert_closed(input: &mut pipe::Sender) {
    let written = timeout(PROMPT, input.write_all(&frame(B_DOWN)))
        .await
        .expect("a write to a closed pipe does not block");
    assert!(written.is_err(), "the pipe is still open");
}

/// The service closes its end, in its own time.
async fn closes(input: &mut pipe::Sender) {
    timeout(WAIT, async {
        while input.write_all(&frame(B_DOWN)).await.is_ok() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the pipe closes");
}

async fn ended_on_both_sides(pair: &mut PairedDesktops) {
    assert_eq!(pair.host.control_changed().await, why("host", "ended"));
    assert_eq!(pair.helper.control_changed().await, why("helper", "ended"));
}

async fn refused(client: &Client, name: &str) {
    let refused = client.open_input().await.map(drop).unwrap_err();
    assert!(refused.starts_with(&error(name)), "{refused}");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_helper_with_control_on_may_open_input_and_once_for_each_grant() {
    let mut pair = pair().await;
    let other = pair.helper_desktop.client().await;
    // The host's side, and another connection on either bus.
    refused(&pair.host, "AccessDenied").await;
    refused(&other, "AccessDenied").await;
    // Before the grant, also while the request waits.
    refused(&pair.helper, "Failed").await;
    pair.helper.request_control().await.unwrap();
    assert_eq!(pair.host.control_changed().await, why("host", "requested"));
    refused(&pair.helper, "Failed").await;
    pair.host.answer_control(true).await.unwrap();
    assert_eq!(pair.host.control_changed().await, why("host", "granted"));
    assert_eq!(
        pair.helper.control_changed().await,
        why("helper", "granted")
    );

    refused(&pair.host, "AccessDenied").await;
    refused(&other, "AccessDenied").await;
    let mut input = pair.helper.open_input().await.unwrap();
    refused(&pair.helper, "Failed").await;
    // The app closing its end does not make room for another.
    write(&mut input, &frame(A_DOWN)).await;
    pair.host_desktop.portal.received("key 30 1").await;
    drop(input);
    refused(&pair.helper, "Failed").await;

    pair.helper.stop_control().await.unwrap();
    ended_on_both_sides(&mut pair).await;
    refused(&pair.helper, "Failed").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn input_written_in_pieces_reaches_eis_and_a_second_grant_has_its_own_pipe() {
    let mut pair = pair().await;
    grant_control(&mut pair).await;
    let mut input = pair.helper.open_input().await.unwrap();
    let messages = [
        InputMessage::Motion { x: 0, y: 0 },
        InputMessage::Motion {
            x: u16::MAX,
            y: u16::MAX,
        },
        A_DOWN,
        InputMessage::Button {
            code: 0x110,
            pressed: true,
        },
        InputMessage::Scroll { dx: 1, dy: -2 },
    ];
    let bytes: Vec<u8> = messages.into_iter().flat_map(frame).collect();
    for byte in bytes {
        write(&mut input, &[byte]).await;
        sleep(Duration::from_millis(2)).await;
    }
    let got = pair.host_desktop.portal.received("scroll 120 -240").await;
    assert_eq!(
        got,
        [
            "motion 0 0",
            "motion 1279 799",
            "key 30 1",
            "button 272 1",
            "scroll 120 -240"
        ]
    );

    pair.host.stop_control().await.unwrap();
    ended_on_both_sides(&mut pair).await;
    assert_closed(&mut input).await;

    grant_control(&mut pair).await;
    let mut input = pair.helper.open_input().await.unwrap();
    write(&mut input, &frame(B_DOWN)).await;
    pair.host_desktop.portal.received("key 48 1").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn every_end_of_control_closes_the_pipe_and_keeps_the_view() {
    #[derive(Debug)]
    enum By {
        Helper,
        Host,
        Portal,
    }
    // With half a message unread, and with nothing written at all.
    for by in [By::Helper, By::Host, By::Portal] {
        for half in [false, true] {
            let mut pair = pair().await;
            grant_control(&mut pair).await;
            let mut input = pair.helper.open_input().await.unwrap();
            if half {
                write(&mut input, &frame(A_DOWN)).await;
                pair.host_desktop.portal.received("key 30 1").await;
                write(&mut input, &frame(B_DOWN)[..3]).await;
                // Nothing waits on the blocked input.
                for _ in 0..3 {
                    next_frame(&mut pair.frames).await;
                }
            }
            match by {
                By::Helper => pair.helper.stop_control().await.unwrap(),
                By::Host => pair.host.stop_control().await.unwrap(),
                By::Portal => pair.host_desktop.portal.close_remote_session().await,
            }
            ended_on_both_sides(&mut pair).await;
            assert_closed(&mut input).await;
            // The session and its frames go on, and control can be had again.
            for _ in 0..3 {
                next_frame(&mut pair.frames).await;
            }
            grant_control(&mut pair).await;
            let mut input = pair.helper.open_input().await.unwrap();
            write(&mut input, &frame(B_DOWN)).await;
            pair.host_desktop.portal.received("key 48 1").await;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn every_end_of_the_session_closes_the_pipe() {
    #[derive(Debug)]
    enum By {
        Host,
        Helper,
        StopBrowsing,
        Caller,
        Service,
    }
    for by in [
        By::Host,
        By::Helper,
        By::StopBrowsing,
        By::Caller,
        By::Service,
    ] {
        let mut pair = pair().await;
        grant_control(&mut pair).await;
        let mut input = pair.helper.open_input().await.unwrap();
        write(&mut input, &frame(A_DOWN)).await;
        pair.host_desktop.portal.received("key 30 1").await;
        match by {
            By::Host => {
                pair.host.end().await.unwrap();
                assert_eq!(
                    pair.helper.session_ended().await,
                    why("helper", "ended-by-peer")
                );
                assert_closed(&mut input).await;
            }
            By::Helper => {
                pair.helper.end().await.unwrap();
                assert_closed(&mut input).await;
            }
            By::StopBrowsing => {
                pair.helper.stop_browsing().await.unwrap();
                assert_closed(&mut input).await;
            }
            By::Caller => {
                pair.helper.connection.clone().close().await.unwrap();
                closes(&mut input).await;
            }
            By::Service => {
                pair.helper_desktop.served.clone().close().await.unwrap();
                closes(&mut input).await;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_malformed_or_over_long_message_closes_the_pipe_and_stops_control() {
    let bad: [&[u8]; 4] = [
        // Over long: refused from its length, with nothing after it.
        &[0, 17],
        &[0xff, 0xff],
        // An unknown tag, and a press state that is neither 0 nor 1.
        &[0, 1, 9],
        &[0, 4, 1, 0, 30, 2],
    ];
    for bytes in bad {
        let mut pair = pair().await;
        grant_control(&mut pair).await;
        let mut input = pair.helper.open_input().await.unwrap();
        write(&mut input, &frame(A_DOWN)).await;
        pair.host_desktop.portal.received("key 30 1").await;
        // A good message behind the bad one is not forwarded.
        write(&mut input, &[bytes, &frame(B_DOWN)].concat()).await;
        ended_on_both_sides(&mut pair).await;
        assert_closed(&mut input).await;
        let got = pair.host_desktop.portal.received("closed").await;
        assert_eq!(got, ["key 30 1", "key 30 0", "closed"], "{bytes:?}");
        for _ in 0..3 {
            next_frame(&mut pair.frames).await;
        }
        grant_control(&mut pair).await;
    }
}
