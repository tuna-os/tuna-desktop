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
//!   arrangement; transients keep floating over their parent.
//! - A window that does not fit (the newest first) floats centred over
//!   the work area, the 2026-12 mockup's "transient" state.
//! - Scroll mode wins: while the strip is on Mosaic does nothing.
//! - One work area, the primary output's, as scroll mode's one strip.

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

    /// Whether `id` takes part in the arrangement of `workspace`.
    fn mosaic_member(&self, id: u64, workspace: u32) -> bool {
        let Some(window) = self.windows.get(&id) else {
            return false;
        };
        let on_workspace = self
            .model
            .window(id)
            .is_some_and(|entry| entry.workspace == workspace || entry.on_all_workspaces);
        on_workspace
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
            return;
        }
        let workspace = self.model.active_workspace();
        let live: Vec<u64> = {
            let mut ids: Vec<u64> = self.windows.keys().copied().collect();
            ids.sort_unstable();
            ids
        };
        self.mosaic
            .order
            .retain(|id| live.binary_search(id).is_ok());
        for id in &live {
            if !self.mosaic.order.contains(id) && self.mosaic_member(*id, workspace) {
                self.mosaic.order.push(*id);
            }
        }
        let tiles: Vec<Tile> = self
            .mosaic
            .order
            .iter()
            .filter(|id| self.mosaic_member(**id, workspace))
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
        for (id, rect) in &arranged.placed {
            if let Some(window) = self.windows.get_mut(id) {
                window.geometry.loc = (rect.x, rect.y).into();
            }
        }
        // Overflow floats centred over the work area, inside it where it
        // fits, as the newest window would open in GNOME.
        for id in &arranged.overflow {
            let Some(tile) = inputs.tiles.iter().find(|t| t.id == *id) else {
                continue;
            };
            if let Some(window) = self.windows.get_mut(id) {
                let x = work.x + (work.w - tile.w).max(0) / 2;
                let y = work.y + (work.h - tile.h).max(0) / 2;
                window.geometry.loc = (x, y).into();
            }
        }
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
}
