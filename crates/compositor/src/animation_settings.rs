//! Scroll mode's animation settings (`org.tuna.shell.strip`, #2025).
//!
//! niri configures each action's animation in `animations {}`: off, a
//! spring (damping ratio, stiffness, epsilon) or an easing (duration,
//! curve). PaperWM has one `animation-time` for all of them. Here each
//! action is one string key holding niri's parameters, for example
//! `spring damping-ratio=0.8 stiffness=1000 epsilon=0.0001` or
//! `easing duration-ms=150 curve=ease-out-quad`; an easing without its own
//! `duration-ms` lasts `animation-time`. Reduced Motion is not decided
//! here: callers ask [`tuna_shell_control::MotionPolicy`] first.

use crate::spring::Spring;

/// PaperWM's `animation-time` default, and GNOME's `WINDOW_ANIMATION_TIME`.
pub const ANIMATION_TIME: f64 = 0.25;
/// The longest animation accepted, in seconds.
pub const MAX_SECONDS: f64 = 10.0;
/// niri's default `workspace-switch` stiffness; the other springs use
/// [`crate::spring::VIEW_STIFFNESS`].
const SWITCH_STIFFNESS: f64 = 1000.0;
/// The value of the window open and close keys that keeps GNOME's effect.
const GNOME_EFFECT: &str = "default";

/// niri's easing curves.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Curve {
    Linear,
    EaseOutQuad,
    EaseOutCubic,
    EaseOutExpo,
    /// CSS's `cubic-bezier()`, by its two control points.
    CubicBezier {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
    },
}

impl Curve {
    fn from_name(name: &str) -> Option<Self> {
        if let Some(points) = name.strip_prefix("cubic-bezier(") {
            return Self::cubic_bezier(points.strip_suffix(')')?);
        }
        Some(match name {
            "linear" => Self::Linear,
            "ease-out-quad" => Self::EaseOutQuad,
            "ease-out-cubic" => Self::EaseOutCubic,
            "ease-out-expo" => Self::EaseOutExpo,
            _ => return None,
        })
    }

    /// `x1,y1,x2,y2`: exactly four numbers, x within 0..1 as in CSS and y
    /// within -10..10.
    fn cubic_bezier(points: &str) -> Option<Self> {
        let mut points = points.split(',');
        let mut next = |low: f64, high: f64| {
            let number = points.next()?.parse::<f64>().ok()?;
            (low..=high).contains(&number).then_some(number)
        };
        let curve = Self::CubicBezier {
            x1: next(0.0, 1.0)?,
            y1: next(-10.0, 10.0)?,
            x2: next(0.0, 1.0)?,
            y2: next(-10.0, 10.0)?,
        };
        points.next().is_none().then_some(curve)
    }

    /// Progress at `t` (0..1) of the duration; exactly 0 and 1 at the ends.
    /// Only a `cubic-bezier` may leave that range in between.
    pub fn at(self, t: f64) -> f64 {
        if t <= 0.0 {
            return 0.0;
        }
        if t >= 1.0 {
            return 1.0;
        }
        match self {
            Self::Linear => t,
            Self::EaseOutQuad => crate::overview::ease_out_quad(t),
            Self::EaseOutCubic => crate::workspace_slide::ease_out_cubic(t),
            Self::EaseOutExpo => 1.0 - 2.0_f64.powf(-10.0 * t),
            Self::CubicBezier { x1, y1, x2, y2 } => bezier_at((x1, y1), (x2, y2), t),
        }
    }
}

