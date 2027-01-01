//! GNOME 51's top-panel background fade (`_panel.scss:11-18`): the bar
//! eases between `#000000` on the desktop and `transparent` in the
//! overview (or `#070708` under an open folder dialog's shade) over
//! 250 ms (`ANIMATION_TIME`). It is an St CSS transition, so it eases
//! in and out quadratically (`st-theme-node-transition.c`, gnome-shell
//! 51.0).
//!
//! Time comes from [`crate::anim_clock`] so frozen-clock proofs sample
//! exact delays, and the transition follows [`crate::motion::current`]:
//! changing only background color/alpha is a fade, so Reduced Motion
//! keeps it, animations off lands at once, and the slow-down factor
//! scales its duration.
use std::cell::Cell;
use std::io::Write;
use std::time::Duration;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk4 as gtk;
use gtk4::{gio, glib};
use libadwaita as adw;

use crate::grid_animation::{lerp, Curve, Motion};

/// `ANIMATION_TIME`: panel background transition duration.
pub const FADE_MS: f64 = 250.0;
/// Solid black panel on the desktop (`#000000`).
pub const DESKTOP_BG: [f64; 4] = [0.0, 0.0, 0.0, 1.0];
/// Transparent panel in the overview (`#panel:overview`).
pub const OVERVIEW_BG: [f64; 4] = [0.0, 0.0, 0.0, 0.0];
/// Panel under a folder dialog's shade (`#070708`).
pub const SHADED_BG: [f64; 4] = [7.0 / 255.0, 7.0 / 255.0, 8.0 / 255.0, 1.0];

/// Target RGBA for the panel's current state.
pub fn target_color(overview: bool, shaded: bool) -> [f64; 4] {
    match (overview, shaded) {
        (false, _) => DESKTOP_BG,
        (true, false) => OVERVIEW_BG,
        (true, true) => SHADED_BG,
    }
}

/// Premultiplied RGBA ease-in-out-quad tween on [`crate::anim_clock`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorTween {
    pub from: [f64; 4],
    pub to: [f64; 4],
    pub start: Duration,
    /// After the slow-down factor; 0 lands at once.
    pub duration_ms: f64,
}

impl ColorTween {
    /// From `from` to `to` over [`FADE_MS`], scaled by `policy` or instant
    /// when `animate` is false or fades are disabled.
    pub fn new(
        from: [f64; 4],
        to: [f64; 4],
        start: Duration,
        policy: Motion,
        animate: bool,
    ) -> Self {
        Self {
            from,
            to,
            start,
            duration_ms: if animate && policy.allows_fades() {
                policy.adjust_ms(FADE_MS)
            } else {
                0.0
            },
        }
    }

    /// The RGBA value at `now`, and whether the transition has landed.
    pub fn at(&self, now: Duration) -> ([f64; 4], bool) {
        if self.duration_ms <= 0.0 || self.from == self.to {
            return (self.to, true);
        }
        let elapsed = now.saturating_sub(self.start).as_secs_f64() * 1000.0;
        let t = elapsed / self.duration_ms;
        if t >= 1.0 {
            return (self.to, true);
        }
        let k = Curve::InOutQuad.at(t);
        let a = lerp(self.from[3], self.to[3], k);
        if a <= 0.0 {
            ([0.0, 0.0, 0.0, 0.0], false)
        } else {
            let channel = |i: usize| {
                (lerp(self.from[i] * self.from[3], self.to[i] * self.to[3], k) / a).clamp(0.0, 1.0)
            };
            (
                [channel(0), channel(1), channel(2), a.clamp(0.0, 1.0)],
                false,
            )
        }
    }
}

fn trace(what: std::fmt::Arguments) {
    if std::env::var_os("TUNA_TRANSIENT_TRACE").is_some() {
        let line = format!("tuna-shell-gtk: panel-fade {what}\n");
        let _ = std::io::stderr().lock().write_all(line.as_bytes());
    }
}

fn clock_name() -> &'static str {
    if crate::anim_clock::manual() {
        "manual"
    } else {
        "real"
    }
}

mod imp {
    use super::*;

    pub struct PanelWindow {
        pub overview: Cell<bool>,
        pub shaded: Cell<bool>,
        pub drawn: Cell<[f64; 4]>,
        pub tween: Cell<Option<ColorTween>>,
        pub ticking: Cell<bool>,
    }

