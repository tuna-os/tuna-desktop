//! The questions of the lock screen: GNOME's rules for them, which the GTK shell and the login
//! screen share, over the compositor's socket. The compositor owns the lock, checks the answers and
//! alone decides that the session is unlocked; nothing here can. What is typed passes through here
//! once, in [`Auth::answer`], and isn't kept: it is in no [`LockView`] and no [`Cmd`].

use std::cell::RefCell;

use tuna_auth_prompt::{
    AuthMachine, Effect, Host, LOCK_STALL_RESET_MS, MessageKind, SMARTCARD_CLOCK_HINT,
};
use tuna_shell_control::features::{FeatureBody, decode, local_passkey::LocalPasskey};
use tuna_shell_control::{AuthEvent, AuthService, Feature};
use tuna_shell_host::control::ControlClient;

use crate::core::has;
use crate::secret::Typed;
use crate::session::{Cmd, LockView};

/// Three wiggles there and back, of 65 ms each.
pub const WIGGLE_MS: u64 = 4 * 65;

pub struct Auth {
    machine: AuthMachine,
    view: LockView,
    /// The time a parent allows is up: nothing typed is taken.
    limited: bool,
    /// The user added a passkey on this computer, as the compositor says.
    passkey: bool,
}

/// Runs the machine's requests on the socket for the length of one call.
struct Port<'a>(RefCell<&'a mut ControlClient>, bool);

impl Host for Port<'_> {
    fn begin(&self, service: AuthService) -> Option<u64> {
        self.0.borrow_mut().begin_verification(service).ok()
    }
    fn answer(&self, service: AuthService, sequence: u32, answer: String) -> Option<u64> {
        let mut control = self.0.borrow_mut();
        control.answer_query(service, sequence, answer).ok()
    }
    fn cancel(&self) -> Option<u64> {
        self.0.borrow_mut().cancel_verification().ok()
    }
    fn unlock(&self, password: String) -> Option<u64> {
        self.0.borrow_mut().unlock(password).ok()
    }
    fn fingerprint_enabled(&self) -> bool {
        enabled("enable-fingerprint-authentication").unwrap_or(true)
    }
    fn smartcard_enabled(&self) -> bool {
        enabled("enable-smartcard-authentication").unwrap_or(false)
    }
    fn passkey_enabled(&self) -> bool {
        self.1
    }
    fn web_login_enabled(&self) -> bool {
        enabled("enable-switchable-authentication").unwrap_or(false)
    }
    fn wiggle_ms(&self) -> u64 {
        WIGGLE_MS
    }
    fn stall_reset_ms(&self) -> Option<u64> {
        Some(LOCK_STALL_RESET_MS)
    }
}

/// A setting of the login screen, which the lock screen follows too.
fn enabled(key: &str) -> Option<bool> {
    use gio::prelude::*;
    let settings = tuna_shell_control::gsettings::settings("org.gnome.login-screen");
    settings.filter(|s| has(s, key)).map(|s| s.boolean(key))
}

/// Says what the questions do, without what is asked or answered, to who tries them.
fn trace(line: &str) {
    if std::env::var_os("TUNA_LOCK_TRACE").is_some() {
        // In one piece: the compositor writes to the same log.
        let line = format!("runa-tuna: {line}\n");
        let _ = std::io::Write::write_all(&mut std::io::stderr(), line.as_bytes());
    }
}

/// Timers to start: what to give back to [`Auth::timeout`], and after how many milliseconds.
pub type Timers = Vec<(u64, u64)>;

impl Default for Auth {
    fn default() -> Self {
        let factor = std::env::var("GDM_MESSAGE_TIME_MULTIPLIER").ok();
        let factor = tuna_auth_prompt::parse_message_multiplier(factor.as_deref());
        Self {
            machine: AuthMachine::new(factor),
            view: LockView::default(),
            limited: false,
            passkey: false,
        }
    }
}

impl Auth {
    /// What the lock screen shows.
    pub fn view(&self) -> &LockView {
        &self.view
    }

    /// Lets one thing happen, then has the view follow.
    fn drive(
        &mut self,
        control: &mut ControlClient,
        step: impl FnOnce(&mut AuthMachine, &dyn Host) -> bool,
    ) -> Timers {
        let port = Port(RefCell::new(control), self.passkey);
        let clock = step(&mut self.machine, &port);
        if clock {
            self.view.prompt = false;
            self.machine.stop(&port);
        }
        self.view.ways = self.machine.mechanisms(&port);
        self.follow()
    }

