//! Frame timing protocols (#89, P-SY-06): presentation-time, fifo and
//! commit-timing, the three GNOME 51's Mutter offers so video players,
//! games and Vulkan's FIFO present mode can pace themselves.
//!
//! - **presentation-time v2** (CLOCK_MONOTONIC, as Mutter): feedback is
//!   taken from the surfaces a frame actually drew and marked presented
//!   when that frame reaches the screen. On hardware that is the page
//!   flip, with the kernel's vblank timestamp and sequence and Mutter's
//!   KMS flags (vsync, hardware clock, hardware completion); nested, it
//!   is the host swap, timed by the compositor's clock. Surfaces not
//!   drawn keep their feedback until they are (smithay discards it when
//!   a later commit supersedes it), as the protocol asks.
//! - **fifo v1**: a barrier set by a content update is released on the
//!   next refresh cycle. Every surface that receives frame callbacks is
//!   released, drawn or not, so a client on a hidden workspace keeps
//!   making progress instead of stalling.
//! - **commit-timing v1**: a timed update is applied on the refresh
//!   cycle whose next presentation reaches its timestamp. A timestamp
//!   with tv_nsec of a second or more is an invalid_timestamp error, as
//!   the protocol and Mutter (meta-wayland-commit-timing.c) have it.
//!   With variable refresh rate no refresh is waited for: the update is
//!   applied at its timestamp ([`Varying`], #2659).
//!
//! Smithay 0.7 places the blockers (managed mode); this module releases
//! them and lets the blocked transactions apply.

use std::time::Duration;

use smithay::{
    delegate_fifo, delegate_presentation,
    desktop::utils::{take_presentation_feedback_surface_tree, OutputPresentationFeedback},
    output::Output,
    reexports::{
        wayland_protocols::wp::{
            commit_timing::v1::server::{
                wp_commit_timer_v1::{self, WpCommitTimerV1},
                wp_commit_timing_manager_v1::WpCommitTimingManagerV1,
            },
            presentation_time::server::wp_presentation_feedback,
        },
        wayland_server::{
            backend::ObjectId,
            protocol::{wl_callback::WlCallback, wl_surface::WlSurface},
            Client, DataInit, Dispatch, DisplayHandle, Resource, Weak,
        },
    },
    utils::{Clock, Monotonic, Time},
    wayland::{
        commit_timing::{CommitTimerBarrierStateUserData, CommitTimingManagerState},
        compositor::{with_surface_tree_downward, CompositorHandler, SurfaceData, TraversalAction},
        fifo::{FifoBarrierCachedState, FifoManagerState},
        presentation::{PresentationState, Refresh},
        seat::WaylandFocus,
    },
};

use crate::windows::WindowManager;
use crate::State;

/// Refresh interval assumed when an output reports no mode (60 Hz).
pub const DEFAULT_REFRESH: Duration = Duration::from_nanos(16_666_667);

/// The frame timing globals and the clock they report in.
pub(crate) struct FrameTiming {
    _presentation: PresentationState,
    _fifo: FifoManagerState,
    _commit_timing: CommitTimingManagerState,
    clock: Clock<Monotonic>,
}

impl FrameTiming {
    pub(crate) fn new(dh: &smithay::reexports::wayland_server::DisplayHandle) -> Self {
        Self {
            _presentation: PresentationState::new::<State>(dh, libc::CLOCK_MONOTONIC as u32),
            _fifo: FifoManagerState::new::<State>(dh),
            _commit_timing: CommitTimingManagerState::new::<State>(dh),
            clock: Clock::new(),
        }
    }
}

/// An output's refresh interval from its current mode.
pub fn refresh_of(output: &Output) -> Duration {
    output
        .current_mode()
        .map(|mode| mode.refresh)
        .filter(|mhz| *mhz > 0)
        .map(|mhz| Duration::from_nanos(1_000_000_000_000 / mhz as u64))
        .unwrap_or(DEFAULT_REFRESH)
}

/// The refresh reported with a frame that flipped. `refresh` is the mode's
/// interval; with variable refresh rate (`varies`, #2659) that is only the
/// shortest one, which presentation-time reports as such (and as unknown to
/// version 1 clients).
pub fn flip_refresh(refresh: Duration, varies: bool) -> Refresh {
    if varies {
        Refresh::variable(refresh)
    } else {
        Refresh::fixed(refresh)
    }
}

