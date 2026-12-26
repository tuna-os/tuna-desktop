//! From what the person presses and what the service says to what is shown.
//! No widgets and no bus.

use std::fmt;

use zeroize::Zeroizing;

/// A button the person pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    Invite,
    Cancel,
    ViewOnly,
    Refuse,
    End,
}

/// A method of `org.tunaos.Assist1` to call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Call {
    StartInvitation,
    CancelInvitation,
    Allow,
    Refuse,
    End,
}

/// What a call returned.
pub enum Reply {
    /// `StartInvitation`'s code and label.
    Invitation {
        code: Zeroizing<String>,
        label: String,
    },
    Done,
    /// The D-Bus error's name.
    Error(String),
}

/// A signal of the service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signal {
    StateChanged {
        state: String,
        peer_key: String,
        user_id: String,
    },
    SessionEnded {
        side: String,
        reason: String,
    },
}

/// Who asks to help, as ADR 0028 decision 2 shows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Helper {
    /// The Matrix ID the service verified, all of it printable ASCII.
    Verified(String),
    /// The whole identity key, in groups of four.
    Key(String),
}

impl Helper {
    fn new(peer_key: &str, user_id: &str) -> Self {
        // Only printable ASCII is drawn as it is written. A bidirectional
        // control, an invisible character or a lookalike letter would make the
        // person read another ID than the verified one.
        if !user_id.is_empty() && user_id.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Self::Verified(user_id.into());
        }
        let digits: Vec<char> = peer_key.chars().collect();
        let groups: Vec<String> = digits.chunks(4).map(|four| four.iter().collect()).collect();
        Self::Key(groups.join(" "))
    }

    /// The Matrix ID or the key.
    pub fn name(&self) -> &str {
        match self {
            Self::Verified(name) | Self::Key(name) => name,
        }
    }
}

/// What the window shows.
#[derive(Clone, PartialEq, Eq, Default)]
pub enum Screen {
    /// Nothing has been asked for.
    #[default]
    Start,
    Inviting,
    /// The invitation waits for a helper.
    Waiting {
        code: Zeroizing<String>,
        label: String,
    },
    Cancelling,
    /// The consent prompt.
    Prompt(Helper),
    Allowing(Helper),
    Refusing,
    /// The person allowed viewing.
    Session(Helper),
    Ending,
    /// Over, or it could not start: why, in plain words.
    Over(&'static str),
    /// The app can no longer reach the bus: nothing in this window works.
    Closed,
}

/// The code is left out.
impl fmt::Debug for Screen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Start => f.write_str("Start"),
            Self::Inviting => f.write_str("Inviting"),
            Self::Waiting { label, .. } => write!(f, "Waiting({label:?})"),
            Self::Cancelling => f.write_str("Cancelling"),
            Self::Prompt(helper) => write!(f, "Prompt({helper:?})"),
            Self::Allowing(helper) => write!(f, "Allowing({helper:?})"),
            Self::Refusing => f.write_str("Refusing"),
            Self::Session(helper) => write!(f, "Session({helper:?})"),
            Self::Ending => f.write_str("Ending"),
            Self::Over(why) => write!(f, "Over({why:?})"),
            Self::Closed => f.write_str("Closed"),
        }
    }
}

pub const CANCELLED: &str = "The invitation was cancelled.";
pub const EXPIRED: &str = "The invitation expired before anyone used it.";
pub const TOO_MANY: &str = "The invitation ended after too many wrong codes.";
pub const FAILED: &str = "Remote help could not be started, or it stopped unexpectedly.";
pub const NO_ACCOUNT: &str = "Add a Matrix account in Online Accounts first.";
pub const NO_NETWORK: &str = "This computer is not connected to a local network.";
pub const BUSY: &str = "Another invitation or help session is already open on this computer.";
pub const UNAVAILABLE: &str = "The remote help service is not available.";
pub const LOST: &str = "The remote help service stopped.";
pub const REFUSED: &str = "You refused the request.";
pub const CLOSED: &str = "Remote help is not working in this window. Close it and open it again.";
pub const UNDONE: &str = "That did not work. Close this window to make sure nothing stays open.";

/// Why a session ended, for `SessionEnded`'s reason.
pub fn ending(reason: &str) -> &'static str {
    match reason {
        "ended" => "The help session was ended on this computer.",
        "refused" => REFUSED,
        "no-answer" => "The request ended because it was not answered in time.",
        "ended-by-peer" => "The other person ended the help session.",
        "silence" => "The connection to the other person went quiet.",
        "lifetime" => "The help session reached its time limit.",
        "protocol" => "The other computer sent something unexpected.",
        "flood" => "The other computer sent too many messages.",
        "lost" => "The connection to the other person was lost.",
        "off-subnet" => "The connection left the local network.",
        "locked" => "The screen was locked.",
        "no-lock-state" => "It could not be checked whether the screen is locked.",
        "portal" => "Screen sharing was stopped or not granted by the system.",
        "no-video" => "This computer is missing a component needed to send the screen.",
        "video" => "Sending the screen failed.",
        _ => "The help session ended.",
    }
}

