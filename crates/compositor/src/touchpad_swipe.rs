//! GNOME 51's touchpad swipe recognition for the shell's gestures
//! (`TouchpadSwipeGesture`, js/ui/swipeTracker.js:89-209 at 51.0).
//!
//! A touchpad swipe of three or more fingers belongs to the shell; fewer
//! propagate (swipeTracker.js:35, 127). Nothing moves until the fingers'
//! unaccelerated travel (:142) reaches `DRAG_THRESHOLD_DISTANCE`; its
//! dominant axis then picks the one tracker that takes the gesture
//! (:153-179): vertical drives the overview (overview.js:226-233),
//! horizontal the workspaces (workspaceAnimation.js:374-380 on the
//! desktop, workspacesView.js:868-876 in the overview). The travel below
//! the threshold is dropped (:166-167); the event that crosses it is the
//! first update. Deltas come out with GNOME's sign, positive moving the
//! tracker forward (overview open, next workspace): the fingers' motion
//! negated with natural scrolling on, as it is (:188-189), so turning
//! natural scrolling off reverses every gesture. With the shell's text
//! direction right-to-left a horizontal delta is negated once more, as
//! every horizontal tracker does (swipeTracker.js:593-595). A libinput
//! cancel ends the gesture exactly as lifting the fingers does
//! (:194-198).
//!
//! Tuna Desktop consumes the pending phase too: GNOME lets those first
//! events propagate, but with a tracker for each axis every such swipe
//! ends up the shell's in the session's normal and overview modes.

/// `GESTURE_FINGER_COUNT`: the fewest fingers a shell swipe takes.
pub const GESTURE_FINGER_COUNT: u32 = 3;
/// `DRAG_THRESHOLD_DISTANCE`: unaccelerated travel that commits a swipe
/// to an axis.
pub const DRAG_THRESHOLD_DISTANCE: f64 = 16.0;
/// `TOUCHPAD_BASE_HEIGHT` (swipeTracker.js:13): vertical travel for one
/// whole step of a tracker (hidden to open for the overview).
pub const TOUCHPAD_BASE_HEIGHT: f64 = 300.0;

/// The tracker axis a swipe committed to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orientation {
    Horizontal,
    Vertical,
}

impl Orientation {
    pub fn name(self) -> &'static str {
        match self {
            Orientation::Horizontal => "horizontal",
            Orientation::Vertical => "vertical",
        }
    }
}

/// `org.tuna.shell.strip strip-swipe-fingers` and
/// `workspace-swipe-fingers`: how many fingers scroll the strip sideways,
/// and switch workspaces up and down, in scroll mode (#2028).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum StripSwipeFingers {
    /// niri's.
    #[default]
    Three,
    Four,
    Disabled,
}

impl StripSwipeFingers {
    /// An unknown nick is the default.
    pub fn from_nick(nick: &str) -> Self {
        match nick {
            "four" => Self::Four,
            "disabled" => Self::Disabled,
            _ => Self::Three,
        }
    }

    pub fn count(self) -> Option<u32> {
        match self {
            Self::Three => Some(3),
            Self::Four => Some(4),
            Self::Disabled => None,
        }
    }
}

/// Whose gesture a swipe is in scroll mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollModeSwipe {
    /// Moves the strip's view (niri's horizontal gesture).
    Strip,
    /// Switches workspaces (niri's vertical gesture).
    Workspaces,
    /// GNOME's tracker for the axis.
    Gnome,
    /// A sideways swipe that moves nothing: scroll mode has no horizontal
    /// workspaces, as in niri.
    Ignored,
}

impl ScrollModeSwipe {
    /// A sideways swipe with `strip` fingers is the strip's and a
    /// vertical one with `workspace` fingers switches workspaces; every
    /// other swipe keeps GNOME's gesture.
    pub fn of(
        orientation: Orientation,
        fingers: u32,
        strip: StripSwipeFingers,
        workspace: StripSwipeFingers,
    ) -> Self {
        match orientation {
            Orientation::Horizontal if strip.count() == Some(fingers) => Self::Strip,
            Orientation::Vertical if workspace.count() == Some(fingers) => Self::Workspaces,
            _ => Self::Gnome,
        }
    }
}

/// What the session shows where a swipe begins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwipePlace {
    Desktop,
    /// The open overview's workspaces.
    WindowPicker,
    /// The open overview with the app grid or search results in place of
    /// its workspaces.
    AppGrid,
}