/// The outputs whose refresh interval varies now (#2659), as they pace commit
/// timers. Such an output shows an update as soon as it is released, so it
/// repeats no frame to wait for one: the timer is released at its own
/// deadline ([`next_commit_timer`], [`State::release_due_timers`]).
#[derive(Debug, Default)]
pub struct Varying {
    /// The primary output is one. No fixed refresh then paces the surfaces
    /// it does not show either.
    pub primary: bool,
    /// The roots these outputs show.
    pub shown: Vec<WlSurface>,
}

impl Varying {
    /// Whether `root`'s commit timers wait for their deadline instead of
    /// the primary output's next refresh.
    pub fn waits(&self, root: &WlSurface) -> bool {
        self.primary || self.shown.contains(root)
    }
}

/// When a surface's next commit timer falls due, on the presentation clock.
fn timer_deadline(states: &SurfaceData) -> Option<Duration> {
    states
        .data_map
        .get::<CommitTimerBarrierStateUserData>()
        .and_then(|timers| timers.lock().unwrap().next_deadline())
        .map(|due| Duration::from(Time::<Monotonic>::from(due)))
}

/// When the earliest commit timer of `roots` that waits for its deadline
/// falls due, on the presentation clock.
pub fn next_commit_timer(roots: &[WlSurface], varying: &Varying) -> Option<Duration> {
    let earliest = std::cell::Cell::new(None::<Duration>);
    for root in roots.iter().filter(|root| varying.waits(root)) {
        with_surface_tree_downward(
            root,
            (),
            |_, _, _| TraversalAction::DoChildren(()),
            |_, states, _| {
                let due = timer_deadline(states);
                let first = earliest.get().into_iter().chain(due).min();
                earliest.set(first);
            },
            |_, _, _| true,
        );
    }
    earliest.get()
}

/// Mutter's KMS presentation flags (meta-onscreen-native.c page flip
/// handler, meta-wayland-presentation-time.c): a page flip is vsync'd
/// and its completion reported by the hardware; the time is the
/// kernel's vblank timestamp (hardware clock) when it gave one on
/// CLOCK_MONOTONIC, else the compositor's clock at completion,
/// without claiming a hardware clock.
///
/// An async flip (`tearing`, #2660) is no vsync'd one. The kernel stamps its
/// event with the last vblank, before the flip, so the time is the
/// compositor's clock at completion.
pub fn flip_presentation(
    kernel_time: Option<Duration>,
    now: Time<Monotonic>,
    tearing: bool,
) -> (Time<Monotonic>, wp_presentation_feedback::Kind) {
    use wp_presentation_feedback::Kind;
    match kernel_time {
        _ if tearing => (now, Kind::HwCompletion),
        Some(time) => (
            Time::from(time),
            Kind::Vsync | Kind::HwClock | Kind::HwCompletion,
        ),
        None => (now, Kind::Vsync | Kind::HwCompletion),
    }
}

/// Take the pending presentation feedback of every surface tree in
/// `roots`: the frame about to be shown on `output` drew them.
pub fn take_feedback(roots: &[WlSurface], output: &Output) -> OutputPresentationFeedback {
    let mut feedback = OutputPresentationFeedback::new(output);
    for root in roots {
        take_presentation_feedback_surface_tree(
            root,
            &mut feedback,
            |_, _| Some(output.clone()),
            |_, _| wp_presentation_feedback::Kind::empty(),
        );
    }
    feedback
}

/// Frame callbacks (`wl_surface.frame`) drained when an output queues a
/// frame and delivered only when that frame's page flip completes, right
/// after its presentation feedback (#1843).
#[derive(Debug, Default)]
pub struct OutputFrameCallbacks {
    callbacks: Vec<WlCallback>,
    traced: Vec<(WlSurface, ObjectId)>,
}

impl OutputFrameCallbacks {
    /// Deliver every queued callback's `done` event at `time` (on
    /// `CLOCK_MONOTONIC`), optionally recording `grid_trace` drain events.
    pub fn send(mut self, state: &State, time: Time<Monotonic>) {
        let before_send_us = if self.traced.is_empty() {
            0
        } else {
            state.presentation_now().as_micros()
        };
        let ms = Duration::from(time).as_millis() as u32;
        for callback in self.callbacks.drain(..) {
            callback.done(ms);
        }
        if !self.traced.is_empty() {
            let after_send_us = state.presentation_now().as_micros();
            let traced = std::mem::take(&mut self.traced);
            crate::grid_trace::record_callbacks_sent(state, &traced, before_send_us, after_send_us);
        }
    }
}

impl Drop for OutputFrameCallbacks {
    fn drop(&mut self) {
        if self.callbacks.is_empty() {
            return;
        }
        let ms = Duration::from(Clock::<Monotonic>::new().now()).as_millis() as u32;
        for callback in self.callbacks.drain(..) {
            callback.done(ms);
        }
    }
}

