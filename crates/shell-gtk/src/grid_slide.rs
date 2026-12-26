//! GNOME 51's app display slide on Show Apps (`overviewControls.js`
//! `_getAppDisplayBoxForState` and `vfunc_allocate`): the display's box is
//! blended between below the screen (window picker) and its place (app
//! grid) along the state adjustment, 250 ms ease-out-sine.
//!
//! It is motion, and takes the place of the content's fade: under Reduced
//! Motion and with animations off the overview fades the grid (or shows it
//! at once) instead, and the slow-down factor stretches the slide. Time
//! comes from [`crate::anim_clock`] so frozen-clock proofs sample exact
//! delays.
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4 as gtk;
use gtk4::glib;
use gtk4::prelude::*;

use crate::grid_animation::{lerp, trace, Motion, GRID_SLIDE};

/// How far below its place the app display rests in the window picker: the
/// bottom of the monitor, less where the grid's surface starts (below the
/// bar, `top_margin` further down).
pub fn travel(monitor_height: i32, top_margin: i32) -> f64 {
    let top = tuna_shell_control::PANEL_HEIGHT as i32 + top_margin;
    f64::from((monitor_height - top).max(0))
}

/// The offset `elapsed_ms` into a slide from `from` to `to`, and whether it
/// has landed.
pub fn slide_at(from: f64, to: f64, elapsed_ms: f64, policy: Motion) -> (f64, bool) {
    // In place rather than at `to`: a hiding grid moved below its surface
    // at once would leave nothing to fade.
    if !policy.allows_motion() {
        return (0.0, true);
    }
    (
        lerp(from, to, GRID_SLIDE.at(elapsed_ms, policy)),
        elapsed_ms >= GRID_SLIDE.end_ms(policy),
    )
}

/// The room the grid's surface leaves under its content for the dash.
pub const GRID_BOTTOM: i32 = 127;

/// How much of a grid surface `height` tall takes input, from its top:
/// all but the dash's room.
pub fn input_height(height: i32) -> i32 {
    (height - GRID_BOTTOM).max(0)
}

/// Where Show Apps' slide, or its way back, starts and ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slide {
    pub from_opacity: f64,
    pub from_dy: f64,
    pub to_dy: f64,
}

impl Slide {
    /// Whether it starts part-faded, so that it has the opacity to draw too.
    pub fn fades(&self) -> bool {
        self.from_opacity < 1.0
    }

    /// The opacity `t` of the way through: full from the start, unless the
    /// grid is part-faded then. A part-faded grid comes back to full on the
    /// way in and goes on to nothing on the way out, so that a hide never
    /// brightens it (over search results, say).
    pub fn opacity(&self, t: f64) -> f64 {
        let to = if self.fades() && self.to_dy > 0.0 {
            0.0
        } else {
            1.0
        };
        lerp(self.from_opacity, to, t)
    }
}

/// How Show Apps shows or hides the grid: a slide, or `None` for the fade.
/// `drawn` is the opacity and offset of a visible grid, `height` how far
/// below its place a hidden one starts. A grid not yet `mapped` has nothing
/// to take away.
pub fn plan(
    shown: bool,
    policy: Motion,
    mapped: bool,
    drawn: Option<(f64, f64)>,
    height: f64,
) -> Option<Slide> {
    if !policy.allows_motion() || !(shown || mapped) {
        return None;
    }
    let (from_opacity, from_dy) = drawn.unwrap_or((1.0, height));
    Some(Slide {
        from_opacity,
        from_dy,
        to_dy: if shown { 0.0 } else { height },
    })
}

#[derive(Clone, Copy)]
struct Run {
    from: f64,
    to: f64,
    start: Duration,
    policy: Motion,
}

/// Draws an offset, `t` of the way (0..1) through the slide.
type Apply = Rc<dyn Fn(f64, f64)>;

/// One slide at a time, ticked on a widget's frames until it lands.
#[derive(Default)]
pub struct GridSlide {
    run: Cell<Option<Run>>,
    apply: RefCell<Option<Apply>>,
    done: RefCell<Option<Box<dyn FnOnce()>>>,
    tick: RefCell<Option<gtk::TickCallbackId>>,
}

