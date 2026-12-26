//! The bookkeeping of managed X11 windows: which model id each has, the
//! frame it was last laid out with, the maps waiting for a frame, and the
//! `WM_STATE` last sent.
//!
//! [`X11Windows`] knows nothing of the model, focus, the seat or
//! [`State`](crate::State). [`WindowManager`](super::WindowManager) maps,
//! configures and unmaps the windows and records the outcome here.
//! Override-redirect windows are never managed: see
//! [`unmanaged`](super::unmanaged).

use std::{collections::HashMap, sync::Arc, time::Instant};

use smithay::xwayland::X11Surface;
use zbus::fdo::ConnectionCredentials;

use super::x11_identity::{pinned_client, X11Identity};
use crate::xwayland::X11Frame;

/// The managed X11 windows, and those waiting to become managed.
#[derive(Debug, Default)]
pub(super) struct X11Windows {
    /// X11 window id → model id, for the X11 ingest path. A unified
    /// `Window` mints a fresh id on every construction, so ingest
    /// keeps keying on the underlying surfaces while every managed
    /// entry holds the one unified handle.
    index: HashMap<u32, u64>,
    /// The frame each X11 window was last laid out with, by model id: a
    /// frame adopted or lost afterwards resizes a floating window around
    /// its client instead of squeezing the client into the old rectangle.
    frames: HashMap<u64, X11Frame>,
    /// X11 windows whose map waits for their frame (Mutter shows a
    /// decorated window only once its frame exists), each with the
    /// instant the wait gives up and the window maps bare.
    awaiting_frame: Vec<(X11Surface, Instant)>,
    /// Whether a frames client runs: without one no map waits.
    frames_client: bool,
    /// The `WM_STATE` last sent to each X11 window: true is IconicState
    /// with `_NET_WM_STATE_HIDDEN` (hidden by minimize, or on a workspace
    /// that is not showing), false is NormalState. A window absent here has not been told yet.
    iconic: HashMap<u64, bool>,
    /// The pinned client process of each X11 window that has one, by
    /// model id.
    identities: HashMap<u64, X11Identity>,
    /// The pinned client process of each mapped override-redirect window
    /// that has one, by X11 window id.
    unmanaged: HashMap<u32, Arc<ConnectionCredentials>>,
    /// The running Xwayland's PID.
    server_pid: Option<u32>,
}

impl X11Windows {
    /// Manage X11 window `xid` as model id `id`.
    pub(super) fn insert(&mut self, xid: u32, id: u64) {
        self.index.insert(xid, id);
    }

    /// The model id of managed X11 window `xid`.
    pub(super) fn id_of(&self, xid: u32) -> Option<u64> {
        self.index.get(&xid).copied()
    }

    /// Whether X11 window `xid` is managed.
    pub(super) fn contains(&self, xid: u32) -> bool {
        self.index.contains_key(&xid)
    }

    /// Whether a managed X11 window has model id `id`.
    pub(super) fn has_id(&self, id: u64) -> bool {
        self.ids().any(|known| known == id)
    }

