//! The questions of the lock screen: GNOME's rules for them, which the GTK shell and the login
//! screen share, over the compositor's socket. The compositor owns the lock, checks the answers and
//! alone decides that the session is unlocked; nothing here can. What is typed passes through here
//! once and isn't kept: it is in no [`LockView`], and commands that carry it print as redacted.

use std::cell::RefCell;

use tuna_auth_prompt::{AuthMachine, Effect, Host, LOCK_STALL_RESET_MS, MessageKind};
use tuna_shell_control::{AuthEvent, AuthService};
use tuna_shell_host::control::ControlClient;

use crate::core::has;
use crate::session::{Cmd, LockView};

/// Three wiggles there and back, of 65 ms each.
pub const WIGGLE_MS: u64 = 4 * 65;

pub struct Auth {
    machine: AuthMachine,
    view: LockView,
}

/// Runs the machine's requests on the socket for the length of one call.
struct Port<'a>(RefCell<&'a mut ControlClient>);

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
        use gio::prelude::*;
        let key = "enable-fingerprint-authentication";
        tuna_shell_control::gsettings::settings("org.gnome.login-screen")
            .filter(|s| has(s, key))
            .is_none_or(|s| s.boolean(key))
    }
    fn wiggle_ms(&self) -> u64 {
        WIGGLE_MS
    }
    fn stall_reset_ms(&self) -> Option<u64> {
        Some(LOCK_STALL_RESET_MS)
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
        let clock = step(&mut self.machine, &Port(RefCell::new(control)));
        if clock {
            self.view.prompt = false;
            self.machine.stop(&Port(RefCell::new(control)));
        }
        self.follow()
    }

    fn follow(&mut self) -> Timers {
        let view = &mut self.view;
        let mut timers = Vec::new();
        for effect in self.machine.take_effects() {
            match effect {
                Effect::Timer { token, ms } => timers.push((token, ms)),
                Effect::ClearEntry => view.clears += 1,
                Effect::WiggleEntry | Effect::WiggleMessage => view.wiggles += 1,
                Effect::ShowPrompt => view.prompt = true,
                // The message is a live region, and the field takes the keys while it is open.
                Effect::Announce(_) | Effect::Focus | Effect::Trace(_) => {}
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
        timers
    }

    /// Whether a command is the lock screen's.
    pub fn takes(cmd: &Cmd) -> bool {
        use Cmd::*;
        matches!(
            cmd,
            ShowPrompt(_) | PromptTyped(_) | Answer(_) | Choose(_) | ClosePrompt
        )
    }

    /// Does one of the commands it [`takes`](Self::takes).
    pub fn execute(&mut self, control: &mut ControlClient, cmd: Cmd) -> Timers {
        if let Cmd::ShowPrompt(_) = cmd {
            self.view.prompt = true;
        }
        self.drive(control, |m, host| {
            match cmd {
                Cmd::ShowPrompt(typing) => m.show_prompt(host, typing),
                Cmd::PromptTyped(some) => m.text_changed(some),
                Cmd::Answer(answer) => m.submit(host, answer.0),
                Cmd::Choose(key) => m.choose(host, key),
                Cmd::ClosePrompt => return m.cancel(host),
                _ => {}
            }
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
