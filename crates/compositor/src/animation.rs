//! Deterministic geometry motion shared by tile previews and strip columns.
use crate::animation_settings::{Animation, AnimationSettings, Track};
use smithay::utils::{Logical, Rectangle};
use tuna_shell_control::MotionPolicy;

pub type Rect = Rectangle<i32, Logical>;

/// GNOME tile-preview's 200 ms ease-out-quad.
#[derive(Debug, Clone, Copy)]
pub struct EaseRect {
    pub from: Rect,
    pub to: Rect,
}
impl EaseRect {
    pub fn value_at(&self, seconds: f64, enabled: bool) -> Rect {
        let p = if enabled {
            crate::overview::ease_out_quad(seconds / 0.2)
        } else {
            1.0
        };
        interpolate(self.from, self.to, p)
    }
}

/// Move a linear 0..1 transition (the overview's) `dt_ms` toward
/// `target`. Its `duration_ms` goes through GNOME's `adjustAnimationTime`;
/// the transition is motion, so fade-only and off land on the target.
pub fn step_transition(
    progress: f64,
    target: f64,
    dt_ms: f64,
    duration_ms: f64,
    motion: MotionPolicy,
) -> f64 {
    let step = if motion.allows_motion() {
        dt_ms.max(0.0) / motion.adjust_ms(duration_ms)
    } else {
        1.0
    };
    if target > progress {
        (progress + step).min(target)
    } else {
        (progress - step).max(target)
    }
}

fn interpolate(from: Rect, to: Rect, p: f64) -> Rect {
    let l = |a: i32, b: i32| (f64::from(a) + f64::from(b - a) * p).round() as i32;
    Rect::new(
        (l(from.loc.x, to.loc.x), l(from.loc.y, to.loc.y)).into(),
        (l(from.size.w, to.size.w), l(from.size.h, to.size.h)).into(),
    )
}

/// One track and the seconds it has run. Every axis has its own clock: an
/// easing whose target did not change must not start over with the others.
#[derive(Debug, Clone, Copy)]
struct Axis {
    track: Track,
    elapsed: f64,
}
impl Axis {
    fn new(animation: Animation, from: f64, to: f64, velocity: f64) -> Self {
        Self {
            track: Track::new(animation, from, to, velocity),
            elapsed: 0.0,
        }
    }
    fn value(&self) -> f64 {
        self.track.value_at(self.elapsed)
    }
    fn velocity(&self) -> f64 {
        self.track.velocity_at(self.elapsed)
    }
    fn running(&self) -> bool {
        !self.track.done_at(self.elapsed)
    }
}

/// A rectangle's x, y, width and height.
fn axes(rect: Rect) -> [f64; 4] {
    [rect.loc.x, rect.loc.y, rect.size.w, rect.size.h].map(f64::from)
}

/// The nearest drawable rectangle.
fn rounded(axes: [f64; 4]) -> Rect {
    let [x, y, width, height] = axes.map(f64::round);
    Rect::new(
        (x as i32, y as i32).into(),
        (width.max(1.0) as i32, height.max(1.0) as i32).into(),
    )
}

/// The animation of each axis: position moves, size resizes.
fn animations(settings: &AnimationSettings) -> [Animation; 4] {
    let (movement, resize) = (settings.window_movement, settings.window_resize);
    [movement, movement, resize, resize]
}

/// The window-movement and window-resize animations (niri's springs,
/// 800/1/0.0001, unless set otherwise) on a strip window's position and
/// size: columns move and widen, and windows inside a shared column move
/// and change height.
#[derive(Debug, Clone, Copy)]
pub struct ColumnSpring {
    pub to: Rect,
    axes: [Axis; 4],
    animations: [Animation; 4],
}
impl ColumnSpring {
    pub(crate) fn running(&self) -> bool {
        self.axes.iter().any(Axis::running)
    }
    pub fn new(from: Rect, to: Rect) -> Self {
        Self::with_settings(from, to, &AnimationSettings::default())
    }
    pub fn with_settings(from: Rect, to: Rect, settings: &AnimationSettings) -> Self {
        Self::animated(from, to, animations(settings))
    }
    fn animated(from: Rect, to: Rect, animations: [Animation; 4]) -> Self {
        let (start, end) = (axes(from), axes(to));
        Self {
            to,
            axes: std::array::from_fn(|i| Axis::new(animations[i], start[i], end[i], 0.0)),
            animations,
        }
    }
    /// Take new settings from the next target on.
    pub fn set_settings(&mut self, settings: &AnimationSettings) {
        self.animations = animations(settings);
    }
    /// Head for `to`. An axis whose target stays the same runs on.
    pub fn retarget(&mut self, to: Rect) {
        for ((axis, target), animation) in self.axes.iter_mut().zip(axes(to)).zip(self.animations) {
            if axis.track.to() != target {
                *axis = Axis::new(animation, axis.value(), target, axis.velocity());
            }
        }
        self.to = to;
    }
    pub fn step(&mut self, dt: f64, enabled: bool) -> bool {
        for axis in &mut self.axes {
            axis.elapsed += dt.max(0.0);
        }
        if !enabled || !self.running() {
            *self = Self::animated(self.to, self.to, self.animations);
            false
        } else {
            true
        }
    }
    pub fn value(&self) -> Rect {
        rounded(self.axes.map(|axis| axis.value()))
    }
}

