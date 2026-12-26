//! Carries the [model](crate::model) over one session bus connection: only the
//! connection that invited may allow or refuse.
//!
//! Replies and signals are read from one stream, in the order the bus sent
//! them. The signals name no invitation, so this order is what tells an
//! earlier one's late signal from this one's.

use std::collections::HashMap;
use std::future::Future;
use std::num::NonZeroU32;

use async_channel::Receiver;
use futures_lite::{future, StreamExt};
use zbus::message::{Message, Type};
use zbus::names::OwnedUniqueName;
use zbus::{Connection, MatchRule, MessageStream};
use zeroize::Zeroizing;

use crate::model::{Call, Model, Press, Reply, Screen, Signal};

const NAME: &str = "org.tunaos.Assist1";
const PATH: &str = "/org/tunaos/Assist1";
const BUS: &str = "org.freedesktop.DBus";

enum Next {
    Press(Option<Press>),
    Message(Option<zbus::Result<Message>>),
}

#[derive(Default)]
struct Client {
    model: Model,
    /// The calls of the latest invitation that have no reply yet.
    calls: HashMap<NonZeroU32, Call>,
    /// The connection that answered the latest `StartInvitation`. Signals are
    /// taken from it alone.
    service: Option<OwnedUniqueName>,
}

impl Client {
    async fn call(&mut self, connection: &Connection, call: Call) {
        let method = match call {
            Call::StartInvitation => "StartInvitation",
            Call::CancelInvitation => "CancelInvitation",
            Call::Allow => "Allow",
            Call::Refuse => "Refuse",
            Call::End => "End",
        };
        if call == Call::StartInvitation {
            self.calls.clear();
            self.service = None;
        }
        let sent = async {
            let message = Message::method_call(PATH, method)
                .destination(NAME)
                .interface(NAME)
                .build(&())?;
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
                let reply = match header.error_name() {
                    Some(name) => Reply::Error(name.to_string()),
                    None if call == Call::StartInvitation => {
                        self.service = header.sender().map(|name| name.to_owned().into());
                        match message.body().deserialize::<(String, String)>() {
                            Ok((code, label)) => Reply::Invitation {
                                code: Zeroizing::new(code),
                                label,
                            },
                            Err(_) => Reply::Error(String::new()),
                        }
                    }
                    None => Reply::Done,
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
                    _ => return None,
                };
                self.model.signalled(signal)
            }
            Type::MethodCall => None,
        }
    }
}

/// Runs the app's side of `org.tunaos.Assist1` on the connection that
/// `connect` makes: takes `presses`, and gives `show` each new screen. Returns
/// when `presses` closes, or when the bus can no longer be used: nothing reads
/// `presses` after that, so the last screen shown is [`Screen::Closed`], which
/// has no button. Dropping the connection ends the invitation or session.
pub async fn run(
    connect: impl Future<Output = zbus::Result<Connection>>,
    presses: Receiver<Press>,
    mut show: impl FnMut(&Screen),
) {
    if let Err(error) = converse(connect, presses, &mut show).await {
        eprintln!("tuna-assist-app: {error}");
        show(&Screen::Closed);
    }
}

async fn converse(
    connect: impl Future<Output = zbus::Result<Connection>>,
    presses: Receiver<Press>,
    show: &mut impl FnMut(&Screen),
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

    let mut client = Client::default();
    let mut shown = Screen::Start;
    show(&shown);
    loop {
        let next = future::or(async { Next::Press(presses.recv().await.ok()) }, async {
            Next::Message(messages.next().await)
        })
        .await;
        let call = match next {
            Next::Press(Some(press)) => client.model.press(press),
            Next::Press(None) => return Ok(()),
            Next::Message(Some(Ok(message))) => client.receive(&message),
            Next::Message(Some(Err(error))) => return Err(error),
            Next::Message(None) => {
                return Err(zbus::Error::Failure("the bus connection closed".into()))
            }
        };
        if let Some(call) = call {
            client.call(&connection, call).await;
        }
        if *client.model.screen() != shown {
            shown = client.model.screen().clone();
            show(&shown);
        }
    }
}
