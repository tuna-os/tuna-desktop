//! What the main loop and the input thread share to move the KMS cursor
//! plane (#1931, ADR 0015).
//!
//! With `TUNA_HW_CURSOR=1` the input thread ([`super::input_thread`]) reads
//! libinput and moves the plane itself, so the cursor follows the hand while
//! the main loop stalls. Everything else stays on the main loop: focus,
//! enter/leave, buttons, the cursor image, and whether the plane shows the
//! pointer at all ([`super::cursor_plane`]).
//!
//! The thread is ahead of the main loop by the motion that is still on its
//! way there. [`SharedPointer`] keeps that motion in a queue: the thread
//! records it before it sends a batch, and the main loop takes one entry off
//! for each motion record it receives. The *displayed* position, where both
//! threads put the plane, is the main loop's position plus what is queued,
//! so the main loop catching up neither rewinds the cursor nor counts a
//! motion twice.
//!
//! - An absolute motion is a *barrier*: only the main loop can tell where it
//!   leads, so the displayed position stops there until it has.
//! - While a pointer lock/confine, the lock screen or input capture is
//!   active the main loop marks the state *constrained*. The thread then
//!   still records, but moves nothing, and the displayed position is the
//!   main loop's alone.
//! - The thread moves only an *armed* plane: one that shows the pointer and
//!   is not on its way out. If the displayed position leaves that plane's
//!   output, the plane waits at the edge for the main loop to change outputs.
//! - A move the kernel refuses disarms the plane, and the main loop picks
//!   the error up.
//!
//! Working out the position and issuing its ioctl is one critical section,
//! or an older position could overwrite a newer one. The cursor ioctls are
//! therefore the one I/O done under the lock. Nothing else that can block
//! is: no image upload, buffer write, logging or channel send.

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard};

use smithay::utils::{Logical, Point, Rectangle};

use super::clamp_to_outputs;
use super::cursor_plane::origin;
use super::input_event::{InputRecord, SourceEvent};

/// A pointer motion on its way from the input thread to the main loop.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Motion {
    /// The accelerated delta.
    Relative(Point<f64, Logical>),
    /// An absolute motion.
    Barrier,
}

impl Motion {
    fn of(event: &SourceEvent) -> Option<Self> {
        match event {
            SourceEvent::Input(InputRecord::RelativeMotion { delta, .. }) => {
                Some(Self::Relative(*delta))
            }
            SourceEvent::Input(InputRecord::AbsoluteMotion { .. }) => Some(Self::Barrier),
            _ => None,
        }
    }
}

/// The main loop's position and the motion it has not seen yet.
struct Pointer {
    /// Where the main loop has the pointer.
    main: Point<f64, Logical>,
    outputs: Vec<Rectangle<i32, Logical>>,
    constrained: bool,
    queue: VecDeque<Motion>,
    /// How many of `queue` are barriers.
    barriers: usize,
    /// The main loop took a barrier and has yet to say where it led.
    unsettled: bool,
    /// Where the plane belongs.
    displayed: Point<f64, Logical>,
}

impl Pointer {
    /// The thread may move the pointer at all.
    fn free(&self) -> bool {
        !self.constrained && !self.outputs.is_empty()
    }

    /// `delta` from `at`, as the main loop applies it.
    fn step(&self, at: Point<f64, Logical>, delta: Point<f64, Logical>) -> Point<f64, Logical> {
        if delta.x.is_finite() && delta.y.is_finite() {
            clamp_to_outputs(at + delta, &self.outputs)
        } else {
            at
        }
    }

    fn recompute(&mut self) {
        self.displayed = if !self.free() {
            self.main
        } else if self.unsettled {
            clamp_to_outputs(self.displayed, &self.outputs)
        } else {
            self.queue
                .iter()
                .map_while(|motion| match motion {
                    Motion::Relative(delta) => Some(*delta),
                    Motion::Barrier => None,
                })
                .fold(self.main, |at, delta| self.step(at, delta))
        };
    }

    fn record(&mut self, motion: Motion) {
        self.queue.push_back(motion);
        match motion {
            Motion::Relative(delta) => {
                if self.free() && !self.unsettled && self.barriers == 0 {
                    self.displayed = self.step(self.displayed, delta);
                }
            }
            Motion::Barrier => self.barriers += 1,
        }
    }

