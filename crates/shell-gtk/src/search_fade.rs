//! GNOME 51's search fade (`overviewControls.js` `_onSearchChanged`): the
//! search results fade in as a search starts and out as it is cleared, and
//! the app grid under them does the reverse, 250 ms ease-out-quad.
//!
//! Time comes from [`crate::anim_clock`] so frozen-clock proofs sample exact
//! delays. These are fades, so Reduced Motion keeps them, animations off
//! lands at once and the slow-down factor stretches them.
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4 as gtk;
use gtk4::glib;
use gtk4::prelude::*;

use crate::dash_motion::Tween;
use crate::grid_animation::{trace, Motion};

/// `SIDE_CONTROLS_ANIMATION_TIME`.
pub const SEARCH_FADE_MS: f64 = 250.0;

/// From the opacity `drawn` now to shown or gone.
pub fn search_tween(drawn: f64, shown: bool, start: Duration, policy: Motion) -> Tween {
    let to = if shown { 1.0 } else { 0.0 };
    Tween::new(
        drawn,
        to,
        start,
        SEARCH_FADE_MS,
        policy.allows_fades(),
        policy,
    )
}

/// One search fade: the opacity it draws, on `anim_clock`, ticked on a
/// widget's frames until it lands.
pub struct SearchFade {
    /// Its name in the `grid-anim` trace.
    name: &'static str,
    tween: Cell<Option<Tween>>,
    /// The opacity drawn, exactly (GTK keeps a widget's in 1/255 steps).
    drawn: Cell<f64>,
    tick: RefCell<Option<gtk::TickCallbackId>>,
    done: RefCell<Option<Box<dyn FnOnce()>>>,
}

impl SearchFade {
    pub fn new(name: &'static str) -> Rc<Self> {
        Rc::new(Self {
            name,
            tween: Cell::new(None),
            drawn: Cell::new(0.0),
            tick: RefCell::new(None),
            done: RefCell::new(None),
        })
    }

    /// The opacity last drawn.
    pub fn drawn(&self) -> f64 {
        self.drawn.get()
    }

    /// Whether it is on its way out.
    pub fn leaving(&self) -> bool {
        self.tween.get().is_some_and(|tween| tween.to <= 0.0)
    }

    /// Fade from `from` to shown or gone: `apply` draws each opacity on
    /// `tick_on`'s frames, then `done`. It replaces a running fade and drops
    /// that one's `done`. Off screen there are no frames: it lands at once.
    pub fn start(
        self: &Rc<Self>,
        tick_on: &impl IsA<gtk::Widget>,
        from: f64,
        shown: bool,
        apply: impl Fn(f64) + 'static,
        done: impl FnOnce() + 'static,
    ) {
        self.stop();
        let policy = crate::motion::current();
        let start = crate::anim_clock::now();
        let mut tween = search_tween(from, shown, start, policy);
        if !tick_on.is_mapped() {
            tween.duration_ms = 0.0;
        }
        let way = if shown { "in" } else { "out" };
        if tween.duration_ms <= 0.0 {
            trace(
                self.name,
                format_args!("{way} instant motion={}", policy.level.as_str()),
            );
        } else {
            trace(
                self.name,
                format_args!(
                    "{way} start from={from:.4} ms={:.0} motion={} clock={}",
                    tween.duration_ms,
                    policy.level.as_str(),
                    if crate::anim_clock::manual() {
                        "manual"
                    } else {
                        "real"
                    }
                ),
            );
        }
        self.drawn.set(from);
        self.tween.set(Some(tween));
        self.done.replace(Some(Box::new(done)));
        if !self.step(&apply) {
            return;
        }
        let me = Rc::downgrade(self);
        let id = tick_on.add_tick_callback(move |_, _| {
            let Some(me) = me.upgrade() else {
                return glib::ControlFlow::Break;
            };
            // Out of the cell first: `done` runs inside the last step.
            let id = me.tick.borrow_mut().take();
            if me.step(&apply) {
                me.tick.replace(id);
                return glib::ControlFlow::Continue;
            }
            // Returning Break removes the callback.
            if let Some(id) = id {
                std::mem::forget(id);
            }
            glib::ControlFlow::Break
        });
        self.tick.replace(Some(id));
    }

    /// Stop where it is, without its `done`.
    pub fn stop(&self) {
        if let Some(tick) = self.tick.borrow_mut().take() {
            tick.remove();
        }
        self.tween.set(None);
        self.done.replace(None);
    }

