//! Test-only programs for `scripts/tuna-assist-net-proof` (ADR 0023, step
//! 3c-i) and `scripts/lib/tuna-assist-consent-proof.py` (ADR 0028, step 3).
//! Nothing installs or ships them.
//!
//! - `identity`: a stand-in `org.tunaos.Identity1` with a fresh p2panda key.
//!   It signs any pairing its caller asks for, without the caller check of
//!   `tuna-identityd`, so it belongs on the proof's private bus only.
//! - `client`: calls `org.tunaos.Assist1` for the commands it reads on stdin,
//!   one a line, over one connection, because an invitation and a search end
//!   when their caller leaves the bus. `ended` waits for `SessionEnded` and
//!   `changed` for `ControlChanged`.
//!
//! - `view ADDRESS PREFIX`: a helper of its own, on the library, listening on
//!   ADDRESS: it pairs, keeps the session and decodes the host's frames with
//!   `vp8dec` (ADR 0028, step 4b-ii). It asks for and stops control, keeps
//!   the host's answers (ADR 0030, step 2b), and sends the input it is told to
//!   on the session's input stream (step 3).
//!
//! Each answers on stdout with one line of tab-separated fields.

use std::collections::HashMap;
use std::error::Error;
use std::io::{BufRead, Write};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use n0_future::StreamExt;
use p2panda_core::{SigningKey, VerifyingKey};
use tokio::sync::{mpsc, oneshot};
use tuna_assist::{Role, SigningRequest};
use tuna_assisted::{
    pair_session, FrameReceiver, IdentitySigner, InputMessage, LanBrowser, Notice, Session,
    SessionEvent, SignError, Subnet, Timing, BUS_NAME, INTERFACE, OBJECT_PATH,
};
use zbus::{MatchRule, MessageStream, Variant};

/// A Matrix ID that must appear in nothing a side sends.
const USER_ID: &str = "@tuna-canary-account:canary.invalid";

/// What the view's caller has its session send.
enum Send {
    Notice(Notice),
    Input(InputMessage),
}

/// Those, and where the answer to whether each was sent goes.
type Notices = mpsc::UnboundedReceiver<(Send, oneshot::Sender<bool>)>;

/// How long `ended` and `changed` wait for the signal.
const ENDED: Duration = Duration::from_secs(30);

struct Identity(SigningKey);

fn array<const N: usize>(bytes: Vec<u8>) -> zbus::fdo::Result<[u8; N]> {
    bytes
        .try_into()
        .map_err(|_| zbus::fdo::Error::InvalidArgs(format!("expected {N} bytes")))
}

#[zbus::interface(name = "org.tunaos.Identity1")]
impl Identity {
    fn who_am_i(&self) -> HashMap<&'static str, Variant<'static>> {
        HashMap::from([
            ("user-id", Variant::from(USER_ID)),
            (
                "p2panda-key",
                Variant::from(self.0.verifying_key().to_hex()),
            ),
        ])
    }

    fn resolve_identity_key(&self, _p2panda_key: String) -> (String, bool) {
        (String::new(), false)
    }

    fn sign_assist_pairing(
        &self,
        role: String,
        invitation_id: Vec<u8>,
        host_endpoint: Vec<u8>,
        helper_endpoint: Vec<u8>,
        handshake_hash: Vec<u8>,
        peer_identity_key: String,
    ) -> zbus::fdo::Result<Vec<u8>> {
        let invalid = |what: &str| zbus::fdo::Error::InvalidArgs(what.into());
        let request = SigningRequest {
            role: match role.as_str() {
                "host" => Role::Host,
                "helper" => Role::Helper,
                _ => return Err(invalid("role")),
            },
            invitation: array(invitation_id)?,
            host_endpoint: array(host_endpoint)?,
            helper_endpoint: array(helper_endpoint)?,
            handshake_hash: array(handshake_hash)?,
            peer_identity: peer_identity_key
                .parse::<VerifyingKey>()
                .map_err(|_| invalid("peer identity key"))?,
        };
        let bytes = request.signed_bytes(&self.0.verifying_key());
        Ok(self.0.sign(&bytes).to_bytes().to_vec())
    }
}

fn say(fields: &[&str]) -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{}", fields.join("\t"))?;
    out.flush()
}

async fn identity() -> Result<(), Box<dyn Error>> {
    let key = SigningKey::generate();
    let public = key.verifying_key().to_hex();
    let _connection = zbus::connection::Builder::session()
        .serve_at("/org/tunaos/Identity1", Identity(key))
        .name("org.tunaos.Identity1")
        .build()
        .await?;
    say(&["ready", &public])?;
    std::future::pending().await
}

