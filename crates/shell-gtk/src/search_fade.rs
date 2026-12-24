//! GNOME 51's search fades (overviewControls.js `_onSearchChanged`): the
//! search results fade in on a search and out on its clear, and the app
//! display fades the other way, over 250 ms ease-out-quad.
//!
//! Time comes from [`crate::anim_clock`] so frozen-clock proofs sample
//! exact delays. A fade interrupted by another starts from the drawn
//! opacity. Opacity only, so Reduced Motion keeps it; animations off
//! lands at once and the slow-down factor scales its duration.
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;
use gtk4 as gtk;

use crate::grid_animation::{lerp, trace, Motion, SEARCH_FADE};

/// One opacity fade on [`crate::anim_clock`].
#[derive(Clone, Copy, Debug)]
pub struct Tween {
    pub from: f64,
    pub to: f64,
    pub start: Duration,
    pub policy: Motion,
}

impl Tween {
    /// The opacity at `now`, and whether the fade has landed.
    pub fn at(&self, now: Duration) -> (f64, bool) {
        let elapsed = now.saturating_sub(self.start).as_secs_f64() * 1000.0;
        let done = elapsed >= SEARCH_FADE.end_ms(self.policy);
        let opacity = lerp(self.from, self.to, SEARCH_FADE.at(elapsed, self.policy));
        (opacity, done)
    }
}

/// The running fade of one surface.
#[derive(Default)]
pub struct Fade {
    tick: RefCell<Option<gtk::TickCallbackId>>,
    /// Where the running fade ends; `None` at rest.
    target: Cell<Option<f64>>,
}

impl Fade {
    /// Stop where it is drawn, without running its `done`.
    pub fn stop(&self) {
        self.target.set(None);
        if let Some(tick) = self.tick.borrow_mut().take() {
            tick.remove();
        }
    }

    /// Whether a fade to nothing is running.
    pub fn fading_out(&self) -> bool {
        self.target.get() == Some(0.0)
    }

    /// Fade from `from` to `to` on `widget`'s frames, drawing each opacity
    /// with `apply`, then run `done`.
    pub fn start(
        self: &Rc<Self>,
        widget: &impl IsA<gtk::Widget>,
        name: &'static str,
        (from, to): (f64, f64),
        apply: impl Fn(f64) + 'static,
        done: impl FnOnce() + 'static,
    ) {
        self.stop();
        let tween = Tween {
            from,
            to,
            start: crate::anim_clock::now(),
            policy: crate::motion::current(),
        };
        let motion = tween.policy.level.as_str();
        let total = SEARCH_FADE.end_ms(tween.policy);
        if total <= 0.0 {
            apply(to);
            trace(
                name,
                format_args!("instant opacity={to:.4} motion={motion}"),
            );
            done();
            return;
        }
        apply(from);
        let clock = if crate::anim_clock::manual() {
            "manual"
        } else {
            "real"
        };
        trace(
            name,
            format_args!(
                "start from={from:.4} to={to:.4} ms={total:.0} motion={motion} clock={clock}"
            ),
        );
        self.target.set(Some(to));
        let drawn = Cell::new(from);
        let done = RefCell::new(Some(done));
        let weak = Rc::downgrade(self);
        let id = widget.add_tick_callback(move |_, _| {
            let (opacity, landed) = tween.at(crate::anim_clock::now());
            if drawn.replace(opacity) != opacity {
                apply(opacity);
                if !landed {
                    trace(name, format_args!("frame opacity={opacity:.4}"));
                }
            }
            if !landed {
                return glib::ControlFlow::Continue;
            }
            trace(name, format_args!("settle opacity={opacity:.4}"));
            if let Some(fade) = weak.upgrade() {
                fade.target.set(None);
                // Returning Break removes the callback; forget its id.
                if let Some(id) = fade.tick.borrow_mut().take() {
                    std::mem::forget(id);
                }
            }
            if let Some(done) = done.borrow_mut().take() {
                done();
            }
            glib::ControlFlow::Break
        });
        *self.tick.borrow_mut() = Some(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    fn tween(from: f64, to: f64, policy: Motion) -> Tween {
        Tween {
            from,
            to,
            start: ms(1000),
            policy,
        }
    }

    #[test]
    fn search_results_and_app_display_match_the_gnome_51_capture() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/gnome-reference/overview-transitions-reference.json"
        ))
        .unwrap();
        let full = Motion::from_gnome(true, false, 1.0);
        for (direction, actor, target, from, to) in [
            (
                "search-show",
                "search_results",
                "Gjs_ui_searchController_SearchController",
                0.0,
                1.0,
            ),
            (
                "search-clear",
                "search_results",
                "Gjs_ui_searchController_SearchController",
                1.0,
                0.0,
            ),
            (
                "search-show",
                "app_display",
                "Gjs_ui_appDisplay_AppDisplay",
                1.0,
                0.0,
            ),
        ] {
            let gnome = reference["directions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|d| d["name"] == direction)
                .unwrap();
            let transition = gnome["transitions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["target"] == target)
                .unwrap();
            assert_eq!(transition["mode"], "EASE_OUT_QUAD");
            assert_eq!(
                transition["duration_ms"].as_f64(),
                Some(SEARCH_FADE.duration_ms)
            );
            assert_eq!(transition["delay_ms"].as_f64(), Some(SEARCH_FADE.delay_ms));
            let times = gnome["t_ms"].as_array().unwrap();
            assert!(times.len() > 4);
            for (i, t) in times.iter().enumerate() {
                let drawn = tween(from, to, full).at(ms(1000 + t.as_u64().unwrap())).0 * 255.0;
                let want = gnome[actor]["opacity"][i].as_f64().unwrap();
                assert!(
                    (drawn - want).abs() <= 1.0,
                    "{direction} {actor} at {t} ms: {drawn} != {want}"
                );
            }
        }
    }

    #[test]
    fn a_reversed_search_fade_continues_from_the_drawn_opacity() {
        let full = Motion::from_gnome(true, false, 1.0);
        let (drawn, done) = tween(0.0, 1.0, full).at(ms(1125));
        assert_eq!((drawn, done), (0.75, false));
        let back = tween(drawn, 0.0, full);
        assert_eq!(back.at(ms(1000)), (0.75, false));
        assert_eq!(back.at(ms(1125)), (0.1875, false));
        assert_eq!(back.at(ms(1250)), (0.0, true));
    }

    #[test]
    fn search_fades_follow_reduced_motion_animations_off_and_slow_down() {
        let reduced = Motion::from_gnome(true, true, 1.0);
        assert_eq!(tween(0.0, 1.0, reduced).at(ms(1125)), (0.75, false));
        let off = Motion::from_gnome(false, false, 1.0);
        assert_eq!(tween(0.0, 1.0, off).at(ms(1000)), (1.0, true));
        let slow = Motion::from_gnome(true, false, 2.0);
        assert_eq!(tween(0.0, 1.0, slow).at(ms(1250)), (0.75, false));
        assert_eq!(tween(0.0, 1.0, slow).at(ms(1500)), (1.0, true));
    }
}
