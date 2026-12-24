//! Who sees or records the screen now, as the compositor says, and how long the button that stops
//! it stays.

use std::time::{Duration, Instant};

use tuna_shell_control::{RemoteAccessHandle, RemoteAccessKind};

use crate::remote_access_rules::{Sync, sharing, sync};

#[derive(Default)]
pub struct Sharing {
    /// What the button stops.
    handles: Vec<(RemoteAccessKind, u64)>,
    since: Option<Instant>,
    recording: bool,
    /// The control connection it was said on.
    generation: Option<u64>,
}

impl Sharing {
    /// Takes the whole list of what goes on. `Some` is when to call [`Self::settle`].
    pub fn update(&mut self, handles: &[RemoteAccessHandle], now: Instant) -> Option<Duration> {
        // Runa has no recorder of its own with a button of its own: every recording is shown.
        self.recording = handles.iter().any(|h| h.recording);
        self.handles = sharing(handles);
        self.settle(now)
    }

    /// Hides the button once it has been there long enough to be seen.
    pub fn settle(&mut self, now: Instant) -> Option<Duration> {
        match sync(!self.handles.is_empty(), self.since, now) {
            Sync::Show => _ = self.since.get_or_insert(now),
            Sync::Hide => self.since = None,
            Sync::HideIn(wait) => return Some(wait),
            Sync::Stay => {}
        }
        None
    }

    /// A new connection says anew what goes on.
    pub fn connected(&mut self, generation: u64, now: Instant) -> Option<Duration> {
        if self.generation.replace(generation) == Some(generation) {
            return None;
        }
        self.update(&[], now)
    }

    pub fn shown(&self) -> bool {
        self.since.is_some()
    }

    pub fn recording(&self) -> bool {
        self.recording
    }

    pub fn handles(&self) -> Vec<(RemoteAccessKind, u64)> {
        self.handles.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote_access_rules::MIN_SHARED_VISIBLE;
    use tuna_shell_control::RemoteAccessOwner;

    fn handle(id: u64, recording: bool, owner: RemoteAccessOwner) -> RemoteAccessHandle {
        RemoteAccessHandle {
            kind: RemoteAccessKind::ScreenCast,
            id,
            owner,
            owner_name: ":1.1".into(),
            recording,
            targets: Vec::new(),
        }
    }

    #[test]
    fn a_short_look_at_the_screen_is_still_seen() {
        let mut s = Sharing::default();
        let start = Instant::now();
        let one = [handle(7, false, RemoteAccessOwner::Portal)];
        assert_eq!(s.update(&one, start), None);
        assert!(s.shown() && !s.recording());
        assert_eq!(s.handles(), [(RemoteAccessKind::ScreenCast, 7)]);
        let soon = start + Duration::from_secs(1);
        let wait = s.update(&[], soon).unwrap();
        assert_eq!(wait, MIN_SHARED_VISIBLE - Duration::from_secs(1));
        assert!(s.shown() && s.handles().is_empty());
        assert_eq!(s.settle(soon + wait), None);
        assert!(!s.shown());
    }

    #[test]
    fn every_recording_is_shown() {
        let mut s = Sharing::default();
        s.update(&[handle(1, true, RemoteAccessOwner::Shell)], Instant::now());
        assert!(s.recording() && !s.shown());
        // What an earlier compositor allowed is gone with it.
        s.connected(2, Instant::now());
        assert!(!s.recording());
    }
}