/// Presentation feedback and frame callbacks attached to one queued DRM
/// frame (`ScanoutSurface`), both emitted when the page flip completes.
#[derive(Debug)]
pub struct QueuedFlip {
    /// Presentation feedback of the surfaces the queued frame drew.
    pub feedback: OutputPresentationFeedback,
    /// Frame callbacks of those surfaces, sent after `feedback.presented`.
    pub callbacks: OutputFrameCallbacks,
    /// Flipped without waiting for a vblank (#2660).
    pub tearing: bool,
}

impl QueuedFlip {
    /// Discard presentation feedback for a frame that will not scan out;
    /// pending frame callbacks still receive `done` on drop so waiting
    /// clients do not stall.
    pub fn discarded(mut self) {
        self.feedback.discarded();
    }
}

/// Take the pending `wl_surface.frame` callbacks of every surface tree in
/// `roots` without sending `done` yet: the caller delivers them once the
/// queued frame's page flip completes.
pub fn take_frame_callbacks(roots: &[WlSurface]) -> OutputFrameCallbacks {
    use smithay::wayland::compositor::SurfaceAttributes;
    let trace = crate::grid_trace::enabled();
    let mut out = OutputFrameCallbacks::default();
    for root in roots {
        with_surface_tree_downward(
            root,
            (),
            |_, _, _| TraversalAction::DoChildren(()),
            |surface, states, _| {
                let mut attrs = states.cached_state.get::<SurfaceAttributes>();
                for callback in attrs.current().frame_callbacks.drain(..) {
                    if trace {
                        out.traced.push((surface.clone(), callback.id()));
                    }
                    out.callbacks.push(callback);
                }
            },
            |_, _, _| true,
        );
    }
    out
}

/// An identical image can still owe a client a real refresh/presentation.
/// Include callbacks, presentation, FIFO barriers and deferred commit timers.
#[doc(hidden)]
pub fn pending_frame_work(roots: &[WlSurface]) -> bool {
    pending_work(roots, true, true, true, true)
}

/// Whether any surface tree in `roots` asked for presentation feedback,
/// which only a real page flip can answer.
pub(crate) fn pending_presentation(roots: &[WlSurface]) -> bool {
    pending_work(roots, false, true, false, false)
}

/// What clients are owed by the outputs' next refreshes, which an output
/// with an unchanged image submits a frame for anyway
/// ([`owed_by`](Self::owed_by)).
#[doc(hidden)]
pub struct RefreshWork<'a> {
    /// Every frame root ([`frame_roots`]); the pointer's surface may be
    /// left to the `mine` of the output showing it.
    pub roots: &'a [WlSurface],
    /// The roots some output draws this frame, whichever output.
    pub drawn: &'a [WlSurface],
    /// Hidden windows: their frame callbacks are paid by the
    /// hidden-window beat, not by a scanout, also when the window is
    /// drawn (an occluded window on the active workspace is): an
    /// unchanged output must not repaint at the display rate while one
    /// waits (#503).
    pub throttled: &'a [WlSurface],
    /// The outputs with variable refresh rate: a commit timer they pace
    /// is owed no frame, due or not.
    pub varying: &'a Varying,
}

impl RefreshWork<'_> {
    /// Whether the output drawing `mine` owes a client a frame. A frame
    /// callback or presentation request is owed by the output drawing
    /// its surface, not by every output: Mutter 51 emits a surface's
    /// callbacks after its primary view's update only
    /// (`emit_frame_callbacks_for_stage_view`,
    /// `meta_surface_actor_wayland_is_view_primary`), and an update of
    /// another view without damage stays idle and flips nothing. A
    /// hidden presentation request stays pending until its surface is
    /// drawn. The `primary` output also owes what its page flip
    /// releases ([`State::refresh_cycle`] runs there): every root's FIFO
    /// barrier and commit timers, and the callbacks of roots no output
    /// draws. A timer that waits for its deadline ([`Varying::waits`]) is
    /// released without a flip.
    pub fn owed_by(&self, mine: &[WlSurface], primary: bool) -> bool {
        let paid = |root: &WlSurface| !self.throttled.contains(root);
        let timers = |root: &WlSurface| primary && !self.varying.waits(root);
        mine.iter().any(|root| {
            let root_only = std::slice::from_ref(root);
            pending_work(root_only, paid(root), true, primary, timers(root))
        }) || primary
            && self.roots.iter().any(|root| {
                let callbacks = paid(root) && !self.drawn.contains(root);
                let root_only = std::slice::from_ref(root);
                pending_work(root_only, callbacks, false, true, timers(root))
            })
    }
}

