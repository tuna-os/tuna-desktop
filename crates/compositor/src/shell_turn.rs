//! The shell's turn: a frame that moves waits a moment for the surfaces of
//! the shell that were just asked for theirs.
//!
//! A surface draws its next frame when its frame callback comes, about a
//! millisecond later. While something moves, the compositor would by then
//! have started its next frame, as any other client's message or the page
//! flip itself wakes it: the surface missed a whole refresh, and the shell
//! moved at half the display's rate. Mutter starts its frames late in the
//! refresh for the same reason. Here a tick that will draw waits until the
//! asked surfaces have committed, for [`turn`] at most after the callbacks.

use std::time::{Duration, Instant};

use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;

use crate::State;

/// The surfaces that were asked for a frame, and when.
#[derive(Debug, Default)]
pub(crate) struct ShellTurn(std::cell::RefCell<Option<(Instant, Vec<WlSurface>)>>);

/// How much of a refresh cycle is the shell's: a quarter, 4 ms at most.
pub(crate) fn turn(refresh: Duration) -> Duration {
    (refresh / 4).min(Duration::from_millis(4))
}

impl ShellTurn {
    /// These are about to get their frame callbacks. An earlier question is over.
    pub fn ask(&self, surfaces: Vec<WlSurface>) {
        *self.0.borrow_mut() = (!surfaces.is_empty()).then(|| (Instant::now(), surfaces));
    }

    pub fn committed(&self, surface: &WlSurface) {
        let mut asked = self.0.borrow_mut();
        if let Some((_, surfaces)) = asked.as_mut() {
            surfaces.retain(|asked| asked != surface);
            if surfaces.is_empty() {
                *asked = None;
            }
        }
    }

    /// How long the frame still waits. Once that is over nobody is asked
    /// any more, so a surface without an answer is waited for only once.
    pub fn left(&self, now: Instant, turn: Duration) -> Option<Duration> {
        let mut asked = self.0.borrow_mut();
        let left = turn.saturating_sub(now.saturating_duration_since(asked.as_ref()?.0));
        if left.is_zero() {
            *asked = None;
            return None;
        }
        Some(left)
    }
}

impl State {
    /// The shell's own layer surfaces that wait for a frame callback.
    pub(crate) fn shell_surfaces_waiting(&self) -> Vec<WlSurface> {
        self.shell_layer_surfaces()
            .into_iter()
            .map(|(surface, _)| surface)
            .filter(|s| crate::frame_timing::pending_callbacks(std::slice::from_ref(s)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_turn_is_short_on_every_display() {
        let of = |hz: u64| turn(Duration::from_nanos(1_000_000_000 / hz));
        assert_eq!(of(60), Duration::from_millis(4));
        assert_eq!(of(30), Duration::from_millis(4));
        assert!(of(240) < Duration::from_micros(1100));
    }

    /// A frame waits for who was asked, until they have committed or their
    /// turn is over, and doesn't wait twice for the same question.
    #[test]
    fn a_frame_waits_for_an_answer_or_the_end_of_the_turn() {
        let (_compositor, _wire, surface) = crate::grid_trace::tests::frame_client();
        let limit = Duration::from_secs(60);
        let asked = ShellTurn::default();
        assert_eq!(asked.left(Instant::now(), limit), None, "nobody was asked");
        asked.ask(Vec::new());
        assert_eq!(asked.left(Instant::now(), limit), None);

        asked.ask(vec![surface.clone()]);
        assert!(asked.left(Instant::now(), limit).is_some());
        asked.committed(&surface);
        assert_eq!(asked.left(Instant::now(), limit), None, "it has answered");

        asked.ask(vec![surface]);
        assert_eq!(asked.left(Instant::now() + limit, limit), None);
        assert_eq!(asked.left(Instant::now(), limit), None, "only once");
    }
}
