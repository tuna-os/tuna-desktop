//! Carries the [model](crate::model) over one session bus connection: only the
//! connection that invited may allow or refuse.
//!
//! Replies and signals are read from one stream, in the order the bus sent
//! them. The signals name no invitation, so this order is what tells an
//! earlier one's late signal from this one's.

use std::collections::HashMap;
use std::fs::File;
use std::future::Future;
use std::num::NonZeroU32;

use async_channel::Receiver;
use futures_lite::{future, StreamExt};
use zbus::message::{Message, Type};
use zbus::names::OwnedUniqueName;
use zbus::{Connection, MatchRule, MessageStream};
use zeroize::Zeroizing;

use crate::decoder::{Decoder, Picture};
use crate::input::{self, Input};
use crate::model::{Call, Control, Host, Model, Press, Reply, Screen, Signal};

const NAME: &str = "org.tunaos.Assist1";
const PATH: &str = "/org/tunaos/Assist1";
const BUS: &str = "org.freedesktop.DBus";

enum Next {
    Press(Option<Press>),
    Message(Option<zbus::Result<Message>>),
    /// A decoded picture, or `None` once the decoder has ended.
    Picture(Option<Picture>),
}

#[derive(Default)]
struct Client {
    model: Model,
    /// The calls of the latest invitation that have no reply yet.
    calls: HashMap<NonZeroU32, Call>,
    /// The connection that answered the latest `StartInvitation`. Signals are
    /// taken from it alone.
    service: Option<OwnedUniqueName>,
    /// The decoder of the helper's session, and where its pictures come from.
    viewer: Option<(Decoder, Receiver<Picture>)>,
    /// Where the window's input goes while the helper has control.
    input: Input,
}

impl Client {
    async fn call(&mut self, connection: &Connection, call: Call) {
        let method = match call {
            Call::StartInvitation => "StartInvitation",
            Call::CancelInvitation => "CancelInvitation",
            Call::Allow => "Allow",
            Call::Refuse => "Refuse",
            Call::AnswerControl(_) => "AnswerControl",
            Call::StopControl => "StopControl",
            Call::End => "End",
            Call::StartBrowsing => "StartBrowsing",
            Call::StopBrowsing => "StopBrowsing",
            Call::ListHosts => "ListHosts",
            Call::OpenFrames => "OpenFrames",
            Call::RequestControl => "RequestControl",
            Call::OpenInput => "OpenInput",
            Call::Pair { .. } => "Pair",
        };
        if matches!(call, Call::StartInvitation | Call::StartBrowsing) {
            self.calls.clear();
            self.service = None;
        }
        let sent = async {
            let builder = Message::method_call(PATH, method)
                .destination(NAME)
                .interface(NAME);
            let message = match &call {
                Call::Pair { id, code } => builder.build(&(id.as_str(), code.as_str()))?,
                Call::AnswerControl(allow) => builder.build(allow)?,
                _ => builder.build(&())?,
            };
            connection.send(&message).await?;
            zbus::Result::Ok(message.primary_header().serial_num())
        };
        match sent.await {
            Ok(serial) => {
                self.calls.insert(serial, call);
            }
            // Nothing can be said to the service.
            Err(_) => self.model.lost(),
        }
    }