    impl Default for PanelWindow {
        fn default() -> Self {
            Self {
                overview: Cell::new(false),
                shaded: Cell::new(false),
                drawn: Cell::new(DESKTOP_BG),
                tween: Cell::new(None),
                ticking: Cell::new(false),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PanelWindow {
        const NAME: &'static str = "TunaPanelWindow";
        type Type = super::PanelWindow;
        type ParentType = gtk::ApplicationWindow;
    }

    impl ObjectImpl for PanelWindow {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj()
                .connect_unrealize(|window| window.imp().ticking.set(false));
        }
    }

    impl WidgetImpl for PanelWindow {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let color = self.drawn.get();
            // Blur my Shell (`tuna-blur`) paints its own backdrop-filter box.
            if color[3] > 0.0 && !self.obj().has_css_class("tuna-blur") {
                let width = self.obj().width() as f32;
                let height = self.obj().height() as f32;
                if width > 0.0 && height > 0.0 {
                    let rgba = gtk::gdk::RGBA::new(
                        color[0] as f32,
                        color[1] as f32,
                        color[2] as f32,
                        color[3] as f32,
                    );
                    let bounds = gtk::graphene::Rect::new(0.0, 0.0, width, height);
                    snapshot.append_color(&rgba, &bounds);
                }
            }
            self.parent_snapshot(snapshot);
        }
    }

    impl WindowImpl for PanelWindow {}
    impl ApplicationWindowImpl for PanelWindow {}
}

glib::wrapper! {
    /// Top panel window whose background fades smoothly between black and
    /// transparent on [`crate::anim_clock`].
    pub struct PanelWindow(ObjectSubclass<imp::PanelWindow>)
        @extends gtk::ApplicationWindow, gtk::Window, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget,
            gtk::Native, gtk::Root, gtk::ShortcutManager,
            gio::ActionGroup, gio::ActionMap;
}

impl PanelWindow {
    /// Create a top-bar window attached to `app`.
    pub fn new(app: &adw::Application) -> Self {
        let window: Self = glib::Object::new();
        window.set_application(Some(app));
        window
    }

    /// Update whether the overview is open. When `snap_transparent` is set
    /// while opening (Blur my Shell was painting the bar), drop straight to
    /// transparent so the blurred box fades itself out without flashing black.
    pub fn set_overview(&self, open: bool, snap_transparent: bool) {
        let imp = self.imp();
        if imp.overview.replace(open) == open {
            return;
        }
        if open && snap_transparent {
            imp.tween.set(None);
            imp.drawn.set(OVERVIEW_BG);
            self.queue_draw();
            return;
        }
        self.retarget();
    }

    /// Update whether a folder dialog shade sits behind the bar.
    pub fn set_shaded(&self, shaded: bool) {
        let imp = self.imp();
        if imp.shaded.replace(shaded) == shaded {
            return;
        }
        if imp.overview.get() {
            self.retarget();
        }
    }

    fn retarget(&self) {
        let imp = self.imp();
        let to = target_color(imp.overview.get(), imp.shaded.get());
        if let Some(current) = imp.tween.get() {
            if current.to == to {
                return;
            }
        } else if imp.drawn.get() == to {
            return;
        }
        let from = imp.drawn.get();
        let policy = crate::motion::current();
        let animate = self.is_mapped();
        let start = if animate && policy.allows_fades() {
            crate::anim_clock::now()
        } else {
            Duration::ZERO
        };
        let tween = ColorTween::new(from, to, start, policy, animate);
        let kind = if imp.overview.get() {
            if imp.shaded.get() {
                "shaded"
            } else {
                "to-overview"
            }
        } else {
            "to-desktop"
        };
        if tween.duration_ms <= 0.0 {
            trace(format_args!(
                "fade {kind} instant to={:.4} motion={}",
                to[3],
                policy.level.as_str()
            ));
        } else {
            trace(format_args!(
                "fade {kind} start from={:.4} to={:.4} ms={:.0} motion={} clock={}",
                from[3],
                to[3],
                tween.duration_ms,
                policy.level.as_str(),
                clock_name()
            ));
        }
        imp.tween.set(Some(tween));
        if self.step() && !imp.ticking.replace(true) {
            self.add_tick_callback(|window, _| window.tick());
        }
    }