impl GridSlide {
    /// Slide from `from` to `to`: `apply` draws each offset on `tick_on`'s
    /// frames, and `done` runs when it lands. It replaces a running slide,
    /// whose `done` is dropped. Off screen there are no frames: it lands at
    /// once.
    pub fn start(
        self: &Rc<Self>,
        tick_on: &impl IsA<gtk::Widget>,
        from: f64,
        to: f64,
        apply: impl Fn(f64, f64) + 'static,
        done: impl FnOnce() + 'static,
    ) {
        self.stop();
        let policy = crate::motion::current();
        let way = if to > 0.0 { "out" } else { "in" };
        if !policy.allows_motion() || !tick_on.is_mapped() {
            let dy = if policy.allows_motion() { to } else { 0.0 };
            apply(dy, 1.0);
            trace(
                "grid-slide",
                format_args!("{way} instant dy={dy:.1} motion={}", policy.level.as_str()),
            );
            done();
            return;
        }
        let run = Run {
            from,
            to,
            start: crate::anim_clock::now(),
            policy,
        };
        trace(
            "grid-slide",
            format_args!(
                "{way} start from={from:.1} to={to:.1} ms={:.0} motion={} clock={}",
                GRID_SLIDE.end_ms(policy),
                policy.level.as_str(),
                if crate::anim_clock::manual() {
                    "manual"
                } else {
                    "real"
                }
            ),
        );
        apply(from, 0.0);
        self.done.replace(Some(Box::new(done)));
        self.run.set(Some(run));
        self.apply.replace(Some(Rc::new(apply)));
        let me = Rc::downgrade(self);
        let drawn = Cell::new(from);
        let id = tick_on.add_tick_callback(move |_, _| {
            let Some(me) = me.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let (Some(run), Some(apply)) = (me.run.get(), me.apply.borrow().clone()) else {
                return glib::ControlFlow::Break;
            };
            let elapsed = crate::anim_clock::now()
                .saturating_sub(run.start)
                .as_secs_f64()
                * 1000.0;
            let (dy, landed) = slide_at(run.from, run.to, elapsed, run.policy);
            if !landed {
                apply(dy, GRID_SLIDE.at(elapsed, run.policy));
                if drawn.replace(dy) != dy {
                    trace("grid-slide", format_args!("frame dy={dy:.1}"));
                }
                return glib::ControlFlow::Continue;
            }
            // Returning Break removes the callback; forget its id.
            if let Some(id) = me.tick.borrow_mut().take() {
                std::mem::forget(id);
            }
            me.finish();
            glib::ControlFlow::Break
        });
        self.tick.replace(Some(id));
    }

    /// Land a running slide now.
    pub fn finish(&self) {
        let run = self.run.get();
        let apply = self.apply.borrow().clone();
        let done = self.done.take();
        self.stop();
        if let (Some(run), Some(apply)) = (run, apply) {
            apply(run.to, 1.0);
            trace("grid-slide", format_args!("settle dy={:.1}", run.to));
        }
        if let Some(done) = done {
            done();
        }
    }

    /// Whether a slide is on its way.
    pub fn running(&self) -> bool {
        self.run.get().is_some()
    }

