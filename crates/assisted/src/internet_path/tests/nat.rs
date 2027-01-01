//! The relay, the host and the helper of the two-NAT proof (ADR 0037, step
//! 3b), and the hostile peers, their victims and the delayed session of step
//! 3's measurements, each run by `scripts/tuna-assist-internet-nat-proof` in a network
//! namespace of its own. Without the script's environment they return at
//! once: alone they prove nothing.
//!
//! What they say to the script are lines with `NAT:` in them.

use std::io::Write;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;

use iroh::TransportAddr;
use tokio::time::{interval, sleep, Instant};

use super::*;

/// Where the script's relay listens.
const HTTPS: u16 = 443;
/// A real plain `http` listener, so that the capture would show a use of it.
const HTTP: u16 = 80;
/// The port iroh tries for QUIC address discovery when given only a URL.
const QUIC: u16 = 7842;
/// How long hole punching is given before a path is called the relay's alone,
/// and how long a direct path is held so that the capture holds the session.
const PUNCH: Duration = Duration::from_secs(5);
const HOLD: Duration = Duration::from_secs(3);
/// The synthetic video of a delayed session: the encoder's 4 Mbit/s target
/// (`encoder.rs`) as frames of one size, at 30 a second.
const FRAME_RATE: u32 = 30;
const FRAME_LEN: usize = 4_000_000 / 8 / FRAME_RATE as usize;
const STREAMED: Duration = Duration::from_secs(10);
/// The least round trip that shows the script's delay of 150 ms was added. A
/// loaded machine only makes it longer.
const DELAYED_RTT: Duration = Duration::from_millis(140);
/// A code of the right form, for a host that never answers.
const ANY_CODE: &str = "AAAAA-AAAAA";

/// Whether this is a plain `cargo test`: a role has nothing to do there, for
/// only the script sets its environment. The script waits for what each role
/// says, so a role that returned here would fail it.
fn outside_the_script() -> bool {
    std::env::var_os("TUNA_ASSIST_NAT_DIR").is_none()
}

fn var(name: &str) -> String {
    let name = format!("TUNA_ASSIST_NAT_{name}");
    std::env::var(&name).unwrap_or_else(|_| panic!("{name} is the script's to set"))
}

fn say(line: &str) {
    let mut out = std::io::stdout();
    writeln!(out, "NAT: {line}").unwrap();
    out.flush().unwrap();
}

fn shared(name: &str) -> PathBuf {
    PathBuf::from(var("DIR")).join(name)
}

/// [`builder`]'s, trusting the root the relay made for this run.
fn trusting(setting: &RelaySetting, alpns: Vec<Vec<u8>>) -> (&Relay, Builder) {
    let root = CertificateDer::from(std::fs::read(shared("root.der")).unwrap());
    let (relay, builder) = builder(setting, alpns).unwrap();
    (
        relay,
        builder.ca_tls_config(CaTlsConfig::custom_roots([root])),
    )
}

fn setting() -> RelaySetting {
    RelaySetting::from_text(&format!("https://{}", var("RELAY")), TOKEN).unwrap()
}

