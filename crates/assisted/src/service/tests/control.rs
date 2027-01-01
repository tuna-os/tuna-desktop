//! Remote control of an allowed session (ADR 0030, step 2a), against a
//! stand-in portal on a private bus. Input goes to the stand-in EIS server
//! behind its `ConnectToEIS`; `G-ASSIST-CONTROL` is what shows it reaching a
//! real compositor.

use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::net::unix::pipe;
use tokio::time::timeout;

use super::screen::{answered, gone, hosting, remote_gone, Answer};
use super::*;
use crate::input::{InputMessage, InputSender};
use crate::session::{Notice, SessionEvent};

pub(super) struct PairedDesktops {
    pub(super) host_desktop: Desktop,
    pub(super) helper_desktop: Desktop,
    pub(super) host: Client,
    pub(super) helper: Client,
    pub(super) frames: pipe::Receiver,
}

pub(super) async fn next_frame(pipe: &mut pipe::Receiver) {
    timeout(WAIT, async {
        let len = pipe.read_u32().await.unwrap();
        let mut buf = vec![0u8; len as usize];
        pipe.read_exact(&mut buf).await.unwrap();
    })
    .await
    .expect("a video frame arrives");
}

async fn drain_pipe(mut pipe: pipe::Receiver) {
    let mut rest = Vec::new();
    timeout(PROMPT, pipe.read_to_end(&mut rest))
        .await
        .expect("the frame pipe closes")
        .unwrap();
}

pub(super) async fn paired_viewing(
    host_desktop: Desktop,
    helper_desktop: Desktop,
) -> PairedDesktops {
    let mut host = host_desktop.client().await;
    let mut helper = helper_desktop.client().await;

    let (code, _) = host.start().await.unwrap();
    let (invitation, key, sockets) = host_desktop.mdns.published.lock().unwrap().clone().unwrap();

    helper.browse().await.unwrap();
    let frames = helper.open_frames().await.unwrap();
    helper_desktop
        .mdns
        .discover(announcement(invitation, key, &sockets));
    let listed = helper.hosts_changed().await;
    assert_eq!(listed.len(), 1);

    helper.pair(&listed[0].0, &code).await.unwrap();
    assert_eq!(host.signal().await.0, "paired");

    host.allow().await.unwrap();
    host_desktop.portal.asked("OpenPipeWireRemote").await;

    let mut frames = frames;
    next_frame(&mut frames).await;

    PairedDesktops {
        host_desktop,
        helper_desktop,
        host,
        helper,
        frames,
    }
}

