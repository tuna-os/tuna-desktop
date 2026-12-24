//! Where the pill among the Activities button's dots is: at the active workspace, or where a swipe
//! between workspaces has it.

use adw::shell;
use rune::Curve;

/// Where a swipe has the workspaces, counted from the first one, and how many seconds they take to
/// get there: none while the fingers hold them.
pub type Swiped = (f32, f32);

pub struct Dots {
    at: f32,
    motion: Curve,
    /// What it follows already.
    active: Option<usize>,
    swiped: Option<Swiped>,
}

impl Default for Dots {
    fn default() -> Self {
        Self {
            at: 0.0,
            motion: Curve::Instant,
            active: None,
            swiped: None,
        }
    }
}

impl Dots {
    /// Whether they are elsewhere now.
    pub fn follow(&mut self, active: usize, swiped: Option<Swiped>) -> bool {
        if self.swiped != swiped {
            self.swiped = swiped;
            if let Some((at, seconds)) = swiped {
                (self.at, self.motion) = (at, shell::settling(seconds));
                return true;
            }
        }
        // The workspace a swipe ends on becomes the active one meanwhile.
        let was = self.active.replace(active);
        if was == Some(active) || self.at == active as f32 {
            return false;
        }
        self.at = active as f32;
        // The first ones seen are simply there.
        self.motion = match was {
            Some(_) => shell::tween(shell::DOTS_MOVE, shell::EASE_OUT_CUBIC),
            None => Curve::Instant,
        };
        true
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
        let mut dots = Dots::default();
        dots.follow(0, None);
        let mut rt = Runtime::new(dots, view, (100.0, 20.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt
    }

    fn follow(rt: &mut Bar, active: usize, swiped: Option<Swiped>) {
        rt.update(|d, _| _ = d.follow(active, swiped));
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