/// Waits for the path of the case: in `direct`, that the selected path is to
/// the other side's NAT. In `relay`, that after hole punching has had its time
/// there is still no path but the relay.
async fn path_of_the_case(session: &Session) {
    match var("CASE").as_str() {
        "direct" => {
            let peer: IpAddr = var("PEER").parse().unwrap();
            let found = async {
                loop {
                    let paths = session.connection().paths();
                    if let Some(path) = paths.iter().find(|path| path.is_selected()) {
                        if let TransportAddr::Ip(to) = path.remote_addr() {
                            if to.ip().to_canonical() == peer {
                                return *to;
                            }
                        }
                    }
                    drop(paths);
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            };
            let Ok(to) = timeout(WAIT, found).await else {
                panic!("no direct path: {:?}", session.connection().paths());
            };
            say(&format!("path direct {to}"));
        }
        "relay" => {
            tokio::time::sleep(PUNCH).await;
            let paths = session.connection().paths();
            assert!(!paths.is_empty());
            assert!(
                paths
                    .iter()
                    .all(|path| matches!(path.remote_addr(), TransportAddr::Relay(_))),
                "{paths:?}"
            );
            say("path relay");
        }
        other => panic!("no case {other}"),
    }
}

/// Whether the script asked for the video of the delay measurement.
fn streaming() -> bool {
    std::env::var_os("TUNA_ASSIST_NAT_STREAM").is_some()
}

/// The round trip of the selected path.
fn round_trip(session: &Session) -> Duration {
    let paths = session.connection().paths();
    let selected = paths.iter().find(|path| path.is_selected());
    selected.expect("a selected path").rtt()
}

/// Offers the video for [`STREAMED`], dropping a frame when there is no place
/// for it, as the service does. Says what was queued, and whether the session
/// was still there: neither is judged.
async fn stream_video(session: &mut Session) {
    let frames = session.frame_sender().unwrap();
    let mut tick = interval(Duration::from_secs(1) / FRAME_RATE);
    let offered = STREAMED.as_secs() as u32 * FRAME_RATE;
    let mut queued = 0;
    for _ in 0..offered {
        tick.tick().await;
        if frames
            .reserve()
            .is_some_and(|slot| slot.send(vec![0; FRAME_LEN]))
        {
            queued += 1;
        }
    }
    say(&format!("queued {queued} of {offered} frames"));
}

/// Takes the video until the host says it is over or the session ends.
async fn watch_video(session: &mut Session) {
    let mut frames = session.take_frames().unwrap();
    let (mut first, mut last, mut count, mut bytes) = (None, Instant::now(), 0u32, 0);
    let end = {
        let over = session.event();
        tokio::pin!(over);
        loop {
            tokio::select! {
                event = &mut over => break event,
                Some(frame) = frames.next() => {
                    last = Instant::now();
                    count += 1;
                    // The first only starts the clock.
                    match first {
                        None => first = Some(last),
                        Some(_) => bytes += frame.len(),
                    }
                }
            }
        }
    };
    let span = first.map_or(0.0, |first| (last - first).as_secs_f64());
    let rate = if span > 0.0 {
        bytes as f64 * 8.0 / span / 1e6
    } else {
        0.0
    };
    assert!(count > 0, "no frame arrived: {end:?}");
    say(&format!(
        "video {count} frames, {rate:.2} Mbit/s over {span:.2} s, then {end:?}"
    ));
}

/// An endpoint of a hostile peer, trusting the test relay.
async fn hostile_endpoint(setting: &RelaySetting, alpns: Vec<Vec<u8>>) -> Endpoint {
    let (_, builder) = trusting(setting, alpns);
    online(builder).await.unwrap()
}

/// Gives the endpoint the script's canaries as addresses of its own, and waits
/// until it holds them all: from then on iroh offers them to its peers.
async fn offer(endpoint: &Endpoint) {
    let canaries: Vec<SocketAddr> = var("CANARIES")
        .split(' ')
        .map(|canary| canary.parse().unwrap())
        .collect();
    for canary in &canaries {
        endpoint.add_external_addr(*canary).await;
    }
    let held = async {
        while !canaries
            .iter()
            .all(|canary| endpoint.addr().ip_addrs().any(|held| held == canary))
        {
            sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(WAIT, held).await.unwrap();
}

/// A host that waits for a helper that never proves the code.
#[tokio::test(flavor = "multi_thread")]
async fn nat_victim_host() {
    if outside_the_script() {
        return;
    }
    let setting = setting();
    let signer = key();
    let now = std::time::Instant::now();
    let mut invitation = Invitation::new(signer.identity(), now).unwrap();
    let code = invitation.code(now).unwrap().reveal().to_string();
    let id = invitation.id();
    let (_, builder) = trusting(&setting, vec![PAIRING_ALPN.to_vec()]);
    let host = host_on(invitation, signer, builder).await.unwrap();
    let endpoint = iroh::EndpointId::from_bytes(&host.endpoint_key()).unwrap();
    let text = InternetInvitation::new(endpoint, id, code.parse().unwrap()).encode();
    say(&format!("invitation {}", text.as_str()));
    // Until the script closes the pipe.
    let end = tokio::task::spawn_blocking(|| std::io::stdin().read_line(&mut String::new()));
    tokio::select! {
        paired = host.run_session(Timing::default(), |_| {}) => {
            panic!("the host stopped waiting: {:?}", paired.map(|(paired, _)| paired));
        }
        line = end => { line.unwrap().unwrap(); }
    }
}

/// Connects to the waiting host, offers the canaries and sends not one byte of
/// the handshake.
#[tokio::test(flavor = "multi_thread")]
async fn nat_hostile_helper() {
    if outside_the_script() {
        return;
    }
    let setting = setting();
    let invitation: InternetInvitation = var("INVITATION").parse().unwrap();
    let (host, _, _) = invitation.into_parts();
    let endpoint = hostile_endpoint(&setting, Vec::new()).await;
    // Before connecting, so that the first round already has them.
    offer(&endpoint).await;
    let address = EndpointAddr::new(host).with_relay_url(setting.relay().unwrap().url().clone());
    let connection = timeout(WAIT, endpoint.connect(address, SESSION_ALPN))
        .await
        .unwrap()
        .unwrap();
    say("offered");
    timeout(WAIT, connection.closed()).await.unwrap();
    say("closed");
}

/// Offers the canaries to the helper that connects, and never answers it.
#[tokio::test(flavor = "multi_thread")]
async fn nat_hostile_host() {
    if outside_the_script() {
        return;
    }
    let setting = setting();
    let endpoint = hostile_endpoint(&setting, vec![SESSION_ALPN.to_vec()]).await;
    let text = InternetInvitation::new(endpoint.id(), [7; 16], ANY_CODE.parse().unwrap()).encode();
    say(&format!("invitation {}", text.as_str()));
    let incoming = timeout(WAIT, endpoint.accept()).await.unwrap().unwrap();
    let connection = timeout(WAIT, incoming.accept().unwrap())
        .await
        .unwrap()
        .unwrap();
    // After the handshake, so that the invitation and the first packets carry
    // none of them.
    offer(&endpoint).await;
    say("offered");
    timeout(WAIT, connection.closed()).await.unwrap();
    say("closed");
}

/// A helper whose host never answers.
#[tokio::test(flavor = "multi_thread")]
async fn nat_victim_helper() {
    if outside_the_script() {
        return;
    }
    let setting = setting();
    let signer = key();
    let (relay, builder) = trusting(&setting, Vec::new());
    let invitation = var("INVITATION").parse().unwrap();
    let joining = join_on(invitation, &signer, relay, builder, Timing::default());
    let refused = timeout(WAIT, joining).await.unwrap();
    assert!(refused.is_err(), "the helper paired with the hostile host");
    say("closed");
}

#[tokio::test(flavor = "multi_thread")]
async fn nat_relay() {
    if outside_the_script() {
        return;
    }
    let ip = var("RELAY").parse().unwrap();
    let relay = TestRelay::start_on(ip, HTTPS, HTTP, Some(QUIC)).await;
    std::fs::write(shared("root.der"), &relay.root).unwrap();
    say("ready");
    // Until the script closes the pipe.
    let end = tokio::task::spawn_blocking(|| std::io::stdin().read_line(&mut String::new()));
    end.await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn nat_host() {
    if outside_the_script() {
        return;
    }
    let setting = setting();
    let signer = key();
    let now = std::time::Instant::now();
    let mut invitation = Invitation::new(signer.identity(), now).unwrap();
    let code = invitation.code(now).unwrap().reveal().to_string();
    let id = invitation.id();
    let (_, builder) = trusting(&setting, vec![PAIRING_ALPN.to_vec()]);
    let host = host_on(invitation, signer, builder).await.unwrap();
    let endpoint = iroh::EndpointId::from_bytes(&host.endpoint_key()).unwrap();
    for (name, code) in [("invitation", code.clone()), ("wrong", wrong(&code))] {
        let text = InternetInvitation::new(endpoint, id, code.parse().unwrap()).encode();
        say(&format!("{name} {}", text.as_str()));
    }

    let run = host.run_session(Timing::default(), |_| {});
    let (_, mut session) = timeout(WAIT, run).await.unwrap().unwrap();
    say("paired");
    path_of_the_case(&session).await;
    if streaming() {
        let rtt = round_trip(&session);
        assert!(rtt >= DELAYED_RTT, "no delay: a round trip of {rtt:?}");
        say(&format!("rtt {rtt:?}"));
        stream_video(&mut session).await;
        // For the last frames to arrive.
        sleep(Duration::from_secs(1)).await;
        // A session that ended under the delay is recorded by both sides.
        session.send(Notice::Viewing);
        let end = timeout(WAIT, session.event()).await.unwrap();
        say(&format!("session {end:?}"));
    } else {
        tokio::time::sleep(HOLD).await;
        assert!(session.send(Notice::Viewing));
        assert_eq!(
            timeout(WAIT, session.event()).await.unwrap(),
            SessionEvent::Ended(SessionEnd::There(Cause::Stopped))
        );
    }
    say("ended");
}

#[tokio::test(flavor = "multi_thread")]
async fn nat_helper() {
    if outside_the_script() {
        return;
    }
    let setting = setting();
    let signer = key();
    let join = |text: String| {
        let (relay, builder) = trusting(&setting, Vec::new());
        let invitation = text.parse().unwrap();
        let joining = join_on(invitation, &signer, relay, builder, Timing::default());
        timeout(WAIT, joining)
    };
    if var("CASE") == "relay" {
        let refused = join(var("WRONG")).await.unwrap();
        assert_eq!(
            refused.err(),
            Some(RunError::Pairing(PairingError::Refused))
        );
        say("refused");
    }
    let (_, mut session) = join(var("INVITATION")).await.unwrap().unwrap();
    say("paired");
    path_of_the_case(&session).await;
    if streaming() {
        timeout(WAIT, watch_video(&mut session)).await.unwrap();
    } else {
        assert_eq!(
            timeout(WAIT, session.event()).await.unwrap(),
            SessionEvent::Viewing
        );
    }
    session.end();
    session.closed().await;
    say("ended");
}