    /// One frame: false once it has landed.
    fn step(&self, apply: &impl Fn(f64)) -> bool {
        let Some(tween) = self.tween.get() else {
            return false;
        };
        let (opacity, landed) = tween.at(crate::anim_clock::now());
        let changed = self.drawn.replace(opacity) != opacity;
        apply(opacity);
        if changed && tween.duration_ms > 0.0 {
            trace(self.name, format_args!("frame opacity={opacity:.4}"));
        }
        if !landed {
            return true;
        }
        self.tween.set(None);
        if tween.duration_ms > 0.0 {
            trace(self.name, format_args!("settle opacity={opacity:.4}"));
        }
        let done = self.done.borrow_mut().take();
        if let Some(done) = done {
            done();
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuna_shell_control::gsettings::derive_motion;

    const CAPTURE: &str =
        include_str!("../../../tests/gnome-reference/overview-transitions-reference.json");

    fn ms(ms: f64) -> Duration {
        Duration::from_secs_f64(ms / 1000.0)
    }

    fn byte(tween: &Tween, at: f64) -> f64 {
        (tween.at(ms(at)).0 * 255.0).floor()
    }

    fn follows(direction: &str, actor: &str, from: f64, shown: bool) {
        let capture: serde_json::Value = serde_json::from_str(CAPTURE).unwrap();
        let gnome = capture["directions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["name"] == direction)
            .unwrap_or_else(|| panic!("no {direction} in the capture"));
        let tween = search_tween(from, shown, Duration::ZERO, Motion::default());
        let times = gnome["t_ms"].as_array().unwrap();
        for (i, t) in times.iter().enumerate() {
            let t = t.as_f64().unwrap();
            let theirs = gnome[actor]["opacity"][i].as_f64().unwrap();
            let ours = byte(&tween, t);
            assert!(
                (ours - theirs).abs() <= 1.0,
                "{direction} {actor} {t} ms: {ours}, GNOME {theirs}"
            );
        }
    }

    #[test]
    fn the_search_fades_match_the_gnome_51_capture() {
        follows("search-show", "search_results", 0.0, true);
        follows("search-clear", "search_results", 1.0, false);
        follows("search-show", "app_display", 1.0, false);
    }

    // GNOME 51.2 capture, run 52004968303 (image 9cf717a8bf17...),
    // `search-show-app-grid` and `search-clear-app-grid`, sampled every
    // 50 ms: `search_results` and `app_display` opacity in bytes.
    const SAMPLES_MS: [f64; 6] = [0.0, 50.0, 100.0, 150.0, 200.0, 250.0];
    const FADE_IN: [f64; 6] = [0.0, 91.0, 163.0, 214.0, 244.0, 255.0];
    const FADE_OUT: [f64; 6] = [255.0, 163.0, 91.0, 40.0, 10.0, 0.0];

    fn holds(from: f64, shown: bool, theirs: [f64; 6]) {
        let tween = search_tween(from, shown, Duration::ZERO, Motion::default());
        for (t, theirs) in SAMPLES_MS.iter().zip(theirs) {
            let ours = byte(&tween, *t);
            assert!(
                (ours - theirs).abs() <= 1.0,
                "{t} ms: {ours}, GNOME {theirs}"
            );
        }
    }

    #[test]
    fn the_search_fades_over_show_apps_match_the_gnome_51_capture() {
        // search-show-app-grid: results 0 -> 1, app grid 1 -> 0.
        holds(0.0, true, FADE_IN);
        holds(1.0, false, FADE_OUT);
        // search-clear-app-grid: results 1 -> 0, app grid 0 -> 1.
        holds(1.0, false, FADE_OUT);
        holds(0.0, true, FADE_IN);
    }

    #[test]
    fn a_reversed_search_fade_starts_from_the_drawn_opacity() {
        let policy = Motion::default();
        let out = search_tween(1.0, false, Duration::ZERO, policy);
        let drawn = out.at(ms(125.0)).0;
        assert!((drawn - 0.25).abs() < 1e-9, "{drawn}");
        let back = search_tween(drawn, true, ms(125.0), policy);
        assert_eq!(back.at(ms(125.0)), (drawn, false));
        assert!((back.at(ms(250.0)).0 - 0.8125).abs() < 1e-9);
        assert_eq!(back.at(ms(375.0)), (1.0, true));
    }

    #[test]
    fn reduced_motion_keeps_the_search_fade_off_is_instant_and_slow_down_scales() {
        let reduced = derive_motion(Some(true), Some("reduce"), None);
        let fade = search_tween(0.0, true, Duration::ZERO, reduced);
        assert_eq!(fade.duration_ms, SEARCH_FADE_MS);
        assert!(!fade.at(ms(125.0)).1);

        let off = derive_motion(Some(false), None, None);
        let fade = search_tween(1.0, false, Duration::ZERO, off);
        assert_eq!(fade.at(Duration::ZERO), (0.0, true));

        let slow = derive_motion(Some(true), None, Some("3"));
        let fade = search_tween(0.0, true, Duration::ZERO, slow);
        assert_eq!(fade.duration_ms, 3.0 * SEARCH_FADE_MS);
    }
}