    /// Takes one message from the bus. Returns what is to be called next.
    fn receive(&mut self, message: &Message) -> Option<Call> {
        let header = message.header();
        match header.message_type() {
            Type::MethodReturn | Type::Error => {
                let call = self.calls.remove(&header.reply_serial()?)?;
                let body = message.body();
                let reply = match header.error_name() {
                    Some(name) => Reply::Error(name.to_string()),
                    None => match call {
                        Call::StartInvitation => {
                            self.service = header.sender().map(|name| name.to_owned().into());
                            match body.deserialize::<(String, String)>() {
                                Ok((code, label)) => Reply::Invitation {
                                    code: Zeroizing::new(code),
                                    label,
                                },
                                Err(_) => Reply::Error(String::new()),
                            }
                        }
                        Call::StartBrowsing => {
                            self.service = header.sender().map(|name| name.to_owned().into());
                            Reply::Done
                        }
                        Call::ListHosts => {
                            match body.deserialize::<Vec<(String, String, bool)>>() {
                                Ok(hosts) => Reply::Hosts(hosts_of(hosts)),
                                Err(_) => Reply::Error(String::new()),
                            }
                        }
                        Call::OpenFrames => match body.deserialize::<zbus::OwnedFd>() {
                            Ok(frames) => Reply::Frames(frames.into()),
                            Err(_) => Reply::Error(String::new()),
                        },
                        // It is written from the thread that draws, which must
                        // never wait for the reader.
                        Call::OpenInput => match body.deserialize::<zbus::OwnedFd>() {
                            Ok(pipe) => {
                                let pipe = pipe.into();
                                match input::nonblocking(&pipe) {
                                    Ok(()) => Reply::Input(pipe),
                                    Err(_) => Reply::Error(String::new()),
                                }
                            }
                            Err(_) => Reply::Error(String::new()),
                        },
                        Call::Pair { .. } => match body.deserialize::<(String, String)>() {
                            Ok((peer_key, user_id)) => Reply::Paired { peer_key, user_id },
                            Err(_) => Reply::Error(String::new()),
                        },
                        _ => Reply::Done,
                    },
                };
                self.model.replied(call, reply)
            }
            Type::Signal => {
                let sender = header.sender()?.as_str();
                let member = header.member()?.as_str();
                let body = message.body();
                if sender == BUS {
                    if member == "NameOwnerChanged" {
                        let (name, old, _) = body.deserialize::<(&str, &str, &str)>().ok()?;
                        let ours = self.service.as_ref().is_some_and(|s| s.as_str() == old);
                        if name == NAME && ours {
                            self.model.lost();
                        }
                    }
                    return None;
                }
                let ours = self.service.as_ref().is_some_and(|s| s.as_str() == sender);
                let interface = header.interface().is_some_and(|i| i.as_str() == NAME);
                if !ours || !interface {
                    return None;
                }
                let signal = match member {
                    "StateChanged" => {
                        let (state, peer_key, user_id) = body.deserialize().ok()?;
                        Signal::StateChanged {
                            state,
                            peer_key,
                            user_id,
                        }
                    }
                    "SessionEnded" => {
                        let (side, reason) = body.deserialize().ok()?;
                        Signal::SessionEnded { side, reason }
                    }
                    "ControlChanged" => {
                        let (side, state) = body.deserialize().ok()?;
                        Signal::ControlChanged { side, state }
                    }
                    "HostsChanged" => {
                        let hosts = body.deserialize::<Vec<(String, String, bool)>>().ok()?;
                        Signal::HostsChanged(hosts_of(hosts))
                    }
                    _ => return None,
                };
                self.model.signalled(signal)
            }
            Type::MethodCall => None,
        }
    }
}

fn hosts_of(hosts: Vec<(String, String, bool)>) -> Vec<Host> {
    hosts
        .into_iter()
        .map(|(id, label, contested)| Host {
            id,
            label,
            contested,
        })
        .collect()
}

impl Client {
    /// Starts the decoder when the helper's session begins, and drops it,
    /// clearing the picture, as soon as the screen is anything else.
    fn follow(&mut self, paint: &mut impl FnMut(Option<Picture>)) -> Option<Call> {
        if !matches!(self.model.screen(), Screen::Viewing(..)) {
            if self.viewer.take().is_some() {
                paint(None);
            }
            return None;
        }
        if self.viewer.is_some() {
            return None;
        }
        let frames = self.model.take_frames()?;
        match Decoder::start(File::from(frames)) {
            Ok(decoder) => {
                let pictures = decoder.pictures();
                self.viewer = Some((decoder, pictures));
                None
            }
            Err(error) => {
                eprintln!("tuna-assist-app: {error}");
                self.model.viewer_ended(true)
            }
        }
    }

