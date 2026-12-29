use std::time::{Duration, Instant};

const MAX_STALE: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(crate) struct PublishGate {
    last: Option<Seen>,
}

#[derive(Clone, Copy)]
struct Seen {
    commits: u64,
    revision: u64,
    at: Instant,
}

impl PublishGate {
    /// shortcut: a change that bumps neither the commit count nor the model
    /// revision and is not motion or a request waits up to MAX_STALE; add its
    /// counter to the key if one turns up.
    pub(crate) fn due(&mut self, commits: u64, revision: u64, busy: bool, now: Instant) -> bool {
        let unchanged = self.last.is_some_and(|seen| {
            seen.commits == commits
                && seen.revision == revision
                && now.saturating_duration_since(seen.at) < MAX_STALE
        });
        if unchanged && !busy {
            return false;
        }
        self.last = Some(Seen {
            commits,
            revision,
            at: now,
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publishes_first_then_skips_until_something_changes() {
        let start = Instant::now();
        let mut gate = PublishGate::default();
        assert!(gate.due(1, 1, false, start));
        assert!(!gate.due(1, 1, false, start));
        assert!(gate.due(2, 1, false, start));
        assert!(gate.due(2, 2, false, start));
        assert!(!gate.due(2, 2, false, start));
    }

    #[test]
    fn publishes_while_busy_and_after_the_stale_limit() {
        let start = Instant::now();
        let mut gate = PublishGate::default();
        assert!(gate.due(1, 1, false, start));
        assert!(gate.due(1, 1, true, start));
        assert!(!gate.due(1, 1, false, start + MAX_STALE / 2));
        assert!(gate.due(1, 1, false, start + MAX_STALE));
    }
}