async fn call<B>(
    connection: &zbus::Connection,
    method: &str,
    body: &B,
) -> zbus::Result<zbus::Message>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    connection
        .call_method(Some(BUS_NAME), OBJECT_PATH, Some(INTERFACE), method, body)
        .await
}

/// The two strings of the next signal of `stream`.
async fn signal(stream: &mut MessageStream) -> Result<Vec<String>, Box<dyn Error>> {
    let message = tokio::time::timeout(ENDED, stream.next())
        .await?
        .ok_or("the bus closed")??;
    let (side, what): (String, String) = message.body().deserialize()?;
    Ok(vec![side, what])
}

async fn command(
    connection: &zbus::Connection,
    ended: &mut MessageStream,
    changed: &mut MessageStream,
    words: &[&str],
) -> Result<Vec<String>, Box<dyn Error>> {
    Ok(match words {
        ["start"] => {
            let reply = call(connection, "StartInvitation", &()).await?;
            let (code, label): (String, String) = reply.body().deserialize()?;
            vec![code, label]
        }
        ["state"] => {
            let reply = call(connection, "GetState", &()).await?;
            let (state, peer, user): (String, String, String) = reply.body().deserialize()?;
            vec![state, peer, user]
        }
        ["browse"] => {
            call(connection, "StartBrowsing", &()).await?;
            Vec::new()
        }
        ["hosts"] => {
            let reply = call(connection, "ListHosts", &()).await?;
            let hosts: Vec<(String, String, bool)> = reply.body().deserialize()?;
            hosts
                .into_iter()
                .flat_map(|(id, label, contested)| [id, label, contested.to_string()])
                .collect()
        }
        ["pair", id, code] => {
            let reply = call(connection, "Pair", &(*id, *code)).await?;
            let (peer, user): (String, String) = reply.body().deserialize()?;
            vec![peer, user]
        }
        ["allow"] => {
            call(connection, "Allow", &()).await?;
            Vec::new()
        }
        ["end"] => {
            call(connection, "End", &()).await?;
            Vec::new()
        }
        ["ended"] => signal(ended).await?,
        ["answer", answer @ ("allow" | "refuse")] => {
            call(connection, "AnswerControl", &(*answer == "allow")).await?;
            Vec::new()
        }
        ["stop-control"] => {
            call(connection, "StopControl", &()).await?;
            Vec::new()
        }
        ["changed"] => signal(changed).await?,
        _ => return Err("unknown command".into()),
    })
}

async fn client() -> Result<(), Box<dyn Error>> {
    let connection = zbus::Connection::session().await?;
    // Before any call, so that no signal is missed.
    let signals = |member: &'static str| {
        MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface(INTERFACE)
            .member(member)
            .build()
    };
    let rule = signals("SessionEnded")?;
    let mut ended = MessageStream::for_match_rule(rule, &connection, None).await?;
    let rule = signals("ControlChanged")?;
    let mut changed = MessageStream::for_match_rule(rule, &connection, None).await?;
    say(&["ready"])?;
    // Blocking reads are fine: nothing else runs on this connection's behalf.
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let words: Vec<&str> = line.split_whitespace().collect();
        match command(&connection, &mut ended, &mut changed, &words).await {
            Ok(fields) => {
                let mut answer = vec!["ok"];
                answer.extend(fields.iter().map(String::as_str));
                say(&answer)?;
            }
            Err(error) => say(&["error", &error.to_string().replace(['\t', '\n'], " ")])?,
        }
    }
    Ok(())
}

struct Signer(SigningKey);

impl IdentitySigner for Signer {
    fn identity(&self) -> VerifyingKey {
        self.0.verifying_key()
    }

    async fn sign(&self, request: &SigningRequest) -> Result<p2panda_core::Signature, SignError> {
        Ok(self.0.sign(&request.signed_bytes(&self.identity())))
    }
}

/// What the helper has seen of its session.
#[derive(Default)]
struct Seen {
    viewing: bool,
    /// Decoded frames, and when the last one arrived.
    frames: u64,
    last: Option<Instant>,
    /// The latest picture: width, height and packed RGB rows.
    picture: Option<(usize, usize, Vec<u8>)>,
    /// What the host said about control, in order.
    control: Vec<&'static str>,
}

