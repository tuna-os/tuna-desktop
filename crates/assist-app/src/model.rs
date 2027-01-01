//! From what the person presses and what the service says to what is shown.
//! No widgets and no bus.

use std::fmt;
use std::os::fd::OwnedFd;

use zeroize::Zeroizing;

/// The code the helper typed. It is wiped when dropped and left out of
/// `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct Code(Zeroizing<String>);

impl Code {
    pub fn new(text: String) -> Self {
        Self(Zeroizing::new(text))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Code(..)")
    }
}

/// A button the person pressed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Press {
    Invite,
    /// "Help someone": look for invitations on the local network.
    Help,
    /// Cancels the invitation, or stops looking for or pairing with a host.
    Cancel,
    ViewOnly,
    Refuse,
    /// "Allow control", on the second prompt.
    AllowControl,
    StopControl,
    End,
    /// The helper asks for control.
    RequestControl,
    /// Pairs with the host the helper chose, with the code they typed.
    Connect {
        id: String,
        code: Code,
    },
}

/// A method of `org.tunaos.Assist1` to call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    StartInvitation,
    CancelInvitation,
    Allow,
    Refuse,
    /// The host's answer to a request for control.
    AnswerControl(bool),
    StopControl,
    End,
    StartBrowsing,
    StopBrowsing,
    ListHosts,
    OpenFrames,
    RequestControl,
    OpenInput,
    Pair {
        id: String,
        code: Code,
    },
}

/// A host that waits for a helper, as `ListHosts` gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Host {
    /// The host's endpoint key in hex.
    pub id: String,
    pub label: String,
    /// Another key announces the same invitation: the person is warned.
    pub contested: bool,
}

