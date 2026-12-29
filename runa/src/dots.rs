//! Where the pill among the Activities button's dots is: at the active workspace, or where a swipe
//! between workspaces has it.

use std::time::Duration;

use adw::shell;
use rune::{Curve, Easing, Tx};

/// Where a swipe has the workspaces, counted from the first one, and how many seconds they take to
/// get there: none while the fingers hold them.
pub type Swiped = (f32, f32);

pub struct Dots {
    at: f32,
    motion: Curve,
    /// What it follows already.
    active: Option<usize>,
    swiped: Option<Swiped>,
    /// Where it came from, and when, on the way to a workspace that isn't the next one. The dots
    /// between them swell as it passes, which no motion from here to there does.
    passing: Option<(f32, f64)>,
}

/// How many steps such a way has.
const STEPS: f32 = 8.0;

impl Default for Dots {
    fn default() -> Self {
        Self {
            at: 0.0,
            motion: Curve::Instant,
            active: None,
            swiped: None,
            passing: None,
        }
    }
}

impl Dots {
    /// Whether they are elsewhere now.
    pub fn follow(&mut self, active: usize, swiped: Option<Swiped>, tx: &mut Tx) -> bool {
        if self.swiped != swiped {
            self.swiped = swiped;
            if let Some((at, seconds)) = swiped {
                (self.at, self.motion) = (at, shell::settling(seconds));
                self.passing = None;
                return true;
            }
        }
        // The workspace a swipe ends on becomes the active one meanwhile.
        let was = self.active.replace(active);
        if was == Some(active) || self.at == active as f32 {
            return false;
        }
        self.passing = None;
        if was.is_some() && (self.at - active as f32).abs() > 1.0 && !shell::look().still {
            self.passing = Some((self.at, tx.clock()));
            return self.pass(tx);
        }
        self.at = active as f32;
        // The first ones seen are simply there.
        self.motion = match was {
            Some(_) => shell::tween(shell::DOTS_MOVE, shell::EASE_OUT_CUBIC),
            None => Curve::Instant,
        };
        true
    }

    /// Goes a step further. True while there was one to go.
    pub fn pass(&mut self, tx: &mut Tx) -> bool {
        let (Some((from, since)), Some(to)) = (self.passing, self.active) else {
            return false;
        };
        let step = shell::time(shell::DOTS_MOVE) / STEPS;
        // Where it is at the end of this step.
        let gone = ((tx.clock() - since) as f32 / step).round() + 1.0;
        let part = (gone / STEPS).min(1.0);
        self.at = from + (to as f32 - from) * (1.0 - (1.0 - part).powi(3));
        self.motion = Curve::tween(step, Easing::LINEAR);
        match part < 1.0 {
            true => tx.wake_after(Duration::from_secs_f32(step)),
            false => self.passing = None,
        }
        true
    }

    pub fn active(&self) -> usize {
        self.active.unwrap_or(0)
    }

    pub fn at(&self) -> f32 {
        self.at
    }

    pub fn motion(&self) -> Curve {
        self.motion
    }

    pub fn view(&self, count: usize) -> rune::El {
        shell::workspace_dots(count, self.at, self.motion)
    }
}

#[cfg(test)]
mod tests {
    use rune::{Cx, Env, Runtime};

    use super::*;

    type Bar = Runtime<Dots>;

    fn bar() -> Bar {
        let view = |d: &Dots, _: &mut Cx<Dots>| d.view(3);
        let mut rt = Runtime::new(Dots::default(), view, (100.0, 20.0), Env::new(true, 1.0));
        rt.update(|d, tx| _ = d.follow(0, None, tx));
        rt.frame(0.0);
        rt
    }

    fn follow(rt: &mut Bar, active: usize, swiped: Option<Swiped>) {
        rt.update(|d, tx| _ = d.follow(active, swiped, tx));
        rt.frame(0.0);
    }

    /// How wide the dots are drawn.
    fn widths(rt: &Bar) -> [f32; 3] {
        [0, 1, 2].map(|i| {
            let key = format!("dot-{i}");
            let dot = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(&key));
            dot.expect("it is there").rect[2]
        })
    }

    #[test]
    fn a_key_moves_the_pill_for_a_quarter_of_a_second() {
        let mut rt = bar();
        let rest = widths(&rt);
        assert!(rest[0] > 3.0 * rest[1], "{rest:?}");
        follow(&mut rt, 1, None);
        assert!(rt.frame(0.1), "nothing moves");
        let now = widths(&rt);
        // Ease-out-cubic is at 78% then.
        let part = (now[1] - rest[1]) / (rest[0] - rest[1]);
        assert!((0.72..0.84).contains(&part), "{now:?} of {rest:?}");
        assert!(rt.frame(0.13), "it ended early");
        rt.frame(0.03);
        assert!(!rt.frame(0.02), "it is drawn after its end");
        assert_eq!(widths(&rt)[1], rest[0]);
    }

    #[test]
    fn it_passes_the_dots_between() {
        let mut rt = bar();
        let rest = widths(&rt);
        follow(&mut rt, 2, None);
        let mut middle = Vec::new();
        for _ in 0..30 {
            rt.frame(0.01);
            rt.update(|d, tx| _ = d.pass(tx));
            middle.push(widths(&rt)[1]);
        }
        let most = middle.iter().copied().fold(0.0, f32::max);
        assert!(
            most > 0.8 * rest[0],
            "the one between has {most} of {}",
            rest[0]
        );
        let end = widths(&rt);
        assert_eq!(end, [rest[1], rest[1], rest[0]]);
        assert!(!rt.frame(0.02), "it is drawn after its end");
    }

    #[test]
    fn the_pill_is_where_the_fingers_are() {
        let mut rt = bar();
        let rest = widths(&rt);
        for part in [0.25, 0.5, 0.4] {
            follow(&mut rt, 0, Some((part, 0.0)));
            let now = widths(&rt);
            // They get wider and bigger.
            let wide = (8.0 + (rest[0] - 8.0) * part) * (0.75 + 0.25 * part);
            assert!((now[1] - wide).abs() < 0.1, "{now:?} at {part}");
            // Rune draws what has another size once more, 0.1 seconds later.
            let rests = (0..6).any(|_| !rt.frame(0.02));
            assert!(rests && widths(&rt) == now, "it moves without the fingers");
        }
        // They let go. The workspace becomes the active one before that has ended.
        follow(&mut rt, 0, Some((1.0, 0.3)));
        rt.frame(0.1);
        let before = widths(&rt);
        assert!(before[1] < rest[0]);
        follow(&mut rt, 1, Some((1.0, 0.3)));
        assert_eq!(widths(&rt), before, "it starts again or jumps");
        assert!(rt.frame(0.1));
        rt.frame(0.2);
        assert!(!rt.frame(0.02));
        assert_eq!(widths(&rt)[1], rest[0]);
        // A key after that moves it as ever.
        follow(&mut rt, 2, Some((1.0, 0.3)));
        assert!(rt.frame(0.1));
    }
}
