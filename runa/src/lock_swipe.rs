//! Pulling the clock of the lock screen away with a finger, the mouse or a touchpad, and back.
//! How far it goes and where it ends is GNOME's, as in the GTK shell (`lock_curtain_rules.rs`). The
//! question only opens once the clock is gone: until then the page that comes up is a picture.

use std::time::Duration;

use adw::shell;
use rune::*;

use crate::lock::LockScreen;
use crate::lock_curtain_rules::{
    DRAG_THRESHOLD, EventHistory, Pan, ScrollGesture, Step, Swipe, TOUCHPAD_DISTANCE,
};
use crate::session::Cmd;
use crate::words::tr;

/// The way a finger goes for a page: the height of the question's.
const DISTANCE: f64 = 363.0;

#[derive(Default)]
pub struct Swiping {
    pan: Pan,
    wheel: ScrollGesture,
    moves: EventHistory,
    swipe: Option<Swipe>,
    /// Where it goes once it is let go, 0 for the clock and 1 for the question, and how many
    /// seconds that takes.
    settles: Option<(f32, f32)>,
    /// Counts them, so that an older one ends nothing.
    count: u32,
}

/// How much of each page is there, and how it gets there.
pub struct Pages {
    pub clock: Option<(f32, Curve)>,
    pub question: Option<(f32, Curve)>,
}

impl Swiping {
    /// The page has changed for another reason, or because of this.
    pub fn turned(&mut self, prompt: bool) {
        self.swipe = None;
        if self.settles.is_some_and(|(to, _)| (to == 1.0) != prompt) {
            self.settles = None;
        }
    }

    pub fn pages(&self, prompt: bool) -> Pages {
        let (at, motion) = match (&self.swipe, self.settles) {
            (Some(swipe), _) => (swipe.progress as f32, Curve::Instant),
            (None, Some((to, seconds))) => (to, shell::curtain_settles(seconds)),
            (None, None) => {
                let still = |on: bool| on.then_some((1.0, Curve::Instant));
                return Pages {
                    clock: still(!prompt),
                    question: still(prompt),
                };
            }
        };
        Pages {
            clock: Some((1.0 - at, motion)),
            question: Some((at, motion)),
        }
    }

    fn begin(&mut self, prompt: bool) -> &mut Swipe {
        let at = if prompt { 1.0 } else { 0.0 };
        let at = self.settles.take().map_or(at, |(to, _)| to.into());
        self.swipe.get_or_insert_with(|| Swipe::begin(at))
    }
}

impl LockScreen {
    fn dragged(&mut self, d: &Drag, tx: &mut Tx) {
        let now = (d.time * 1000.0) as u32;
        let prompt = self.view().prompt;
        let by = match d.phase {
            Phase::Down => {
                self.swipe.pan = Pan::new(now);
                return;
            }
            Phase::Move => self.swipe.pan.motion(d.dy.into(), now),
            Phase::Up => {
                let speed = -self.swipe.pan.velocity(now);
                return self.let_go(speed, DISTANCE, d.cancelled, false, tx);
            }
        };
        if let Some(by) = by {
            self.swipe.begin(prompt).update(-by, DISTANCE);
            tx.instant();
        }
    }

    fn scrolled(&mut self, w: &WheelEvent, tx: &mut Tx) -> bool {
        let prompt = self.view().prompt;
        if !w.precise {
            // A step of a wheel down brings the question, and one up the clock.
            match w.dy {
                dy if dy < 0.0 && !prompt => self.open(false),
                dy if dy > 0.0 && prompt => self.cmds.send(Cmd::ShowClock),
                _ => {}
            }
            return true;
        }
        // What comes after the fingers has no say.
        if w.momentum {
            return true;
        }
        let now = (glib::monotonic_time() / 1000) as u32;
        let step = match w.phase {
            GesturePhase::Ended => self.swipe.wheel.stop(now),
            // The question comes up when the content goes up.
            _ => self.swipe.wheel.scroll(w.dx.into(), (-w.dy).into(), now),
        };
        match step {
            Step::Begin { time, delta } | Step::Update { time, delta } => {
                if matches!(step, Step::Begin { .. }) {
                    self.swipe.moves.reset();
                }
                self.swipe.moves.append(time, delta);
                self.swipe.begin(prompt).update(delta, TOUCHPAD_DISTANCE);
                tx.instant();
            }
            Step::End { time } => {
                self.swipe.moves.trim(time);
                let speed = self.swipe.moves.velocity();
                self.let_go(speed, TOUCHPAD_DISTANCE, false, true, tx);
            }
        }
        true
    }

    fn let_go(&mut self, speed: f64, distance: f64, cancelled: bool, pad: bool, tx: &mut Tx) {
        let Some(swipe) = self.swipe.swipe.take() else {
            return;
        };
        let (to, time) = swipe.end(speed, distance, cancelled, pad);
        let seconds = shell::time(time as f32 / 1000.0);
        self.swipe.settles = Some((to as f32, seconds));
        self.swipe.count = self.swipe.count.wrapping_add(1);
        tx.animated();
        match (to == 1.0, self.view().prompt) {
            (true, false) => self.open(false),
            (false, true) => self.cmds.send(Cmd::ShowClock),
            _ => {}
        }
        let (own, count) = (self.own.clone(), self.swipe.count);
        let Some(own) = own else {
            self.swipe.settles = None;
            return;
        };
        glib::timeout_add_once(Duration::from_secs_f32(seconds), move || {
            own.update(move |l: &mut LockScreen, _| {
                if l.swipe.count == count {
                    l.swipe.settles = None;
                }
            });
        });
    }
}

/// What is under everything: it takes the clicks, drags and wheel that nothing else wants.
pub fn ground(l: &LockScreen, width: f32, height: f32) -> El {
    let ground = el()
        .absolute(0.0, 0.0)
        .size(width, height)
        .click_slop(DRAG_THRESHOLD as f32)
        .on_drag(|l: &mut LockScreen, d: &mut Drag, tx: &mut Tx| l.dragged(d, tx))
        .on_wheel(|l: &mut LockScreen, w: WheelEvent, tx: &mut Tx| l.scrolled(&w, tx));
    match l.view().prompt {
        true => ground.key("under"),
        // The clock is beside it, for it would be left out of the accessibility tree inside a
        // button.
        false => ground
            .key("anywhere")
            .role("button")
            .label(tr("Unlock"))
            .on_press(|l: &mut LockScreen| l.open(false)),
    }
}