/// The y of a CSS `cubic-bezier` where its x is `t`. With x1 and x2 within
/// 0..1 its x never goes back, so bisection finds the one answer.
fn bezier_at((x1, y1): (f64, f64), (x2, y2): (f64, f64), t: f64) -> f64 {
    let axis = |a: f64, b: f64, s: f64| {
        let rest = 1.0 - s;
        3.0 * rest * rest * s * a + 3.0 * rest * s * s * b + s * s * s
    };
    let (mut low, mut high) = (0.0, 1.0);
    // Halving 1 this often reaches the precision of an f64.
    for _ in 0..52 {
        let middle = (low + high) / 2.0;
        if axis(x1, x2, middle) < t {
            low = middle;
        } else {
            high = middle;
        }
    }
    axis(y1, y2, (low + high) / 2.0)
}

/// How one action animates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Animation {
    /// The action finishes at once.
    Off,
    Spring {
        damping_ratio: f64,
        stiffness: f64,
        epsilon: f64,
    },
    Easing {
        seconds: f64,
        curve: Curve,
    },
}

impl Animation {
    /// niri's critically damped default spring of `stiffness`.
    const fn spring(stiffness: f64) -> Self {
        Self::Spring {
            damping_ratio: 1.0,
            stiffness,
            epsilon: crate::spring::VIEW_EPSILON,
        }
    }

    /// Parse a key's value. Parameters left out take niri's defaults
    /// (`stiffness` for the action), an easing's duration `time` seconds.
    /// `None` for anything malformed or outside niri's ranges.
    fn parse(text: &str, time: f64, stiffness: f64) -> Option<Self> {
        let mut words = text.split_whitespace();
        let mut animation = match words.next()? {
            "off" => Self::Off,
            "spring" => Self::spring(stiffness),
            "easing" => Self::Easing {
                seconds: time,
                curve: Curve::EaseOutCubic,
            },
            _ => return None,
        };
        for word in words {
            let (name, value) = word.split_once('=')?;
            let number = |low: f64, high: f64| {
                let number = value.parse::<f64>().ok()?;
                (low..=high).contains(&number).then_some(number)
            };
            match (&mut animation, name) {
                (Self::Spring { damping_ratio, .. }, "damping-ratio") => {
                    *damping_ratio = number(0.1, 10.0)?;
                }
                (Self::Spring { stiffness, .. }, "stiffness") => {
                    *stiffness = number(1.0, 100_000.0)?;
                }
                (Self::Spring { epsilon, .. }, "epsilon") => *epsilon = number(0.00001, 0.1)?,
                (Self::Easing { seconds, .. }, "duration-ms") => {
                    *seconds = number(0.0, MAX_SECONDS * 1000.0)? / 1000.0;
                }
                (Self::Easing { curve, .. }, "curve") => *curve = Curve::from_name(value)?,
                _ => return None,
            }
        }
        Some(animation)
    }
}

/// The `org.tuna.shell.strip` animation keys as read.
#[derive(Debug, Clone, PartialEq)]
pub struct AnimationKeys {
    /// `animation-time`, in seconds.
    pub time: f64,
    pub workspace_switch: String,
    pub view_movement: String,
    pub window_movement: String,
    pub window_resize: String,
    /// `default` (GNOME's effect) or an animation, as is `window_close`.
    pub window_open: String,
    pub window_close: String,
}

impl Default for AnimationKeys {
    /// The schema's defaults.
    fn default() -> Self {
        Self {
            time: ANIMATION_TIME,
            workspace_switch: "spring".into(),
            view_movement: "spring".into(),
            window_movement: "spring".into(),
            window_resize: "spring".into(),
            window_open: GNOME_EFFECT.into(),
            window_close: GNOME_EFFECT.into(),
        }
    }
}

/// Every action's animation in scroll mode.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnimationSettings {
    /// `animation-time` in seconds: how long an easing without its own
    /// duration takes, and Reduced Motion's crossfade in place of a spring.
    pub time: f64,
    pub workspace_switch: Animation,
    /// The strip view (niri's `horizontal-view-movement`).
    pub view_movement: Animation,
    pub window_movement: Animation,
    pub window_resize: Animation,
    /// The timing of [`crate::window_lifecycle`]'s map effect; `None`
    /// keeps GNOME's.
    pub window_open: Option<Animation>,
    /// The same for its destroy effect.
    pub window_close: Option<Animation>,
}

