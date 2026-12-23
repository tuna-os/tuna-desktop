//! Pointer position state for the input thread to move the cursor by (#1931).
//!
//! With `TUNA_HW_CURSOR=1` the input thread ([`super::input_thread`]) reads
//! libinput, but it does not use this yet: pointer movement remains on the
//! main loop, which also moves the KMS cursor plane
//! ([`super::cursor_plane`]). Next, the thread can apply relative motion here
//! and move the plane while the main loop stalls, and the main loop can
//! resync the authoritative position every frame (ADR 0015).
//!
//! Only the position is shared. Focus, enter/leave, buttons and the cursor
//! image stay on the main loop. While a pointer lock/confine or the lock
//! screen is active the main loop marks the state *constrained*; the thread
//! then declines motion and the main loop moves the cursor as before.
//!
//! The lock is held for a few instructions and never across I/O, so the
//! thread never waits on whatever the main loop is stalled in.

use std::sync::{Arc, Mutex};

use smithay::utils::{Logical, Point, Rectangle};

use super::clamp_to_outputs;

struct Inner {
    pos: Point<f64, Logical>,
    outputs: Vec<Rectangle<i32, Logical>>,
    constrained: bool,
}

/// Cheaply cloneable handle to the shared pointer position.
#[derive(Clone)]
pub struct SharedPointer(Arc<Mutex<Inner>>);

impl SharedPointer {
    pub fn new(pos: Point<f64, Logical>, mut outputs: Vec<Rectangle<i32, Logical>>) -> Self {
        outputs.retain(|r| r.size.w > 0 && r.size.h > 0);
        Self(Arc::new(Mutex::new(Inner {
            pos,
            outputs,
            constrained: false,
        })))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Cursor thread: apply a relative motion. Returns the new position to
    /// commit to the cursor plane, or `None` when the main loop must handle
    /// the motion (constraint active, non-finite delta, or no output to move on).
    pub fn apply_motion(&self, delta: Point<f64, Logical>) -> Option<Point<f64, Logical>> {
        if !delta.x.is_finite() || !delta.y.is_finite() {
            return None;
        }
        let mut s = self.lock();
        if s.constrained || s.outputs.is_empty() {
            return None;
        }
        s.pos = clamp_to_outputs(s.pos + delta, &s.outputs);
        Some(s.pos)
    }

    /// Main loop: the authoritative position, set each frame.
    pub fn resync(&self, pos: Point<f64, Logical>) {
        if pos.x.is_finite() && pos.y.is_finite() {
            self.lock().pos = pos;
        }
    }

    /// Main loop: a pointer lock/confine, session lock or input capture
    /// began or ended.
    pub fn set_constrained(&self, constrained: bool) {
        self.lock().constrained = constrained;
    }

    pub fn is_constrained(&self) -> bool {
        self.lock().constrained
    }

    /// Main loop: the output layout changed.
    pub fn set_outputs(&self, mut outputs: Vec<Rectangle<i32, Logical>>) {
        outputs.retain(|r| r.size.w > 0 && r.size.h > 0);
        let mut s = self.lock();
        s.outputs = outputs;
        if !s.outputs.is_empty() {
            s.pos = clamp_to_outputs(s.pos, &s.outputs);
        }
    }

    pub fn position(&self) -> Point<f64, Logical> {
        self.lock().pos
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    fn shared() -> SharedPointer {
        SharedPointer::new(
            (100.0, 100.0).into(),
            vec![Rectangle::new((0, 0).into(), (1920, 1080).into())],
        )
    }

    #[test]
    fn motion_is_clamped_to_outputs() {
        let p = shared();
        assert_eq!(
            p.apply_motion((-500.0, 5.0).into()),
            Some((0.0, 105.0).into())
        );
    }

    #[test]
    fn constraint_hands_motion_back_to_the_main_loop() {
        let p = shared();
        p.set_constrained(true);
        assert_eq!(p.apply_motion((10.0, 10.0).into()), None);
        assert_eq!(p.position(), (100.0, 100.0).into());
        p.set_constrained(false);
        assert_eq!(
            p.apply_motion((10.0, 10.0).into()),
            Some((110.0, 110.0).into())
        );
    }

    #[test]
    fn resync_overrides_the_thread_position() {
        let p = shared();
        p.apply_motion((10.0, 0.0).into());
        p.resync((500.0, 500.0).into());
        assert_eq!(
            p.apply_motion((1.0, 1.0).into()),
            Some((501.0, 501.0).into())
        );
    }

    /// Stall proof: the cursor thread keeps committing plane positions
    /// while the main thread sleeps 500 ms.
    #[test]
    fn cursor_follows_motion_while_the_main_loop_stalls() {
        let p = shared();
        let (motion_tx, motion_rx) = mpsc::channel::<Point<f64, Logical>>();
        let (plane_tx, plane_rx) = mpsc::channel::<Point<f64, Logical>>();
        let thread_p = p.clone();
        let t = std::thread::spawn(move || {
            while let Ok(d) = motion_rx.recv() {
                if let Some(pos) = thread_p.apply_motion(d) {
                    plane_tx.send(pos).unwrap();
                }
            }
        });
        // Main loop: holds the pointer handle, then stalls.
        let started = Instant::now();
        for _ in 0..5 {
            motion_tx.send((10.0, 0.0).into()).unwrap();
        }
        std::thread::sleep(Duration::from_millis(500));
        assert!(started.elapsed() >= Duration::from_millis(500));
        let updates: Vec<_> = plane_rx.try_iter().collect();
        assert_eq!(updates.len(), 5, "plane followed motion during the stall");
        assert_eq!(updates[4], (150.0, 100.0).into());
        drop(motion_tx);
        t.join().unwrap();
    }

    #[test]
    fn non_finite_motion_is_ignored_without_poisoning_position() {
        let p = shared();
        assert_eq!(p.apply_motion((f64::NAN, 5.0).into()), None);
        assert_eq!(p.position(), (100.0, 100.0).into());
        assert_eq!(p.apply_motion((5.0, f64::INFINITY).into()), None);
        assert_eq!(p.position(), (100.0, 100.0).into());
        assert_eq!(
            p.apply_motion((10.0, -5.0).into()),
            Some((110.0, 95.0).into())
        );
    }

    #[test]
    fn set_outputs_clamps_position_and_drops_empty_rects() {
        let p = SharedPointer::new(
            (2500.0, 500.0).into(),
            vec![
                Rectangle::new((0, 0).into(), (1920, 1080).into()),
                Rectangle::new((1920, 0).into(), (1280, 800).into()),
            ],
        );
        // Unplugging the second output pulls the cursor back onto the
        // remaining output immediately, and degenerate rects cannot panic.
        p.set_outputs(vec![
            Rectangle::new((0, 0).into(), (1920, 1080).into()),
            Rectangle::new((0, 0).into(), (0, 0).into()),
        ]);
        assert_eq!(p.position(), (1919.0, 500.0).into());
        // If only degenerate outputs remain, motion falls back to the main loop.
        p.set_outputs(vec![Rectangle::new((0, 0).into(), (0, 100).into())]);
        assert_eq!(p.apply_motion((1.0, 1.0).into()), None);
    }
}