/// What decides whose gesture a touchpad swipe is.
#[derive(Debug, Clone, Copy)]
pub struct SwipeMapping {
    /// The session is in scroll mode.
    pub scroll_mode: bool,
    /// `touchpad-swipe` is `niri`.
    pub niri: bool,
    pub place: SwipePlace,
    /// `strip-swipe-fingers`.
    pub strip: StripSwipeFingers,
    /// `workspace-swipe-fingers`.
    pub workspace: StripSwipeFingers,
}

impl SwipeMapping {
    /// Whose gesture a swipe of `fingers` along `orientation` is. niri's
    /// mapping needs scroll mode and `touchpad-swipe 'niri'`. Workspaces
    /// are a column, so no sideways swipe switches them: only the strip's
    /// finger count moves the view, on the desktop. The window picker takes
    /// only its vertical workspace swipe (#2004), and the app grid none.
    pub fn choose(&self, orientation: Orientation, fingers: u32) -> ScrollModeSwipe {
        if !(self.scroll_mode && self.niri) {
            return ScrollModeSwipe::Gnome;
        }
        let swipe = ScrollModeSwipe::of(orientation, fingers, self.strip, self.workspace);
        match (self.place, orientation, swipe) {
            (_, Orientation::Horizontal, ScrollModeSwipe::Strip)
                if self.place == SwipePlace::Desktop =>
            {
                swipe
            }
            (_, Orientation::Horizontal, _) => ScrollModeSwipe::Ignored,
            (SwipePlace::Desktop, _, swipe) => swipe,
            (SwipePlace::WindowPicker, _, ScrollModeSwipe::Workspaces) => swipe,
            _ => ScrollModeSwipe::Gnome,
        }
    }
}

/// What one update of a shell swipe does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step {
    /// Under the drag threshold: held by the shell, nothing moves yet.
    Pending,
    /// The `orientation` tracker moves by `delta` (GNOME's sign);
    /// `begin` on the event that committed the swipe to that axis.
    Update {
        orientation: Orientation,
        delta: f64,
        begin: bool,
    },
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
enum State {
    /// No swipe, or one with too few fingers: not the shell's.
    #[default]
    Idle,
    Pending {
        x: f64,
        y: f64,
    },
    Handling(Orientation),
}

/// One touchpad swipe as the shell's trackers see it.
#[derive(Debug, Default, Clone)]
pub struct TouchpadSwipe {
    state: State,
    fingers: u32,
}

impl TouchpadSwipe {
    /// A swipe began with `fingers`; whether it is the shell's.
    pub fn begin(&mut self, fingers: u32) -> bool {
        self.fingers = fingers;
        self.state = if fingers >= GESTURE_FINGER_COUNT {
            State::Pending { x: 0.0, y: 0.0 }
        } else {
            State::Idle
        };
        self.active()
    }

    /// Whether the shell holds a swipe.
    pub fn active(&self) -> bool {
        self.state != State::Idle
    }

    /// How many fingers the held swipe has (zero when none is held).
    pub fn fingers(&self) -> u32 {
        if self.active() {
            self.fingers
        } else {
            0
        }
    }

    /// The axis the held swipe committed to.
    pub fn orientation(&self) -> Option<Orientation> {
        match self.state {
            State::Handling(orientation) => Some(orientation),
            _ => None,
        }
    }

    /// The fingers moved `(dx, dy)`, unaccelerated (right and down
    /// positive), under the shell's text direction (`rtl`). `None` when
    /// the swipe is not the shell's.
    pub fn update(&mut self, dx: f64, dy: f64, natural_scroll: bool, rtl: bool) -> Option<Step> {
        let (orientation, begin) = match &mut self.state {
            State::Idle => return None,
            State::Handling(orientation) => (*orientation, false),
            State::Pending { x, y } => {
                *x += dx;
                *y += dy;
                if x.hypot(*y) < DRAG_THRESHOLD_DISTANCE {
                    return Some(Step::Pending);
                }
                let orientation = if x.abs() > y.abs() {
                    Orientation::Horizontal
                } else {
                    Orientation::Vertical
                };
                self.state = State::Handling(orientation);
                (orientation, true)
            }
        };
        let motion = match orientation {
            Orientation::Horizontal if rtl => -dx,
            Orientation::Horizontal => dx,
            Orientation::Vertical => dy,
        };
        Some(Step::Update {
            orientation,
            delta: if natural_scroll { -motion } else { motion },
            begin,
        })
    }