impl Default for AnimationSettings {
    /// niri's springs.
    fn default() -> Self {
        let spring = Animation::spring(crate::spring::VIEW_STIFFNESS);
        Self {
            time: ANIMATION_TIME,
            workspace_switch: Animation::spring(SWITCH_STIFFNESS),
            view_movement: spring,
            window_movement: spring,
            window_resize: spring,
            window_open: None,
            window_close: None,
        }
    }
}

impl AnimationSettings {
    /// The timing outside scroll mode: GNOME's 250 ms ease-out-cubic
    /// workspace switch, whatever the strip's keys say.
    pub fn gnome() -> Self {
        Self {
            workspace_switch: Animation::Easing {
                seconds: ANIMATION_TIME,
                curve: Curve::EaseOutCubic,
            },
            ..Self::default()
        }
    }

    /// The settings `keys` ask for, and the names of the keys whose value
    /// is not valid. Those fall back to their default kind of animation.
    pub fn from_keys(keys: &AnimationKeys) -> (Self, Vec<&'static str>) {
        let mut invalid = Vec::new();
        let time = if (0.0..=MAX_SECONDS).contains(&keys.time) {
            keys.time
        } else {
            invalid.push("animation-time");
            ANIMATION_TIME
        };
        let stiffness = crate::spring::VIEW_STIFFNESS;
        let mut effect = |name, text: &str| {
            if text.trim() == GNOME_EFFECT {
                return None;
            }
            let animation = Animation::parse(text, time, stiffness);
            if animation.is_none() {
                invalid.push(name);
            }
            animation
        };
        let window_open = effect("window-open-animation", &keys.window_open);
        let window_close = effect("window-close-animation", &keys.window_close);
        let defaults = AnimationKeys::default();
        let mut parse = |name, text: &str, default: &str, stiffness| {
            Animation::parse(text, time, stiffness).unwrap_or_else(|| {
                invalid.push(name);
                Animation::parse(default, time, stiffness).unwrap_or(Animation::Off)
            })
        };
        let settings = Self {
            time,
            workspace_switch: parse(
                "workspace-switch-animation",
                &keys.workspace_switch,
                &defaults.workspace_switch,
                SWITCH_STIFFNESS,
            ),
            view_movement: parse(
                "view-movement-animation",
                &keys.view_movement,
                &defaults.view_movement,
                stiffness,
            ),
            window_movement: parse(
                "window-movement-animation",
                &keys.window_movement,
                &defaults.window_movement,
                stiffness,
            ),
            window_resize: parse(
                "window-resize-animation",
                &keys.window_resize,
                &defaults.window_resize,
                stiffness,
            ),
            window_open,
            window_close,
        };
        (settings, invalid)
    }
}

/// One value on its way from one place to another.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Track {
    Spring(Spring),
    Eased {
        from: f64,
        to: f64,
        seconds: f64,
        curve: Curve,
    },
}

impl Track {
    /// Start `animation`. Only a spring carries `velocity` on, as in niri.
    pub fn new(animation: Animation, from: f64, to: f64, velocity: f64) -> Self {
        let eased = |seconds, curve| Self::Eased {
            from,
            to,
            seconds,
            curve,
        };
        match animation {
            Animation::Off => eased(0.0, Curve::Linear),
            Animation::Easing { seconds, curve } => eased(seconds, curve),
            Animation::Spring {
                damping_ratio,
                stiffness,
                epsilon,
            } => Self::Spring(
                Spring::new(from, to, velocity, stiffness, epsilon)
                    .with_damping_ratio(damping_ratio),
            ),
        }
    }

    /// Where it settles.
    pub fn to(&self) -> f64 {
        match self {
            Self::Spring(spring) => spring.to,
            Self::Eased { to, .. } => *to,
        }
    }