/// The mark on the focused window. It is drawn at that window's column
/// plus an offset that runs out, so a column that is itself moving never
/// restarts it: it lands one animation after the focus change, and stays
/// on the column from then on.
#[derive(Debug, Clone, Copy)]
pub struct FocusMark {
    /// The window it marks.
    pub id: u64,
    offset: [Axis; 4],
    /// Where it was at the last step, and how fast it moved: the start
    /// of its way to the next window, when this one may be gone.
    shown: [f64; 4],
    velocity: [f64; 4],
}
impl FocusMark {
    /// The mark at rest on window `id`'s `column`.
    pub fn on(id: u64, column: &ColumnSpring) -> Self {
        let mut mark = Self {
            id,
            offset: [Axis::new(Animation::Off, 0.0, 0.0, 0.0); 4],
            shown: [0.0; 4],
            velocity: [0.0; 4],
        };
        mark.step(0.0, column, true);
        mark
    }
    /// Head for window `id`'s `column` from where the mark is now.
    pub fn retarget(&mut self, id: u64, column: &ColumnSpring, settings: &AnimationSettings) {
        if self.id == id {
            return;
        }
        let animations = animations(settings);
        self.id = id;
        self.offset = std::array::from_fn(|i| {
            Axis::new(
                animations[i],
                self.shown[i] - column.axes[i].value(),
                0.0,
                self.velocity[i] - column.axes[i].velocity(),
            )
        });
    }
    /// Advance `dt` seconds toward `column`, which has already been
    /// stepped. True while the mark is still on its way.
    pub fn step(&mut self, dt: f64, column: &ColumnSpring, enabled: bool) -> bool {
        for axis in &mut self.offset {
            axis.elapsed += dt.max(0.0);
        }
        let running = enabled && self.running();
        if !running {
            self.offset = [Axis::new(Animation::Off, 0.0, 0.0, 0.0); 4];
        }
        self.shown = self.at(column);
        self.velocity =
            std::array::from_fn(|i| column.axes[i].velocity() + self.offset[i].velocity());
        running
    }
    pub(crate) fn running(&self) -> bool {
        self.offset.iter().any(Axis::running)
    }
    fn at(&self, column: &ColumnSpring) -> [f64; 4] {
        std::array::from_fn(|i| column.axes[i].value() + self.offset[i].value())
    }
    /// Where it was drawn at the last step.
    pub fn value(&self) -> Rect {
        rounded(self.shown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rect(x: i32, width: i32) -> Rect {
        Rect::new((x, 32).into(), (width, 700).into())
    }
    #[test]
    fn tile_preview_eases_from_the_window_in_200_ms() {
        let animation = EaseRect {
            from: rect(300, 600),
            to: rect(0, 640),
        };
        assert_eq!(animation.value_at(0.0, true), animation.from);
        assert_eq!(animation.value_at(0.1, true), rect(75, 630));
        assert_eq!(animation.value_at(0.2, true), animation.to);
        assert_eq!(animation.value_at(0.0, false), animation.to);
    }
    #[test]
    fn transitions_sample_exactly_on_a_manual_clock() {
        use crate::animation_clock::AnimationClock;
        use std::time::Duration;
        use tuna_shell_control::MotionLevel;
        // Drive the overview's 250 ms transition the way the runtime
        // does: frame deltas from a manual clock.
        let run = |motion: MotionPolicy, samples: &[u64]| {
            let mut clock = AnimationClock::manual();
            let (mut progress, mut last) = (0.0, clock.now());
            samples
                .iter()
                .map(|ms| {
                    clock.set(Duration::from_millis(*ms));
                    let dt = clock.now().saturating_sub(last).as_secs_f64() * 1000.0;
                    last = clock.now();
                    progress = step_transition(progress, 1.0, dt, 250.0, motion);
                    progress
                })
                .collect::<Vec<_>>()
        };
        let full = MotionPolicy::default();
        assert_eq!(run(full, &[0, 125, 250, 300]), [0.0, 0.5, 1.0, 1.0]);
        let slow = MotionPolicy::new(MotionLevel::Full, 2.0);
        assert_eq!(run(slow, &[125, 250, 500]), [0.25, 0.5, 1.0]);
        for level in [MotionLevel::FadeOnly, MotionLevel::Off] {
            let policy = MotionPolicy::new(level, 2.0);
            assert_eq!(run(policy, &[0]), [1.0], "{level:?} is instant");
        }
        // Closing moves down the same way.
        assert_eq!(step_transition(1.0, 0.0, 125.0, 250.0, full), 0.5);
    }

    #[test]
    fn a_live_policy_change_lands_a_transition_in_flight() {
        let full = MotionPolicy::default();
        let mid = step_transition(0.0, 1.0, 125.0, 250.0, full);
        assert_eq!(mid, 0.5);
        let reduced = MotionPolicy::from_gnome(true, true, 1.0);
        assert_eq!(step_transition(mid, 1.0, 0.0, 250.0, reduced), 1.0);
        let slowed = MotionPolicy::from_gnome(true, false, 4.0);
        assert_eq!(step_transition(mid, 1.0, 125.0, 250.0, slowed), 0.625);
    }

    #[test]
    fn strip_columns_spring_width_and_position_and_snap_when_disabled() {
        let mut animation = ColumnSpring::new(rect(0, 600), rect(632, 900));
        assert!(animation.step(0.1, true));
        let shown = animation.value();
        assert!(shown.loc.x > 0 && shown.loc.x < 632);
        assert!(shown.size.w > 600 && shown.size.w < 900);
        animation.retarget(rect(300, 700));
        assert_eq!(animation.value(), shown);
        assert!(!animation.step(0.0, false));
        assert_eq!(animation.value(), rect(300, 700));
        let mut animation = ColumnSpring::new(rect(0, 600), rect(632, 900));
        assert!(!animation.step(0.5, true));
        assert_eq!(animation.value(), animation.to);
    }

    #[test]
    fn windows_inside_a_column_spring_their_position_and_height() {
        let top = Rect::new((16, 48).into(), (616, 736).into());
        let below = Rect::new((16, 424).into(), (616, 360).into());
        let mut animation = ColumnSpring::new(top, below);
        assert!(animation.running());
        assert!(animation.step(0.1, true));
        let shown = animation.value();
        assert!(shown.loc.y > 48 && shown.loc.y < 424, "{shown:?}");
        assert!(shown.size.h < 736 && shown.size.h > 360, "{shown:?}");
        assert_eq!((shown.loc.x, shown.size.w), (16, 616));
        assert!(!animation.step(0.5, true));
        assert_eq!(animation.value(), below);
    }

    #[test]
    fn a_new_size_or_position_does_not_restart_the_other_axes() {
        use crate::animation_settings::AnimationKeys;
        let settings = |movement: &str, resize: &str| {
            let keys = AnimationKeys {
                window_movement: movement.into(),
                window_resize: resize.into(),
                ..Default::default()
            };
            AnimationSettings::from_keys(&keys).0
        };
        let linear = "easing duration-ms=250 curve=linear";
        let at = |x: i32, y: i32, w: i32, h: i32| Rect::new((x, y).into(), (w, h).into());

        // A resize 200 ms into a move: the move still lands at 250 ms.
        let mut animation = ColumnSpring::with_settings(
            at(0, 0, 600, 700),
            at(1000, 500, 600, 700),
            &settings(linear, "off"),
        );
        assert!(animation.step(0.2, true));
        animation.retarget(at(1000, 500, 900, 300));
        assert_eq!(animation.value(), at(800, 400, 900, 300));
        assert!(animation.step(0.025, true));
        assert_eq!(animation.value(), at(900, 450, 900, 300));
        assert!(!animation.step(0.025, true));
        assert_eq!(animation.value(), at(1000, 500, 900, 300));

        // A move late in a resize leaves the resize alone, and a new x
        // leaves y alone.
        let both = settings(linear, linear);
        let mut animation =
            ColumnSpring::with_settings(at(0, 0, 500, 700), at(0, 500, 1000, 200), &both);
        assert!(animation.step(0.2, true));
        animation.retarget(at(1000, 500, 1000, 200));
        assert!(animation.step(0.05, true));
        assert_eq!(animation.value(), at(200, 500, 1000, 200));
        assert!(!animation.step(0.2, true));
        assert_eq!(animation.value(), at(1000, 500, 1000, 200));
    }

    #[test]
    fn a_sprung_focus_mark_keeps_its_speed_when_focus_moves_on() {
        let settings = AnimationSettings::default();
        let column = |x| ColumnSpring::new(rect(x, 600), rect(x, 600));
        let mut mark = FocusMark::on(1, &column(0));
        assert!(!mark.running());
        mark.retarget(2, &column(1000), &settings);
        assert_eq!(mark.value(), rect(0, 600));
        assert!(mark.step(0.05, &column(1000), true));
        let (shown, speed) = (mark.value(), mark.velocity[0]);
        assert!(shown.loc.x > 0 && shown.loc.x < 1000 && speed > 0.0);

        // On to a column that is itself moving: no jump in place or speed.
        let mut moving = ColumnSpring::new(rect(3000, 600), rect(2000, 600));
        assert!(moving.step(0.05, true));
        mark.retarget(3, &moving, &settings);
        assert!(mark.step(0.0, &moving, true));
        assert_eq!(mark.value(), shown);
        assert!((mark.velocity[0] - speed).abs() < 1e-6);

        // Without motion it is on its column at once.
        moving.step(0.0, false);
        assert!(!mark.step(0.0, &moving, false));
        assert_eq!(mark.value(), rect(2000, 600));
    }
}
