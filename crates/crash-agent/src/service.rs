//! The service's decisions, free of GIO: whether the journal is followed
//! at all, and which crashes become a notification offering the agent.
//! Nothing is followed or offered while `default-agent` is empty.

use std::time::Instant;

use tuna_agent::{Agent, Selection};

use crate::brief::flatpak_app_id;
use crate::journal::{parse_entry, Coredump};
use crate::limiter::Limiter;

/// The notification action that starts a diagnosis.
pub const DIAGNOSE_ACTION: &str = "diagnose";

/// What to do with the journal follower after a settings change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Follow {
    Start,
    Stop,
    Keep,
}

/// A crash to notify about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub coredump: Coredump,
    pub agent: &'static Agent,
    pub summary: String,
    pub body: String,
    /// The action button's label, "Diagnose with <Agent>".
    pub action_label: String,
}

#[derive(Debug)]
pub struct Service {
    uid: u32,
    selection: Selection,
    limiter: Limiter,
}

impl Service {
    /// Off until [`Self::set_agent`] names an agent.
    pub fn new(uid: u32) -> Self {
        Self {
            uid,
            selection: Selection::Off,
            limiter: Limiter::default(),
        }
    }

    pub fn agent(&self) -> Option<&'static Agent> {
        self.selection.agent()
    }

    /// Apply a `default-agent` value.
    pub fn set_agent(&mut self, value: &str) -> Follow {
        let was_on = self.agent().is_some();
        self.selection = Selection::from_setting(value);
        match (was_on, self.agent().is_some()) {
            (false, true) => Follow::Start,
            (true, false) => {
                self.limiter.clear();
                Follow::Stop
            }
            _ => Follow::Keep,
        }
    }

    /// The selection, for logging an unknown id.
    pub fn selection(&self) -> &Selection {
        &self.selection
    }

    /// A journal line: an offer when it is a coredump of this user's,
    /// an agent is selected and the limiter lets it through.
    pub fn on_line(&mut self, line: &str, now: Instant) -> Option<Offer> {
        let agent = self.agent()?;
        let coredump = parse_entry(line, self.uid)?;
        // Flatpaks all run from /app: two apps may share a path.
        let key = format!(
            "{}:{}",
            flatpak_app_id(&coredump).unwrap_or_default(),
            coredump.exe
        );
        if coredump.throwaway() || !self.limiter.admit(&key, now) {
            return None;
        }
        let app = coredump.app_name();
        let body = match &coredump.signal {
            Some(signal) => format!("{} stopped unexpectedly ({signal}).", coredump.exe),
            None => format!("{} stopped unexpectedly.", coredump.exe),
        };
        Some(Offer {
            summary: format!("{app} crashed"),
            body,
            action_label: format!("Diagnose with {}", agent.name),
            agent,
            coredump,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../tests/fixtures/coredump.jsonl");

    fn crash() -> &'static str {
        FIXTURE.lines().next().unwrap()
    }

    #[test]
    fn nothing_is_followed_or_offered_while_no_agent_is_set() {
        let mut s = Service::new(1000);
        assert_eq!(s.agent(), None);
        assert_eq!(s.on_line(crash(), Instant::now()), None);
        assert_eq!(s.set_agent(""), Follow::Keep, "empty starts nothing");
        assert_eq!(
            s.set_agent("not-an-agent"),
            Follow::Keep,
            "unknown starts nothing"
        );
        assert_eq!(s.on_line(crash(), Instant::now()), None);
    }

    #[test]
    fn choosing_an_agent_starts_following_and_clearing_it_stops() {
        let mut s = Service::new(1000);
        assert_eq!(s.set_agent("claude"), Follow::Start);
        assert_eq!(s.set_agent("codex"), Follow::Keep);
        let offer = s.on_line(crash(), Instant::now()).unwrap();
        assert_eq!(offer.summary, "gnome-text-editor crashed");
        assert_eq!(offer.action_label, "Diagnose with Codex");
        assert_eq!(
            offer.body,
            "/usr/bin/gnome-text-editor stopped unexpectedly (SIGSEGV)."
        );
        assert_eq!(s.set_agent(""), Follow::Stop);
        assert_eq!(s.on_line(crash(), Instant::now()), None);
    }

    #[test]
    fn repeated_crashes_are_offered_once() {
        let mut s = Service::new(1000);
        s.set_agent("claude");
        let t = Instant::now();
        assert!(s.on_line(crash(), t).is_some());
        assert!(s.on_line(crash(), t).is_none());
        // Turning the feature off and on again forgets the crash.
        s.set_agent("");
        s.set_agent("claude");
        assert!(s.on_line(crash(), t).is_some());
    }

    #[test]
    fn other_users_crashes_are_never_offered() {
        let mut s = Service::new(1001);
        s.set_agent("claude");
        assert_eq!(s.on_line(crash(), Instant::now()), None);
    }
}