    fn step(&self) -> bool {
        let imp = self.imp();
        let Some(tween) = imp.tween.get() else {
            return false;
        };
        let (color, done) = tween.at(crate::anim_clock::now());
        let prev = imp.drawn.replace(color);
        if prev != color {
            self.queue_draw();
            if tween.duration_ms > 0.0 && (prev[3] - color[3]).abs() > 1e-6 {
                trace(format_args!("fade frame alpha={:.4}", color[3]));
            }
        }
        if done {
            imp.tween.set(None);
            if tween.duration_ms > 0.0 {
                trace(format_args!("fade settle alpha={:.4}", color[3]));
            }
        }
        !done
    }

    fn tick(&self) -> glib::ControlFlow {
        if self.step() {
            return glib::ControlFlow::Continue;
        }
        self.imp().ticking.set(false);
        glib::ControlFlow::Break
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn panel_fades_between_black_and_transparent_over_250_ms_in_out_quad() {
        let full = Motion::from_gnome(true, false, 1.0);
        let open = ColorTween::new(DESKTOP_BG, OVERVIEW_BG, ms(0), full, true);
        assert_eq!(open.at(ms(0)), (DESKTOP_BG, false));
        assert!(close(open.at(Duration::from_micros(62_500)).0[3], 0.875));
        assert!(close(open.at(Duration::from_micros(187_500)).0[3], 0.125));
        let (mid, done) = open.at(ms(125));
        assert!(!done);
        assert!(close(mid[0], 0.0) && close(mid[1], 0.0) && close(mid[2], 0.0));
        assert!(close(mid[3], 0.5), "alpha at 125ms: {}", mid[3]);
        assert_eq!(open.at(ms(250)), (OVERVIEW_BG, true));

        let back = ColorTween::new(OVERVIEW_BG, DESKTOP_BG, ms(250), full, true);
        let (mid, done) = back.at(ms(375));
        assert!(!done);
        assert!(close(mid[3], 0.5), "close alpha at 125ms: {}", mid[3]);
        assert_eq!(back.at(ms(500)), (DESKTOP_BG, true));
    }

    #[test]
    fn mid_fade_reversal_starts_from_drawn_color() {
        let full = Motion::from_gnome(true, false, 1.0);
        let open = ColorTween::new(DESKTOP_BG, OVERVIEW_BG, ms(0), full, true);
        let (drawn, _) = open.at(ms(125));
        let back = ColorTween::new(drawn, DESKTOP_BG, ms(125), full, true);
        assert_eq!(back.at(ms(125)), (drawn, false));
        let (mid, _) = back.at(ms(250));
        assert!(close(mid[3], 0.75), "{}", mid[3]);
        assert_eq!(back.at(ms(375)), (DESKTOP_BG, true));
    }

    #[test]
    fn shaded_overview_fades_premultiplied() {
        let full = Motion::from_gnome(true, false, 1.0);
        let shade = ColorTween::new(OVERVIEW_BG, SHADED_BG, ms(0), full, true);
        let (mid, done) = shade.at(ms(125));
        assert!(!done);
        assert!(close(mid[3], 0.5));
        assert!(close(mid[0], SHADED_BG[0]));
        assert!(close(mid[2], SHADED_BG[2]));
        assert_eq!(shade.at(ms(250)), (SHADED_BG, true));
    }

    #[test]
    fn reduced_motion_keeps_the_fade_off_lands_at_once_and_slowdown_scales() {
        let reduced = Motion::from_gnome(true, true, 1.0);
        let tween = ColorTween::new(DESKTOP_BG, OVERVIEW_BG, ms(0), reduced, true);
        assert_eq!(tween.duration_ms, 250.0);
        assert!(close(tween.at(ms(125)).0[3], 0.5));

        let off = Motion::from_gnome(false, false, 1.0);
        let instant = ColorTween::new(DESKTOP_BG, OVERVIEW_BG, ms(0), off, true);
        assert_eq!(instant.at(ms(0)), (OVERVIEW_BG, true));

        let slow = Motion::from_gnome(true, false, 2.0);
        let stretched = ColorTween::new(DESKTOP_BG, OVERVIEW_BG, ms(0), slow, true);
        assert_eq!(stretched.duration_ms, 500.0);
        assert!(close(stretched.at(ms(250)).0[3], 0.5));
        assert_eq!(stretched.at(ms(500)), (OVERVIEW_BG, true));
    }
}