/// Whether any surface tree in `roots` holds an unsent frame callback.
pub(crate) fn pending_callbacks(roots: &[WlSurface]) -> bool {
    use smithay::wayland::compositor::SurfaceAttributes;
    let pending = std::cell::Cell::new(false);
    for root in roots {
        with_surface_tree_downward(
            root,
            (),
            |_, _, _| TraversalAction::DoChildren(()),
            |_, states, _| {
                if !states
                    .cached_state
                    .get::<SurfaceAttributes>()
                    .current()
                    .frame_callbacks
                    .is_empty()
                {
                    pending.set(true);
                }
            },
            |_, _, _| !pending.get(),
        );
        if pending.get() {
            return true;
        }
    }
    false
}

/// Whether `roots` hold unsent frame callbacks, presentation requests or
/// FIFO barriers (`include_barriers`) and commit timers (`include_timers`) a
/// refresh releases.
fn pending_work(
    roots: &[WlSurface],
    include_callbacks: bool,
    include_presentation: bool,
    include_barriers: bool,
    include_timers: bool,
) -> bool {
    use smithay::wayland::compositor::SurfaceAttributes;
    use smithay::wayland::presentation::PresentationFeedbackCachedState;
    let mut pending = false;
    for root in roots {
        with_surface_tree_downward(
            root,
            (),
            |_, _, _| TraversalAction::DoChildren(()),
            |_, states, _| {
                pending |= (include_callbacks
                    && !states
                        .cached_state
                        .get::<SurfaceAttributes>()
                        .current()
                        .frame_callbacks
                        .is_empty())
                    || (include_presentation
                        && !states
                            .cached_state
                            .get::<PresentationFeedbackCachedState>()
                            .current()
                            .callbacks
                            .is_empty())
                    || (include_barriers
                        && states
                            .cached_state
                            .get::<FifoBarrierCachedState>()
                            .current()
                            .barrier
                            .is_some())
                    || (include_timers && timer_deadline(states).is_some());
            },
            |_, _, _| true,
        );
    }
    pending
}

/// Every surface tree that receives frame callbacks: mapped windows on
/// any workspace, layer surfaces, popups, the lock screen, a drag icon
/// and X11 windows. Fifo barriers and commit timers advance on all of
/// them each refresh cycle.
pub fn frame_roots(state: &State, manager: &WindowManager) -> Vec<WlSurface> {
    let mut roots: Vec<WlSurface> = state
        .toplevels()
        .iter()
        .map(|t| t.wl_surface().clone())
        .collect();
    let layers: Vec<WlSurface> = crate::layer::layer_layout(state)
        .into_iter()
        .map(|(s, _, _)| s)
        .collect();
    let parents: Vec<WlSurface> = roots.iter().chain(layers.iter()).cloned().collect();
    roots.extend(layers);
    for parent in parents {
        for (popup, _) in smithay::desktop::PopupManager::popups_for_surface(&parent) {
            roots.push(popup.wl_surface().clone());
        }
    }
    roots.extend(state.dnd_icon());
    roots.extend(state.lock_surfaces());
    if let smithay::input::pointer::CursorImageStatus::Surface(surface) = &state.cursor_image {
        roots.push(surface.clone());
    }
    #[cfg(feature = "xwayland")]
    roots.extend(manager.x11_surfaces());
    #[cfg(not(feature = "xwayland"))]
    let _ = manager;
    roots
}

/// Surface trees a frame draws, each with where it sits in the global
/// logical space (to find its output). The lock screen is per output
/// and not listed: callers add the lock surface they drew. While
/// locked nothing else is drawn.
pub fn drawn_roots(
    state: &State,
    manager: &WindowManager,
    locked: bool,
) -> Vec<(
    WlSurface,
    smithay::utils::Point<i32, smithay::utils::Logical>,
)> {
    if locked {
        return Vec::new();
    }
    let mut roots = Vec::new();
    let mut parents = Vec::new();
    for (window, geometry) in manager.scale_targets() {
        if let Some(surface) = window.wl_surface() {
            let center = smithay::utils::Point::from((
                geometry.loc.x + geometry.size.w / 2,
                geometry.loc.y + geometry.size.h / 2,
            ));
            parents.push((surface.clone().into_owned(), center));
            roots.push((surface.into_owned(), center));
        }
    }
    for (surface, (x, y), _) in crate::layer::layer_layout(state) {
        parents.push((surface.clone(), (x, y).into()));
        roots.push((surface, (x, y).into()));
    }
    for (parent, at) in parents {
        for (popup, _) in smithay::desktop::PopupManager::popups_for_surface(&parent) {
            roots.push((popup.wl_surface().clone(), at));
        }
    }
    // Unmanaged X11 windows (menus, tooltips) are drawn on the desktop.
    #[cfg(feature = "xwayland")]
    for (surface, rect) in manager.x11_unmanaged_entries() {
        roots.push((surface, rect.loc));
    }
    if let Some(icon) = state.dnd_icon() {
        roots.push((icon, manager.client_dnd_pos(state).to_i32_round()));
    }
    roots
}