/// What a call returned.
pub enum Reply {
    /// `StartInvitation`'s code and label.
    Invitation {
        code: Zeroizing<String>,
        label: String,
    },
    Done,
    /// `ListHosts`' hosts.
    Hosts(Vec<Host>),
    /// `OpenFrames`' pipe.
    Frames(OwnedFd),
    /// `OpenInput`'s pipe.
    Input(OwnedFd),
    /// `Pair`'s result: the host's key and Matrix ID.
    Paired {
        peer_key: String,
        user_id: String,
    },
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
    HostsChanged(Vec<Host>),
    ControlChanged {
        side: String,
        state: String,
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

/// The helper's control of the host's computer (ADR 0030, decision 4). The
/// view goes on through all of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    /// No picture has been shown: the host refuses a request before that.
    Unseen,
    /// View only, and why if control was refused or ended.
    Off(Option<&'static str>),
    /// Waiting for the person at the host.
    Requested,
    /// Granted; the pipe for the input is awaited.
    Opening,
    On,
    /// Until the service says that control has ended.
    Stopping,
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
    /// The second prompt: the helper asks for control.
    ControlPrompt(Helper),
    /// The person allowed control; the system has yet to grant it.
    AllowingControl(Helper),
    /// Control is on.
    Controlled(Helper),
    /// Control is on until the service says it has stopped.
    StoppingControl(Helper),
    Ending,
    /// The helper's search is starting.
    Searching,
    /// The hosts that wait. The person chooses one and types its code.
    Browsing {
        hosts: Vec<Host>,
        /// Why the last pairing did not happen, if it did not.
        note: Option<&'static str>,
    },
    /// Pairing with the chosen host.
    Pairing,
    /// The helper sees the host's screen.
    Viewing(Helper, Control),
    /// The helper's search is being stopped; `Over` follows with the reason.
    Leaving(&'static str),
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
            Self::ControlPrompt(helper) => write!(f, "ControlPrompt({helper:?})"),
            Self::AllowingControl(helper) => write!(f, "AllowingControl({helper:?})"),
            Self::Controlled(helper) => write!(f, "Controlled({helper:?})"),
            Self::StoppingControl(helper) => write!(f, "StoppingControl({helper:?})"),
            Self::Ending => f.write_str("Ending"),
            Self::Searching => f.write_str("Searching"),
            Self::Browsing { hosts, note } => write!(f, "Browsing({hosts:?}, {note:?})"),
            Self::Pairing => f.write_str("Pairing"),
            Self::Viewing(host, control) => write!(f, "Viewing({host:?}, {control:?})"),
            Self::Leaving(why) => write!(f, "Leaving({why:?})"),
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
pub const STOPPED: &str = "You stopped looking for help requests.";
pub const NOT_PAIRED: &str = "That did not pair. Check the code and the computer you chose.";
pub const UNLISTED: &str = "That computer is no longer listed. Choose another.";
pub const BAD_CODE: &str = "That is not an invitation code. Check what you typed.";
pub const VIDEO_FAILED: &str = "The other screen could not be shown.";
pub const VIDEO_ENDED: &str = "The video of the other screen ended.";
pub const REFUSED: &str = "You refused the request.";
pub const CLOSED: &str = "Remote help is not working in this window. Close it and open it again.";
pub const UNDONE: &str = "That did not work. Close this window to make sure nothing stays open.";

pub const CONTROL_REFUSED: &str = "The other person did not allow control.";
pub const CONTROL_ENDED: &str = "Control ended.";
pub const CONTROL_UNASKED: &str = "Control could not be requested.";

/// The service's answer that there was nothing to do: it did not act.
const NOTHING_TO_DO: &str = "org.tunaos.Assist1.Error.Failed";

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
    /// Whether the person looks for help requests rather than asks for help.
    helper: bool,
    hosts: Vec<Host>,
    /// `OpenFrames`' pipe, until a session takes it.
    frames: Option<OwnedFd>,
    /// `OpenInput`'s pipe, until the client takes it.
    input: Option<OwnedFd>,
    /// Why the session ended before `Pair` returned.
    ended_early: Option<String>,
}

/// Why `StartInvitation` or `StartBrowsing` failed.
fn start_error(name: &str) -> &'static str {
    match name {
        "org.tunaos.Assist1.Error.NoAccount" => NO_ACCOUNT,
        "org.tunaos.Assist1.Error.NoNetwork" => NO_NETWORK,
        "org.tunaos.Assist1.Error.Busy" => BUSY,
        "org.freedesktop.DBus.Error.ServiceUnknown" => UNAVAILABLE,
        _ => FAILED,
    }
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
                self.helper = false;
                self.frames = None;
                self.input = None;
                self.ended_early = None;
                (Screen::Inviting, Call::StartInvitation)
            }
            (Press::Help, Screen::Start | Screen::Over(_)) => {
                self.helper = true;
                self.hosts.clear();
                self.frames = None;
                self.input = None;
                self.ended_early = None;
                (Screen::Searching, Call::StartBrowsing)
            }
            (Press::Cancel, Screen::Waiting { .. }) => (Screen::Cancelling, Call::CancelInvitation),
            (Press::Cancel, Screen::Browsing { .. } | Screen::Pairing) => {
                return self.leave(STOPPED);
            }
            (Press::Connect { id, code }, Screen::Browsing { hosts, .. })
                if !code.as_str().is_empty()
                    && self.frames.is_some()
                    && hosts.iter().any(|host| host.id == id) =>
            {
                (Screen::Pairing, Call::Pair { id, code })
            }
            // The only place `Allow` comes from.
            (Press::ViewOnly, Screen::Prompt(helper)) => {
                (Screen::Allowing(helper.clone()), Call::Allow)
            }
            (Press::Refuse, Screen::Prompt(_)) => (Screen::Refusing, Call::Refuse),
            // The only place `AnswerControl(true)` comes from.
            (Press::AllowControl, Screen::ControlPrompt(helper)) => (
                Screen::AllowingControl(helper.clone()),
                Call::AnswerControl(true),
            ),
            // The view goes on.
            (Press::Refuse, Screen::ControlPrompt(helper)) => {
                (Screen::Session(helper.clone()), Call::AnswerControl(false))
            }
            (Press::StopControl, Screen::Controlled(helper)) => {
                (Screen::StoppingControl(helper.clone()), Call::StopControl)
            }
            // The only place `RequestControl` comes from.
            (Press::RequestControl, Screen::Viewing(host, Control::Off(_))) => (
                Screen::Viewing(host.clone(), Control::Requested),
                Call::RequestControl,
            ),
            (Press::StopControl, Screen::Viewing(host, Control::On)) => (
                Screen::Viewing(host.clone(), Control::Stopping),
                Call::StopControl,
            ),
            (
                Press::End,
                Screen::Session(_)
                | Screen::AllowingControl(_)
                | Screen::Controlled(_)
                | Screen::StoppingControl(_)
                | Screen::Viewing(..),
            ) => (Screen::Ending, Call::End),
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
                self.screen = Screen::Over(start_error(&name));
            }
            (Call::StartBrowsing, Screen::Searching, Reply::Done) => {
                return Some(Call::OpenFrames);
            }
            (Call::StartBrowsing, Screen::Searching, Reply::Error(name)) => {
                self.screen = Screen::Over(start_error(&name));
            }
            // Before `Pair`, so that the session has its pipe from the first
            // frame.
            (Call::OpenFrames, Screen::Searching, Reply::Frames(frames)) => {
                self.frames = Some(frames);
                return Some(Call::ListHosts);
            }
            (Call::OpenFrames | Call::ListHosts, Screen::Searching, Reply::Error(_)) => {
                return self.leave(FAILED);
            }
            (Call::ListHosts, Screen::Searching, Reply::Hosts(hosts)) => {
                self.hosts = hosts.clone();
                self.screen = Screen::Browsing { hosts, note: None };
            }
            (Call::Pair { .. }, Screen::Pairing, Reply::Paired { peer_key, user_id }) => {
                // The session may have ended before this reply.
                if let Some(reason) = self.ended_early.take() {
                    return self.leave(ending(&reason));
                }
                self.screen = Screen::Viewing(Helper::new(&peer_key, &user_id), Control::Unseen);
            }
            // The search goes on, and so does the pipe: the person tries again.
            (Call::Pair { .. }, Screen::Pairing, Reply::Error(name)) => {
                self.ended_early = None;
                let note = match name.as_str() {
                    "org.tunaos.Assist1.Error.UnknownHost" => UNLISTED,
                    "org.tunaos.Assist1.Error.InvalidCode" => BAD_CODE,
                    _ => NOT_PAIRED,
                };
                self.screen = Screen::Browsing {
                    hosts: self.hosts.clone(),
                    note: Some(note),
                };
            }
            // `Done` says only that the host was asked: the signal answers.
            (Call::RequestControl, Screen::Viewing(host, Control::Requested), Reply::Error(_)) => {
                self.screen = Screen::Viewing(host.clone(), Control::Off(Some(CONTROL_UNASKED)));
            }
            (Call::OpenInput, Screen::Viewing(host, Control::Opening), Reply::Input(input)) => {
                self.input = Some(input);
                self.screen = Screen::Viewing(host.clone(), Control::On);
            }
            (Call::OpenInput, Screen::Viewing(host, Control::Opening), Reply::Error(_)) => {
                self.screen = Screen::Viewing(host.clone(), Control::Stopping);
                return Some(Call::StopControl);
            }
            // Stopped only once the service says `ended`, unless it had
            // nothing to stop.
            (Call::StopControl, Screen::Viewing(host, Control::Stopping), Reply::Error(name)) => {
                if name == NOTHING_TO_DO {
                    self.screen = Screen::Viewing(host.clone(), Control::Off(None));
                } else {
                    self.screen = Screen::Ending;
                    return Some(Call::End);
                }
            }
            (Call::StopBrowsing, Screen::Leaving(why), Reply::Done) => {
                self.screen = Screen::Over(why);
            }
            (Call::StopBrowsing, Screen::Leaving(_), Reply::Error(_)) => {
                self.screen = Screen::Over(UNDONE);
            }
            // The search outlives the session: it is stopped too.
            (Call::End, Screen::Ending, Reply::Done) if self.helper => {
                return self.leave(ending("ended"));
            }
            (Call::End, Screen::Ending, Reply::Error(_)) if self.helper => {
                return self.leave(UNDONE);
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
            // `Done` says only that the answer was taken: the signal says
            // whether control is on.
            (Call::AnswerControl(true), Screen::AllowingControl(helper), Reply::Error(name)) => {
                return self.control_failed(helper.clone(), &name);
            }
            (Call::StopControl, Screen::StoppingControl(helper), Reply::Done) => {
                self.screen = Screen::Session(helper.clone());
            }
            (Call::StopControl, Screen::StoppingControl(helper), Reply::Error(name)) => {
                return self.control_failed(helper.clone(), &name);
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
        if self.helper {
            return match signal {
                Signal::HostsChanged(hosts) => {
                    self.hosts = hosts.clone();
                    if let Screen::Browsing { hosts: shown, .. } = &mut self.screen {
                        *shown = hosts;
                    }
                    None
                }
                Signal::SessionEnded { side, reason } if side == "helper" => {
                    match self.screen {
                        // `Pair` has not returned: it says whether it paired.
                        Screen::Pairing => {
                            self.ended_early = Some(reason);
                            None
                        }
                        Screen::Viewing(..) | Screen::Ending => self.leave(ending(&reason)),
                        // The pipe ended first: the signal has the real reason.
                        Screen::Leaving(VIDEO_ENDED) => {
                            self.screen = Screen::Leaving(ending(&reason));
                            None
                        }
                        _ => None,
                    }
                }
                Signal::ControlChanged { side, state } if side == "helper" => self.helped(&state),
                _ => None,
            };
        }
        if matches!(signal, Signal::HostsChanged(_)) {
            return None;
        }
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
            Signal::SessionEnded { .. } | Signal::HostsChanged(_) => {}
            Signal::ControlChanged { side, state } if side == "host" => self.controlled(&state),
            Signal::ControlChanged { .. } => {}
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

    /// Follows the helper's control state.
    fn helped(&mut self, state: &str) -> Option<Call> {
        let Screen::Viewing(host, control) = &self.screen else {
            return None;
        };
        let (next, call) = match (state, control) {
            ("granted", Control::Requested) => (Control::Opening, Some(Call::OpenInput)),
            ("refused", Control::Requested | Control::Opening | Control::On) => {
                (Control::Off(Some(CONTROL_REFUSED)), None)
            }
            ("ended", Control::Opening | Control::On) => (Control::Off(Some(CONTROL_ENDED)), None),
            ("ended", Control::Stopping) => (Control::Off(None), None),
            _ => return None,
        };
        self.screen = Screen::Viewing(host.clone(), next);
        self.input = None;
        call
    }

    /// Follows the host's control state. A request counts only while the
    /// helper views, and a grant only after the person's own press.
    fn controlled(&mut self, state: &str) {
        let next = match (state, &self.screen) {
            ("requested", Screen::Session(helper)) => Screen::ControlPrompt(helper.clone()),
            ("granted", Screen::AllowingControl(helper)) => Screen::Controlled(helper.clone()),
            (
                "refused" | "ended",
                Screen::ControlPrompt(helper)
                | Screen::AllowingControl(helper)
                | Screen::Controlled(helper)
                | Screen::StoppingControl(helper),
            ) => Screen::Session(helper.clone()),
            _ => return,
        };
        self.screen = next;
    }

    /// A control call failed. Unless the service says it did nothing, whether
    /// the helper has control is not known: the session ends.
    fn control_failed(&mut self, helper: Helper, name: &str) -> Option<Call> {
        if name == NOTHING_TO_DO {
            self.screen = Screen::Session(helper);
            return None;
        }
        self.screen = Screen::Ending;
        Some(Call::End)
    }

    /// The service left the bus.
    pub fn lost(&mut self) {
        self.frames = None;
        self.input = None;
        self.ended_early = None;
        if !matches!(self.screen, Screen::Start | Screen::Over(_)) {
            self.screen = Screen::Over(LOST);
        }
    }
}

impl Model {
    /// The pipe for the frames, once, while the helper sees the screen.
    pub fn take_frames(&mut self) -> Option<OwnedFd> {
        match self.screen {
            Screen::Viewing(..) => self.frames.take(),
            _ => None,
        }
    }

    /// A picture of the helper's session has been shown: control can now be
    /// asked for.
    pub fn pictured(&mut self) {
        if let Screen::Viewing(_, control @ Control::Unseen) = &mut self.screen {
            *control = Control::Off(None);
        }
    }

    /// The pipe for the input, once, while control is on.
    pub fn take_input(&mut self) -> Option<OwnedFd> {
        match self.screen {
            Screen::Viewing(_, Control::On) => self.input.take(),
            _ => None,
        }
    }

    /// The decoder ended, `failed` or not: the session is not worth keeping.
    pub fn viewer_ended(&mut self, failed: bool) -> Option<Call> {
        match self.screen {
            Screen::Viewing(..) => self.leave(if failed { VIDEO_FAILED } else { VIDEO_ENDED }),
            _ => None,
        }
    }

    /// Stops the search, which ends a pairing or a session under it, then shows
    /// `why`.
    fn leave(&mut self, why: &'static str) -> Option<Call> {
        self.frames = None;
        self.input = None;
        self.ended_early = None;
        self.screen = Screen::Leaving(why);
        Some(Call::StopBrowsing)
    }
}

#[cfg(test)]
mod tests;