    fn follow(&mut self) -> Timers {
        let view = &mut self.view;
        let mut timers = Vec::new();
        for effect in self.machine.take_effects() {
            match effect {
                Effect::Timer { token, ms } => timers.push((token, ms)),
                Effect::ClearEntry => view.clears += 1,
                Effect::WiggleEntry => view.wiggles += 1,
                Effect::WiggleMessage => view.shakes += 1,
                Effect::ShowPrompt => view.prompt = true,
                // The message is a live region, and the field takes the keys while it is open.
                Effect::Announce(_) | Effect::Focus => {}
                Effect::Trace(line) => trace(&line),
                // Not on a lock screen, where one can always try again.
                Effect::GiveUp => {}
            }
        }
        let now = self.machine.view();
        view.secret = now.secret;
        view.question = now.hint;
        view.open = now.sensitive;
        view.back = now.back;
        view.message = now
            .message
            .map(|(text, kind)| (text, kind == MessageKind::Error));
        view.ask = now.ask;
        view.loading = now.loading;
        view.fingerprint = now.background_fingerprint && view.prompt;
        view.way = self.machine.selected();
        // The way back to the clock chooses the password again, but as in GNOME the hint stays
        // until the next question.
        if self.machine.verifying() {
            view.hint_text = matches!(
                view.way,
                AuthService::Smartcard | AuthService::SssdSmartcard
            )
            .then_some(SMARTCARD_CLOCK_HINT);
        }
        timers
    }

    pub fn limited(&self) -> bool {
        self.limited
    }

    /// What the compositor says of a passkey added on this computer. True when that is news.
    pub fn passkey(&mut self, name: &str, body: &FeatureBody) -> bool {
        name == LocalPasskey::NAME
            && decode::<LocalPasskey>(body).is_ok_and(|now| {
                std::mem::replace(&mut self.passkey, now.available) != now.available
            })
    }

    /// Lists the ways to answer again.
    pub fn refresh(&mut self, control: &mut ControlClient) -> Timers {
        self.drive(control, |_, _| false)
    }

    /// The time a parent allows is up, or no longer. What was typed goes. True when the question has
    /// to [`start_over`](Self::start_over).
    pub fn limit(&mut self, reached: bool) -> bool {
        let changed = std::mem::replace(&mut self.limited, reached) != reached;
        self.view.clears += u32::from(changed && self.view.prompt);
        changed && !reached && self.view.prompt
    }

    /// Asks again, with nothing left of the last question.
    pub fn start_over(&mut self, control: &mut ControlClient) -> Timers {
        self.drive(control, |m, host| {
            m.stop(host);
            m.show_prompt(host, false);
            false
        })
    }

    /// Whether a command is the lock screen's.
    pub fn takes(cmd: &Cmd) -> bool {
        use Cmd::*;
        matches!(
            cmd,
            ShowPrompt(_) | PromptTyped(_) | Choose(_) | UseWay(_) | ClosePrompt | ShowClock
        )
    }

    /// Does one of the commands it [`takes`](Self::takes).
    pub fn execute(&mut self, control: &mut ControlClient, cmd: Cmd) -> Timers {
        if let Cmd::ShowPrompt(_) = cmd {
            self.view.prompt = true;
        }
        let limited = self.limited;
        self.drive(control, |m, host| {
            match cmd {
                Cmd::ShowPrompt(typing) => m.show_prompt(host, typing && !limited),
                Cmd::PromptTyped(some) => m.text_changed(some),
                Cmd::Choose(key) if !limited => m.choose(host, key),
                Cmd::UseWay(way) if !limited => _ = m.select(host, way),
                // Behind the shield no question shows that one could go back to.
                Cmd::ClosePrompt => return m.cancel(host) || limited,
                Cmd::ShowClock => return !m.succeeded(),
                _ => {}
            }
            false
        })
    }