    /// Stop where it is.
    pub fn stop(&self) {
        if let Some(tick) = self.tick.borrow_mut().take() {
            tick.remove();
        }
        self.run.set(None);
        self.apply.replace(None);
        self.done.replace(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuna_shell_control::gsettings::derive_motion;

    const CAPTURE: &str =
        include_str!("../../../tests/gnome-reference/overview-transitions-reference.json");

    fn layout_travel() -> f64 {
        let work = 800 - tuna_shell_control::PANEL_HEIGHT as i32;
        travel(800, tuna_shell_control::app_grid::grid_top(work))
    }

    fn follows(direction: &str, from: f64, to: f64) {
        let capture: serde_json::Value = serde_json::from_str(CAPTURE).unwrap();
        let gnome = capture["directions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["name"] == direction)
            .unwrap_or_else(|| panic!("no {direction} in the capture"));
        let rest = gnome["settled"]["app_display"]["rect"][1].as_f64().unwrap();
        // The place the grid's surface takes: GNOME's shown display.
        let shown = 800.0 - layout_travel();
        let times = gnome["t_ms"].as_array().unwrap();
        for (i, t) in times.iter().enumerate() {
            let t = t.as_f64().unwrap();
            // A hidden actor has no rectangle: the show's first sample.
            let Some(theirs) = gnome["app_display"]["rect"][i][1].as_f64() else {
                continue;
            };
            let ours = shown + slide_at(from, to, t, Motion::default()).0;
            assert!(
                (ours - theirs).abs() <= 2.0,
                "{direction} {t} ms: {ours}, GNOME {theirs}"
            );
        }
        assert!((shown + to - rest).abs() <= 2.0, "{direction} rests {rest}");
    }

    #[test]
    fn the_app_grid_slide_matches_the_gnome_51_capture() {
        let travel = layout_travel();
        assert_eq!(travel, 568.0);
        follows("app-grid-show", travel, 0.0);
        follows("app-grid-hide", 0.0, travel);
    }

    #[test]
    fn show_apps_slides_at_full_opacity_and_only_fades_without_motion() {
        let policy = Motion::default();
        let slide = |from_dy, to_dy| {
            Some(Slide {
                from_opacity: 1.0,
                from_dy,
                to_dy,
            })
        };
        // Show: from below the monitor, mapped or not.
        for mapped in [false, true] {
            let show = plan(true, policy, mapped, None, 568.0);
            assert_eq!(show, slide(568.0, 0.0));
            let show = show.unwrap();
            assert!(!show.fades());
            assert_eq!(show.opacity(0.0), 1.0);
        }
        let hide = plan(false, policy, true, Some((1.0, 0.0)), 568.0);
        assert_eq!(hide, slide(0.0, 568.0));
        // Nothing on screen to slide away.
        assert_eq!(plan(false, policy, false, None, 568.0), None);
        let reduced = derive_motion(Some(true), Some("reduce"), None);
        let off = derive_motion(Some(false), None, None);
        for policy in [reduced, off] {
            for shown in [true, false] {
                assert_eq!(plan(shown, policy, true, Some((1.0, 0.0)), 568.0), None);
            }
        }
    }

    #[test]
    fn a_reversal_carries_the_drawn_offset_and_opacity_into_the_slide() {
        let back = plan(true, Motion::default(), true, Some((0.4, 210.0)), 568.0).unwrap();
        assert_eq!((back.from_dy, back.to_dy), (210.0, 0.0));
        assert!(back.fades());
        assert_eq!(back.opacity(0.0), 0.4);
        assert_eq!(back.opacity(0.5), 0.7);
        assert_eq!(back.opacity(1.0), 1.0);
    }

    #[test]
    fn a_hide_never_raises_the_opacity() {
        let hide = |drawn| plan(false, Motion::default(), true, Some(drawn), 568.0).unwrap();
        // A grid part-faded for a search, or part way through a reversal,
        // goes on fading as it leaves.
        let faded = hide((0.4, 0.0));
        assert!(faded.fades());
        assert_eq!(faded.opacity(0.0), 0.4);
        assert_eq!(faded.opacity(0.5), 0.2);
        assert_eq!(faded.opacity(1.0), 0.0);
        // A whole one leaves at full opacity.
        let whole = hide((1.0, 0.0));
        for t in [0.0, 0.5, 1.0] {
            assert_eq!(whole.opacity(t), 1.0);
        }
    }

    #[test]
    fn the_app_grid_takes_no_input_over_the_dash() {
        // The surface runs from y=232 to the monitor's bottom; GNOME's apps
        // view ends at y=673.
        assert_eq!(232 + input_height(layout_travel() as i32), 673);
        assert_eq!(input_height(GRID_BOTTOM - 1), 0);
    }

    #[test]
    fn a_reversed_app_grid_slide_starts_from_the_drawn_offset() {
        let policy = Motion::default();
        let (drawn, landed) = slide_at(568.0, 0.0, 100.0, policy);
        assert!(!landed && drawn > 0.0 && drawn < 568.0, "{drawn}");
        assert_eq!(slide_at(drawn, 568.0, 0.0, policy), (drawn, false));
        assert_eq!(slide_at(drawn, 568.0, 250.0, policy), (568.0, true));
    }

    #[test]
    fn reduced_motion_and_off_do_not_slide_the_app_grid_and_slow_down_scales() {
        let reduced = derive_motion(Some(true), Some("reduce"), None);
        let off = derive_motion(Some(false), None, None);
        for policy in [reduced, off] {
            for (from, to) in [(568.0, 0.0), (0.0, 568.0)] {
                assert_eq!(slide_at(from, to, 0.0, policy), (0.0, true));
            }
        }
        let slow = derive_motion(Some(true), None, Some("2"));
        let (half, landed) = slide_at(568.0, 0.0, 250.0, slow);
        assert!(!landed);
        assert_eq!(half, slide_at(568.0, 0.0, 125.0, Motion::default()).0);
        assert_eq!(slide_at(568.0, 0.0, 500.0, slow), (0.0, true));
    }
}