impl State {
    /// Now on the presentation clock (CLOCK_MONOTONIC).
    pub fn presentation_now(&self) -> Time<Monotonic> {
        self.frame_timing.clock.now()
    }

    /// The timestamp of an input event the compositor makes itself: the
    /// milliseconds of [`Self::presentation_now`], the clock the backends
    /// stamp real input with, so a client's seat time never jumps (#3241).
    pub fn input_time_ms(&self) -> u32 {
        Duration::from(self.presentation_now()).as_millis() as u32
    }

    /// One refresh cycle happened at `time`: release every fifo
    /// barrier in `roots` and every commit timer due by the next
    /// presentation (`time + refresh`), then apply the content updates
    /// they held back.
    pub fn refresh_cycle(&mut self, roots: &[WlSurface], time: Time<Monotonic>, refresh: Duration) {
        self.output_refreshed(roots, &Varying::default(), true, &[], time, refresh);
    }

    /// An output refreshed at `time`, and does again `refresh` later at the
    /// earliest. The `primary` one's refresh releases the FIFO barriers of
    /// all `roots`, and the commit timers due by the next refresh of those
    /// that do not wait for their deadline ([`Varying::waits`]). One with
    /// variable refresh rate releases the due timers of what it `shows`.
    pub fn output_refreshed(
        &mut self,
        roots: &[WlSurface],
        varying: &Varying,
        primary: bool,
        shows: &[WlSurface],
        time: Time<Monotonic>,
        refresh: Duration,
    ) {
        let next = Time::from(Duration::from(time) + refresh);
        self.release(roots, primary, next, |root| {
            shows.contains(root) || primary && !varying.waits(root)
        });
    }

    /// Release the commit timers of `roots` that wait for their deadline
    /// ([`Varying::waits`]) and reached it by `now`. True if any did.
    pub fn release_due_timers(
        &mut self,
        roots: &[WlSurface],
        varying: &Varying,
        now: Time<Monotonic>,
    ) -> bool {
        self.release(roots, false, now, |root| varying.waits(root))
    }

    /// Release the FIFO barriers (`barriers`) of `roots` and the commit
    /// timers due by `deadline` of those `timed` picks, then apply the
    /// content updates they held back. True if there were any.
    fn release(
        &mut self,
        roots: &[WlSurface],
        barriers: bool,
        deadline: Time<Monotonic>,
        timed: impl Fn(&WlSurface) -> bool,
    ) -> bool {
        let mut released: Vec<Client> = Vec::new();
        for root in roots {
            let timed = timed(root);
            if !barriers && !timed {
                continue;
            }
            with_surface_tree_downward(
                root,
                (),
                |_, _, _| TraversalAction::DoChildren(()),
                |surface, states, _| {
                    let mut signaled = false;
                    if barriers {
                        let barrier = states
                            .cached_state
                            .get::<FifoBarrierCachedState>()
                            .current()
                            .barrier
                            .take();
                        if let Some(barrier) = barrier {
                            barrier.signal();
                            signaled = true;
                        }
                    }
                    if timed {
                        let timers = states.data_map.get::<CommitTimerBarrierStateUserData>();
                        signaled |= timers
                            .is_some_and(|timers| timers.lock().unwrap().signal_until(deadline));
                    }
                    if signaled {
                        if let Some(client) = surface.client() {
                            if !released.iter().any(|c| c.id() == client.id()) {
                                released.push(client);
                            }
                        }
                    }
                },
                |_, _, _| true,
            );
        }
        let dh = self.dh.clone();
        let any = !released.is_empty();
        for client in released {
            self.client_compositor_state(&client)
                .blocker_cleared(self, &dh);
        }
        any
    }
}

/// The nested backend's end of a frame: everything drawn is presented
/// now on the single output, then the refresh cycle advances. `seq`
/// counts frames (the host gives no vblank sequence). Tests drive the
/// same call.
pub fn present_nested_frame(state: &mut State, manager: &WindowManager, locked: bool, seq: u64) {
    present_nested_frame_with_cursor(state, manager, locked, seq, None);
}

