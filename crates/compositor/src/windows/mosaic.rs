//! Mosaic mode (experiment, off by default): `org.tuna.shell.mosaic
//! enabled` arranges the active workspace's floating windows with
//! [`crate::mosaic_layout`] whenever the set of windows, their sizes, the
//! workspace or the work area changes. See `docs/experimental-modes.md`.
//!
//! First slice, deliberately narrow, beside scroll mode rather than inside
//! it:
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
//! - A window that does not fit (the newest first) is "transient", as in
//!   the 2026-12 mockup (#1722). Only one is in front, centred over the
//!   work area: the focused one, else the one that was in front, else the
//!   newest. The others are drawn scaled down and stashed along the bottom
//!   edge in open order, in slots [`STASH_WIDTH`] wide. Focusing a stashed
//!   window brings it forward and stashes the previous one. A slot is
//!   presentation only ([`WindowManager::mosaic_stash`]): it decides where
//!   the window is drawn and takes input, never its geometry, which stays
//!   full size where the window opened (or where the user dragged it).
//! - While a maximized or fullscreen window covers the work area Mosaic
//!   holds the layout, and applies it once when that window is restored:
//!   an unchanged arrangement moves nothing.
//! - While the user moves or resizes a window Mosaic waits; when the
//!   grab ends it arranges again, so a dragged window drops back into
//!   its place (drag to rearrange is a later slice).
//! - Scroll mode wins: while the strip is on Mosaic does nothing.
//! - One work area, the primary output's, as scroll mode's one strip.
//!   Windows on the other outputs are left alone.

use std::collections::HashMap;

use smithay::utils::{IsAlive, Logical, Rectangle, Size};
use smithay::wayland::seat::WaylandFocus;

use super::{
    committed_size, xdg_toplevel, SessionMode, WindowLayout, WindowManager, WindowSurface,
    TILED_STATES,
};

/// The smallest size Mosaic shrinks a window to, whatever smaller
/// minimum its client allows: GNOME's HIG treats 360 px as the narrowest
/// useful window width.
pub const MIN_TILE: (i32, i32) = (360, 240);

/// The width of a stashed transient window's slot along the bottom edge.
pub const STASH_WIDTH: i32 = 256;

/// The gap between stashed slots, and between them and the work area.
const STASH_GAP: i32 = 8;
use crate::mosaic_layout::{self, Rect, Tile};
use crate::State;

