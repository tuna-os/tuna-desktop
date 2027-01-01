//! Stand-ins for the compositor's identity interface and the shell's share
//! prompter (ADR 0020). Each answers message by message, so that it can also
//! answer as a genuine one would not.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use futures_lite::StreamExt;
use zbus::OwnedVariant as OwnedValue;
use zbus::{Connection, MessageStream};

use super::bus::connect;

/// What `Confirm` was given.
pub type Values = HashMap<String, OwnedValue>;

/// What the prompter does with a `Confirm`.
#[derive(Debug, Clone, Copy)]
pub enum Answer {
    Yes,
    No,
    /// Replies only if cancelled.
    Never,
    /// Replies yes once [`Shell::say_yes`] is called.
    Later,
    Busy,
    Fail,
    /// A reply of another type.
    Text,
    /// Leaves the bus.
    Leave,
    /// Has another connection say yes first, then says no.
    Forged,
}

/// What the prompter does with a `ShowLink`.
#[derive(Debug, Clone, Copy, Default)]
pub enum Offer {
    #[default]
    Shown,
    Fail,
    /// Never replies.
    Never,
}

#[derive(Default)]
struct Seen {
    offer: Offer,
    /// The addresses that `ShowLink` was given.
    links: Vec<String>,
    /// What `Warn` was given.
    warnings: Vec<Values>,
    answers: VecDeque<Answer>,
    confirms: Vec<Values>,
    cancels: usize,
    listings: usize,
    hold_listing: bool,
    /// The `ListShellNames` that waits to be answered.
    held: Option<zbus::Message>,
    /// The `Confirm` that waits for its yes.
    later: Option<zbus::Message>,
    /// The names that the compositor says the shell declared.
    declared: Vec<String>,
}

/// A compositor and a prompter on the bus at `address`.
pub struct Shell {
    seen: Arc<Mutex<Seen>>,
    prompter: String,
    prompting: Connection,
    compositor: Connection,
}

impl Shell {
    /// The prompter's name is one the compositor lists.
    pub fn start(address: &str) -> Self {
        let seen = Arc::<Mutex<Seen>>::default();
        let compositor = serve(address, "org.tuna.Shell.Identity", &seen);
        let prompter = serve(address, "org.tuna.Shell.SharePrompter", &seen);
        let prompting = prompter.clone();
        let prompter = prompter.unique_name().unwrap().to_string();
        seen.lock().unwrap().declared = vec![prompter.clone()];
        Self {
            seen,
            prompter,
            prompting,
            compositor,
        }
    }

    pub fn answer(&self, answer: Answer) {
        self.seen.lock().unwrap().answers.push_back(answer);
    }

    pub fn forget_answers(&self) {
        self.seen.lock().unwrap().answers.clear();
    }

    /// Answers yes to the `Confirm` that [`Answer::Later`] keeps open.
    pub fn say_yes(&self) {
        let held = self.seen.lock().unwrap().later.take().unwrap();
        zbus::block_on(self.prompting.reply(&held.header(), &true)).unwrap();
    }

    /// Whether the compositor lists the prompter's name.
    pub fn declare(&self, declared: bool) {
        let names = declared.then(|| self.prompter.clone());
        self.seen.lock().unwrap().declared = names.into_iter().collect();
    }

    pub fn offer(&self, offer: Offer) {
        self.seen.lock().unwrap().offer = offer;
    }

    pub fn links(&self) -> Vec<String> {
        self.seen.lock().unwrap().links.clone()
    }

    /// The file name of each warning, which is all that one has.
    pub fn warnings(&self) -> Vec<String> {
        let seen = self.seen.lock().unwrap();
        let name = |values: &Values| {
            assert_eq!(values.len(), 1);
            let name = values["file-name"].try_clone().unwrap();
            String::try_from(name).unwrap()
        };
        seen.warnings.iter().map(name).collect()
    }

    pub fn confirms(&self) -> Vec<Values> {
        let seen = self.seen.lock().unwrap();
        let copy = |values: &Values| {
            let pairs = values.iter();
            pairs
                .map(|(key, value)| (key.clone(), value.try_clone().unwrap()))
                .collect()
        };
        seen.confirms.iter().map(copy).collect()
    }

    pub fn shown(&self) -> usize {
        self.seen.lock().unwrap().confirms.len()
    }

    pub fn cancels(&self) -> usize {
        self.seen.lock().unwrap().cancels
    }

    /// How often the compositor was asked for the names.
    pub fn listings(&self) -> usize {
        self.seen.lock().unwrap().listings
    }