    /// The fingers lifted or libinput cancelled. `None` when the swipe
    /// was not the shell's, else the axis it committed to (`Some(None)`
    /// when it never left the threshold).
    pub fn end(&mut self) -> Option<Option<Orientation>> {
        let ended = match std::mem::take(&mut self.state) {
            State::Idle => None,
            State::Pending { .. } => Some(None),
            State::Handling(orientation) => Some(Some(orientation)),
        };
        self.fingers = 0;
        ended
    }

    /// The held swipe for the state snapshot.
    pub fn snapshot(&self) -> serde_json::Value {
        serde_json::json!({
            "active": self.active(),
            "fingers": self.active().then_some(self.fingers),
            "orientation": self.orientation().map(Orientation::name),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update(delta: f64, begin: bool, orientation: Orientation) -> Option<Step> {
        Some(Step::Update {
            orientation,
            delta,
            begin,
        })
    }

    #[test]
    fn three_or_more_fingers_are_the_shells_and_fewer_propagate() {
        let mut swipe = TouchpadSwipe::default();
        assert!(!swipe.begin(2));
        assert_eq!(swipe.update(0.0, -40.0, true, false), None);
        assert_eq!(swipe.end(), None);
        for fingers in [3, 4, 5] {
            assert!(swipe.begin(fingers), "{fingers} fingers");
            assert!(swipe.active());
            assert_eq!(
                swipe.update(0.0, -40.0, true, false),
                update(40.0, true, Orientation::Vertical),
                "{fingers} fingers"
            );
            assert_eq!(swipe.end(), Some(Some(Orientation::Vertical)));
            assert!(!swipe.active());
        }
    }

    #[test]
    fn strip_swipe_fingers_pick_the_sideways_swipe_that_scrolls_the_strip() {
        use ScrollModeSwipe::{Gnome, Strip, Workspaces};
        for (nick, sideways) in [
            ("three", [Strip, Gnome, Gnome]),
            ("four", [Gnome, Strip, Gnome]),
            ("disabled", [Gnome, Gnome, Gnome]),
            ("unknown", [Strip, Gnome, Gnome]),
        ] {
            let strip = StripSwipeFingers::from_nick(nick);
            let of = |orientation| {
                [3, 4, 5].map(|n| ScrollModeSwipe::of(orientation, n, strip, Default::default()))
            };
            assert_eq!(of(Orientation::Horizontal), sideways, "{nick}");
            // The key leaves the vertical gestures alone.
            assert_eq!(
                of(Orientation::Vertical),
                [Workspaces, Gnome, Gnome],
                "{nick}"
            );
        }
    }

    #[test]
    fn workspace_swipe_fingers_pick_the_vertical_swipe_that_switches_workspaces() {
        use ScrollModeSwipe::{Gnome, Strip, Workspaces};
        for (nick, vertical) in [
            ("three", [Workspaces, Gnome, Gnome]),
            ("four", [Gnome, Workspaces, Gnome]),
            ("disabled", [Gnome, Gnome, Gnome]),
            ("unknown", [Workspaces, Gnome, Gnome]),
        ] {
            let workspace = StripSwipeFingers::from_nick(nick);
            let of = |orientation| {
                [3, 4, 5]
                    .map(|n| ScrollModeSwipe::of(orientation, n, Default::default(), workspace))
            };
            assert_eq!(of(Orientation::Vertical), vertical, "{nick}");
            // The key leaves the sideways gestures alone.
            assert_eq!(of(Orientation::Horizontal), [Strip, Gnome, Gnome], "{nick}");
        }
    }

    #[test]
    fn scroll_mode_has_no_sideways_workspace_swipe() {
        use ScrollModeSwipe::{Gnome, Ignored, Strip, Workspaces};
        let fingers = |nick| StripSwipeFingers::from_nick(nick);
        let base = SwipeMapping {
            scroll_mode: true,
            niri: true,
            place: SwipePlace::Desktop,
            strip: fingers("three"),
            workspace: fingers("three"),
        };
        let of =
            |mapping: SwipeMapping, orientation| [3, 4, 5].map(|n| mapping.choose(orientation, n));
        const NONE: [ScrollModeSwipe; 3] = [Gnome; 3];
        const IGNORED: [ScrollModeSwipe; 3] = [Ignored; 3];
        for (nick, strip, vertical) in [
            (
                "three",
                [Strip, Ignored, Ignored],
                [Workspaces, Gnome, Gnome],
            ),
            (
                "four",
                [Ignored, Strip, Ignored],
                [Gnome, Workspaces, Gnome],
            ),
            ("disabled", IGNORED, NONE),
        ] {
            for (place, sideways, vertical) in [
                (SwipePlace::Desktop, strip, vertical),
                (SwipePlace::WindowPicker, IGNORED, vertical),
                (SwipePlace::AppGrid, IGNORED, NONE),
            ] {
                let niri = SwipeMapping {
                    place,
                    strip: fingers(nick),
                    workspace: fingers(nick),
                    ..base
                };
                let what = format!("{nick}, {place:?}");
                assert_eq!(of(niri, Orientation::Horizontal), sideways, "{what}");
                assert_eq!(of(niri, Orientation::Vertical), vertical, "{what}");
                // `touchpad-swipe 'gnome'` and the other layouts are GNOME's.
                for gnome in [
                    SwipeMapping {
                        niri: false,
                        ..niri
                    },
                    SwipeMapping {
                        scroll_mode: false,
                        ..niri
                    },
                ] {
                    assert_eq!(of(gnome, Orientation::Horizontal), NONE, "{what}");
                    assert_eq!(of(gnome, Orientation::Vertical), NONE, "{what}");
                }
            }
        }
    }

    #[test]
    fn travel_under_the_drag_threshold_moves_nothing_and_is_dropped() {
        let mut swipe = TouchpadSwipe::default();
        swipe.begin(3);
        assert_eq!(swipe.update(-6.0, -4.0, true, false), Some(Step::Pending));
        assert_eq!(swipe.update(-6.0, 2.0, true, false), Some(Step::Pending));
        assert_eq!(swipe.orientation(), None);
        // 18.2 units of travel, mostly leftward: horizontal from here on,
        // the crossing event's own motion first, vertical motion ignored.
        assert_eq!(
            swipe.update(-6.0, -1.0, true, false),
            update(6.0, true, Orientation::Horizontal)
        );
        assert_eq!(
            swipe.update(-3.0, -50.0, true, false),
            update(3.0, false, Orientation::Horizontal)
        );
        // Lifted before the threshold: the shell's, but nothing to end.
        swipe.begin(3);
        swipe.update(0.0, 10.0, true, false);
        assert_eq!(swipe.end(), Some(None));
    }

    #[test]
    fn an_exact_diagonal_commits_to_the_vertical_tracker() {
        // `Math.abs(cdx) > Math.abs(cdy)` is strict (swipeTracker.js:162).
        let mut swipe = TouchpadSwipe::default();
        swipe.begin(3);
        assert_eq!(
            swipe.update(12.0, 12.0, true, false),
            update(-12.0, true, Orientation::Vertical)
        );
    }

    #[test]
    fn natural_scrolling_off_reverses_the_gestures() {
        let mut natural = TouchpadSwipe::default();
        let mut traditional = TouchpadSwipe::default();
        natural.begin(3);
        traditional.begin(3);
        // Fingers up: forward (open) with natural scrolling, back without.
        assert_eq!(
            natural.update(0.0, -20.0, true, false),
            update(20.0, true, Orientation::Vertical)
        );
        assert_eq!(
            traditional.update(0.0, -20.0, false, false),
            update(-20.0, true, Orientation::Vertical)
        );
        natural.begin(4);
        traditional.begin(4);
        // Fingers right: the previous workspace, or the next one.
        assert_eq!(
            natural.update(20.0, 0.0, true, false),
            update(-20.0, true, Orientation::Horizontal)
        );
        assert_eq!(
            traditional.update(20.0, 0.0, false, false),
            update(20.0, true, Orientation::Horizontal)
        );
    }

    #[test]
    fn right_to_left_reverses_only_the_horizontal_trackers() {
        // swipeTracker.js:593-595: the horizontal delta is negated under
        // an RTL text direction, after natural scrolling has applied.
        for natural in [true, false] {
            let mut ltr = TouchpadSwipe::default();
            let mut rtl = TouchpadSwipe::default();
            ltr.begin(3);
            rtl.begin(3);
            let Some(Step::Update { delta: forward, .. }) = ltr.update(20.0, 0.0, natural, false)
            else {
                panic!("no horizontal update");
            };
            assert_eq!(
                rtl.update(20.0, 0.0, natural, true),
                update(-forward, true, Orientation::Horizontal),
                "natural {natural}"
            );
            assert_eq!(
                rtl.update(-5.0, 0.0, natural, true),
                update(forward / 4.0, false, Orientation::Horizontal),
                "natural {natural}"
            );
            ltr.begin(3);
            rtl.begin(3);
            assert_eq!(
                rtl.update(0.0, -20.0, natural, true),
                ltr.update(0.0, -20.0, natural, false),
                "vertical, natural {natural}"
            );
        }
    }

    /// The tracker a captured swipe drives, as the runtime's
    /// `begin_swipe_target` and `update_swipe_target` drive them.
    #[derive(Default)]
    struct Replay {
        overview: crate::overview::OverviewMotion,
        slide: crate::workspace_slide::WorkspaceSlide,
        travel: f64,
    }

    /// The three-finger swipes GNOME 51's own trackers were handed
    /// (`tests/gnome-reference/swipe-motion.js`): the same events hold the
    /// overview and the workspace strip where GNOME drew them and release
    /// to the same place in the same time. The strip's way there is checked
    /// against the curve GNOME drew a key switch on.
    #[test]
    fn a_swipe_matches_the_gnome_51_capture() {
        use crate::workspace_slide::WORKSPACE_SPACING;
        use std::time::Duration;
        use tuna_shell_control::MotionPolicy;

        const WIDTH: i32 = 1280;
        const ROW: crate::workspace_slide::SlidePath = crate::workspace_slide::SlidePath {
            output: (WIDTH, 800),
            axis: crate::workspace_slide::Axis::Horizontal,
        };
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/gnome-reference/swipe-motion-reference.json"
        ))
        .unwrap();
        let key_switch: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/gnome-reference/workspace-motion-reference.json"
        ))
        .unwrap();
        let number = |v: &serde_json::Value| v.as_f64().unwrap();
        let near = |what: &str, ours: f64, gnome: f64, tolerance: f64| {
            assert!(
                (ours - gnome).abs() <= tolerance,
                "{what}: {ours}, GNOME {gnome}"
            );
        };
        let fingers = reference["fingers"].as_u64().unwrap() as u32;
        assert_eq!(fingers, 3);
        assert_eq!(reference["natural_scroll"], true);
        let policy = MotionPolicy::default();
        let t0 = Duration::from_secs(10);