    /// Passes on what was typed, if the question it was typed for is open: a password is no answer
    /// to the one that came after.
    pub fn answer(&mut self, control: &mut ControlClient, question: u32, typed: Typed) -> Timers {
        if question != self.view.clears || !self.view.prompt || !self.view.open || self.limited {
            return Vec::new();
        }
        self.drive(control, |m, host| {
            // The questions' rules and the socket take a `String`.
            m.submit(host, typed.into_string());
            false
        })
    }

    /// The compositor is there again, on another connection.
    pub fn reconnected(&mut self, control: &mut ControlClient) -> Timers {
        self.drive(control, |m, host| {
            m.reconnected(host);
            false
        })
    }

    /// Asks what had to wait for the connection.
    pub fn resume(&mut self, control: &mut ControlClient) -> Timers {
        let up = self.view.prompt;
        self.drive(control, |m, host| {
            if up {
                m.resume(host);
            }
            false
        })
    }

    pub fn event(
        &mut self,
        control: &mut ControlClient,
        request: u64,
        service: AuthService,
        event: &AuthEvent,
    ) -> Timers {
        self.drive(control, |m, host| {
            m.event(host, request, service, event);
            false
        })
    }

    /// The end of a command, which may be one of these.
    pub fn result(&mut self, control: &mut ControlClient, id: u64, applied: bool) -> Timers {
        self.drive(control, |m, host| {
            m.result(host, id, applied);
            false
        })
    }

    /// A smart card came or went, and whether one is in now.
    pub fn smartcard(&mut self, control: &mut ControlClient, inserted: bool) -> Timers {
        self.drive(control, |m, host| {
            m.smartcard_changed(host, inserted);
            false
        })
    }

    pub fn timeout(&mut self, control: &mut ControlClient, token: u64) -> Timers {
        self.drive(control, |m, host| {
            m.timeout(host, token);
            false
        })
    }

