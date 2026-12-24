//! What fills around the pointer until resting it, or holding its button, clicks.

use std::cell::Cell;
use std::f32::consts::{FRAC_PI_2, TAU};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rune::*;
use tuna_shell_control::POINTER_A11Y_NAMESPACE;

use crate::input_aid_rules::{
    PIE_BORDER, PIE_DONE_MS, PIE_SIZE, pie_angle, pie_fade_in, pie_place, pie_zoom,
};
use crate::input_views::on_monitor;
use crate::logic::lighten;
use crate::session::Session;
use crate::surfaces::layer;

const SIZE: f32 = PIE_SIZE as f32;
/// How long it grows and fades once it has clicked.
const DONE: Duration = Duration::from_millis(PIE_DONE_MS);

/// A wait for a click, as the compositor tells of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Wait {
    /// Another one for each.
    pub number: u32,
    pub at: (i32, i32),
    pub time: Duration,
    /// It is over, and whether it clicked.
    pub ended: Option<bool>,
}

/// Follows the compositor: `time` is there when one begins.
pub fn follow(wait: &mut Option<Wait>, time: Option<u32>, clicked: bool, at: (i32, i32)) {
    match time {
        Some(ms) => {
            *wait = Some(Wait {
                number: wait.as_ref().map_or(0, |w| w.number.wrapping_add(1)),
                at,
                time: Duration::from_millis(ms.into()),
                ended: None,
            })
        }
        None => {
            if let Some(wait) = wait {
                wait.ended.get_or_insert(clicked);
            }
        }
    }
}

/// What its surface draws.
#[derive(Default)]
pub struct Pie {
    began: Option<Instant>,
    time: Duration,
    done: Option<Instant>,
    /// Its middle on the surface.
    middle: (f32, f32),
    accent: &'static str,
    /// `None` in tests.
    surface: Option<OverlayHandle<Pie>>,
}

/// How it looks at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Look {
    /// How far it has come around.
    angle: f32,
    scale: f32,
    opacity: f32,
}

impl Pie {
    fn look(&self, now: Instant) -> Option<Look> {
        let since = now.saturating_duration_since(self.began?);
        let (scale, opacity) = match self.done {
            Some(done) => pie_zoom(now.saturating_duration_since(done)),
            None => (1.0, pie_fade_in(since, self.time)),
        };
        Some(Look {
            angle: pie_angle(since, self.time) as f32,
            scale: scale as f32,
            opacity: opacity as f32,
        })
    }

    fn hide(&mut self) {
        (self.began, self.done) = (None, None);
        self.surface.iter().for_each(OverlayHandle::hide);
    }
}

/// Draws it anew in every frame while there is something to see.
fn poll(p: &mut Pie, _: f64, tx: &mut Tx) -> bool {
    if p.began.is_none() {
        return false;
    }
    if p.done.is_some_and(|done| done.elapsed() >= DONE) {
        p.hide();
    } else {
        tx.wake_after(Duration::ZERO);
    }
    true
}

fn view(p: &Pie, _: &mut Cx<Pie>) -> El {
    let Some(look) = p.look(Instant::now()) else {
        return el();
    };
    canvas(shape(p.middle, look, p.accent))
        .size(2.0 * SIZE, 2.0 * SIZE)
        .opacity(look.opacity)
        .role("progressbar")
        .label("Pointer Accessibility")
}

fn shape((x, y): (f32, f32), look: Look, accent: &str) -> Shape {
    let radius = look.scale * (SIZE / 2.0 - PIE_BORDER as f32);
    let steps = (look.angle / TAU * 90.0).ceil().max(1.0);
    let rim = (0..=steps as usize).map(|i| {
        let angle = look.angle * i as f32 / steps - FRAC_PI_2;
        [x + radius * angle.cos(), y + radius * angle.sin()]
    });
    // A full one has no line to its middle.
    let middle = (look.angle < TAU).then_some([x, y]);
    let points: Vec<_> = middle.into_iter().chain(rim).collect();
    let fill = hex(&lighten(accent, 0.4)).unwrap_or(Color::WHITE);
    let line = hex(accent).unwrap_or(Color::WHITE);
    let width = look.scale * PIE_BORDER as f32;
    Shape::new()
        .fill(points.clone(), fill.alpha(0.3))
        .stroke_with(points, true, width, LineCap::Round, line)
}

