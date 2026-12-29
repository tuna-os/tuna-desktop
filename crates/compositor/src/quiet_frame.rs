use std::time::{Duration, Instant};

const FORCED_RENDER_EVERY: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct DamageSources {
    pub commits: u64,
    pub model_revision: u64,
    pub pointer: [u64; 2],
    pub outputs: u64,
    pub scene_flags: u8,
    pub blank_alpha: u32,
    pub night_light: [u32; 3],
    pub background: [u32; 3],
}

#[derive(Default)]
pub(crate) struct QuietFrame {
    drawn_nothing_at: Option<(DamageSources, Instant)>,
}

impl QuietFrame {
    pub(crate) fn can_skip(&self, now: Instant, sources: DamageSources) -> bool {
        self.drawn_nothing_at.is_some_and(|(seen, at)| {
            seen == sources && now.duration_since(at) < FORCED_RENDER_EVERY
        })
    }

    pub(crate) fn drew_nothing(&mut self, now: Instant, sources: DamageSources) {
        let at = match self.drawn_nothing_at {
            Some((seen, at)) if seen == sources && now.duration_since(at) < FORCED_RENDER_EVERY => {
                at
            }
            _ => now,
        };
        self.drawn_nothing_at = Some((sources, at));
    }

    pub(crate) fn drew_something(&mut self) {
        self.drawn_nothing_at = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sources(commits: u64) -> DamageSources {
        DamageSources {
            commits,
            model_revision: 1,
            pointer: [0, 0],
            outputs: 0,
            scene_flags: 0,
            blank_alpha: 0,
            night_light: [0; 3],
            background: [0; 3],
        }
    }

    #[test]
    fn nothing_is_skipped_before_a_frame_drew_nothing() {
        assert!(!QuietFrame::default().can_skip(Instant::now(), sources(1)));
    }

    #[test]
    fn a_changed_source_renders() {
        let now = Instant::now();
        let mut quiet = QuietFrame::default();
        quiet.drew_nothing(now, sources(1));
        assert!(quiet.can_skip(now, sources(1)));
        assert!(!quiet.can_skip(now, sources(2)));
    }

    #[test]
    fn a_drawn_frame_forgets_the_quiet_one() {
        let now = Instant::now();
        let mut quiet = QuietFrame::default();
        quiet.drew_nothing(now, sources(1));
        quiet.drew_something();
        assert!(!quiet.can_skip(now, sources(1)));
    }

    #[test]
    fn a_render_is_forced_every_quarter_second() {
        let now = Instant::now();
        let mut quiet = QuietFrame::default();
        quiet.drew_nothing(now, sources(1));
        assert!(quiet.can_skip(now + Duration::from_millis(249), sources(1)));
        assert!(!quiet.can_skip(now + Duration::from_millis(250), sources(1)));
    }

    #[test]
    fn a_forced_render_that_draws_nothing_restarts_the_window() {
        let now = Instant::now();
        let mut quiet = QuietFrame::default();
        quiet.drew_nothing(now, sources(1));
        let forced = now + Duration::from_millis(250);
        quiet.drew_nothing(forced, sources(1));
        assert!(quiet.can_skip(forced + Duration::from_millis(100), sources(1)));
    }
}