/// Decodes every frame, in order, and keeps the latest picture.
fn decoder(seen: Arc<Mutex<Seen>>) -> Result<(gst::Pipeline, gst_app::AppSrc), Box<dyn Error>> {
    gst::init()?;
    let pipeline = gst::parse::launch(
        "appsrc name=in caps=video/x-vp8 format=time ! vp8dec ! videoconvert ! \
         video/x-raw,format=RGB ! appsink name=out sync=false",
    )?
    .downcast::<gst::Pipeline>()
    .map_err(|_| "not a pipeline")?;
    let element = |name: &str| pipeline.by_name(name).ok_or("no element");
    let input = element("in")?
        .downcast::<gst_app::AppSrc>()
        .map_err(|_| "no source")?;
    let output = element("out")?
        .downcast::<gst_app::AppSink>()
        .map_err(|_| "no sink")?;
    output.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |sink| {
                let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                let size = sample.caps().and_then(|caps| caps.structure(0));
                let size = size.ok_or(gst::FlowError::Error)?;
                let dimension = |name| size.get::<i32>(name).ok().map(|d| d as usize);
                let (Some(width), Some(height)) = (dimension("width"), dimension("height")) else {
                    return Err(gst::FlowError::Error);
                };
                let buffer = sample.buffer().ok_or(gst::FlowError::Error)?;
                let data = buffer.map_readable().map_err(|_| gst::FlowError::Error)?;
                let mut seen = seen.lock().map_err(|_| gst::FlowError::Error)?;
                seen.picture = Some((width, height, data.to_vec()));
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );
    pipeline.set_state(gst::State::Playing)?;
    Ok((pipeline, input))
}

async fn watch(
    mut session: Session,
    mut frames: FrameReceiver,
    seen: Arc<Mutex<Seen>>,
    mut notices: Notices,
) {
    let Ok((pipeline, input)) = decoder(seen.clone()) else {
        return;
    };
    let receive = async {
        while let Some(frame) = frames.next().await {
            if let Ok(mut seen) = seen.lock() {
                seen.frames += 1;
                seen.last = Some(Instant::now());
            }
            if input.push_buffer(gst::Buffer::from_slice(frame)).is_err() {
                return;
            }
        }
    };
    let events = async {
        // The input stream of the current grant.
        let mut input = None;
        loop {
            tokio::select! {
                Some((what, sent)) = notices.recv() => {
                    let ok = match what {
                        Send::Notice(notice) => session.send(notice),
                        Send::Input(message) => {
                            if input.is_none() {
                                // `None` while control is off.
                                input = session.open_input().await;
                            }
                            match input.as_mut() {
                                Some(input) => input.send(message).await.is_ok(),
                                None => false,
                            }
                        }
                    };
                    let _ = sent.send(ok);
                }
                event = session.event() => {
                    let control = match event {
                        SessionEvent::ControlGranted => "granted",
                        SessionEvent::ControlRefused => "refused",
                        SessionEvent::ControlEnded => "ended",
                        SessionEvent::Ended(_) => return,
                        SessionEvent::Viewing => {
                            if let Ok(mut seen) = seen.lock() {
                                seen.viewing = true;
                            }
                            continue;
                        }
                        _ => continue,
                    };
                    // A stream belongs to one grant.
                    input = None;
                    if let Ok(mut seen) = seen.lock() {
                        seen.control.push(control);
                    }
                }
            }
        }
    };
    tokio::join!(receive, events);
    let _ = pipeline.set_state(gst::State::Null);
}

/// The host announced as `label`, paired with `code`.
async fn view_pair(
    address: IpAddr,
    prefix: u8,
    label: &str,
    code: &str,
    seen: Arc<Mutex<Seen>>,
    notices: Notices,
) -> Result<(), Box<dyn Error>> {
    let mut browser = LanBrowser::start(vec![Subnet::new(address, prefix)]).await?;
    let found = tokio::time::timeout(ENDED, async {
        loop {
            if let Some(host) = browser.hosts().iter().find(|host| host.label() == label) {
                return Some(host.clone());
            }
            browser.changed().await?;
        }
    })
    .await?
    .ok_or("discovery stopped")?;
    let (_, mut session) = pair_session(
        &found,
        code.parse()?,
        &Signer(SigningKey::generate()),
        Some(SocketAddr::new(address, 0)),
        Timing::default(),
    )
    .await?;
    let frames = session.take_frames().ok_or("no frame stream")?;
    tokio::spawn(watch(session, frames, seen, notices));
    Ok(())
}

