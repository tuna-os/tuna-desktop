//! Mosaic mode (experiment, off by default): `org.tuna.shell.mosaic
//! enabled` arranges the active workspace's floating windows with
//! [`crate::mosaic_layout`] whenever the set of windows, their sizes, the
//! workspace, the work area or the overflow policy changes. See
//! `docs/experimental-modes.md`.
//!
//! - Windows open at the size they chose. When they do not all fit,
//!   Mosaic shrinks them together toward their minimum (the client's,
//!   at least [`MIN_TILE`]) before any overflows, and lets them grow back
//!   when room frees up (#1720). Fixed-size windows are never resized. A
//!   size the client or the user picks (one Mosaic did not ask for)
//!   becomes the window's own size and re-lays out.
//! - Maximized, tiled and fullscreen windows, minimized windows and
//!   transient windows (dialogs with a parent) stay out of the
//!   arrangement; transients keep floating over their parent, moving
//!   with it when Mosaic moves it.
//! - While a maximized or fullscreen window covers the active
//!   workspace's work area, Mosaic freezes the arrangement behind it and
//!   applies it once when that window is restored: if the arrangement is
//!   the same as before, nothing moves (#1722).
//! - Under `org.tuna.shell.mosaic overflow = 'transient'` (default), an
//!   overflowing window floats centred over the work area while focused
//!   (only one transient in the foreground at a time); any other
//!   overflowing windows scale down to ~256 px and sit along the bottom
//!   edge in open order, coming forward on click (#1722).
//! - Under `org.tuna.shell.mosaic overflow = 'new-workspace'`, an
//!   overflowing window moves to its own new workspace, and a lone
//!   window that still does not fit is maximized (#1722).
//! - While the user moves or resizes a window Mosaic waits; when the
//!   grab ends it arranges again, so a dragged window drops back into
//!   its place (drag to rearrange is a later slice).
//! - Scroll mode wins: while the strip is on Mosaic does nothing.
//! - One work area, the primary output's, as scroll mode's one strip.
//!   Windows on the other outputs are left alone.

use std::collections::{HashMap, HashSet};

use smithay::utils::{IsAlive, Logical, Rectangle, Size};
use smithay::wayland::seat::WaylandFocus;

use super::{committed_size, SessionMode, WindowLayout, WindowManager};
use crate::mosaic_layout::{self, Rect, Tile};
use crate::state::WindowUpdate;
use crate::State;

/// The smallest size Mosaic shrinks a window to, whatever smaller
/// minimum its client allows: GNOME's HIG treats 360 px as the narrowest
/// useful window width.
pub const MIN_TILE: (i32, i32) = (360, 240);

/// How Mosaic handles overflowing windows (`org.tuna.shell.mosaic overflow`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MosaicOverflow {
    /// 2026-12 mockup: focused transient floats in front; others stash
    /// scaled along the bottom edge.
    #[default]
    Transient,
    /// 2023 design post: move overflowing windows to new workspaces, and
    /// maximize a lone window that does not fit.
    NewWorkspace,
}

impl MosaicOverflow {
    /// Parse a GSettings enum nick (`transient` or `new-workspace`).
    pub fn from_nick(nick: &str) -> Self {
        match nick {
            "new-workspace" => Self::NewWorkspace,
            _ => Self::Transient,
        }
    }

    /// GSettings enum nick.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Transient => "transient",
            Self::NewWorkspace => "new-workspace",
        }
    }
}