pub(super) async fn grant_control(pair: &mut PairedDesktops) {
    pair.helper.request_control().await.unwrap();
    assert_eq!(pair.host.control_changed().await, why("host", "requested"));
    pair.host.answer_control(true).await.unwrap();
    assert_eq!(pair.host.control_changed().await, why("host", "granted"));
    assert_eq!(
        pair.helper.control_changed().await,
        why("helper", "granted")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_session_owners_may_request_answer_and_stop_control() {
    let desktop = Desktop::start().await;
    let host_client = desktop.client().await;
    let helper_client = desktop.client().await;
    let other = desktop.client().await;

    // No invitation or search yet.
    for client in [&host_client, &helper_client, &other] {
        for call in [
            client.request_control().await,
            client.answer_control(true).await,
            client.stop_control().await,
        ] {
            let refused = call.unwrap_err();
            assert!(refused.starts_with(&error("AccessDenied")), "{refused}");
        }
    }

    // Waiting invitation and browsing without a session -> Failed for owner, AccessDenied for others.
    let (_code, _) = host_client.start().await.unwrap();
    helper_client.browse().await.unwrap();
    for call in [
        host_client.answer_control(true).await,
        host_client.stop_control().await,
        helper_client.request_control().await,
        helper_client.stop_control().await,
    ] {
        let refused = call.unwrap_err();
        assert!(refused.starts_with(&error("Failed")), "{refused}");
    }
    assert!(host_client
        .request_control()
        .await
        .unwrap_err()
        .starts_with(&error("AccessDenied")));
    assert!(helper_client
        .answer_control(true)
        .await
        .unwrap_err()
        .starts_with(&error("AccessDenied")));

    // Full paired viewing session across two services: check cross-side and third-party ownership.
    let mut pair = paired_viewing(Desktop::start().await, Desktop::start().await).await;
    let mut host_other = pair.host_desktop.client().await;
    let mut helper_other = pair.helper_desktop.client().await;

    // Wrong side or unrelated connection -> AccessDenied.
    for call in [
        pair.host.request_control().await,
        pair.helper.answer_control(true).await,
        host_other.answer_control(true).await,
        host_other.stop_control().await,
        helper_other.request_control().await,
        helper_other.stop_control().await,
    ] {
        let refused = call.unwrap_err();
        assert!(refused.starts_with(&error("AccessDenied")), "{refused}");
    }

    // Invalid state -> Failed.
    for call in [
        pair.host.answer_control(true).await,
        pair.host.stop_control().await,
        pair.helper.stop_control().await,
    ] {
        let refused = call.unwrap_err();
        assert!(refused.starts_with(&error("Failed")), "{refused}");
    }

    // While request is pending: duplicate RequestControl and StopControl fail.
    pair.helper.request_control().await.unwrap();
    assert_eq!(pair.host.control_changed().await, why("host", "requested"));
    assert!(pair
        .helper
        .request_control()
        .await
        .unwrap_err()
        .starts_with(&error("Failed")));
    assert!(pair
        .helper
        .stop_control()
        .await
        .unwrap_err()
        .starts_with(&error("Failed")));
    assert!(pair
        .host
        .stop_control()
        .await
        .unwrap_err()
        .starts_with(&error("Failed")));

    // While RemoteDesktop portal dialog is pending (Authorizing): duplicate AnswerControl and StopControl fail.
    pair.host_desktop.portal.remote_answer("Start", Answer::Ask);
    pair.host.answer_control(true).await.unwrap();
    pair.host_desktop.portal.remote_asked("Start").await;
    for call in [
        pair.host.answer_control(true).await,
        pair.host.answer_control(false).await,
        pair.host.stop_control().await,
    ] {
        let refused = call.unwrap_err();
        assert!(refused.starts_with(&error("Failed")), "{refused}");
    }

    // Finish session -> post-end calls fail.
    pair.host.end().await.unwrap();
    assert!(pair
        .host
        .answer_control(true)
        .await
        .unwrap_err()
        .starts_with(&error("Failed")));
    assert!(pair
        .helper
        .request_control()
        .await
        .unwrap_err()
        .starts_with(&error("Failed")));
    assert!(pair
        .host_desktop
        .portal
        .remote_methods()
        .contains(&"Start".into()));
    assert!(host_other.heard_nothing().await);
    assert!(helper_other.heard_nothing().await);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_remote_desktop_portal_call_before_allow_and_only_devices_asked() {
    let mut pair = paired_viewing(Desktop::start().await, Desktop::start().await).await;
    assert_eq!(pair.host_desktop.portal.remote_methods(), [""; 0]);

    // Helper requests control -> still no RemoteDesktop portal call until AnswerControl(true).
    pair.helper.request_control().await.unwrap();
    assert_eq!(pair.host.control_changed().await, why("host", "requested"));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(pair.host_desktop.portal.remote_methods(), [""; 0]);
    assert!(pair.helper.heard_nothing().await);

    // Hold RemoteDesktop Start to verify ControlGranted is NOT sent before Start succeeds.
    pair.host_desktop.portal.remote_answer("Start", Answer::Ask);
    pair.host.answer_control(true).await.unwrap();
    pair.host_desktop.portal.remote_asked("Start").await;
    assert!(pair.host.heard_nothing().await);
    assert!(pair.helper.heard_nothing().await);

    // Now test a clean grant and inspect the exact RemoteDesktop calls and bus connection.
    pair.host.end().await.unwrap();
    let mut pair = paired_viewing(Desktop::start().await, Desktop::start().await).await;
    grant_control(&mut pair).await;

    let methods = pair.host_desktop.portal.remote_methods();
    assert_eq!(
        methods,
        ["CreateSession", "SelectDevices", "Start", "ConnectToEIS"]
    );
    assert_ne!(
        pair.host_desktop.portal.remote_caller(),
        pair.host_desktop.portal.cast_caller()
    );
    let calls = pair.host_desktop.portal.remote_calls();
    assert_eq!(calls[0].0, "CreateSession");
    let select: Vec<_> = calls[1]
        .1
        .iter()
        .filter(|(name, _)| name != "handle_token")
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    assert_eq!(select, [("persist_mode", "U32(0)"), ("types", "U32(3)")]);
    assert_eq!(calls[2].0, "Start");
    let start_opts: Vec<_> = calls[2].1.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(start_opts, ["handle_token"]);
    assert_eq!(pair.host_desktop.portal.remote_desktop_closed(), [""; 0]);
    assert_eq!(pair.host_desktop.portal.closed(), [""; 0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn control_request_before_viewing_is_refused_without_prompt_and_keeps_view() {
    let desktop = Desktop::start().await;
    desktop.portal.answer("Start", Answer::Ask);
    let (mut host, mut session) = hosting(&desktop).await;

    // 1. Before Allow: request is refused immediately, no ControlChanged, no portal call.
    assert!(session.send(Notice::ControlRequest));
    assert_eq!(
        timeout(PROMPT, session.event()).await.unwrap(),
        SessionEvent::ControlRefused
    );
    assert!(host.heard_nothing().await);
    assert_eq!(desktop.portal.remote_methods(), [""; 0]);

    // 2. After Allow, while ScreenCast Start is still pending (before Viewing): refused too.
    host.allow().await.unwrap();
    desktop.portal.asked("Start").await;
    assert!(session.send(Notice::ControlRequest));
    assert_eq!(
        timeout(PROMPT, session.event()).await.unwrap(),
        SessionEvent::ControlRefused
    );
    assert!(host.heard_nothing().await);
    assert_eq!(desktop.portal.remote_methods(), [""; 0]);
    lasts(&mut session, Duration::from_millis(200)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn answer_control_false_refuses_and_keeps_view() {
    let mut pair = paired_viewing(Desktop::start().await, Desktop::start().await).await;
    pair.helper.request_control().await.unwrap();
    assert_eq!(pair.host.control_changed().await, why("host", "requested"));

    pair.host.answer_control(false).await.unwrap();
    assert_eq!(pair.host.control_changed().await, why("host", "refused"));
    assert_eq!(
        pair.helper.control_changed().await,
        why("helper", "refused")
    );
    assert_eq!(pair.host_desktop.portal.remote_methods(), [""; 0]);
    assert_eq!(pair.host_desktop.portal.closed(), [""; 0]);

    // ScreenCast view continues running.
    for _ in 0..3 {
        next_frame(&mut pair.frames).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn portal_refusal_on_control_sends_refused_and_keeps_view() {
    for (method, answer, devices) in [
        ("CreateSession", Answer::Error, Some(3)),
        ("SelectDevices", Answer::Respond(2), Some(3)),
        ("Start", Answer::Respond(1), Some(3)),
        ("Start", Answer::Respond(0), Some(0)),
        ("Start", Answer::Respond(0), None),
    ] {
        let mut pair = paired_viewing(Desktop::start().await, Desktop::start().await).await;
        pair.host_desktop.portal.remote_answer(method, answer);
        pair.host_desktop.portal.remote_devices(devices);

        pair.helper.request_control().await.unwrap();
        assert_eq!(pair.host.control_changed().await, why("host", "requested"));
        pair.host.answer_control(true).await.unwrap();

        assert_eq!(pair.host.control_changed().await, why("host", "refused"));
        assert_eq!(
            pair.helper.control_changed().await,
            why("helper", "refused")
        );
        remote_gone(&pair.host_desktop.portal).await;
        assert_eq!(pair.host_desktop.portal.closed(), [""; 0]);

        for _ in 0..3 {
            next_frame(&mut pair.frames).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_control_and_portal_close_end_only_remote_desktop_and_keep_view() {
    // 1. Host StopControl
    let mut pair = paired_viewing(Desktop::start().await, Desktop::start().await).await;
    grant_control(&mut pair).await;
    pair.host.stop_control().await.unwrap();
    remote_gone(&pair.host_desktop.portal).await;
    assert_eq!(
        pair.host_desktop.portal.remote_desktop_closed(),
        ["session"]
    );
    assert_eq!(pair.host_desktop.portal.closed(), [""; 0]);
    assert_eq!(pair.host.control_changed().await, why("host", "ended"));
    assert_eq!(pair.helper.control_changed().await, why("helper", "ended"));
    for _ in 0..3 {
        next_frame(&mut pair.frames).await;
    }

    // 2. Helper StopControl (sends control-stop)
    let mut pair = paired_viewing(Desktop::start().await, Desktop::start().await).await;
    grant_control(&mut pair).await;
    pair.helper.stop_control().await.unwrap();
    remote_gone(&pair.host_desktop.portal).await;
    assert_eq!(
        pair.host_desktop.portal.remote_desktop_closed(),
        ["session"]
    );
    assert_eq!(pair.host_desktop.portal.closed(), [""; 0]);
    assert_eq!(pair.host.control_changed().await, why("host", "ended"));
    assert_eq!(pair.helper.control_changed().await, why("helper", "ended"));
    for _ in 0..3 {
        next_frame(&mut pair.frames).await;
    }

    // 3. RemoteDesktop portal Session.Closed
    let mut pair = paired_viewing(Desktop::start().await, Desktop::start().await).await;
    grant_control(&mut pair).await;
    pair.host_desktop.portal.close_remote_session().await;
    remote_gone(&pair.host_desktop.portal).await;
    assert_eq!(pair.host_desktop.portal.closed(), [""; 0]);
    assert_eq!(pair.host.control_changed().await, why("host", "ended"));
    assert_eq!(pair.helper.control_changed().await, why("helper", "ended"));
    for _ in 0..3 {
        next_frame(&mut pair.frames).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn control_overrun_ends_only_remote_desktop_and_keeps_view() {
    let desktop = Desktop::start().await;
    let (mut host, mut session) = answered(&desktop).await;

    assert!(session.send(Notice::ControlRequest));
    assert_eq!(host.control_changed().await, why("host", "requested"));
    host.answer_control(true).await.unwrap();
    assert_eq!(host.control_changed().await, why("host", "granted"));
    assert_eq!(
        timeout(WAIT, session.event()).await.unwrap(),
        SessionEvent::ControlGranted
    );

    let mut input = session.open_input().await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        for _ in 0..30 {
            if input
                .send(InputMessage::Motion { x: 1, y: 1 })
                .await
                .is_err()
            {
                break;
            }
        }
        if let Ok(SessionEvent::ControlEnded) =
            timeout(Duration::from_millis(20), session.event()).await
        {
            break;
        }
    }
    assert_eq!(host.control_changed().await, why("host", "ended"));
    remote_gone(&desktop.portal).await;
    assert_eq!(desktop.portal.remote_desktop_closed(), ["session"]);
    assert_eq!(desktop.portal.closed(), [""; 0]);
    lasts(&mut session, Duration::from_millis(300)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn every_full_session_ending_closes_both_portal_sessions() {
    async fn control_on(desktop: &Desktop) -> (Client, Session) {
        let (mut host, mut session) = answered(desktop).await;
        assert!(session.send(Notice::ControlRequest));
        assert_eq!(host.control_changed().await, why("host", "requested"));
        host.answer_control(true).await.unwrap();
        assert_eq!(host.control_changed().await, why("host", "granted"));
        assert_eq!(
            timeout(WAIT, session.event()).await.unwrap(),
            SessionEvent::ControlGranted
        );
        (host, session)
    }

    async fn both_closed(desktop: &Desktop) {
        gone(&desktop.portal).await;
        remote_gone(&desktop.portal).await;
        assert!(desktop.portal.closed().contains(&"session"));
        assert!(desktop.portal.remote_desktop_closed().contains(&"session"));
    }

    // 1. Host End() while control is on
    let desktop = Desktop::start().await;
    let (host, _session) = control_on(&desktop).await;
    host.end().await.unwrap();
    both_closed(&desktop).await;

    // 2. Host End() while RemoteDesktop Start is still pending (Authorizing)
    let desktop = Desktop::start().await;
    desktop.portal.remote_answer("Start", Answer::Ask);
    let (mut host, session) = answered(&desktop).await;
    assert!(session.send(Notice::ControlRequest));
    assert_eq!(host.control_changed().await, why("host", "requested"));
    host.answer_control(true).await.unwrap();
    desktop.portal.remote_asked("Start").await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    host.end().await.unwrap();
    gone(&desktop.portal).await;
    remote_gone(&desktop.portal).await;
    assert_eq!(desktop.portal.closed(), ["session"]);
    assert_eq!(
        desktop.portal.remote_desktop_closed(),
        ["request", "session"]
    );

    // 3. Helper ending session
    let desktop = Desktop::start().await;
    let (_host, session) = control_on(&desktop).await;
    session.end();
    both_closed(&desktop).await;

    // 4. Lock
    let desktop = Desktop::start().await;
    let (mut host, _session) = control_on(&desktop).await;
    desktop.saver.lock().await;
    assert_eq!(host.session_ended().await, why("host", "locked"));
    both_closed(&desktop).await;

    // 5. ScreenCast portal closing its session
    let desktop = Desktop::start().await;
    let (mut host, _session) = control_on(&desktop).await;
    desktop.portal.close_session().await;
    assert_eq!(host.session_ended().await, why("host", "portal"));
    both_closed(&desktop).await;

    // 6. Host caller disconnecting
    let desktop = Desktop::start().await;
    let (host, _session) = control_on(&desktop).await;
    host.connection.close().await.unwrap();
    both_closed(&desktop).await;

    // 7. Service stopping
    let desktop = Desktop::start().await;
    let (_host, _session) = control_on(&desktop).await;
    desktop.served.clone().close().await.unwrap();
    both_closed(&desktop).await;

    // 8. Session lifetime
    let timing = Timing {
        lifetime: Duration::from_secs(3),
        ..Timing::default()
    };
    let desktop = Desktop::timed(vec![loopback()], ANSWER, timing).await;
    let (_host, _session) = control_on(&desktop).await;
    both_closed(&desktop).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn control_answer_timeout_refuses_and_keeps_view() {
    let host_desktop = Desktop::controlling(Duration::from_secs(1), CONTROL_COOLDOWN).await;
    let mut pair = paired_viewing(host_desktop, Desktop::start().await).await;

    pair.helper.request_control().await.unwrap();
    assert_eq!(pair.host.control_changed().await, why("host", "requested"));

    // No answer within 1 s -> refused on both sides, no RemoteDesktop portal call.
    assert_eq!(pair.host.control_changed().await, why("host", "refused"));
    assert_eq!(
        pair.helper.control_changed().await,
        why("helper", "refused")
    );
    assert_eq!(pair.host_desktop.portal.remote_methods(), [""; 0]);
    assert!(pair
        .host
        .answer_control(true)
        .await
        .unwrap_err()
        .starts_with(&error("Failed")));

    // ScreenCast view continues running.
    for _ in 0..3 {
        next_frame(&mut pair.frames).await;
    }
    pair.host.end().await.unwrap();
    drain_pipe(pair.frames).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn control_cooldown_refuses_without_prompt_until_it_passes() {
    // Default 10 s cooldown refuses an immediate re-request without prompting.
    let mut pair = paired_viewing(Desktop::start().await, Desktop::start().await).await;
    pair.helper.request_control().await.unwrap();
    assert_eq!(pair.host.control_changed().await, why("host", "requested"));
    pair.host.answer_control(false).await.unwrap();
    assert_eq!(pair.host.control_changed().await, why("host", "refused"));
    assert_eq!(
        pair.helper.control_changed().await,
        why("helper", "refused")
    );

    pair.helper.request_control().await.unwrap();
    assert_eq!(
        pair.helper.control_changed().await,
        why("helper", "refused")
    );
    assert!(pair.host.heard_nothing().await);
    assert_eq!(pair.host_desktop.portal.remote_methods(), [""; 0]);
    pair.host.end().await.unwrap();
    drain_pipe(pair.frames).await;

    // With a shorter cooldown, requests within it are refused and a request after it prompts and
    // can grant. It is long enough that a loaded runner is still within it at the first request.
    let cooldown = Duration::from_secs(5);
    let host_desktop = Desktop::controlling(CONTROL_ANSWER, cooldown).await;
    let mut pair = paired_viewing(host_desktop, Desktop::start().await).await;
    grant_control(&mut pair).await;
    pair.host.stop_control().await.unwrap();
    remote_gone(&pair.host_desktop.portal).await;
    assert_eq!(pair.host.control_changed().await, why("host", "ended"));
    assert_eq!(pair.helper.control_changed().await, why("helper", "ended"));

    // Within the cooldown -> refused without prompting.
    pair.helper.request_control().await.unwrap();
    assert_eq!(
        pair.helper.control_changed().await,
        why("helper", "refused")
    );
    assert!(pair.host.heard_nothing().await);

    // After cooldown passes -> prompts and grants again.
    tokio::time::sleep(cooldown).await;
    grant_control(&mut pair).await;
    pair.host.end().await.unwrap();
    drain_pipe(pair.frames).await;
}

/// The helper, on the library, is granted control and opens its input stream.
async fn typing(desktop: &Desktop) -> (Client, Session, InputSender) {
    let (mut host, mut session) = answered(desktop).await;
    assert!(session.send(Notice::ControlRequest));
    assert_eq!(host.control_changed().await, why("host", "requested"));
    host.answer_control(true).await.unwrap();
    assert_eq!(host.control_changed().await, why("host", "granted"));
    let granted = timeout(WAIT, session.event()).await.expect("an event");
    assert_eq!(granted, SessionEvent::ControlGranted);
    let input = session.open_input().await.expect("an input stream");
    (host, session, input)
}

async fn press(input: &mut InputSender, messages: &[InputMessage]) {
    for message in messages {
        input.send(*message).await.unwrap();
    }
}

const A_DOWN: InputMessage = InputMessage::Key {
    code: 30,
    pressed: true,
};
const LEFT_DOWN: InputMessage = InputMessage::Button {
    code: 0x110,
    pressed: true,
};
const CORNER: InputMessage = InputMessage::Motion {
    x: u16::MAX,
    y: u16::MAX,
};
const FIRST: InputMessage = InputMessage::Motion { x: 0, y: 0 };

#[tokio::test(flavor = "multi_thread")]
async fn a_granted_helpers_input_reaches_eis_and_is_released_when_control_is_stopped() {
    let desktop = Desktop::start().await;
    let (host, _session, mut input) = typing(&desktop).await;
    let scroll = InputMessage::Scroll { dx: 1, dy: -2 };
    press(&mut input, &[FIRST, CORNER, A_DOWN, LEFT_DOWN, scroll]).await;
    let got = desktop.portal.received("scroll 120 -240").await;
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
    host.stop_control().await.unwrap();
    let got = desktop.portal.received("closed").await;
    assert_eq!(got[5..], ["button 272 0", "key 30 0", "closed"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn held_input_is_released_when_the_session_ends_or_the_portal_closes_control() {
    for portal_closes in [false, true] {
        let desktop = Desktop::start().await;
        let (host, _session, mut input) = typing(&desktop).await;
        press(&mut input, &[A_DOWN]).await;
        desktop.portal.received("key 30 1").await;
        if portal_closes {
            desktop.portal.close_remote_session().await;
        } else {
            host.end().await.unwrap();
        }
        let got = desktop.portal.received("closed").await;
        assert_eq!(got, ["key 30 1", "key 30 0", "closed"], "{portal_closes}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_pointer_moves_only_on_the_region_of_the_shared_monitor() {
    const SIZE: (i32, i32) = (1280, 800);
    type Case<'a> = (
        Option<((i32, i32), (i32, i32))>,
        Option<&'a [(i32, i32)]>,
        Option<&'a str>,
    );
    let two = [(0, 0, 1280, 800), (1280, 0, 1280, 800)];
    let cases: [Case; 5] = [
        // The second monitor.
        (
            Some(((1280, 0), SIZE)),
            Some(&[(0, 0), (1280, 0)]),
            Some("motion 1280 0"),
        ),
        // A layout that does not start at zero: the same position is the
        // first region.
        (
            Some(((1280, 0), SIZE)),
            Some(&[(1280, 0), (2560, 0)]),
            Some("motion 0 0"),
        ),
        // No region where the stream is, no layout, and no geometry.
        (Some(((100, 0), SIZE)), Some(&[(0, 0)]), None),
        (Some(((0, 0), SIZE)), None, None),
        (None, Some(&[(0, 0)]), None),
    ];
    for (stream, layout, moved) in cases {
        let desktop = Desktop::start().await;
        desktop.portal.places(stream, layout, &two);
        let (_host, _session, mut input) = typing(&desktop).await;
        press(&mut input, &[FIRST, A_DOWN]).await;
        let got = desktop.portal.received("key 30 1").await;
        let mut expected: Vec<&str> = moved.into_iter().collect();
        expected.push("key 30 1");
        assert_eq!(got, expected, "{stream:?} {layout:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn control_is_refused_when_eis_cannot_be_had() {
    let mut pair = paired_viewing(Desktop::start().await, Desktop::start().await).await;
    pair.host_desktop
        .portal
        .remote_answer("ConnectToEIS", Answer::Error);
    pair.helper.request_control().await.unwrap();
    assert_eq!(pair.host.control_changed().await, why("host", "requested"));
    pair.host.answer_control(true).await.unwrap();
    assert_eq!(pair.host.control_changed().await, why("host", "refused"));
    next_frame(&mut pair.frames).await;
}