    /// The main loop has the oldest entry now and is about to act on it. Its
    /// position takes the delta over here, ahead of the resync that follows,
    /// so that the displayed position holds in between.
    fn take(&mut self) {
        match self.queue.pop_front() {
            Some(Motion::Relative(delta)) => {
                if self.free() && !self.unsettled {
                    self.main = self.step(self.main, delta);
                }
            }
            Some(Motion::Barrier) => {
                self.barriers -= 1;
                self.unsettled = true;
            }
            None => {}
        }
    }

    fn resync(&mut self, pos: Point<f64, Logical>) {
        if !pos.x.is_finite() || !pos.y.is_finite() {
            return;
        }
        // The usual case after a long stall, where the queue is long.
        if pos == self.main && !self.unsettled {
            return;
        }
        self.main = pos;
        self.unsettled = false;
        self.recompute();
    }
}

/// Moves one CRTC's cursor, from either thread.
pub trait MovePlane: Send {
    /// Put the image's top-left at `position` on the CRTC.
    fn move_to(&self, position: (i32, i32)) -> io::Result<()>;
}

/// What a move of one output's plane needs.
struct Plane {
    id: u64,
    mover: Box<dyn MovePlane>,
    output: Rectangle<i32, Logical>,
    /// The output's scale: the CRTC's pixels per logical one.
    scale: f64,
    hotspot: (f64, f64),
    /// The plane shows the pointer, and goes on doing so.
    armed: bool,
    /// Last committed top-left on the CRTC.
    position: Option<(i32, i32)>,
    /// Why a move from the thread failed.
    error: Option<io::Error>,
}

impl Plane {
    /// Move to `displayed`, or the nearest point of the output. A refusal
    /// disarms the plane.
    fn follow(&mut self, displayed: Point<f64, Logical>) -> io::Result<()> {
        let at = clamp_to_outputs(displayed, std::slice::from_ref(&self.output));
        let local = (at - self.output.loc.to_f64()).to_physical(self.scale);
        let position = origin(local, self.hotspot);
        if self.position == Some(position) {
            return Ok(());
        }
        let moved = self.mover.move_to(position);
        match &moved {
            Ok(()) => self.position = Some(position),
            Err(_) => self.armed = false,
        }
        moved
    }
}

struct Inner {
    pointer: Pointer,
    planes: Vec<Plane>,
    next_plane: u64,
}

/// Cheaply cloneable handle to the shared pointer position and the planes
/// that show it.
#[derive(Clone)]
pub struct SharedPointer(Arc<Mutex<Inner>>);