    /// The next `ListShellNames` waits for [`release`](Self::release).
    pub fn hold_listing(&self) {
        self.seen.lock().unwrap().hold_listing = true;
    }

    /// Answers the `ListShellNames` that is held.
    pub fn release(&self) {
        let (held, names) = {
            let mut seen = self.seen.lock().unwrap();
            (seen.held.take().unwrap(), seen.declared.clone())
        };
        zbus::block_on(self.compositor.reply(&held.header(), &names)).unwrap();
    }

    pub fn stop_compositor(self) {
        zbus::block_on(self.compositor.close()).unwrap();
    }
}

fn serve(address: &str, name: &'static str, seen: &Arc<Mutex<Seen>>) -> Connection {
    let connection = connect(address).name(name).build();
    let connection = zbus::block_on(connection).unwrap();
    let mut calls = MessageStream::from(&connection);
    let (own, seen, address) = (connection.clone(), seen.clone(), address.to_owned());
    std::thread::spawn(move || {
        zbus::block_on(async move {
            let mut open = None;
            while let Some(Ok(call)) = calls.next().await {
                if call.message_type() != zbus::message::Type::MethodCall {
                    continue;
                }
                let header = call.header();
                match header.member().unwrap().as_str() {
                    "ListShellNames" => {
                        let names = {
                            let mut seen = seen.lock().unwrap();
                            seen.listings += 1;
                            if std::mem::take(&mut seen.hold_listing) {
                                seen.held = Some(call.clone());
                                None
                            } else {
                                Some(seen.declared.clone())
                            }
                        };
                        if let Some(names) = names {
                            own.reply(&header, &names).await.unwrap();
                        }
                    }
                    "Cancel" => {
                        seen.lock().unwrap().cancels += 1;
                        own.reply(&header, &()).await.unwrap();
                        if let Some(open) = open.take() {
                            let open: zbus::Message = open;
                            own.reply(&open.header(), &false).await.unwrap();
                        }
                    }
                    "ShowLink" => {
                        let address: String = call.body().deserialize().unwrap();
                        let offer = {
                            let mut seen = seen.lock().unwrap();
                            seen.links.push(address);
                            seen.offer
                        };
                        match offer {
                            Offer::Shown => own.reply(&header, &()).await.unwrap(),
                            Offer::Fail => {
                                let name = "org.tuna.Shell.SharePrompter1.Error.Failed";
                                own.reply_error(&header, name, &"no").await.unwrap();
                            }
                            Offer::Never => {}
                        }
                    }
                    "Warn" => {
                        let values: Values = call.body().deserialize().unwrap();
                        seen.lock().unwrap().warnings.push(values);
                        own.reply(&header, &()).await.unwrap();
                    }
                    "Confirm" => {
                        let values: Values = call.body().deserialize().unwrap();
                        let answer = {
                            let mut seen = seen.lock().unwrap();
                            seen.confirms.push(values);
                            let answer = seen.answers.pop_front().unwrap_or(Answer::No);
                            // Under the same lock: a test that sees the
                            // `Confirm` may say yes at once.
                            if matches!(answer, Answer::Later) {
                                seen.later = Some(call.clone());
                            }
                            answer
                        };
                        let error = "org.tuna.Shell.SharePrompter1.Error";
                        match answer {
                            Answer::Yes => own.reply(&header, &true).await.unwrap(),
                            Answer::No => own.reply(&header, &false).await.unwrap(),
                            Answer::Never => open = Some(call.clone()),
                            Answer::Later => {}
                            Answer::Busy => {
                                let name = format!("{error}.Busy");
                                own.reply_error(&header, name, &"busy").await.unwrap();
                            }
                            Answer::Fail => {
                                let name = format!("{error}.Failed");
                                own.reply_error(&header, name, &"no").await.unwrap();
                            }
                            Answer::Text => own.reply(&header, &"true").await.unwrap(),
                            Answer::Leave => break,
                            Answer::Forged => {
                                let other = connect(&address).build().await.unwrap();
                                other.reply(&header, &true).await.unwrap();
                                // Both are with the bus before the true one.
                                zbus::fdo::DBusProxy::new(&other)
                                    .await
                                    .unwrap()
                                    .get_id()
                                    .await
                                    .unwrap();
                                own.reply(&header, &false).await.unwrap();
                            }
                        }
                    }
                    _ => {}
                }
            }
            // Leaves the bus, if it was not left to.
            let _ = own.close().await;
        });
    });
    connection
}