pub fn present_nested_frame_with_cursor(
    state: &mut State,
    manager: &WindowManager,
    locked: bool,
    seq: u64,
    cursor: Option<WlSurface>,
) {
    let Some(output) = state.primary_output() else {
        return;
    };
    let mut drawn: Vec<WlSurface> = drawn_roots(state, manager, locked)
        .into_iter()
        .map(|(surface, _)| surface)
        .collect();
    if locked {
        drawn.extend(
            state
                .primary_output_name()
                .and_then(|name| state.lock_surface_for(&name)),
        );
    }
    drawn.extend(cursor);
    let mut feedback = take_feedback(&drawn, &output);
    let now = state.presentation_now();
    let refresh = refresh_of(&output);
    feedback.presented::<_, Monotonic>(
        now,
        Refresh::fixed(refresh),
        seq,
        wp_presentation_feedback::Kind::empty(),
    );
    let roots = frame_roots(state, manager);
    state.refresh_cycle(&roots, now, refresh);
}

delegate_presentation!(State);
delegate_fifo!(State);

// Smithay's commit-timing handling, with the timestamp validated first:
// smithay accepts any tv_nsec, so a denormal one would order the update
// a whole second (or more) early instead of being the protocol error.
smithay::reexports::wayland_server::delegate_global_dispatch!(State: [WpCommitTimingManagerV1: bool] => CommitTimingManagerState);
smithay::reexports::wayland_server::delegate_dispatch!(State: [WpCommitTimingManagerV1: bool] => CommitTimingManagerState);

impl Dispatch<WpCommitTimerV1, Weak<WlSurface>> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        timer: &WpCommitTimerV1,
        request: wp_commit_timer_v1::Request,
        data: &Weak<WlSurface>,
        dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let wp_commit_timer_v1::Request::SetTimestamp { tv_nsec, .. } = request {
            // A destroyed surface is reported as such by smithay.
            if tv_nsec > 999_999_999 && data.upgrade().is_ok() {
                timer.post_error(
                    wp_commit_timer_v1::Error::InvalidTimestamp,
                    "Timestamp is invalid",
                );
                return;
            }
        }
        <CommitTimingManagerState as Dispatch<WpCommitTimerV1, Weak<WlSurface>, Self>>::request(
            state, client, timer, request, data, dh, data_init,
        );
    }
}

/// The refresh-rate cap for a device whose page flips do not wait for a
/// vblank (#1542). On real displays (and vkms) a flip completes at the
/// next vblank, so successive completions are a refresh interval or more
/// apart and the one-frame-in-flight rule alone paces the loop at the
/// display rate. A virtual GPU with nothing scanning out (virtio-gpu
/// under `qemu -display none`) completes a flip as soon as it is
/// submitted, and that rule then renders as fast as the CPU allows: on
/// llvmpipe, several times the display rate through an overview
/// transition. Mutter's frame clock never draws faster than the refresh
/// rate; this does the same, and only for such a device.
///
/// Called on each completed flip with the previous completion, when the
/// frame that just flipped started rendering, the refresh interval and
/// whether the output was already found to flip at once. A flip that
/// completes less than three quarters of a refresh after the previous one
/// shows the device does not wait for vblank; vblank-paced flips never
/// do, since one frame is in flight at a time. Once found, the finding
/// stays (paced frames no longer come early). Returns the finding and the
/// earliest the next frame may start rendering: one refresh interval
/// after this one started, so frames are presented at the display rate.
/// [`pace_early_flip_interval`] using userspace `Instant` flip stamps.
pub fn pace_early_flip(
    previous_flip: Option<std::time::Instant>,
    flipped: std::time::Instant,
    render_started: Option<std::time::Instant>,
    refresh: Duration,
    flips_at_once: bool,
) -> (bool, Option<std::time::Instant>) {
    let interval = previous_flip.and_then(|previous| flipped.checked_duration_since(previous));
    pace_early_flip_interval(interval, flipped, render_started, refresh, flips_at_once)
}

/// [`pace_early_flip`] using a precomputed completion `interval` between
/// consecutive flips (preferring the kernel's monotonic vblank timestamp
/// when present so userspace dispatch jitter at high refresh rates does
/// not falsely mark a vblank-paced display as flipping without waiting).
pub fn pace_early_flip_interval(
    interval: Option<Duration>,
    flipped: std::time::Instant,
    render_started: Option<std::time::Instant>,
    refresh: Duration,
    flips_at_once: bool,
) -> (bool, Option<std::time::Instant>) {
    let early = interval.is_some_and(|interval| interval < refresh * 3 / 4);
    let flips_at_once = flips_at_once || early;
    let due = render_started
        .filter(|_| flips_at_once)
        .and_then(|started| started.checked_add(refresh))
        .filter(|due| *due > flipped);
    (flips_at_once, due)
}