impl SharedPointer {
    pub fn new(pos: Point<f64, Logical>, mut outputs: Vec<Rectangle<i32, Logical>>) -> Self {
        outputs.retain(|r| r.size.w > 0 && r.size.h > 0);
        Self(Arc::new(Mutex::new(Inner {
            pointer: Pointer {
                main: pos,
                outputs,
                constrained: false,
                queue: VecDeque::new(),
                barriers: 0,
                unsettled: false,
                displayed: pos,
            },
            planes: Vec::new(),
            next_plane: 0,
        })))
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Input thread: record the motion in `batch`, which goes to the main
    /// loop right after this, and move the plane to where it leads. At most
    /// one move per plane, however long the batch.
    pub fn follow(&self, batch: &[SourceEvent]) {
        let mut motions = batch.iter().filter_map(Motion::of).peekable();
        if motions.peek().is_none() {
            return;
        }
        let mut s = self.lock();
        let Inner {
            pointer, planes, ..
        } = &mut *s;
        for motion in motions {
            pointer.record(motion);
        }
        if !pointer.free() {
            return;
        }
        for plane in planes.iter_mut().filter(|plane| plane.armed) {
            if let Err(error) = plane.follow(pointer.displayed) {
                plane.error = Some(error);
            }
        }
    }

    /// Main loop: a motion record from the input thread arrived. Exactly one
    /// call for each, in order, before the record is acted on.
    pub fn take_motion(&self) {
        self.lock().pointer.take();
    }

    /// Main loop: the authoritative position.
    pub fn resync(&self, pos: Point<f64, Logical>) {
        self.lock().pointer.resync(pos);
    }

    /// Main loop: a pointer lock/confine, session lock or input capture
    /// began or ended. No move of the thread's follows one that began.
    pub fn set_constrained(&self, constrained: bool) {
        let pointer = &mut self.lock().pointer;
        if pointer.constrained != constrained {
            pointer.constrained = constrained;
            pointer.recompute();
        }
    }

    pub fn is_constrained(&self) -> bool {
        self.lock().pointer.constrained
    }

    /// Main loop: the output layout, if it changed.
    pub fn set_outputs(&self, mut outputs: Vec<Rectangle<i32, Logical>>) {
        outputs.retain(|r| r.size.w > 0 && r.size.h > 0);
        let pointer = &mut self.lock().pointer;
        if pointer.outputs == outputs {
            return;
        }
        pointer.outputs = outputs;
        if !pointer.outputs.is_empty() {
            pointer.main = clamp_to_outputs(pointer.main, &pointer.outputs);
        }
        pointer.recompute();
    }

    /// The displayed position.
    pub fn position(&self) -> Point<f64, Logical> {
        self.lock().pointer.displayed
    }

    /// Main loop: share a plane, disarmed. It goes with the handle.
    pub fn attach(&self, mover: Box<dyn MovePlane>) -> SharedPlane {
        let mut s = self.lock();
        let id = s.next_plane;
        s.next_plane += 1;
        s.planes.push(Plane {
            id,
            mover,
            output: Rectangle::default(),
            scale: 1.0,
            hotspot: (0.0, 0.0),
            armed: false,
            position: None,
            error: None,
        });
        drop(s);
        SharedPlane {
            pointer: self.clone(),
            id,
        }
    }

    /// One relative motion the main loop takes at once. The position it led
    /// to, `None` when it moved nothing.
    #[cfg(test)]
    pub fn apply_motion(&self, delta: Point<f64, Logical>) -> Option<Point<f64, Logical>> {
        let mut s = self.lock();
        s.pointer.record(Motion::Relative(delta));
        s.pointer.take();
        (s.pointer.free() && delta.x.is_finite() && delta.y.is_finite())
            .then_some(s.pointer.displayed)
    }
}

/// Where and how [`SharedPlane::show`] puts the pointer.
pub struct Show {
    /// The main loop's pointer.
    pub pointer: Point<f64, Logical>,
    pub output: Rectangle<i32, Logical>,
    pub scale: f64,
    /// In the image's pixels, which are the CRTC's.
    pub hotspot: (f64, f64),
    /// The plane showed nothing so far: its last position may be stale.
    pub anew: bool,
}

/// The main loop's hold on one plane of a [`SharedPointer`].
pub struct SharedPlane {
    pointer: SharedPointer,
    id: u64,
}

impl SharedPlane {
    fn with<R>(&self, act: impl FnOnce(&mut Pointer, &mut Plane) -> R) -> R {
        let mut s = self.pointer.lock();
        let Inner {
            pointer, planes, ..
        } = &mut *s;
        let plane = planes
            .iter_mut()
            .find(|plane| plane.id == self.id)
            .expect("a plane is shared as long as its handle");
        act(pointer, plane)
    }

    /// Move the plane to the displayed position, `set` its image and arm it.
    /// `set` may only issue cursor ioctls. An error leaves it disarmed.
    pub fn show(&self, show: Show, set: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        self.with(|pointer, plane| {
            pointer.resync(show.pointer);
            plane.output = show.output;
            plane.scale = show.scale;
            plane.hotspot = show.hotspot;
            if show.anew {
                plane.position = None;
            }
            plane.armed = false;
            plane.follow(pointer.displayed)?;
            set()?;
            plane.armed = true;
            Ok(())
        })
    }

    /// The main loop's pointer moved to `pos`: an armed plane goes to the
    /// displayed position.
    pub fn track(&self, pos: Point<f64, Logical>) -> io::Result<()> {
        self.with(|pointer, plane| {
            pointer.resync(pos);
            if plane.armed {
                plane.follow(pointer.displayed)
            } else {
                Ok(())
            }
        })
    }

    /// From here on the thread leaves the plane alone.
    pub fn disarm(&self) {
        self.with(|_, plane| plane.armed = false);
    }

    /// Disarm the plane and put it at `position`, out of sight.
    pub fn park(&self, position: (i32, i32)) -> io::Result<()> {
        self.with(|_, plane| {
            plane.armed = false;
            plane.position = None;
            plane.mover.move_to(position)
        })
    }

    /// Why the thread's last move failed, once. The plane is disarmed then.
    pub fn take_error(&self) -> Option<io::Error> {
        self.with(|_, plane| plane.error.take())
    }

    /// Last committed top-left on the CRTC.
    pub fn position(&self) -> Option<(i32, i32)> {
        self.with(|_, plane| plane.position)
    }
}

impl Drop for SharedPlane {
    /// The thread must not keep the device open for a plane that is gone.
    fn drop(&mut self) {
        let mut s = self.pointer.lock();
        let index = s.planes.iter().position(|plane| plane.id == self.id);
        let plane = index.map(|index| s.planes.swap_remove(index));
        // Closing the device is not for under the lock.
        drop(s);
        drop(plane);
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