async fn send(
    notify: &mpsc::UnboundedSender<(Send, oneshot::Sender<bool>)>,
    what: Send,
) -> Result<Vec<String>, Box<dyn Error>> {
    let (sent, answer) = oneshot::channel();
    let _ = notify.send((what, sent));
    match answer.await {
        Ok(true) => Ok(Vec::new()),
        _ => Err("not sent".into()),
    }
}

async fn view(address: IpAddr, prefix: u8) -> Result<(), Box<dyn Error>> {
    let seen: Arc<Mutex<Seen>> = Arc::default();
    let (notify, notices) = mpsc::unbounded_channel();
    let mut notices = Some(notices);
    say(&["ready"])?;
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let words: Vec<&str> = line.split_whitespace().collect();
        let answer: Result<Vec<String>, Box<dyn Error>> = match words.as_slice() {
            ["pair", label, code] => match notices.take() {
                Some(notices) => view_pair(address, prefix, label, code, seen.clone(), notices)
                    .await
                    .map(|()| Vec::new()),
                None => Err("already paired".into()),
            },
            [what @ ("request-control" | "stop-control")] => {
                let notice = if *what == "request-control" {
                    Notice::ControlRequest
                } else {
                    Notice::ControlStop
                };
                send(&notify, Send::Notice(notice)).await
            }
            [kind @ ("key" | "button"), code, pressed] => {
                let code = code.parse()?;
                let pressed = *pressed == "1";
                let message = if *kind == "key" {
                    InputMessage::Key { code, pressed }
                } else {
                    InputMessage::Button { code, pressed }
                };
                send(&notify, Send::Input(message)).await
            }
            ["motion", x, y] => {
                let (x, y) = (x.parse()?, y.parse()?);
                send(&notify, Send::Input(InputMessage::Motion { x, y })).await
            }
            // What the host said about control, in order.
            ["control"] => seen
                .lock()
                .map_err(|_| "poisoned".into())
                .map(|seen| seen.control.iter().map(ToString::to_string).collect()),
            // Whether it was told it is viewing, how many frames arrived,
            // and the age of the last in milliseconds.
            ["frames"] => seen.lock().map_err(|_| "poisoned".into()).map(|seen| {
                let age = seen.last.map_or(-1, |at| at.elapsed().as_millis() as i128);
                vec![
                    u8::from(seen.viewing).to_string(),
                    seen.frames.to_string(),
                    age.to_string(),
                ]
            }),
            // The latest picture's size, and how much of it in a thousand is
            // near this colour.
            ["colour", red, green, blue] => (|| {
                let want = [red.parse::<u8>()?, green.parse()?, blue.parse()?];
                let seen = seen.lock().map_err(|_| "poisoned")?;
                let (width, height, data) = seen.picture.as_ref().ok_or("no picture")?;
                let stride = data.len() / height;
                let near = data
                    .chunks_exact(stride)
                    .flat_map(|row| row[..width * 3].as_chunks::<3>().0)
                    .filter(|pixel| pixel.iter().zip(want).all(|(p, w)| p.abs_diff(w) < 60))
                    .count();
                let share = near * 1000 / (width * height);
                Ok(vec![
                    width.to_string(),
                    height.to_string(),
                    share.to_string(),
                ])
            })(),
            // The latest picture, written to `path` as a PPM.
            ["save", path] => (|| {
                let seen = seen.lock().map_err(|_| "poisoned")?;
                let (width, height, data) = seen.picture.as_ref().ok_or("no picture")?;
                let mut image = format!("P6\n{width} {height}\n255\n").into_bytes();
                for row in data.chunks_exact(data.len() / height) {
                    image.extend_from_slice(&row[..width * 3]);
                }
                std::fs::write(path, image)?;
                Ok(Vec::new())
            })(),
            _ => Err("unknown command".into()),
        };
        match answer {
            Ok(fields) => {
                let mut answer = vec!["ok"];
                answer.extend(fields.iter().map(String::as_str));
                say(&answer)?;
            }
            Err(error) => say(&["error", &error.to_string().replace(['\t', '\n'], " ")])?,
        }
    }
    Ok(())
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    match std::env::args().nth(1).as_deref() {
        Some("identity") => identity().await,
        Some("client") => client().await,
        Some("view") => {
            let mut arguments = std::env::args().skip(2);
            let (Some(address), Some(prefix)) = (arguments.next(), arguments.next()) else {
                return Err("usage: assist-net-proof-side view ADDRESS PREFIX".into());
            };
            view(address.parse()?, prefix.parse()?).await
        }
        _ => Err("usage: assist-net-proof-side identity|client|view ADDRESS PREFIX".into()),
    }
}
