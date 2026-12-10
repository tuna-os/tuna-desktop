//! Mosaic mode (experiment, off by default): `org.tuna.shell.mosaic
//! enabled` arranges the active workspace's floating windows with
//! [`crate::mosaic_layout`] whenever the set of windows, their sizes, the
//! workspace or the work area changes. See `docs/experimental-modes.md`.
//!
//! First slice, deliberately narrow, beside scroll mode rather than inside
//! it:
//! - Windows keep the size they chose; Mosaic only moves them. A size the
//!   client commits later (its own resize, a user's resize) re-lays out.
//! - Maximized, tiled and fullscreen windows, minimized windows and
//!   transient windows (dialogs with a parent) stay out of the
//!   arrangement; transients keep floating over their parent, moving
//!   with it when Mosaic moves it.
//! - A window that does not fit (the newest first) floats centred over
//!   the work area, the 2026-12 mockup's "transient" state. It is centred
//!   once, when it starts overflowing; after that it stays where it is
//!   (or where the user drags it) until it fits again.
//! - While the user moves or resizes a window Mosaic waits; when the
//!   grab ends it arranges again, so a dragged window drops back into
//!   its place (drag to rearrange is a later slice).
//! - Scroll mode wins: while the strip is on Mosaic does nothing.
//! - One work area, the primary output's, as scroll mode's one strip.
//!   Windows on the other outputs are left alone.

use std::collections::HashMap;

use smithay::utils::{IsAlive, Logical, Rectangle, Size};
use smithay::wayland::seat::WaylandFocus;

use super::{committed_size, SessionMode, WindowLayout, WindowManager};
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Inputs {
    workspace: u32,
    work: Rect,
    tiles: Vec<Tile>,
}

#[derive(Debug, Clone)]
struct Applied {
    work: Rect,
    tiled: Vec<u64>,
    overflow: Vec<u64>,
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
        eprintln!(
            "tuna-compositor: mosaic {}",
            if enabled { "enabled" } else { "disabled" }
        );
    }

    /// Whether `org.tuna.shell.mosaic enabled` is on.
    pub fn mosaic_enabled(&self) -> bool {
        self.mosaic.enabled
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
            && self.transient_parent(id).is_none()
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
            self.mosaic.applied = None;
            self.mosaic.held = false;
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
        for id in &live {
            if !self.mosaic.order.contains(id) && member(self, *id) {
                self.mosaic.order.push(*id);
            }
        }
        let tiles: Vec<Tile> = self
            .mosaic
            .order
            .iter()
            .filter(|id| member(self, **id))
            .filter_map(|id| {
                let size = self.mosaic_size(*id)?;
                Some(Tile {
                    id: *id,
                    w: size.w,
                    h: size.h,
                })
            })
            .collect();
        let inputs = Inputs {
            workspace,
            work: Self::mosaic_work_area(state),
            tiles,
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
        // A window starting to overflow floats centred over the work
        // area, inside it where it fits, as the newest window would open
        // in GNOME. One already overflowing stays where it is.
        let overflowing: &[u64] = self
            .mosaic
            .last
            .as_ref()
            .map_or(&[], |last| last.overflow.as_slice());
        for id in &arranged.overflow {
            if overflowing.contains(id) {
                continue;
            }
            let Some(tile) = inputs.tiles.iter().find(|t| t.id == *id) else {
                continue;
            };
            let x = work.x + (work.w - tile.w).max(0) / 2;
            let y = work.y + (work.h - tile.h).max(0) / 2;
            targets.push((*id, (x, y)));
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
        self.pointer_scene_dirty.set(true);
        eprintln!(
            "tuna-compositor: mosaic layout workspace={} tiled={} overflow={} shelves={:?}",
            workspace,
            arranged.placed.len(),
            arranged.overflow.len(),
            arranged.shelves,
        );
        self.mosaic.last = Some(Applied {
            work,
            tiled: arranged.placed.iter().map(|(id, _)| *id).collect(),
            overflow: arranged.overflow,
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