    /// Settle at `to` instead, everything on the way moved along with it:
    /// neither the time left nor the velocity changes.
    pub fn shift_to(&mut self, target: f64) {
        let (from, to) = match self {
            Self::Spring(spring) => (&mut spring.from, &mut spring.to),
            Self::Eased { from, to, .. } => (from, to),
        };
        *from += target - *to;
        *to = target;
    }

    /// Value at `t` seconds.
    pub fn value_at(&self, t: f64) -> f64 {
        match self {
            Self::Spring(spring) => spring.value_at(t),
            Self::Eased { to, seconds, .. } if t >= *seconds => *to,
            Self::Eased {
                from,
                to,
                seconds,
                curve,
            } => from + (to - from) * curve.at(t / seconds),
        }
    }

    /// The velocity a spring taking over at `t` seconds starts with.
    pub fn velocity_at(&self, t: f64) -> f64 {
        match self {
            Self::Spring(spring) => spring.velocity_at(t),
            Self::Eased { .. } => 0.0,
        }
    }

    /// Whether it has settled at `t` seconds.
    pub fn done_at(&self, t: f64) -> bool {
        match self {
            Self::Spring(spring) => spring.done_at(t),
            Self::Eased {
                from, to, seconds, ..
            } => from == to || t >= *seconds,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(workspace_switch: &str) -> AnimationKeys {
        AnimationKeys {
            workspace_switch: workspace_switch.into(),
            ..AnimationKeys::default()
        }
    }

    #[test]
    fn animation_settings_default_to_niris_springs() {
        let (settings, invalid) = AnimationSettings::from_keys(&AnimationKeys::default());
        assert_eq!(settings, AnimationSettings::default());
        assert!(invalid.is_empty());
        assert_eq!(
            Track::new(settings.view_movement, 0.0, 632.0, 5.0),
            Track::Spring(Spring::view_movement(0.0, 632.0, 5.0))
        );
    }

    #[test]
    fn animation_settings_override_each_action_and_the_shared_time() {
        let (settings, invalid) = AnimationSettings::from_keys(&AnimationKeys {
            time: 0.1,
            workspace_switch: "spring".into(),
            view_movement: "easing".into(),
            window_movement: "easing curve=linear duration-ms=400".into(),
            window_resize: " spring  damping-ratio=0.5 stiffness=300 epsilon=0.001 ".into(),
            ..AnimationKeys::default()
        });
        assert!(invalid.is_empty(), "{invalid:?}");
        // niri's workspace-switch spring is stiffer than the others.
        assert_eq!(settings.workspace_switch, Animation::spring(1000.0));
        assert_eq!(
            settings.view_movement,
            Animation::Easing {
                seconds: 0.1,
                curve: Curve::EaseOutCubic
            }
        );
        assert_eq!(
            settings.window_movement,
            Animation::Easing {
                seconds: 0.4,
                curve: Curve::Linear
            }
        );
        assert_eq!(
            settings.window_resize,
            Animation::Spring {
                damping_ratio: 0.5,
                stiffness: 300.0,
                epsilon: 0.001
            }
        );
        let off = AnimationSettings::from_keys(&keys("off")).0;
        assert_eq!(off.workspace_switch, Animation::Off);
    }

    #[test]
    fn workspace_switch_defaults_to_niris_spring() {
        let niri = Animation::Spring {
            damping_ratio: 1.0,
            stiffness: 1000.0,
            epsilon: 0.0001,
        };
        assert_eq!(AnimationSettings::default().workspace_switch, niri);
        let (read, invalid) = AnimationSettings::from_keys(&AnimationKeys::default());
        assert!(invalid.is_empty(), "{invalid:?}");
        assert_eq!(read, AnimationSettings::default());
        // `easing` is still GNOME's slide.
        assert_eq!(
            AnimationSettings::from_keys(&keys("easing"))
                .0
                .workspace_switch,
            Animation::Easing {
                seconds: 0.25,
                curve: Curve::EaseOutCubic
            }
        );
    }

    #[test]
    fn invalid_animation_settings_fall_back_and_are_named() {
        for bad in [
            "",
            "bounce",
            "off now",
            "spring stiffness",
            "spring stiffness=0",
            "spring damping-ratio=NaN",
            "spring epsilon=1",
            "spring duration-ms=100",
            "easing duration-ms=-1",
            "easing duration-ms=inf",
            "easing curve=wobble",
        ] {
            let (settings, invalid) = AnimationSettings::from_keys(&keys(bad));
            assert_eq!(settings, AnimationSettings::default(), "{bad:?}");
            assert_eq!(invalid, ["workspace-switch-animation"], "{bad:?}");
        }
        let (settings, invalid) = AnimationSettings::from_keys(&AnimationKeys {
            time: f64::NAN,
            ..AnimationKeys::default()
        });
        assert_eq!(settings, AnimationSettings::default());
        assert_eq!(invalid, ["animation-time"]);
    }

    #[test]
    fn strip_window_animation_keys_default_to_gnomes_effect_and_parse_like_the_others() {
        let read = |open: &str, close: &str| {
            let (settings, invalid) = AnimationSettings::from_keys(&AnimationKeys {
                time: 0.4,
                window_open: open.into(),
                window_close: close.into(),
                ..AnimationKeys::default()
            });
            (settings.window_open, settings.window_close, invalid)
        };
        assert_eq!(read("default", " default "), (None, None, vec![]));
        assert_eq!(
            read("spring", "easing"),
            (
                Some(Animation::spring(800.0)),
                Some(Animation::Easing {
                    seconds: 0.4,
                    curve: Curve::EaseOutCubic
                }),
                vec![]
            )
        );
        assert_eq!(
            read("easing duration-ms=80 curve=linear", "off"),
            (
                Some(Animation::Easing {
                    seconds: 0.08,
                    curve: Curve::Linear
                }),
                Some(Animation::Off),
                vec![]
            )
        );
        for bad in [
            "",
            "bounce",
            "default duration-ms=80",
            "spring curve=linear",
        ] {
            assert_eq!(
                read(bad, bad),
                (
                    None,
                    None,
                    vec!["window-open-animation", "window-close-animation"]
                ),
                "{bad:?}"
            );
        }
        // Only these two keys take `default`.
        let (settings, invalid) = AnimationSettings::from_keys(&keys("default"));
        assert_eq!(settings, AnimationSettings::default());
        assert_eq!(invalid, ["workspace-switch-animation"]);
    }

    /// The curve a window-open-animation of `cubic-bezier(points)` runs.
    fn bezier(points: &str) -> Curve {
        let (settings, invalid) = AnimationSettings::from_keys(&AnimationKeys {
            window_open: format!("easing duration-ms=80 curve=cubic-bezier({points})"),
            ..AnimationKeys::default()
        });
        assert!(invalid.is_empty(), "{points}: {invalid:?}");
        match settings.window_open {
            Some(Animation::Easing {
                seconds: 0.08,
                curve,
            }) => curve,
            other => panic!("{points}: {other:?}"),
        }
    }

    #[test]
    fn strip_window_animation_cubic_bezier_follows_css() {
        for points in ["0,0,1,1", "0.25,0.25,0.75,0.75"] {
            for step in 0..=100 {
                let t = f64::from(step) / 100.0;
                let got = bezier(points).at(t);
                assert!((got - t).abs() < 1e-9, "{points} at {t}: {got}");
            }
        }
        // CSS `ease` and `ease-in-out`.
        let ease = bezier("0.25,0.1,0.25,1");
        assert!((ease.at(0.5) - 0.8024).abs() < 1e-4, "{}", ease.at(0.5));
        assert!((bezier("0.42,0,0.58,1").at(0.5) - 0.5).abs() < 1e-9);
        // The steepest and flattest control points still have one answer.
        for points in ["1,0,0,1", "0,1,1,0", "0,0,0,0", "1,1,1,1"] {
            let curve = bezier(points);
            let mut last = 0.0;
            for step in 0..=1000 {
                let got = curve.at(f64::from(step) / 1000.0);
                assert!(got >= last - 1e-9 && got <= 1.0, "{points}: {got}");
                last = got;
            }
        }
    }

    #[test]
    fn strip_window_animation_cubic_bezier_ends_are_exact() {
        for points in ["0.25,0.1,0.25,1", "0.3,-10,0.7,10", "0,0,0,0"] {
            let curve = bezier(points);
            for (t, end) in [(-1.0, 0.0), (0.0, 0.0), (1.0, 1.0), (2.0, 1.0)] {
                assert_eq!(curve.at(t), end, "{points} at {t}");
            }
        }
        // It may pass either end on the way.
        let curve = bezier("0.3,-2,0.7,3");
        assert!(curve.at(0.2) < 0.0 && curve.at(0.8) > 1.0);
    }

    #[test]
    fn strip_window_animation_cubic_bezier_rejects_malformed_values() {
        for bad in [
            "cubic-bezier",
            "cubic-bezier()",
            "cubic-bezier(0.25,0.1,0.25)",
            "cubic-bezier(0.25,0.1,0.25,1,1)",
            "cubic-bezier(-0.1,0,1,1)",
            "cubic-bezier(0,0,1.1,1)",
            "cubic-bezier(0,-10.1,1,1)",
            "cubic-bezier(0,0,1,11)",
            "cubic-bezier(NaN,0,1,1)",
            "cubic-bezier(0,NaN,1,1)",
            "cubic-bezier(0,0,1,inf)",
            "cubic-bezier(0,0,1,1",
            "cubic-bezier0,0,1,1)",
            "cubic-bezier(0, 0, 1, 1)",
            "cubic-bezier(0,0,,1)",
        ] {
            let value = format!("easing curve={bad}");
            let (settings, invalid) = AnimationSettings::from_keys(&AnimationKeys {
                workspace_switch: value.clone(),
                view_movement: value.clone(),
                window_movement: value.clone(),
                window_resize: value.clone(),
                window_open: value.clone(),
                window_close: value,
                ..AnimationKeys::default()
            });
            assert_eq!(settings, AnimationSettings::default(), "{bad}");
            assert_eq!(
                invalid,
                [
                    "window-open-animation",
                    "window-close-animation",
                    "workspace-switch-animation",
                    "view-movement-animation",
                    "window-movement-animation",
                    "window-resize-animation",
                ],
                "{bad}"
            );
        }
    }

    #[test]
    fn tracks_ease_over_their_duration_and_off_lands_at_once() {
        let easing = Animation::Easing {
            seconds: 0.2,
            curve: Curve::EaseOutQuad,
        };
        let track = Track::new(easing, 100.0, 200.0, 900.0);
        assert_eq!(track.value_at(0.0), 100.0);
        assert!((track.value_at(0.1) - 175.0).abs() < 1e-9);
        assert!(!track.done_at(0.1) && track.done_at(0.2));
        assert_eq!(track.value_at(0.2), 200.0);
        let off = Track::new(Animation::Off, 100.0, 200.0, 0.0);
        assert!(off.done_at(0.0));
        assert_eq!(off.value_at(0.0), 200.0);
        for curve in [
            Curve::Linear,
            Curve::EaseOutQuad,
            Curve::EaseOutCubic,
            Curve::EaseOutExpo,
        ] {
            assert_eq!((curve.at(0.0), curve.at(1.0)), (0.0, 1.0), "{curve:?}");
            assert!(curve.at(0.5) >= 0.5 && curve.at(0.5) < 1.0, "{curve:?}");
        }
    }
}
