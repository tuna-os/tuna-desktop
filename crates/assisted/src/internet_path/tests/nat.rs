//! The relay, the host and the helper of the two-NAT proof (ADR 0037, step
//! 3b), each run by `scripts/tuna-assist-internet-nat-proof` in a network
//! namespace of its own. Without the script's environment they return at
//! once: alone they prove nothing.
//!
//! What they say to the script are lines with `NAT:` in them.

use std::io::Write;
use std::net::IpAddr;
use std::path::PathBuf;

use iroh::TransportAddr;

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
    tokio::time::sleep(HOLD).await;
    assert!(session.send(Notice::Viewing));
    assert_eq!(
        timeout(WAIT, session.event()).await.unwrap(),
        SessionEvent::Ended(SessionEnd::There(Cause::Stopped))
    );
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
    assert_eq!(
        timeout(WAIT, session.event()).await.unwrap(),
        SessionEvent::Viewing
    );
    session.end();
    session.closed().await;
    say("ended");
}
