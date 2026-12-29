use std::time::{Duration, Instant};

use crate::cursor::Pointer;

/// Mutter sends nothing while the scene is still; a slow repeat costs
/// little and keeps consumers that time out a silent stream (encoders,
/// WebRTC senders) alive.
pub const KEEPALIVE: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, PartialEq)]
pub struct PointerMark {
    pub at: (u64, u64),
    pub shown: Pointer,
    pub style: (String, u32),
}

/// What a cast frame depends on: the frames the outputs presented, and
/// what changes a cast without a presented frame (client commits to a
/// hidden window, capture exclusion, a pointer on a cursor plane). While
/// no output can present (display power saving, another VT) the
/// presented count says nothing, so casts fall back to the fixed rate.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct SceneMarks {
    pub unpresentable: bool,
    pub presented: u64,
    pub commits: u64,
    pub excluded: Vec<u64>,
    pub pointer: Option<PointerMark>,
    pub cursor_animating: bool,
}

impl SceneMarks {
    /// Only casts that show the pointer follow it.
    pub fn for_cast(&self, shows_pointer: bool) -> Self {
        Self {
            pointer: self.pointer.clone().filter(|_| shows_pointer),
            cursor_animating: self.cursor_animating && shows_pointer,
            ..self.clone()
        }
    }
}

#[derive(Default)]
pub struct FrameGate {
    fixed_rate: bool,
    sent: Option<SceneMarks>,
    delivered: Option<Instant>,
    requested: Option<Instant>,
    deferred: bool,
}

impl FrameGate {
    fn changed(&self, marks: &SceneMarks, now: Instant, fresh_buffers: bool) -> bool {
        fresh_buffers
            || marks.unpresentable
            || marks.cursor_animating
            || self.sent.as_ref() != Some(marks)
            || self.keepalive_due(now)
    }

    fn keepalive_due(&self, now: Instant) -> bool {
        self.next_keepalive().is_none_or(|at| at <= now)
    }

    pub fn next_keepalive(&self) -> Option<Instant> {
        self.delivered.map(|at| at + KEEPALIVE)
    }

    pub fn wants(
        &mut self,
        marks: &SceneMarks,
        now: Instant,
        fresh_buffers: bool,
        interval: Duration,
    ) -> bool {
        self.fixed_rate = marks.unpresentable || marks.cursor_animating;
        let changed = self.changed(marks, now, fresh_buffers);
        let spaced = self
            .requested
            .is_none_or(|at| now.saturating_duration_since(at) >= interval);
        self.deferred = changed && !spaced;
        changed && spaced
    }

    pub fn requested(&mut self, now: Instant) {
        self.requested = Some(now);
    }

    pub fn delivered(&mut self, marks: &SceneMarks, now: Instant) {
        self.sent = Some(marks.clone());
        self.delivered = Some(now);
        self.deferred = false;
    }

    pub fn failed(&mut self) {
        self.deferred = true;
    }