    /// The compositor says that the session is unlocked.
    pub fn forget(&mut self) {
        self.machine.forget();
        let _ = self.machine.take_effects();
        self.view = LockView::default();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;

    use rune::SecretString;
    use tuna_shell_control::{CommandKind, Message, decode_frame, encode_frame, framing};

    use super::*;

    /// The lock screen's questions, with the test at the other end of the socket.
    pub(crate) struct Compositor {
        pub(crate) auth: Auth,
        control: ControlClient,
        socket: UnixStream,
        heard: Vec<(u64, CommandKind)>,
    }

    impl Compositor {
        pub(crate) fn new() -> Self {
            let (ours, theirs) = UnixStream::pair().unwrap();
            let mut control = ControlClient::new(ours).unwrap();
            let mut socket = theirs;
            // Nothing is asked before the first one.
            let snapshot = Message::Snapshot {
                revision: 1,
                windows: vec![],
                workspaces: vec![],
                locked: true,
            };
            socket.write_all(&encode_frame(&snapshot)).unwrap();
            socket.set_nonblocking(true).unwrap();
            control.poll().unwrap();
            Self {
                auth: Auth::default(),
                control,
                socket,
                heard: Vec::new(),
            }
        }

        fn listen(&mut self) {
            let mut bytes = Vec::new();
            // It ends with "would block", after everything there is.
            let _ = self.socket.read_to_end(&mut bytes);
            let mut rest = &bytes[..];
            while let Some(len) = framing::complete_frame_len(rest).unwrap() {
                if let Message::Command { id, kind } = decode_frame(&rest[..len]).unwrap() {
                    self.heard.push((id, kind));
                }
                rest = &rest[len..];
            }
        }

        pub(crate) fn execute(&mut self, cmd: Cmd) {
            assert!(Auth::takes(&cmd), "{cmd:?}");
            self.auth.execute(&mut self.control, cmd);
        }

        pub(crate) fn answer(&mut self, typed: Typed) {
            let question = self.auth.view().clears;
            self.auth.answer(&mut self.control, question, typed);
        }

        /// The number of the last conversation there was to begin.
        fn begun(&mut self) -> u64 {
            self.listen();
            let service = AuthService::Password;
            let begun = |(id, kind): &(u64, CommandKind)| {
                (*kind == CommandKind::BeginVerification { service }).then_some(*id)
            };
            self.heard.iter().rev().find_map(begun).unwrap()
        }

        /// Ends every conversation, as the compositor does when they are cancelled.
        fn end_all(&mut self) {
            self.listen();
            for (id, kind) in std::mem::take(&mut self.heard) {
                if let CommandKind::BeginVerification { .. } = kind {
                    self.auth.result(&mut self.control, id, false);
                }
                self.heard.push((id, kind));
            }
        }

        /// Has PAM ask something.
        pub(crate) fn asks(&mut self, sequence: u32, question: &str, secret: bool) {
            let service = AuthService::Password;
            let request = self.begun();
            let event = AuthEvent::Query {
                sequence,
                question: question.into(),
                secret,
            };
            self.auth.event(&mut self.control, request, service, &event);
        }

        /// The answers that have arrived, each with the number of its question.
        pub(crate) fn answers(&mut self) -> Vec<(u32, String)> {
            self.listen();
            let answer = |(_, kind): &(u64, CommandKind)| match kind {
                CommandKind::AnswerQuery {
                    sequence, answer, ..
                } => Some((*sequence, answer.0.clone())),
                _ => None,
            };
            self.heard.iter().filter_map(answer).collect()
        }
    }

    #[test]
    fn an_answer_without_an_open_question_goes_nowhere() {
        let typed = || Typed::from(SecretString::from("hunter2"));
        let mut c = Compositor::new();
        // Nothing is asked yet.
        c.answer(typed());
        assert!(!c.auth.view().prompt && c.auth.view().open);
        c.execute(Cmd::ShowPrompt(false));
        c.asks(1, "Password: ", true);
        c.answer(typed());
        // While it is checked, and once the question is closed.
        c.answer(typed());
        c.execute(Cmd::ClosePrompt);
        c.answer(typed());
        assert_eq!(c.answers(), [(1, "hunter2".to_owned())]);
    }

    #[test]
    fn an_answer_is_not_for_the_question_that_came_after() {
        let typed = || Typed::from(SecretString::from("hunter2"));
        let mut c = Compositor::new();
        c.execute(Cmd::ShowPrompt(false));
        c.asks(1, "Password: ", true);
        let first = c.auth.view().clears;
        c.answer(typed());
        c.asks(2, "Code: ", true);
        assert!(c.auth.view().clears > first);
        c.auth.answer(&mut c.control, first, typed());
        assert_eq!(c.answers(), [(1, "hunter2".to_owned())]);
        c.answer(typed());
        assert_eq!(c.answers().last(), Some(&(2, "hunter2".to_owned())));
    }

    #[test]
    fn nothing_is_answered_once_the_time_a_parent_allows_is_up() {
        let typed = || Typed::from(SecretString::from("hunter2"));
        let mut c = Compositor::new();
        c.execute(Cmd::ShowPrompt(false));
        c.asks(1, "Password: ", true);
        let clears = c.auth.view().clears;
        assert!(!c.auth.limit(true));
        assert!(c.auth.view().clears > clears, "what was typed goes");
        c.answer(typed());
        c.execute(Cmd::ShowPrompt(true));
        c.answer(typed());
        c.execute(Cmd::ClosePrompt);
        assert!(!c.auth.view().prompt, "the clock is back");
        assert!(c.answers().is_empty());
        // An unlock that the compositor never made would not end it either.
        c.auth.forget();
        assert!(c.auth.limited());

        c.execute(Cmd::ShowPrompt(false));
        assert!(c.auth.limit(false) && !c.auth.limit(false));
        let ended = c.begun();
        c.auth.start_over(&mut c.control);
        // The compositor ends the last ones, and only then there is another.
        assert_eq!(c.begun(), ended);
        c.end_all();
        assert_ne!(c.begun(), ended);
        c.asks(7, "Password: ", true);
        c.answer(typed());
        assert_eq!(c.answers(), [(7, "hunter2".to_owned())]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuna_shell_control::features::encode;

    #[test]
    fn only_the_compositor_says_that_a_passkey_was_added() {
        let mut auth = Auth::default();
        assert!(!auth.passkey, "nothing is offered before it says so");
        let said = |available| encode(&LocalPasskey { available }).unwrap();
        assert!(!auth.passkey("another-feature", &said(true)));
        assert!(!auth.passkey);
        assert!(auth.passkey(LocalPasskey::NAME, &said(true)));
        assert!(!auth.passkey(LocalPasskey::NAME, &said(true)), "no news");
        assert!(auth.passkey(LocalPasskey::NAME, &said(false)));
        assert!(!auth.passkey);
    }
}