    /// The model ids of the managed X11 windows.
    pub(super) fn ids(&self) -> impl Iterator<Item = u64> + '_ {
        self.index.values().copied()
    }

    /// Each managed X11 window id with its model id.
    pub(super) fn iter(&self) -> impl Iterator<Item = (u32, u64)> + '_ {
        self.index.iter().map(|(xid, id)| (*xid, *id))
    }

    /// Whether no X11 window is managed.
    pub(super) fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    /// Drop everything recorded for an unmapped window.
    pub(super) fn forget(&mut self, xid: u32, id: u64) {
        self.index.remove(&xid);
        self.frames.remove(&id);
        self.iconic.remove(&id);
        self.identities.remove(&id);
    }

    /// Set the running Xwayland's PID.
    pub(super) fn set_server_pid(&mut self, pid: Option<u32>) {
        self.server_pid = pid;
    }

    /// Pin the client process of `id`, which is being mapped.
    pub(super) fn identify(&mut self, id: u64, surface: &X11Surface) {
        if let Some(identity) = X11Identity::of(surface, self.server_pid) {
            self.identities.insert(id, identity);
        }
    }

    /// The sandboxed app `id` belongs to, while its process lives.
    pub(super) fn sandboxed_app_id(&self, id: u64) -> Option<String> {
        self.identities.get(&id)?.sandboxed_app_id()
    }

    /// The PID `id`'s identity pins, while that process lives.
    pub(super) fn pinned_pid(&self, id: u64) -> Option<u32> {
        self.identities.get(&id)?.pinned_pid()
    }

    /// Pin the client process of override-redirect window `surface`,
    /// which is being mapped. Two XRes round trips, so once per map only.
    pub(super) fn identify_unmanaged(&mut self, surface: &X11Surface) {
        let xid = surface.window_id();
        match pinned_client(surface, self.server_pid) {
            Some(credentials) => self.unmanaged.insert(xid, credentials),
            None => self.unmanaged.remove(&xid),
        };
    }

    /// Drop the client pinned for override-redirect window `xid`.
    pub(super) fn forget_unmanaged(&mut self, xid: u32) {
        self.unmanaged.remove(&xid);
    }

    /// Drop the clients pinned for every override-redirect window.
    pub(super) fn clear_unmanaged(&mut self) {
        self.unmanaged.clear();
    }

    /// The pinned PID of override-redirect window `xid`, while it lives.
    pub(super) fn unmanaged_pid(&self, xid: u32) -> Option<u32> {
        crate::capture_security::pinned_process_id(self.unmanaged.get(&xid)?)
    }

    /// Whether `id` has a pinned client process.
    pub(super) fn has_identity(&self, id: u64) -> bool {
        self.identities.contains_key(&id)
    }

    /// Record the frame `id` is laid out with, and return the one before
    /// it (no frame when none was recorded).
    pub(super) fn record_frame(&mut self, id: u64, frame: X11Frame) -> X11Frame {
        self.frames.insert(id, frame).unwrap_or_default()
    }

    /// Set whether a frames client runs.
    pub(super) fn set_frames_client(&mut self, running: bool) {
        self.frames_client = running;
    }

    /// Whether a window's map waits for its frame: it wants one, has none
    /// yet, and a frames client runs to supply it.
    pub(super) fn map_must_wait(&self, wants_frame: bool, framed: bool) -> bool {
        wants_frame && self.frames_client && !framed
    }

    /// Hold `surface`'s map until its frame arrives, at most to `deadline`.
    pub(super) fn queue_map(&mut self, surface: X11Surface, deadline: Instant) {
        self.awaiting_frame.push((surface, deadline));
    }

    /// Whether X11 window `xid`'s map waits for its frame.
    pub(super) fn is_waiting(&self, xid: u32) -> bool {
        self.awaiting_frame
            .iter()
            .any(|(waiting, _)| waiting.window_id() == xid)
    }

    /// Drop X11 window `xid`'s waiting map: the window went away.
    pub(super) fn drop_waiting(&mut self, xid: u32) {
        self.awaiting_frame
            .retain(|(waiting, _)| waiting.window_id() != xid);
    }

    /// When the longest-waiting window stops waiting for its frame.
    pub(super) fn earliest_deadline(&self) -> Option<Instant> {
        self.awaiting_frame
            .iter()
            .map(|(_, deadline)| *deadline)
            .min()
    }

    /// Take the windows whose wait is over at `now`, in the order they
    /// were queued; the others keep waiting.
    pub(super) fn take_ready(&mut self, now: Instant) -> Vec<X11Surface> {
        let client = self.frames_client;
        let (ready, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.awaiting_frame)
            .into_iter()
            .partition(|(surface, deadline)| {
                wait_is_over(surface.is_framed(), surface.alive(), client, now, *deadline)
            });
        self.awaiting_frame = waiting;
        ready.into_iter().map(|(surface, _)| surface).collect()
    }

    /// Drop the waiting maps and recorded frames (the X server is gone).
    pub(super) fn clear_waiting_and_frames(&mut self) {
        self.awaiting_frame.clear();
        self.frames.clear();
    }

    /// Whether `iconic` differs from the `WM_STATE` last sent to `id`, or
    /// none was sent yet.
    pub(super) fn iconic_changed(&self, id: u64, iconic: bool) -> bool {
        self.iconic.get(&id) != Some(&iconic)
    }

    /// Record the `WM_STATE` sent to `id`.
    pub(super) fn record_iconic(&mut self, id: u64, iconic: bool) {
        self.iconic.insert(id, iconic);
    }

    /// Whether `id` was sent a `WM_STATE`.
    pub(super) fn has_iconic(&self, id: u64) -> bool {
        self.iconic.contains_key(&id)
    }
}