/// Mosaic's state inside the window manager.
#[derive(Debug, Default)]
pub(super) struct Mosaic {
    /// `org.tuna.shell.mosaic enabled`.
    enabled: bool,
    /// Every window that has taken part, oldest first: the layout order.
    order: Vec<u64>,
    /// The inputs of the arrangement last applied.
    applied: Option<Inputs>,
    /// What that arrangement was, for the state snapshot.
    last: Option<Applied>,
    /// An interactive move or resize held a refresh back: arrange again
    /// once it ends.
    held: bool,
    /// A maximized or fullscreen window covers the frozen arrangement.
    covered: bool,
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

/// Whether the client's last commit answers a configure that maximized,
/// fullscreened or tiled it.
fn shows_managed_layout(window: &smithay::desktop::Window) -> bool {
    let WindowSurface::Wayland(toplevel) = window.underlying_surface() else {
        return false;
    };
    let states = toplevel.current_state().states;
    [
        xdg_toplevel::State::Maximized,
        xdg_toplevel::State::Fullscreen,
    ]
    .into_iter()
    .chain(TILED_STATES)
    .any(|state| states.contains(state))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Inputs {
    workspace: u32,
    work: Rect,
    tiles: Vec<Tile>,
    /// The focused window: it decides which transient is in front.
    focused: Option<u64>,
}

#[derive(Debug, Clone)]
struct Applied {
    work: Rect,
    tiled: Vec<u64>,
    overflow: Vec<u64>,
    shrink: u32,
    /// The transient window in front, if any overflows.
    front: Option<u64>,
    /// Stashed transients in open order: id, slot, scale in permille.
    stash: Vec<(u64, Rect, u32)>,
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
        self.mosaic.covered = false;
        // The stash slots are gone (or about to come): pick again.
        self.pointer_scene_dirty.set(true);
        if !enabled {
            self.mosaic_restore_sizes();
        }
        eprintln!(
            "tuna-compositor: mosaic {}",
            if enabled { "enabled" } else { "disabled" }
        );
    }

    /// Whether `org.tuna.shell.mosaic enabled` is on.
    pub fn mosaic_enabled(&self) -> bool {
        self.mosaic.enabled
    }

    /// The slot an overflowing window behind the front transient is drawn
    /// in and takes input in, and its scale, while Mosaic is arranging the
    /// active workspace and nothing covers it. The window's geometry is
    /// not the slot.
    pub fn mosaic_stash(&self, id: u64) -> Option<(Rectangle<i32, Logical>, f64)> {
        if !self.mosaic_active() || self.mosaic.covered {
            return None;
        }
        let (slot, scale) = self
            .mosaic
            .last
            .as_ref()?
            .stash
            .iter()
            .find_map(|(stashed, slot, scale)| (*stashed == id).then_some((*slot, *scale)))?;
        Some((
            Rectangle::new((slot.x, slot.y).into(), (slot.w, slot.h).into()),
            f64::from(scale) / 1000.0,
        ))
    }

    /// Whether Mosaic is arranging windows now (on, and not in scroll mode).
    fn mosaic_active(&self) -> bool {
        self.mosaic.enabled && self.mode != SessionMode::Scroll
    }

    /// The last arrangement, for `TUNA_COMPOSITOR_STATE`.
    pub fn mosaic_summary(&self) -> serde_json::Value {
        let last = self.mosaic.last.as_ref();
        serde_json::json!({
            "enabled": self.mosaic.enabled,
            "active": self.mosaic_active(),
            "work_area": last.map(|l| [l.work.x, l.work.y, l.work.w, l.work.h]),
            "tiled": last.map(|l| l.tiled.clone()).unwrap_or_default(),
            "overflow": last.map(|l| l.overflow.clone()).unwrap_or_default(),
            "shrink": last.map_or(mosaic_layout::NATURAL, |l| l.shrink),
            "front": last.and_then(|l| l.front),
            "stash": last
                .map(|l| {
                    l.stash
                        .iter()
                        .map(|(id, r, scale)| {
                            serde_json::json!({
                                "id": id,
                                "rect": [r.x, r.y, r.w, r.h],
                                "scale": scale,
                            })
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default(),
            "own_sizes": self
                .mosaic
                .own
                .iter()
                .map(|(id, (w, h))| (id.to_string(), serde_json::json!([w, h])))
                .collect::<serde_json::Map<_, _>>(),
        })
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
            && window.layout == WindowLayout::Floating
            && !window.unplaced
            && !window.minimized
            && window.surface.alive()
            && !self.is_launcher(id)
            && self.transient_parent(id).is_none()
    }

    /// The size a member wants: what it last committed, else its geometry.
    /// A window just restored still shows its maximized, fullscreen or
    /// tiled buffer until its client answers: that size is not its choice,
    /// the geometry it was restored to is.
    fn mosaic_size(&self, id: u64) -> Option<Size<i32, Logical>> {
        let window = self.windows.get(&id)?;
        if window.layout == WindowLayout::Floating && shows_managed_layout(&window.surface) {
            return Some(window.geometry.size).filter(|size| size.w > 0 && size.h > 0);
        }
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

    /// Whether a maximized or fullscreen window covers the work area of
    /// `workspace` on the primary output.
    fn mosaic_covered(
        &self,
        workspace: u32,
        primary: Option<&str>,
        outputs: &[(String, Rectangle<i32, Logical>)],
    ) -> bool {
        self.windows.iter().any(|(id, window)| {
            matches!(
                window.layout,
                WindowLayout::Maximized | WindowLayout::Fullscreen
            ) && !window.minimized
                && window.surface.alive()
                && (primary.is_none()
                    || Self::output_of(window.geometry, outputs)
                        .is_some_and(|(name, _)| Some(name.as_str()) == primary))
                && self
                    .model
                    .window(*id)
                    .is_some_and(|e| e.workspace == workspace || e.on_all_workspaces)
        })
    }

    /// Record whether the arrangement is covered. The stash slots come
    /// and go with it, so the pointer picks again on a change.
    fn mosaic_set_covered(&mut self, covered: bool) {
        if std::mem::replace(&mut self.mosaic.covered, covered) != covered {
            self.pointer_scene_dirty.set(true);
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

    /// Re-arrange the active workspace when its inputs changed (a window
    /// mapped, closed, was resized, (un)minimized or (un)maximized; the
    /// workspace or the work area changed). Runs once per refresh.
    pub(super) fn refresh_mosaic(&mut self, state: &mut State) {
        if !self.mosaic_active() {
            self.mosaic.held = false;
            self.mosaic_set_covered(false);
            if self.mosaic.applied.take().is_some() {
                self.pointer_scene_dirty.set(true);
            }
            return;
        }
        // Never move windows under the user's pointer grab: a resize
        // re-commits sizes and would re-arrange on every step.
        if self.grab_active() {
            self.mosaic.held = true;
            return;
        }
        if std::mem::take(&mut self.mosaic.held) {
            self.mosaic.applied = None;
        }
        let workspace = self.model.active_workspace();
        let outputs = state.output_slices();
        let primary = state
            .outputs
            .iter()
            .find(|entry| entry.primary)
            .map(|entry| entry.name.clone());
        // A maximized or fullscreen window covers everything: hold the
        // layout, and apply it once when that window is restored.
        if self.mosaic_covered(workspace, primary.as_deref(), &outputs) {
            self.mosaic_set_covered(true);
            return;
        }
        self.mosaic_set_covered(false);
        let member = |manager: &Self, id: u64| {
            manager.mosaic_member(id, workspace, primary.as_deref(), &outputs)
        };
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
            if let Some(size) = self.mosaic_size(*id) {
                self.mosaic_track_own(*id, size);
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
            focused: self.model.focused(),
        };
        if self.mosaic.applied.as_ref() == Some(&inputs) {
            return;
        }
        let arranged = mosaic_layout::layout(inputs.work, &inputs.tiles);
        let work = inputs.work;
        let mut targets: Vec<(u64, (i32, i32))> = arranged
            .placed
            .iter()
            .map(|(id, rect)| (*id, (rect.x, rect.y)))
            .collect();
        // Overflowing windows are transient: one is in front, the rest are
        // drawn in stash slots. Each keeps its own place on screen, centred
        // as it starts to overflow, as a new window would open in GNOME.
        let mut overflow: Vec<u64> = arranged.overflow.clone();
        overflow.sort_by_key(|id| self.mosaic.order.iter().position(|o| o == id));
        let previous_front = self.mosaic.last.as_ref().and_then(|l| l.front);
        let front = inputs
            .focused
            .filter(|id| overflow.contains(id))
            .or(previous_front.filter(|id| overflow.contains(id)))
            .or(overflow.last().copied());
        let stash_count = overflow.len().saturating_sub(usize::from(front.is_some()));
        let slot_width = if stash_count == 0 {
            STASH_WIDTH
        } else {
            STASH_WIDTH.min(
                (work.w - STASH_GAP * (stash_count as i32 + 1)).max(stash_count as i32)
                    / stash_count as i32,
            )
        };
        let overflowing: &[u64] = self
            .mosaic
            .last
            .as_ref()
            .map_or(&[], |last| last.overflow.as_slice());
        let mut stash = Vec::new();
        let mut slot_index = 0;
        for id in &overflow {
            let Some(tile) = inputs.tiles.iter().find(|t| t.id == *id) else {
                continue;
            };
            if !overflowing.contains(id) {
                let x = work.x + (work.w - tile.w).max(0) / 2;
                let y = work.y + (work.h - tile.h).max(0) / 2;
                targets.push((*id, (x, y)));
            }
            if Some(*id) == front {
                continue;
            }
            let width_scale =
                ((slot_width * 1000 + tile.w.max(1) - 1) / tile.w.max(1)).clamp(1, 1000);
            let height = (work.h - 2 * STASH_GAP).max(1);
            let height_scale = (height * 1000 / tile.h.max(1)).clamp(1, 1000);
            let scale = width_scale.min(height_scale);
            let w = (tile.w * scale / 1000).clamp(1, slot_width);
            let h = (tile.h * scale / 1000).clamp(1, height);
            let x = work.x + STASH_GAP + slot_index * (slot_width + STASH_GAP);
            let y = work.y + work.h - h - STASH_GAP;
            slot_index += 1;
            stash.push((*id, Rect::new(x, y, w, h), scale as u32));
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
        // Sizes: the tiled windows at the layout's shrink, the overflowing
        // ones back at their own size.
        for (id, rect) in &arranged.placed {
            self.mosaic_request_size(*id, (rect.w, rect.h));
        }
        for id in &arranged.overflow {
            if let Some(own) = self.mosaic.own.get(id).copied() {
                if self.mosaic.requested.contains_key(id) {
                    self.mosaic_request_size(*id, own);
                }
            }
        }
        // A swap changes slots, not geometry: always pick again.
        self.pointer_scene_dirty.set(true);
        eprintln!(
            "tuna-compositor: mosaic layout workspace={} tiled={} overflow={} shelves={:?} shrink={}",
            workspace,
            arranged.placed.len(),
            arranged.overflow.len(),
            arranged.shelves,
            arranged.shrink,
        );
        self.mosaic.last = Some(Applied {
            work,
            tiled: arranged.placed.iter().map(|(id, _)| *id).collect(),
            overflow: arranged.overflow,
            shrink: arranged.shrink,
            front,
            stash,
        });
        self.mosaic.applied = Some(inputs);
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