/// Mosaic's state inside the window manager.
#[derive(Debug, Default)]
pub(super) struct Mosaic {
    /// `org.tuna.shell.mosaic enabled`.
    enabled: bool,
    /// `org.tuna.shell.mosaic overflow`.
    overflow: MosaicOverflow,
    /// Every window that has taken part, oldest first: the layout order.
    order: Vec<u64>,
    /// The inputs of the arrangement last applied.
    applied: Option<Inputs>,
    /// What that arrangement was, for the state snapshot.
    last: Option<Applied>,
    /// An interactive move or resize held a refresh back: arrange again
    /// once it ends.
    held: bool,
    /// A maximized or fullscreen window covers the work area: hold the
    /// layout until it is restored.
    frozen: bool,
    /// The one transient window currently in the foreground (focused).
    foreground: Option<u64>,
    /// Stashed overflowing windows in open order with their bottom-edge
    /// thumbnail rectangles.
    stash: Vec<(u64, Rect)>,
    /// Windows currently overflowing that have already received their
    /// initial centred placement (so user drags stay put).
    known_overflow: HashSet<u64>,
    /// Committed size last seen while a window was in a non-floating
    /// layout, ignored on restore until the client commits its restored size.
    non_floating_commit: HashMap<u64, (i32, i32)>,
    /// Lone oversized windows already maximized once under `NewWorkspace`
    /// so a manual unmaximize sticks.
    unmaximized_lone: HashSet<u64>,
    /// Each window's own size: what it committed without Mosaic asking.
    own: HashMap<u64, (i32, i32)>,
    /// The sizes Mosaic asked each window for that it may still commit,
    /// oldest first, the last the current request; empty once the window
    /// is back at its own size or something else chose its size.
    requested: HashMap<u64, Vec<(i32, i32)>>,
}

/// How far a committed size may be from one Mosaic asked for and still
/// be its answer: clients round (GTK's CSD by a pixel or two).
const SIZE_SLACK: i32 = 4;

/// Outstanding requests kept per window.
const MAX_ASKS: usize = 8;