        let mut names = Vec::new();
        for case in reference["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            names.push(name);
            let axis = match case["axis"].as_str().unwrap() {
                "vertical" => Orientation::Vertical,
                "horizontal" => Orientation::Horizontal,
                other => panic!("{name}: axis {other}"),
            };
            let vertical = axis == Orientation::Vertical;
            if !vertical {
                assert_eq!(case["base_distance"], WIDTH + WORKSPACE_SPACING);
            }
            let mut swipe = TouchpadSwipe::default();
            let mut replay = Replay::default();
            // How far the strip is drawn from the first workspace; one a
            // whole slot away is off the output and not drawn.
            let strip_x = |slide: &crate::workspace_slide::WorkspaceSlide, now| {
                f64::from(
                    slide
                        .placement(0, now)
                        .map_or(-(WIDTH + WORKSPACE_SPACING), |p| p.dx),
                )
            };
            assert_eq!(number(&case["initial_progress"]), 0.0);

            let held = case["held"].as_array().unwrap();
            let mut holds = 0;
            let mut released = None;
            for event in case["events"].as_array().unwrap() {
                let time = event["t_ms"].as_u64().unwrap() as u32;
                match event["phase"].as_str().unwrap() {
                    "BEGIN" => assert!(swipe.begin(fingers), "{name}"),
                    "UPDATE" => {
                        let (dx, dy) = (number(&event["dx"]), number(&event["dy"]));
                        if let Step::Update {
                            orientation,
                            delta,
                            begin,
                        } = swipe.update(dx, dy, true, false).unwrap()
                        {
                            assert_eq!(orientation, axis, "{name}");
                            if vertical {
                                if begin {
                                    replay.overview.swipe_begin(time, false);
                                }
                                replay.travel += delta;
                                replay.overview.swipe_update(
                                    time,
                                    replay.travel,
                                    TOUCHPAD_BASE_HEIGHT,
                                );
                            } else {
                                if begin {
                                    replay.slide.begin_swipe(0, &[0, 1], ROW, policy, time, t0);
                                }
                                replay.slide.update_swipe(-delta, time);
                            }
                        }
                    }
                    "END" => {
                        assert_eq!(swipe.end(), Some(Some(axis)), "{name}");
                        released = if vertical {
                            replay
                                .overview
                                .swipe_end(time, false, TOUCHPAD_BASE_HEIGHT, policy)
                        } else {
                            let target = replay.slide.end_swipe(false, time, t0).unwrap();
                            let ms = &replay.slide.snapshot(t0)["in_flight"]["record"];
                            Some((f64::from(target), number(&ms["duration_ms"])))
                        };
                    }
                    other => panic!("{name}: phase {other}"),
                }
                for hold in held.iter().filter(|h| h["t_ms"] == time) {
                    holds += 1;
                    let what = format!("{name} held at {time} ms");
                    let progress = if vertical {
                        replay.overview.controls_state(false)
                    } else {
                        near(
                            &what,
                            strip_x(&replay.slide, t0),
                            number(&hold["container_x"]),
                            1.0,
                        );
                        // GNOME's dark gap between the two workspaces.
                        let pages = replay.slide.pages_on(ROW.output, t0).unwrap();
                        let gaps = crate::workspace_slide::gaps(WIDTH, &pages);
                        let gnome = f64::from(WIDTH) + number(&hold["container_x"]);
                        assert_eq!(gaps.len(), 1, "{what}: {gaps:?}");
                        near(&what, f64::from(gaps[0].0), gnome, 1.0);
                        assert_eq!(gaps[0].1, WORKSPACE_SPACING, "{what}");
                        replay.slide.value(t0).unwrap()
                    };
                    near(&what, progress, number(&hold["progress"]), 0.001);
                }
            }
            assert_eq!(holds, held.len(), "{name}: every hold compared");

            let (target, duration) = released.unwrap();
            let release = &case["release"];
            assert_eq!(target, number(&release["end_progress"]), "{name}: target");
            near(
                &format!("{name}: release ms"),
                duration,
                number(&release["duration_ms"]),
                1.0,
            );

            let settled = &case["settled"];
            let progress = number(&settled["progress"]);
            if vertical {
                replay
                    .overview
                    .step_progress(duration, target >= 1.0, policy);
                assert_eq!(replay.overview.controls_state(false), progress, "{name}");
                let visible = replay.overview.progress() > 0.0;
                assert_eq!(settled["overview_visible"], visible, "{name}");
                assert_eq!(settled["active_workspace"], 0, "{name}");
            } else {
                // GNOME's release was not sampled part way. It eases the same
                // MonitorGroup `progress` with the same EASE_OUT_CUBIC as a
                // key switch (gnome-shell 51.0 js/ui/workspaceAnimation.js,
                // `_switchWorkspaceEnd`, lines 548-576), so the curve measured
                // from the key switch, scaled to the captured release, says
                // where the strip should be.
                let start = replay.slide.value(t0).unwrap();
                if let Some(hold) = held.last() {
                    let what = format!("{name}: release start");
                    near(&what, start, number(&hold["progress"]), 0.001);
                } else {
                    // GNOME recorded no hold for the flick: its start is
                    // Tuna's own, so only the way from there is compared.
                    assert_eq!(name, "workspace-flick");
                }
                let curve = &key_switch["switch"]["transitions"][0];
                assert_eq!(curve["property"], "progress");
                assert_eq!(curve["mode"], "EASE_OUT_CUBIC");
                let samples = key_switch["switch"]["samples"].as_array().unwrap();
                // The last sample is the end, which the settled case covers.
                let (last, part_way) = samples.split_last().unwrap();
                assert_eq!(last["t_ms"], curve["duration_ms"]);
                assert_eq!(part_way.len(), 5);
                for sample in part_way {
                    let fraction = number(&sample["t_ms"]) / number(&curve["duration_ms"]);
                    let now = t0 + Duration::from_secs_f64(fraction * duration / 1000.0);
                    near(
                        &format!("{name}: {fraction} of the release"),
                        replay.slide.value(now).unwrap(),
                        start + (target - start) * number(&sample["progress"]),
                        0.005,
                    );
                }
                // The snapshot rounds the release to a millisecond.
                let end = t0 + Duration::from_secs_f64((duration + 1.0) / 1000.0);
                assert_eq!(replay.slide.value(end), Some(progress), "{name}");
                near(
                    &format!("{name}: settled x"),
                    strip_x(&replay.slide, end),
                    number(&settled["container_x"]),
                    1.0,
                );
                assert!(!replay.slide.step(end), "{name}: settled");
                let landed = &replay.slide.snapshot(end)["history"][0]["to"];
                assert_eq!(&settled["active_workspace"], landed, "{name}");
                assert_eq!(settled["overview_visible"], false, "{name}");
            }
        }
        assert_eq!(
            names,
            [
                "overview-return",
                "overview-flick",
                "workspace-return",
                "workspace-flick"
            ]
        );
    }
}