#[derive(Debug, Default)]
pub struct Model {
    screen: Screen,
}

impl Model {
    pub fn screen(&self) -> &Screen {
        &self.screen
    }

    /// What a button asks for. A press that the screen does not offer does
    /// nothing.
    pub fn press(&mut self, press: Press) -> Option<Call> {
        let (next, call) = match (press, &self.screen) {
            (Press::Invite, Screen::Start | Screen::Over(_)) => {
                (Screen::Inviting, Call::StartInvitation)
            }
            (Press::Cancel, Screen::Waiting { .. }) => (Screen::Cancelling, Call::CancelInvitation),
            // The only place `Allow` comes from.
            (Press::ViewOnly, Screen::Prompt(helper)) => {
                (Screen::Allowing(helper.clone()), Call::Allow)
            }
            (Press::Refuse, Screen::Prompt(_)) => (Screen::Refusing, Call::Refuse),
            (Press::End, Screen::Session(_)) => (Screen::Ending, Call::End),
            _ => return None,
        };
        self.screen = next;
        Some(call)
    }

    /// What `call` returned. A reply that the screen no longer waits for
    /// changes nothing.
    pub fn replied(&mut self, call: Call, reply: Reply) -> Option<Call> {
        match (call, &self.screen, reply) {
            (Call::StartInvitation, Screen::Inviting, Reply::Invitation { code, label }) => {
                self.screen = Screen::Waiting { code, label };
            }
            (Call::StartInvitation, Screen::Inviting, Reply::Error(name)) => {
                self.screen = Screen::Over(match name.as_str() {
                    "org.tunaos.Assist1.Error.NoAccount" => NO_ACCOUNT,
                    "org.tunaos.Assist1.Error.NoNetwork" => NO_NETWORK,
                    "org.tunaos.Assist1.Error.Busy" => BUSY,
                    "org.freedesktop.DBus.Error.ServiceUnknown" => UNAVAILABLE,
                    _ => FAILED,
                });
            }
            // Success says nothing by itself: the signals do. A claimed
            // invitation reports its pairing after this.
            (Call::CancelInvitation, Screen::Cancelling, Reply::Error(_)) => {
                self.screen = Screen::Over(UNDONE);
            }
            (Call::Allow, Screen::Allowing(helper), Reply::Done) => {
                self.screen = Screen::Session(helper.clone());
            }
            // Whether the session is still there is not known: end it.
            (Call::Allow, Screen::Allowing(_), Reply::Error(_)) => {
                self.screen = Screen::Ending;
                return Some(Call::End);
            }
            (Call::Refuse, Screen::Refusing, Reply::Done) => self.screen = Screen::Over(REFUSED),
            (Call::End, Screen::Ending, Reply::Done) => self.screen = Screen::Over(ending("ended")),
            (Call::Refuse, Screen::Refusing, Reply::Error(_))
            | (Call::End, Screen::Ending, Reply::Error(_)) => self.screen = Screen::Over(UNDONE),
            _ => {}
        }
        None
    }

    /// What the service said. It names no invitation, so the caller passes on
    /// only what the service sent after its latest `StartInvitation` reply
    /// ([`crate::client`]); while that reply is awaited, all of it is an
    /// earlier invitation's.
    pub fn signalled(&mut self, signal: Signal) -> Option<Call> {
        if matches!(
            self.screen,
            Screen::Start | Screen::Inviting | Screen::Over(_)
        ) {
            return None;
        }
        match signal {
            Signal::SessionEnded { side, reason } if side == "host" => {
                self.screen = Screen::Over(ending(&reason));
            }
            Signal::SessionEnded { .. } => {}
            Signal::StateChanged {
                state,
                peer_key,
                user_id,
            } => match (state.as_str(), &self.screen) {
                ("paired", Screen::Waiting { .. }) => {
                    self.screen = Screen::Prompt(Helper::new(&peer_key, &user_id));
                }
                // The claim came first. The person had cancelled: no prompt.
                ("paired", Screen::Cancelling) => {
                    self.screen = Screen::Refusing;
                    return Some(Call::Refuse);
                }
                (state, Screen::Waiting { .. } | Screen::Cancelling) => {
                    self.screen = Screen::Over(match state {
                        "cancelled" => CANCELLED,
                        "expired" => EXPIRED,
                        "too-many-attempts" => TOO_MANY,
                        "failed" => FAILED,
                        _ => return None,
                    });
                }
                _ => {}
            },
        }
        None
    }

    /// The service left the bus.
    pub fn lost(&mut self) {
        if !matches!(self.screen, Screen::Start | Screen::Over(_)) {
            self.screen = Screen::Over(LOST);
        }
    }
}

#[cfg(test)]
mod tests;