fn near(a: (i32, i32), b: (i32, i32)) -> bool {
    (a.0 - b.0).abs() <= SIZE_SLACK && (a.1 - b.1).abs() <= SIZE_SLACK
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Inputs {
    workspace: u32,
    work: Rect,
    tiles: Vec<Tile>,
    overflow: MosaicOverflow,
}

#[derive(Debug, Clone)]
struct Applied {
    work: Rect,
    tiled: Vec<u64>,
    overflow: Vec<u64>,
    shrink: u32,
}

impl WindowManager {
    /// Turn Mosaic on or off. On, the next refresh arranges the active
    /// workspace; off, every window stays where Mosaic put it, floating.
    pub fn set_mosaic(&mut self, enabled: bool) {
        if self.mosaic.enabled == enabled {
            return;
        }
        self.mosaic.enabled = enabled;
        self.mosaic.applied = None;
        self.mosaic.last = None;
        self.mosaic.frozen = false;
        self.mosaic.foreground = None;
        self.mosaic.stash.clear();
        self.mosaic.known_overflow.clear();
        self.mosaic.non_floating_commit.clear();
        self.mosaic.unmaximized_lone.clear();
        if !enabled {
            self.mosaic_restore_sizes();
        }
        self.pointer_scene_dirty.set(true);
        eprintln!(
            "tuna-compositor: mosaic {}",
            if enabled { "enabled" } else { "disabled" }
        );
    }

    /// Set how Mosaic handles overflowing windows (`org.tuna.shell.mosaic overflow`).
    pub fn set_mosaic_overflow(&mut self, overflow: MosaicOverflow) {
        if self.mosaic.overflow == overflow {
            return;
        }
        self.mosaic.overflow = overflow;
        self.mosaic.applied = None;
        self.mosaic.foreground = None;
        self.mosaic.stash.clear();
        self.mosaic.unmaximized_lone.clear();
        self.pointer_scene_dirty.set(true);
        eprintln!("tuna-compositor: mosaic overflow={}", overflow.as_str());
    }

    /// Current Mosaic overflow policy.
    pub fn mosaic_overflow(&self) -> MosaicOverflow {
        self.mosaic.overflow
    }

    /// Whether `org.tuna.shell.mosaic enabled` is on.
    pub fn mosaic_enabled(&self) -> bool {
        self.mosaic.enabled
    }

    /// Whether Mosaic is arranging windows now (on, and not in scroll mode).
    pub(super) fn mosaic_active(&self) -> bool {
        self.mosaic.enabled && self.mode != SessionMode::Scroll
    }

    /// Whether the layout is held while a maximized or fullscreen window
    /// covers the work area.
    pub(super) fn mosaic_frozen(&self) -> bool {
        self.mosaic.frozen
    }

    /// The bottom-edge thumbnail rectangle for a stashed overflowing window,
    /// or `None` when not currently stashed.
    pub(crate) fn mosaic_stash_rect(&self, id: u64) -> Option<Rect> {
        if !self.mosaic_active() || self.mosaic.frozen {
            return None;
        }
        self.mosaic
            .stash
            .iter()
            .find(|(sid, _)| *sid == id)
            .map(|(_, rect)| *rect)
    }

    /// Whether `id` is currently stashed as a bottom-edge thumbnail.
    pub(super) fn is_mosaic_stashed(&self, id: u64) -> bool {
        self.mosaic_stash_rect(id).is_some()
    }

    /// Whether any strict transient ancestor of `id` is currently stashed.
    pub(super) fn mosaic_ancestor_stashed(&self, id: u64) -> bool {
        if !self.mosaic_active() || self.mosaic.frozen || self.mosaic.stash.is_empty() {
            return false;
        }
        let root = self.mosaic_root(id);
        root != id && self.is_mosaic_stashed(root)
    }

    /// Root window of `id`, walking transient parents (bounded).
    fn mosaic_root(&self, id: u64) -> u64 {
        let mut current = id;
        for _ in 0..8 {
            let Some(parent) = self.transient_parent(current) else {
                break;
            };
            current = parent;
        }
        current
    }

    /// Stacking rank in Mosaic mode when not frozen behind a covering
    /// maximized/fullscreen window: tiled windows below the foreground
    /// transient, stashed thumbnails above them so they stay clickable,
    /// and `above` windows on top.
    pub(super) fn mosaic_presentation_rank(&self, id: u64) -> (u8, usize) {
        if self.mosaic.frozen {
            return (0, 0);
        }
        if self.windows.get(&id).is_some_and(|w| w.above) {
            return (3, 0);
        }
        if let Some(pos) = self.mosaic.stash.iter().position(|(sid, _)| *sid == id) {
            return (2, pos);
        }
        if self.mosaic.foreground == Some(self.mosaic_root(id)) {
            return (1, 0);
        }
        (0, 0)
    }

    /// The last arrangement, for `TUNA_COMPOSITOR_STATE`.
    pub fn mosaic_summary(&self) -> serde_json::Value {
        let last = self.mosaic.last.as_ref();
        serde_json::json!({
            "enabled": self.mosaic.enabled,
            "active": self.mosaic_active(),
            "overflow_policy": self.mosaic.overflow.as_str(),
            "frozen": self.mosaic.frozen,
            "work_area": last.map(|l| [l.work.x, l.work.y, l.work.w, l.work.h]),
            "tiled": last.map(|l| l.tiled.clone()).unwrap_or_default(),
            "overflow": last.map(|l| l.overflow.clone()).unwrap_or_default(),
            "foreground_transient": self.mosaic.foreground,
            "stash": self
                .mosaic
                .stash
                .iter()
                .map(|(id, r)| serde_json::json!({
                    "id": id,
                    "rect": [r.x, r.y, r.w, r.h],
                }))
                .collect::<Vec<_>>(),
            "shrink": last.map_or(mosaic_layout::NATURAL, |l| l.shrink),
            "own_sizes": self
                .mosaic
                .own
                .iter()
                .map(|(id, (w, h))| (id.to_string(), serde_json::json!([w, h])))
                .collect::<serde_json::Map<_, _>>(),
        })
    }

    /// Whether `id` lies on `workspace` (or all workspaces) and on `primary`.
    fn mosaic_on_workspace_and_primary(
        &self,
        id: u64,
        workspace: u32,
        primary: Option<&str>,
        outputs: &[(String, Rectangle<i32, Logical>)],
    ) -> bool {
        let Some(window) = self.windows.get(&id) else {
            return false;
        };
        let on_primary = primary.is_none()
            || Self::output_of(window.geometry, outputs)
                .is_some_and(|(name, _)| Some(name.as_str()) == primary);
        let on_workspace = self
            .model
            .window(id)
            .is_some_and(|entry| entry.workspace == workspace || entry.on_all_workspaces);
        on_workspace
            && on_primary
            && !window.unplaced
            && !window.minimized
            && window.surface.alive()
    }

    /// Whether `id` takes part in the arrangement of `workspace` on the
    /// output named `primary` (the window lies mostly on it).
    fn mosaic_member(
        &self,
        id: u64,
        workspace: u32,
        primary: Option<&str>,
        outputs: &[(String, Rectangle<i32, Logical>)],
    ) -> bool {
        self.mosaic_on_workspace_and_primary(id, workspace, primary, outputs)
            && self
                .windows
                .get(&id)
                .is_some_and(|w| w.layout == WindowLayout::Floating)
            && self.transient_parent(id).is_none()
    }

    /// Whether a visible maximized or fullscreen window currently covers
    /// the primary output's work area on `workspace`.
    fn mosaic_covered(
        &self,
        workspace: u32,
        primary: Option<&str>,
        outputs: &[(String, Rectangle<i32, Logical>)],
    ) -> bool {
        self.windows.iter().any(|(&id, window)| {
            matches!(
                window.layout,
                WindowLayout::Maximized | WindowLayout::Fullscreen
            ) && self.mosaic_on_workspace_and_primary(id, workspace, primary, outputs)
        })
    }

    /// The size a member wants: what it last committed, else its geometry.
    fn mosaic_size(&self, id: u64) -> Option<Size<i32, Logical>> {
        let window = self.windows.get(&id)?;
        let size = window
            .surface
            .wl_surface()
            .and_then(|surface| committed_size(surface.as_ref()))
            .filter(|size| size.w > 0 && size.h > 0)
            .unwrap_or(window.geometry.size);
        (size.w > 0 && size.h > 0).then_some(size)
    }

    /// Follow `id`'s own size: a committed size Mosaic did not ask for
    /// is the window's choice (or the user's). A commit answering one of
    /// Mosaic's requests (even an older one, overtaken by a newer layout
    /// before the client answered) leaves the own size alone.
    fn mosaic_track_own(&mut self, id: u64, committed: Size<i32, Logical>) {
        let committed = (committed.w, committed.h);
        let own = *self.mosaic.own.entry(id).or_insert(committed);
        let asks = self.mosaic.requested.get(&id).cloned().unwrap_or_default();
        let Some(&last) = asks.last() else {
            self.mosaic.own.insert(id, committed);
            return;
        };
        if near(committed, last) {
            // The current request took effect: older ones are moot, and
            // back at its own size there is nothing left to track.
            if near(last, own) {
                self.mosaic.requested.remove(&id);
            } else {
                self.mosaic.requested.insert(id, vec![last]);
            }
        } else if near(committed, own) || asks.iter().any(|ask| near(committed, *ask)) {
            // Not answered yet, or answering an older request.
        } else {
            // Something else chose this size.
            self.mosaic.requested.remove(&id);
            self.mosaic.own.insert(id, committed);
        }
    }

    /// The tile for member `id`: its own size, and how far it may shrink.
    fn mosaic_tile(&self, id: u64) -> Option<Tile> {
        let (w, h) = *self.mosaic.own.get(&id)?;
        let (min, max) = self.size_hints(id);
        // A fixed-size window: its client's minimum and maximum agree.
        if min.w > 0 && min.h > 0 && (min.w, min.h) == (max.w, max.h) {
            return Some(Tile::fixed(id, w, h));
        }
        Some(Tile::shrinkable(
            id,
            w,
            h,
            min.w.max(MIN_TILE.0),
            min.h.max(MIN_TILE.1),
        ))
    }

    /// Ask `id` for `size`, unless it has it or was already asked.
    fn mosaic_request_size(&mut self, id: u64, size: (i32, i32)) {
        let committed = self.mosaic_size(id).map(|s| (s.w, s.h));
        match self.mosaic.requested.get(&id).and_then(|asks| asks.last()) {
            Some(asked) if *asked == size => return,
            None if committed.is_some_and(|c| near(c, size)) => return,
            _ => {}
        }
        let focused = self.model.focused() == Some(id);
        let Some(window) = self.windows.get_mut(&id) else {
            return;
        };
        window.geometry.size = size.into();
        let asks = self.mosaic.requested.entry(id).or_default();
        asks.push(size);
        if asks.len() > MAX_ASKS {
            asks.remove(0);
        }
        self.configure(id, focused);
    }

    /// Give every window Mosaic shrank its own size back.
    fn mosaic_restore_sizes(&mut self) {
        let shrunk: Vec<(u64, (i32, i32))> = self
            .mosaic
            .requested
            .keys()
            .filter_map(|id| Some((*id, *self.mosaic.own.get(id)?)))
            .collect();
        for (id, own) in shrunk {
            if self
                .windows
                .get(&id)
                .is_some_and(|w| w.layout == WindowLayout::Floating)
            {
                self.mosaic_request_size(id, own);
            }
        }
    }

    /// The primary output's work area, in global coordinates.
    fn mosaic_work_area(state: &State) -> Rect {
        let primary = state
            .outputs
            .iter()
            .find(|entry| entry.primary)
            .map(|entry| Rectangle::new(entry.loc.into(), entry.size));
        let work = Self::placement_work_area(state, primary);
        Rect::new(work.loc.x, work.loc.y, work.size.w, work.size.h)
    }

    /// Move overflowing `id` (and its transient descendants) to a new
    /// workspace after `after`, or an empty fixed workspace. Returns the
    /// target workspace when moved.
    fn mosaic_move_to_new_workspace(
        &mut self,
        state: &mut State,
        id: u64,
        after: u32,
    ) -> Option<u32> {
        if self.on_all_workspaces(id) {
            return None;
        }
        let descendants: Vec<u64> = self
            .windows
            .keys()
            .copied()
            .filter(|&other| other != id && self.mosaic_root(other) == id)
            .collect();
        let target = if let Some(count) = self.model.fixed_workspace_count() {
            let empty = (0..count).find(|&ws| {
                !self
                    .model
                    .windows()
                    .any(|entry| !entry.on_all_workspaces && entry.workspace == ws)
            })?;
            if !self.move_to_workspace(state, id, empty) {
                return None;
            }
            empty
        } else {
            if !self.model.insert_workspace_and_move(id, after) {
                return None;
            }
            self.detach_strip_column(id);
            after
        };
        for child in descendants {
            self.model.update(
                child,
                WindowUpdate {
                    workspace: Some(target),
                    ..Default::default()
                },
            );
            self.detach_strip_column(child);
        }
        Some(target)
    }

    /// Apply `placed` window positions and sizes, and restore overflowing
    /// windows back to their own sizes when shrunk.
    fn mosaic_apply_placed(
        &mut self,
        placed: &[(u64, Rect)],
        overflow: &[u64],
        inputs: &Inputs,
        center_new_overflow: bool,
    ) {
        let work = inputs.work;
        let mut targets: Vec<(u64, (i32, i32))> = placed
            .iter()
            .map(|(id, rect)| (*id, (rect.x, rect.y)))
            .collect();
        if center_new_overflow {
            for id in overflow {
                if self.mosaic.known_overflow.contains(id) {
                    continue;
                }
                let Some(tile) = inputs.tiles.iter().find(|t| t.id == *id) else {
                    continue;
                };
                let x = work.x + (work.w - tile.w).max(0) / 2;
                let y = work.y + (work.h - tile.h).max(0) / 2;
                targets.push((*id, (x, y)));
                self.mosaic.known_overflow.insert(*id);
            }
        }
        let mut moved: HashMap<u64, (i32, i32)> = HashMap::new();
        for (id, (x, y)) in targets {
            if let Some(window) = self.windows.get_mut(&id) {
                let old = window.geometry.loc;
                if (old.x, old.y) != (x, y) {
                    moved.insert(id, (x - old.x, y - old.y));
                    window.geometry.loc = (x, y).into();
                }
            }
        }
        self.mosaic_carry_transients(&moved);
        for (id, rect) in placed {
            self.mosaic_request_size(*id, (rect.w, rect.h));
        }
        for id in overflow {
            if let Some(own) = self.mosaic.own.get(id).copied() {
                if self.mosaic.requested.contains_key(id) {
                    self.mosaic_request_size(*id, own);
                }
            }
        }
    }

    /// Update the foreground transient window and bottom-edge stash from
    /// the current overflowing windows and focus.
    fn mosaic_refresh_stash(&mut self, work: Rect) {
        if self.mosaic.overflow != MosaicOverflow::Transient {
            if self.mosaic.foreground.is_some() || !self.mosaic.stash.is_empty() {
                self.mosaic.foreground = None;
                self.mosaic.stash.clear();
                self.pointer_scene_dirty.set(true);
            }
            return;
        }
        let overflow = self
            .mosaic
            .last
            .as_ref()
            .map_or(&[][..], |last| last.overflow.as_slice());
        let focused_root = self.model.focused().map(|id| self.mosaic_root(id));
        let foreground = focused_root.filter(|id| overflow.contains(id));
        let stashed_inputs: Vec<(u64, i32, i32)> = overflow
            .iter()
            .copied()
            .filter(|id| Some(*id) != foreground)
            .filter_map(|id| {
                let (w, h) = self.mosaic.own.get(&id).copied().or_else(|| {
                    let g = self.windows.get(&id)?.geometry.size;
                    Some((g.w, g.h))
                })?;
                Some((id, w, h))
            })
            .collect();
        let stash = mosaic_layout::stash_rects(work, &stashed_inputs);
        if foreground != self.mosaic.foreground || stash != self.mosaic.stash {
            self.mosaic.foreground = foreground;
            self.mosaic.stash = stash;
            self.pointer_scene_dirty.set(true);
        }
    }

    /// Re-arrange the active workspace when its inputs changed (a window
    /// mapped, closed, was resized, (un)minimized or (un)maximized; the
    /// workspace, the work area or the overflow policy changed). Runs
    /// once per refresh.
    pub(super) fn refresh_mosaic(&mut self, state: &mut State) {
        if !self.mosaic_active() {
            self.mosaic.applied = None;
            self.mosaic.held = false;
            self.mosaic.frozen = false;
            self.mosaic.foreground = None;
            self.mosaic.stash.clear();
            self.mosaic.known_overflow.clear();
            self.mosaic.non_floating_commit.clear();
            self.mosaic.unmaximized_lone.clear();
            return;
        }
        // Never move windows under the user's pointer grab: a resize
        // re-commits sizes and would re-arrange on every step.
        if self.grab_active() {
            self.mosaic.held = true;
            return;
        }
        let live: Vec<u64> = {
            let mut ids: Vec<u64> = self.windows.keys().copied().collect();
            ids.sort_unstable();
            ids
        };
        self.mosaic
            .order
            .retain(|id| live.binary_search(id).is_ok());
        self.mosaic
            .own
            .retain(|id, _| live.binary_search(id).is_ok());
        self.mosaic
            .requested
            .retain(|id, _| live.binary_search(id).is_ok());
        self.mosaic
            .known_overflow
            .retain(|id| live.binary_search(id).is_ok());
        self.mosaic
            .non_floating_commit
            .retain(|id, _| live.binary_search(id).is_ok());
        self.mosaic
            .unmaximized_lone
            .retain(|id| live.binary_search(id).is_ok());
        for &id in &live {
            if self
                .windows
                .get(&id)
                .is_some_and(|w| w.layout != WindowLayout::Floating)
            {
                if let Some(size) = self.mosaic_size(id) {
                    self.mosaic.non_floating_commit.insert(id, (size.w, size.h));
                }
            }
        }
        // Up to two passes when `NewWorkspace` moves a focused overflowing
        // window to a new workspace so the destination settles in one tick.
        for _ in 0..2 {
            let workspace = self.model.active_workspace();
            let outputs = state.output_slices();
            let primary = state
                .outputs
                .iter()
                .find(|entry| entry.primary)
                .map(|entry| entry.name.clone());
            // Freeze while a maximized or fullscreen window covers the work area.
            if self.mosaic_covered(workspace, primary.as_deref(), &outputs) {
                if !self.mosaic.frozen {
                    self.mosaic.frozen = true;
                    self.pointer_scene_dirty.set(true);
                }
                return;
            }
            if std::mem::take(&mut self.mosaic.frozen) {
                self.pointer_scene_dirty.set(true);
            }
            if std::mem::take(&mut self.mosaic.held) {
                self.mosaic.applied = None;
            }
            let member = |manager: &Self, id: u64| {
                manager.mosaic_member(id, workspace, primary.as_deref(), &outputs)
            };
            for id in &live {
                if !self.mosaic.order.contains(id) && member(self, *id) {
                    self.mosaic.order.push(*id);
                }
            }
            let members: Vec<u64> = self
                .mosaic
                .order
                .iter()
                .copied()
                .filter(|id| member(self, *id))
                .collect();
            for id in &members {
                if let Some(committed) = self.mosaic_size(*id) {
                    let geo_size = self
                        .windows
                        .get(id)
                        .map(|w| (w.geometry.size.w, w.geometry.size.h));
                    let stale = self.mosaic.non_floating_commit.get(id).copied();
                    if let Some(stale) = stale {
                        if near((committed.w, committed.h), stale)
                            && geo_size.is_some_and(|g| !near((committed.w, committed.h), g))
                        {
                            if let Some(g) = geo_size {
                                self.mosaic.own.entry(*id).or_insert(g);
                            }
                            continue;
                        }
                        self.mosaic.non_floating_commit.remove(id);
                    }
                    self.mosaic_track_own(*id, committed);
                }
            }
            let tiles: Vec<Tile> = members
                .iter()
                .filter_map(|id| self.mosaic_tile(*id))
                .collect();
            let inputs = Inputs {
                workspace,
                work: Self::mosaic_work_area(state),
                tiles,
                overflow: self.mosaic.overflow,
            };
            if self.mosaic.applied.as_ref() == Some(&inputs) {
                self.mosaic_refresh_stash(inputs.work);
                return;
            }
            let arranged = mosaic_layout::layout(inputs.work, &inputs.tiles);
            if self.mosaic.overflow == MosaicOverflow::NewWorkspace && !arranged.overflow.is_empty()
            {
                if arranged.placed.is_empty() && arranged.overflow.len() == 1 {
                    let lone = arranged.overflow[0];
                    if !self.mosaic.unmaximized_lone.contains(&lone) {
                        self.mosaic.unmaximized_lone.insert(lone);
                        self.mosaic.known_overflow.remove(&lone);
                        self.mosaic.foreground = None;
                        self.mosaic.stash.clear();
                        self.mosaic.applied = None;
                        self.mosaic.frozen = true;
                        self.set_maximized(state, lone, true);
                        self.pointer_scene_dirty.set(true);
                        return;
                    }
                } else {
                    self.mosaic_apply_placed(&arranged.placed, &[], &inputs, false);
                    let focused = self.model.focused();
                    let focused_root = focused.map(|f| self.mosaic_root(f));
                    let mut follow: Option<(u32, Option<u64>)> = None;
                    let mut next_at = workspace + 1;
                    let mut moved_any = false;
                    let to_move = if arranged.placed.is_empty() {
                        &arranged.overflow[1..]
                    } else {
                        &arranged.overflow[..]
                    };
                    for &id in to_move {
                        if let Some(target) = self.mosaic_move_to_new_workspace(state, id, next_at)
                        {
                            moved_any = true;
                            self.mosaic.known_overflow.remove(&id);
                            if let Some(own) = self.mosaic.own.get(&id).copied() {
                                if self.mosaic.requested.contains_key(&id) {
                                    self.mosaic_request_size(id, own);
                                }
                            }
                            if focused_root == Some(id) {
                                follow = Some((target, focused));
                            }
                            next_at = target + 1;
                        }
                    }
                    if moved_any {
                        self.mosaic.applied = None;
                        self.mosaic.foreground = None;
                        self.mosaic.stash.clear();
                        self.pointer_scene_dirty.set(true);
                        if let Some((target_ws, focus_id)) = follow {
                            self.activate_workspace(target_ws);
                            if let Some(fid) = focus_id {
                                self.apply_focus(state, Some(fid));
                            }
                            continue;
                        }
                        if let Some(fid) = focused {
                            if self
                                .model
                                .window(fid)
                                .is_some_and(|e| e.workspace != workspace && !e.on_all_workspaces)
                            {
                                self.focus_topmost(state, workspace);
                            }
                        }
                        continue;
                    }
                }
            }
            self.mosaic
                .known_overflow
                .retain(|id| arranged.overflow.contains(id));
            self.mosaic_apply_placed(&arranged.placed, &arranged.overflow, &inputs, true);
            self.pointer_scene_dirty.set(true);
            eprintln!(
                "tuna-compositor: mosaic layout workspace={} tiled={} overflow={} shelves={:?} shrink={} policy={}",
                workspace,
                arranged.placed.len(),
                arranged.overflow.len(),
                arranged.shelves,
                arranged.shrink,
                self.mosaic.overflow.as_str(),
            );
            let work = inputs.work;
            self.mosaic.last = Some(Applied {
                work,
                tiled: arranged.placed.iter().map(|(id, _)| *id).collect(),
                overflow: arranged.overflow,
                shrink: arranged.shrink,
            });
            self.mosaic.applied = Some(inputs);
            self.mosaic_refresh_stash(work);
            return;
        }
    }

    /// Move every transient window (dialogs) by the delta Mosaic moved
    /// its nearest moved ancestor, so it stays over its parent.
    fn mosaic_carry_transients(&mut self, moved: &HashMap<u64, (i32, i32)>) {
        if moved.is_empty() {
            return;
        }
        let mut shifts = Vec::new();
        for &child in self.windows.keys() {
            if moved.contains_key(&child) {
                continue;
            }
            let mut current = child;
            // Bounded: a parent cycle a client builds cannot spin here.
            for _ in 0..8 {
                let Some(parent) = self.transient_parent(current) else {
                    break;
                };
                if let Some(delta) = moved.get(&parent) {
                    shifts.push((child, *delta));
                    break;
                }
                current = parent;
            }
        }
        for (child, (dx, dy)) in shifts {
            if let Some(window) = self.windows.get_mut(&child) {
                let loc = window.geometry.loc;
                window.geometry.loc = (loc.x + dx, loc.y + dy).into();
            }
        }
    }
}