    /// Gives the input its pipe when control is on, and closes it, releasing
    /// what is held, as soon as control is anything else.
    fn steer(&mut self) {
        if !matches!(self.model.screen(), Screen::Viewing(_, Control::On)) {
            self.input.close();
        } else if let Some(pipe) = self.model.take_input() {
            self.input.open(pipe);
        }
    }

    /// The decoder ended: it is dropped, and the picture cleared, before the
    /// person is told.
    fn decoded(&mut self, paint: &mut impl FnMut(Option<Picture>)) -> Option<Call> {
        let (decoder, _) = self.viewer.take()?;
        let failed = matches!(decoder.outcome(), Some(Err(_)));
        if let Some(Err(error)) = decoder.outcome() {
            eprintln!("tuna-assist-app: {error}");
        }
        drop(decoder);
        paint(None);
        self.model.viewer_ended(failed)
    }
}

/// Runs the app's side of `org.tunaos.Assist1` on the connection that
/// `connect` makes: takes `presses`, and gives `show` each new screen. Returns
/// when `presses` closes, or when the bus can no longer be used: nothing reads
/// `presses` after that, so the last screen shown is [`Screen::Closed`], which
/// has no button. Dropping the connection ends the invitation or session.
///
/// `paint` gets each picture of the helper's session, and `None` when there is
/// no session to show any more. `input` has a pipe while the helper has
/// control.
pub async fn run(
    connect: impl Future<Output = zbus::Result<Connection>>,
    presses: Receiver<Press>,
    input: Input,
    mut show: impl FnMut(&Screen),
    mut paint: impl FnMut(Option<Picture>),
) {
    let result = converse(connect, presses, input.clone(), &mut show, &mut paint).await;
    input.close();
    if let Err(error) = result {
        eprintln!("tuna-assist-app: {error}");
        paint(None);
        show(&Screen::Closed);
    }
}

async fn converse(
    connect: impl Future<Output = zbus::Result<Connection>>,
    presses: Receiver<Press>,
    input: Input,
    show: &mut impl FnMut(&Screen),
    paint: &mut impl FnMut(Option<Picture>),
) -> zbus::Result<()> {
    let connection = connect.await?;
    // Both before the first call, so that nothing the service says is missed:
    // its signals are sent to this connection alone.
    let mut messages = MessageStream::from(&connection);
    let owner = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(BUS)
        .member("NameOwnerChanged")
        .arg(0, NAME)
        .build()?;
    connection
        .call_method(
            Some(BUS),
            "/org/freedesktop/DBus",
            Some(BUS),
            "AddMatch",
            &owner.to_string(),
        )
        .await?;

    let mut client = Client {
        input,
        ..Client::default()
    };
    let mut shown = Screen::Start;
    show(&shown);
    loop {
        let pictures = client.viewer.as_ref().map(|(_, pictures)| pictures.clone());
        let next = future::or(
            future::or(async { Next::Press(presses.recv().await.ok()) }, async {
                Next::Message(messages.next().await)
            }),
            async {
                match pictures {
                    Some(pictures) => Next::Picture(pictures.recv().await.ok()),
                    None => future::pending().await,
                }
            },
        )
        .await;
        let call = match next {
            Next::Press(Some(press)) => client.model.press(press),
            Next::Press(None) => {
                paint(None);
                return Ok(());
            }
            Next::Picture(Some(picture)) => {
                paint(Some(picture));
                client.model.pictured();
                None
            }
            Next::Picture(None) => client.decoded(paint),
            Next::Message(Some(Ok(message))) => client.receive(&message),
            Next::Message(Some(Err(error))) => return Err(error),
            Next::Message(None) => {
                return Err(zbus::Error::Failure("the bus connection closed".into()))
            }
        };
        // Before the call: what is held is released while the service still
        // reads.
        client.steer();
        if let Some(call) = call {
            client.call(&connection, call).await;
        }
        if let Some(call) = client.follow(paint) {
            client.call(&connection, call).await;
        }
        client.steer();
        if *client.model.screen() != shown {
            shown = client.model.screen().clone();
            show(&shown);
        }
    }
}