    /// A frame is owed whatever the scene does, so the loop must keep ticking.
    pub fn overdue(&self, now: Instant, fresh_buffers: bool) -> bool {
        self.deferred
            || self.fixed_rate
            || fresh_buffers
            || self.sent.is_none()
            || self.keepalive_due(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INTERVAL: Duration = Duration::from_millis(33);

    fn marks(presented: u64) -> SceneMarks {
        SceneMarks {
            presented,
            ..SceneMarks::default()
        }
    }

    fn delivered(gate: &mut FrameGate, marks: &SceneMarks, at: Instant) {
        assert!(gate.wants(marks, at, false, INTERVAL));
        gate.requested(at);
        gate.delivered(marks, at);
    }

    #[test]
    fn first_frame_is_wanted() {
        let mut gate = FrameGate::default();
        assert!(gate.wants(&marks(0), Instant::now(), false, INTERVAL));
    }

    #[test]
    fn unchanged_scene_sends_nothing_until_keepalive() {
        let start = Instant::now();
        let mut gate = FrameGate::default();
        delivered(&mut gate, &marks(3), start);
        let later = start + Duration::from_millis(500);
        assert!(!gate.wants(&marks(3), later, false, INTERVAL));
        assert!(!gate.overdue(later, false));
        let keepalive = start + KEEPALIVE;
        assert!(gate.overdue(keepalive, false));
        assert!(gate.wants(&marks(3), keepalive, false, INTERVAL));
    }

    #[test]
    fn each_mark_change_is_wanted() {
        let start = Instant::now();
        let base = marks(1);
        let changed = [
            marks(2),
            SceneMarks {
                commits: 1,
                ..base.clone()
            },
            SceneMarks {
                excluded: vec![7],
                ..base.clone()
            },
            SceneMarks {
                pointer: Some(PointerMark {
                    at: (1, 2),
                    shown: Pointer::Hidden,
                    style: ("Adwaita".into(), 24),
                }),
                ..base.clone()
            },
        ];
        for next in changed {
            let mut gate = FrameGate::default();
            delivered(&mut gate, &base, start);
            let at = start + Duration::from_millis(100);
            assert!(gate.wants(&next, at, false, INTERVAL), "{next:?}");
        }
    }

    #[test]
    fn cursor_theme_or_size_change_is_wanted() {
        let start = Instant::now();
        let styled = |theme: &str, size| SceneMarks {
            pointer: Some(PointerMark {
                at: (0, 0),
                shown: Pointer::Hidden,
                style: (theme.into(), size),
            }),
            ..marks(1)
        };
        for next in [styled("Bibata", 24), styled("Adwaita", 48)] {
            let mut gate = FrameGate::default();
            delivered(&mut gate, &styled("Adwaita", 24), start);
            assert!(gate.wants(&next, start + INTERVAL, false, INTERVAL));
        }
    }

    #[test]
    fn hidden_cursor_cast_ignores_the_pointer() {
        let moved = |x| SceneMarks {
            pointer: Some(PointerMark {
                at: (x, 0),
                shown: Pointer::Hidden,
                style: ("Adwaita".into(), 24),
            }),
            cursor_animating: true,
            ..marks(1)
        };
        assert_eq!(moved(1).for_cast(false), moved(2).for_cast(false));
        assert_ne!(moved(1).for_cast(true), moved(2).for_cast(true));
    }

    #[test]
    fn unpresentable_outputs_cast_at_the_fixed_rate() {
        let start = Instant::now();
        let mut gate = FrameGate::default();
        let blind = SceneMarks {
            unpresentable: true,
            ..marks(1)
        };
        delivered(&mut gate, &blind, start);
        assert!(gate.overdue(start, false));
        assert!(!gate.wants(&blind, start + Duration::from_millis(5), false, INTERVAL));
        assert!(gate.wants(&blind, start + INTERVAL, false, INTERVAL));
        gate.requested(start + INTERVAL);
        gate.delivered(&marks(1), start + INTERVAL);
        assert!(!gate.wants(&marks(1), start + INTERVAL * 3, false, INTERVAL));
        assert!(!gate.overdue(start + INTERVAL * 3, false));
    }

    #[test]
    fn animating_cursor_is_always_wanted() {
        let start = Instant::now();
        let mut gate = FrameGate::default();
        let spinning = SceneMarks {
            cursor_animating: true,
            ..marks(1)
        };
        delivered(&mut gate, &spinning, start);
        assert!(gate.wants(&spinning, start + INTERVAL, false, INTERVAL));
    }

    #[test]
    fn new_buffers_force_a_frame() {
        let start = Instant::now();
        let mut gate = FrameGate::default();
        delivered(&mut gate, &marks(1), start);
        let at = start + Duration::from_millis(100);
        assert!(gate.wants(&marks(1), at, true, INTERVAL));
        assert!(gate.overdue(at, true));
    }

    #[test]
    fn change_inside_the_interval_is_deferred_not_lost() {
        let start = Instant::now();
        let mut gate = FrameGate::default();
        gate.requested(start);
        gate.delivered(&marks(1), start);
        let soon = start + Duration::from_millis(5);
        assert!(!gate.wants(&marks(2), soon, false, INTERVAL));
        assert!(gate.overdue(soon, false));
        let due = start + INTERVAL;
        assert!(gate.wants(&marks(2), due, false, INTERVAL));
    }

    #[test]
    fn undelivered_frame_stays_owed() {
        let start = Instant::now();
        let mut gate = FrameGate::default();
        delivered(&mut gate, &marks(1), start);
        let at = start + Duration::from_millis(100);
        assert!(gate.wants(&marks(2), at, false, INTERVAL));
        gate.requested(at);
        gate.failed();
        assert!(gate.overdue(at, false));
        let retry = at + INTERVAL;
        assert!(gate.wants(&marks(2), retry, false, INTERVAL));
    }
}