/// When an output's last page flip completed.
#[derive(Debug, Default)]
pub struct LastFlip {
    at: Option<std::time::Instant>,
    /// The kernel's vblank timestamp.
    kernel: Option<Duration>,
}

impl LastFlip {
    /// A flip completed at `flipped`, `kernel` by the kernel's clock: the
    /// interval since the last one, for [`pace_early_flip_interval`]. An
    /// async flip (`tearing`, #2660) has none, and neither has the flip
    /// after it: it completes early by design, which says nothing of whether
    /// the device waits for vblanks.
    pub fn completed(
        &mut self,
        flipped: std::time::Instant,
        kernel: Option<Duration>,
        tearing: bool,
    ) -> Option<Duration> {
        if tearing {
            *self = Self::default();
            return None;
        }
        let last = std::mem::replace(
            self,
            Self {
                at: Some(flipped),
                kernel,
            },
        );
        match (last.kernel, kernel) {
            (Some(last), Some(now)) => now.checked_sub(last),
            _ => last.at.and_then(|at| flipped.checked_duration_since(at)),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn variable_refresh_reports_no_fixed_interval() {
        let refresh = DEFAULT_REFRESH;
        assert_eq!(flip_refresh(refresh, false), Refresh::Fixed(refresh));
        assert_eq!(flip_refresh(refresh, true), Refresh::Variable(refresh));
    }

    #[test]
    fn async_flips_are_not_taken_for_a_device_without_vblanks() {
        use std::time::Instant;
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let kernel = |after: u64| Some(ms(5000 + after));
        let mut last = LastFlip::default();
        assert_eq!(last.completed(t0, kernel(0), false), None);
        assert_eq!(
            last.completed(t0 + ms(17), kernel(16), false),
            Some(ms(16)),
            "the kernel's clock"
        );
        // A game's async flips, then a vblank-paced one right behind.
        for after in [18, 20, 22] {
            let interval = last.completed(t0 + ms(after), kernel(16), true);
            assert_eq!(interval, None);
            assert_eq!(
                pace_early_flip_interval(interval, t0, Some(t0), DEFAULT_REFRESH, false),
                (false, None),
                "never capped"
            );
        }
        assert_eq!(last.completed(t0 + ms(33), kernel(32), false), None);
        assert_eq!(last.completed(t0 + ms(49), None, false), Some(ms(16)));
        assert_eq!(last.completed(t0 + ms(65), kernel(64), false), Some(ms(16)));
    }

    #[test]
    fn early_flips_are_capped_at_the_refresh_rate() {
        use std::time::Instant;
        let refresh = DEFAULT_REFRESH;
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        // A virtual GPU: the frame started at t0, took 3 ms, and its
        // flip completed 4 ms after the previous one. The next frame
        // waits until a refresh after this one started.
        assert_eq!(
            pace_early_flip(Some(t0 - ms(1)), t0 + ms(3), Some(t0), refresh, false),
            (true, Some(t0 + refresh))
        );
        // Found once, the cap stays although paced flips are no longer early.
        assert_eq!(
            pace_early_flip(Some(t0 - refresh), t0 + ms(3), Some(t0), refresh, true),
            (true, Some(t0 + refresh))
        );
        // vblank-paced flips (a refresh apart, or one skipped vblank
        // more) are never capped: real displays and vkms keep their pace.
        for interval in [refresh, refresh * 2, refresh * 3 / 4] {
            assert_eq!(
                pace_early_flip(
                    Some(t0),
                    t0 + interval,
                    Some(t0 + interval - ms(5)),
                    refresh,
                    false
                ),
                (false, None),
                "{interval:?}"
            );
        }
        // The first flip after a pause has nothing to compare with.
        assert_eq!(
            pace_early_flip(None, t0, Some(t0), refresh, false),
            (false, None)
        );
        // A render that already took a refresh or longer is not delayed.
        assert_eq!(
            pace_early_flip(
                Some(t0),
                t0 + ms(2),
                Some(t0 + ms(2) - refresh),
                refresh,
                true
            ),
            (true, None)
        );
    }

    #[test]
    fn a_device_that_flips_at_once_renders_at_most_the_refresh_rate() {
        // Simulate one second of continuous motion on an instant-flip
        // device with a 4 ms render: unpaced it would draw 250 frames.
        use std::time::Instant;
        let refresh = DEFAULT_REFRESH;
        let render = Duration::from_millis(4);
        let start = Instant::now();
        let (mut now, mut previous, mut frames, mut at_once) = (start, None, 0, false);
        while now < start + Duration::from_secs(1) {
            let started = now;
            now += render; // the flip completes as soon as it is queued
            frames += 1;
            let due;
            (at_once, due) = pace_early_flip(previous, now, Some(started), refresh, at_once);
            previous = Some(now);
            if let Some(due) = due {
                now = due;
            }
        }
        assert!((59..=61).contains(&frames), "{frames} frames in a second");
    }

    #[test]
    fn high_refresh_vblank_interval_ignores_userspace_dispatch_jitter() {
        use std::time::Instant;
        // 120 Hz: 8.333 ms refresh, 3/4 threshold is 6.25 ms.
        let refresh = Duration::from_nanos(1_000_000_000_000 / 120_000);
        let t0 = Instant::now();
        // Kernel vblank interval is a full 120 Hz refresh even if userspace
        // dispatched the previous flip late and the next flip on time.
        assert_eq!(
            pace_early_flip_interval(Some(refresh), t0 + refresh, Some(t0), refresh, false),
            (false, None)
        );
        // Without a kernel timestamp or on an instant-flip device, < 3/4
        // refresh still detects instant flips and caps at the refresh rate.
        assert_eq!(
            pace_early_flip_interval(
                Some(Duration::from_millis(2)),
                t0 + Duration::from_millis(2),
                Some(t0),
                refresh,
                false
            ),
            (true, Some(t0 + refresh))
        );
    }

    use super::*;
    use smithay::output::{Mode, PhysicalProperties, Subpixel};
    use wp_presentation_feedback::Kind;

    fn output(mode: Option<(i32, i32, i32)>) -> Output {
        let output = Output::new(
            "test".into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Tuna Desktop".into(),
                model: "Test".into(),
            },
        );
        if let Some((w, h, refresh)) = mode {
            output.change_current_state(
                Some(Mode {
                    size: (w, h).into(),
                    refresh,
                }),
                None,
                None,
                None,
            );
        }
        output
    }

    #[test]
    fn refresh_interval_follows_the_mode_in_millihertz() {
        assert_eq!(
            refresh_of(&output(Some((1920, 1080, 60_000)))),
            Duration::from_nanos(16_666_666)
        );
        assert_eq!(
            refresh_of(&output(Some((1920, 1080, 144_000)))),
            Duration::from_nanos(6_944_444)
        );
        // 59.94 Hz (NTSC) is not rounded to 60.
        assert_eq!(
            refresh_of(&output(Some((1920, 1080, 59_940)))),
            Duration::from_nanos(16_683_350)
        );
    }

    #[test]
    fn a_missing_or_zero_refresh_falls_back_to_60_hz() {
        // Zero would divide by zero; negative (bogus EDID / virtual
        // output) would wrap into a huge interval that stalls commit
        // timers and paces clients at once per many seconds.
        assert_eq!(refresh_of(&output(None)), DEFAULT_REFRESH);
        assert_eq!(refresh_of(&output(Some((800, 600, 0)))), DEFAULT_REFRESH);
        assert_eq!(
            refresh_of(&output(Some((800, 600, -60_000)))),
            DEFAULT_REFRESH
        );
    }

    #[test]
    fn a_kernel_vblank_time_is_reported_as_the_hardware_clock() {
        let now = Time::<Monotonic>::from(Duration::from_secs(500));
        let vblank = Duration::new(499, 999_000_000);
        let (time, flags) = flip_presentation(Some(vblank), now, false);
        assert_eq!(Duration::from(time), vblank, "the kernel's time, not ours");
        assert_eq!(flags, Kind::Vsync | Kind::HwClock | Kind::HwCompletion);
    }

    #[test]
    fn an_async_flip_claims_neither_vsync_nor_the_vblanks_time() {
        let now = Time::<Monotonic>::from(Duration::from_secs(500));
        for vblank in [Some(Duration::new(499, 999_000_000)), None] {
            let (time, flags) = flip_presentation(vblank, now, true);
            assert_eq!(Duration::from(time), Duration::from_secs(500));
            assert_eq!(flags, Kind::HwCompletion);
        }
    }

    #[test]
    fn without_a_monotonic_vblank_time_no_hardware_clock_is_claimed() {
        let now = Time::<Monotonic>::from(Duration::from_secs(500));
        let (time, flags) = flip_presentation(None, now, false);
        assert_eq!(Duration::from(time), Duration::from_secs(500));
        assert!(!flags.contains(Kind::HwClock));
        assert_eq!(flags, Kind::Vsync | Kind::HwCompletion);
    }
}