pub struct Surface {
    handle: OverlayHandle<Pie>,
    /// The wait it shows, and whether that is over.
    shown: Cell<Option<(u32, bool)>>,
}

impl Surface {
    pub fn new(app: &mut App<()>) -> Self {
        let size = (2.0 * SIZE, 2.0 * SIZE);
        let spec = layer(POINTER_A11Y_NAMESPACE, size, ScreenEdge::Top, view)
            .interactive(false)
            .wayland_layer(WaylandLayer::Overlay)
            .exclusive_zone(ExclusiveZone::Ignore)
            .poll(poll);
        let handle = app.overlay(spec, Pie::default());
        crate::a11y::name(&handle, "Pointer Accessibility");
        let own = handle.clone();
        handle.update(move |p: &mut Pie, _| p.surface = Some(own));
        let shown = Cell::new(None);
        Self { handle, shown }
    }

    pub fn set(&self, s: &Arc<Session>) {
        let wait = s.wait.as_ref().filter(|_| !s.locked);
        let now = wait.map(|w| (w.number, w.ended.is_some()));
        let before = self.shown.replace(now);
        if now == before {
            return;
        }
        let Some(wait) = wait else {
            return self.handle.update(|p: &mut Pie, _| p.hide());
        };
        if before.is_none_or(|(number, _)| number != wait.number) {
            let (wait, accent, handle) = (wait.clone(), s.accent, self.handle.clone());
            // On the thread that knows the displays.
            self.handle.update(move |p: &mut Pie, tx| {
                let (monitor, x, y) = on_monitor(wait.at);
                handle.set_display(monitor);
                let ((left, x), (top, y)) = (pie_place(x), pie_place(y));
                handle.set_placement(Some(OverlayPlacement::Rect {
                    x: left as f32,
                    y: top as f32,
                    width: 2.0 * SIZE,
                    height: 2.0 * SIZE,
                }));
                (p.began, p.done, p.time) = (Some(Instant::now()), None, wait.time);
                (p.middle, p.accent) = ((x as f32, y as f32), accent);
                handle.show();
                tx.wake_after(Duration::ZERO);
            });
        }
        match wait.ended {
            Some(true) => self.handle.update(|p: &mut Pie, tx| {
                p.done = Some(Instant::now());
                tx.wake_after(Duration::ZERO);
            }),
            Some(false) => self.handle.update(|p: &mut Pie, _| p.hide()),
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_compositor_begins_and_ends_it() {
        let mut wait = None;
        follow(&mut wait, None, true, (0, 0));
        assert_eq!(wait, None, "nothing to end");
        follow(&mut wait, Some(800), false, (3, 4));
        let first = wait.clone().expect("it began");
        assert_eq!((first.at, first.ended), ((3, 4), None));
        assert_eq!(first.time, Duration::from_millis(800));
        follow(&mut wait, None, true, (9, 9));
        follow(&mut wait, None, false, (9, 9));
        assert_eq!(wait.as_ref().and_then(|w| w.ended), Some(true));
        follow(&mut wait, Some(800), false, (3, 4));
        assert_ne!(wait.expect("another").number, first.number);
    }

    #[test]
    fn it_fills_to_a_circle_and_then_grows() {
        let began = Instant::now();
        let time = Duration::from_secs(2);
        let mut pie = Pie {
            began: Some(began),
            time,
            ..Pie::default()
        };
        assert_eq!(Pie::default().look(began), None);
        let half = pie.look(began + time / 2).expect("it is there");
        assert_eq!((half.angle, half.opacity), (TAU / 2.0, 1.0));
        pie.done = Some(began + time);
        let last = pie.look(began + time + DONE).expect("it is there");
        assert_eq!((last.angle, last.scale, last.opacity), (TAU, 2.0, 0.0));
        let look = |angle| Look { angle, ..half };
        let part = format!("{:?}", shape((60.0, 60.0), look(3.0), "#3584e4"));
        let whole = format!("{:?}", shape((60.0, 60.0), look(TAU), "#3584e4"));
        assert!(part.contains("[60.0, 60.0]"));
        assert!(!whole.contains("[60.0, 60.0]"));
    }
}