/// Whether a map stops waiting for its frame: the frame arrived, the
/// window died, no frames client can supply one, or the deadline passed.
fn wait_is_over(
    framed: bool,
    alive: bool,
    frames_client: bool,
    now: Instant,
    deadline: Instant,
) -> bool {
    framed || !alive || !frames_client || now >= deadline
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn framed() -> X11Frame {
        X11Frame {
            framed: true,
            ..X11Frame::default()
        }
    }

    #[test]
    fn index_maps_an_x11_window_to_its_model_id_until_forgotten() {
        let mut x11 = X11Windows::default();
        assert!(x11.is_empty());
        assert_eq!(x11.id_of(7), None);

        x11.insert(7, 1);
        x11.insert(8, 2);
        assert!(!x11.is_empty());
        assert!(x11.contains(7) && !x11.contains(9));
        assert_eq!((x11.id_of(7), x11.id_of(8)), (Some(1), Some(2)));
        assert!(x11.has_id(2) && !x11.has_id(8));
        let mut ids: Vec<_> = x11.ids().collect();
        ids.sort_unstable();
        assert_eq!(ids, [1, 2]);
        let mut pairs: Vec<_> = x11.iter().collect();
        pairs.sort_unstable();
        assert_eq!(pairs, [(7, 1), (8, 2)]);

        x11.forget(7, 1);
        assert_eq!((x11.id_of(7), x11.id_of(8)), (None, Some(2)));
        assert!(!x11.has_id(1));
    }

    #[test]
    fn forget_drops_the_sandbox_identity_and_its_descriptor() {
        let client = crate::windows::x11_identity::tests::Client::start();
        let mut x11 = X11Windows::default();
        for (xid, id) in [(7, 1), (8, 2)] {
            x11.insert(xid, id);
            let app = format!("org.example.App{id}");
            x11.identities
                .insert(id, X11Identity::discovered(client.pid(), &app));
        }
        assert_eq!(x11.sandboxed_app_id(1).as_deref(), Some("org.example.App1"));
        assert_eq!(x11.sandboxed_app_id(3), None);

        x11.forget(7, 1);
        assert!(!x11.has_identity(1));
        assert_eq!(x11.sandboxed_app_id(1), None);
        assert_eq!(x11.sandboxed_app_id(2).as_deref(), Some("org.example.App2"));
    }

    #[test]
    fn forget_drops_the_index_frame_and_iconic_entries_together() {
        let mut x11 = X11Windows::default();
        for (xid, id) in [(7, 1), (8, 2)] {
            x11.insert(xid, id);
            x11.record_frame(id, framed());
            x11.record_iconic(id, true);
        }

        x11.forget(7, 1);
        assert!(!x11.contains(7));
        assert!(!x11.has_iconic(1));
        assert_eq!(x11.record_frame(1, framed()), X11Frame::default());

        // The other window keeps all three.
        assert!(x11.contains(8));
        assert!(x11.has_iconic(2));
        assert_eq!(x11.record_frame(2, X11Frame::default()), framed());
    }

    #[test]
    fn record_frame_returns_the_default_first_and_the_previous_frame_after() {
        let mut x11 = X11Windows::default();
        assert_eq!(x11.record_frame(1, framed()), X11Frame::default());
        assert_eq!(x11.record_frame(1, X11Frame::default()), framed());
        assert_eq!(x11.record_frame(1, framed()), X11Frame::default());
    }

    #[test]
    fn clearing_waiting_maps_and_frames_keeps_the_index_and_iconic_state() {
        let mut x11 = X11Windows::default();
        x11.insert(7, 1);
        x11.record_frame(1, framed());
        x11.record_iconic(1, false);

        x11.clear_waiting_and_frames();
        assert_eq!(x11.record_frame(1, framed()), X11Frame::default());
        assert!(x11.contains(7));
        assert!(x11.has_iconic(1));
    }

    #[test]
    fn iconic_changes_only_when_it_differs_or_was_never_sent() {
        let mut x11 = X11Windows::default();
        assert!(!x11.has_iconic(1));
        assert!(x11.iconic_changed(1, false));
        assert!(x11.iconic_changed(1, true));

        x11.record_iconic(1, false);
        assert!(x11.has_iconic(1));
        assert!(!x11.iconic_changed(1, false));
        assert!(x11.iconic_changed(1, true));
        assert!(x11.iconic_changed(2, false));
    }

    #[test]
    fn a_map_waits_only_for_a_missing_frame_a_client_can_supply() {
        let mut x11 = X11Windows::default();
        assert!(!x11.map_must_wait(true, false), "no frames client");
        x11.set_frames_client(true);
        assert!(x11.map_must_wait(true, false));
        assert!(!x11.map_must_wait(false, false), "wants no frame");
        assert!(!x11.map_must_wait(true, true), "already framed");
        x11.set_frames_client(false);
        assert!(!x11.map_must_wait(true, false));
    }

    #[test]
    fn nothing_waits_by_default() {
        let mut x11 = X11Windows::default();
        assert!(!x11.is_waiting(7));
        assert_eq!(x11.earliest_deadline(), None);
        assert!(x11.take_ready(Instant::now()).is_empty());
    }

    #[test]
    fn a_waiting_map_is_ready_for_each_of_its_four_reasons() {
        let now = Instant::now();
        let later = now + Duration::from_millis(1);
        // (framed, alive, frames client, now, deadline)
        assert!(!wait_is_over(false, true, true, now, later), "still waits");
        assert!(wait_is_over(true, true, true, now, later), "framed");
        assert!(wait_is_over(false, false, true, now, later), "dead");
        assert!(wait_is_over(false, true, false, now, later), "no client");
        assert!(wait_is_over(false, true, true, now, now), "at deadline");
        assert!(wait_is_over(false, true, true, later, now), "past deadline");
    }
}
