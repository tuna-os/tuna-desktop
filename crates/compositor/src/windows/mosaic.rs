//! Mosaic mode (experiment, off by default): `org.tuna.shell.wm
//! layout-mode` = `mosaic` arranges the active workspace's floating windows with
//! [`crate::mosaic_layout`] whenever the set of windows, their sizes, the
//! workspace or the work area changes. See `docs/experimental-modes.md`.
//!
//! First slice, deliberately narrow, beside scroll mode rather than inside
//! it:
//! - Windows open at the size they chose. When they do not all fit,
//!   Mosaic shrinks them toward their minimum (the client's, at least
//!   [`MIN_TILE`]), the least recently focused first (#2037), before any
//!   overflows, and lets them grow back when room frees up (#1720). Focus
//!   alone resizes nothing: the next layout follows it. Fixed-size
//!   windows are never resized. A size the client or the user picks (one
//!   Mosaic did not ask for) becomes the window's own size and re-lays out.
//! - Maximized, tiled and fullscreen windows, minimized windows and
//!   transient windows (dialogs with a parent) stay out of the
//!   arrangement; transients keep floating over their parent, moving
//!   with it when Mosaic moves it. For a tiled, maximized or fullscreen
//!   dialog that is the rectangle it is restored to.
//! - A window tiled to one side, a half or a quarter, takes that half of
//!   the work area: the others are laid out in the other one (#3895). With
//!   both sides taken they use the whole work area.
//! - A window that does not fit (the newest first) is "transient", as in
//!   the 2026-12 mockup (#1722). Only one is in front, centred over the
//!   work area: the focused one, else the one that was in front, else the
//!   newest. The others are drawn scaled down and stashed along the bottom
//!   edge in open order, in slots [`STASH_WIDTH`] wide. Focusing a stashed
//!   window or a dialog of it brings it forward and stashes the previous
//!   one. A slot is presentation only ([`WindowManager::mosaic_stash`]):
//!   it decides where the window is drawn and takes input, never its
//!   geometry, which stays full size where the window opened (or where
//!   the user dragged it). A stashed window's floating dialogs are hidden
//!   until it comes forward. It cannot lock or confine the pointer, nor
//!   be moved or resized, while it is a miniature.
//! - Each workspace keeps its own arrangement, so a workspace switch
//!   slides the miniatures of both workspaces in their slots.
//! - While a maximized or fullscreen window covers the work area Mosaic
//!   holds the layout, and applies it once when that window is restored:
//!   an unchanged arrangement moves nothing. The miniatures stay in their
//!   slots, right below the covering window, but one focused over it
//!   shows at full size there.
//! - Under `org.tuna.shell.mosaic overflow` = `new-workspace` (#2177) the
//!   2023 rule applies instead: a window that does not fit, or that is
//!   maximized or fullscreen, moves alone to a new workspace after its
//!   own, once that has held for [`MOVE_DEBOUNCE`], and returns when it is
//!   restored and fits again.
//! - While the user moves or resizes a window Mosaic waits; when the
//!   grab ends it arranges again. A tiled window dropped with the pointer
//!   over another's slot takes that slot in the order (#2033), which is
//!   kept across relaunches ([`super::mosaic_order`]); dropped in free
//!   space it takes the place in the order nearest the pointer, which may
//!   be the one it has. The transient in front dropped on a
//!   tiled window's slot, or a tiled window dropped on a miniature, swaps
//!   the two: the tiled one becomes the transient in front. Held where a
//!   drop changes the order, the tile preview shows where it will land.
//! - The user can float a window above the mosaic and tile it again
//!   (#2038, `toggle-mosaic-float` and the window menu). It keeps its own
//!   size and the place it is given, above the tiled windows even when one
//!   of them has the focus; `new-workspace` leaves it alone.
//! - Scroll mode wins: while the strip is on Mosaic does nothing.
//! - Moves and resizes spring (#2035): the geometry is at its target at
//!   once, and only where the window is drawn trails it, on scroll mode's
//!   springs. Input and popups go by where it is drawn, and a held button,
//!   finger or pen follows its surface; grabbed to be moved or resized,
//!   the window lands. A window joining the arrangement appears in its
//!   place, a stashed one comes forward from its miniature.
//!   Without motion (Reduced Motion, `enable-animations` off) all snap.
//! - Super+Ctrl+arrows focus the neighbouring window, with Shift they
//!   swap the focused window with it (#2034), an order kept as a drop's
//!   is (#2298).
//! - Each output is laid out separately (#2036): its own work area, window
//!   order and overflow, for the windows lying mostly on it. An unplugged
//!   output keeps its order, so its windows return to their places when it
//!   is plugged back in.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use smithay::desktop::Window;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{IsAlive, Logical, Point, Rectangle, Size};
use smithay::wayland::compositor::get_parent;
use smithay::wayland::seat::WaylandFocus;

use super::mosaic_order::SavedOrder;
use super::{
    committed_size, xdg_toplevel, SessionMode, TileSide, WindowLayout, WindowManager,
    WindowSurface, TILED_STATES,
};
use crate::animation::ColumnSpring;

/// The smallest size Mosaic shrinks a window to, whatever smaller
/// minimum its client allows: GNOME's HIG treats 360 px as the narrowest
/// useful window width.
pub const MIN_TILE: (i32, i32) = (360, 240);

/// The width of a stashed transient window's slot along the bottom edge.
pub const STASH_WIDTH: i32 = 256;

/// Where the buffer of a window drawn at `scale` in `slot` lies: `size`
/// with its window geometry (at `geometry` in it) in the slot, the
/// client's shadow outside.
pub fn stash_buffer(
    slot: Rectangle<i32, Logical>,
    scale: f64,
    geometry: Point<i32, Logical>,
    size: Size<i32, Logical>,
) -> Rectangle<f64, Logical> {
    Rectangle::new(
        slot.loc.to_f64() - geometry.to_f64().upscale(scale),
        size.to_f64().upscale(scale),
    )
}

/// The gap between stashed slots, and between them and the work area.
const STASH_GAP: i32 = 8;
use crate::mosaic_layout::{self, Layout, Rect, Tile};
use crate::popup::SurfacePlacement;
use crate::state::WindowUpdate;
use crate::State;
use tuna_shell_control::Direction;

/// Where a window goes when Mosaic has no room for it
/// (`org.tuna.shell.mosaic overflow`, #2177).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MosaicOverflow {
    /// It floats above the tiled windows (the 2026-12-03 mockup).
    #[default]
    Transient,
    /// It moves alone to a new adjacent workspace, as does a maximized or
    /// fullscreen window (Rethinking Window Management, 2023).
    NewWorkspace,
}

impl MosaicOverflow {
    /// The policy a GSettings nick names; an unknown one is the default.
    pub fn from_nick(nick: &str) -> Self {
        match nick {
            "new-workspace" => Self::NewWorkspace,
            _ => Self::Transient,
        }
    }

    /// The GSettings nick.
    pub fn nick(self) -> &'static str {
        match self {
            Self::Transient => "transient",
            Self::NewWorkspace => "new-workspace",
        }
    }
}

/// Mosaic's state inside the window manager.
#[derive(Debug, Default)]
pub(super) struct Mosaic {
    /// `layout-mode` is `mosaic`, or was before scroll mode.
    enabled: bool,
    /// Just turned off: the next refresh gives windows their sizes back.
    restore: bool,
    /// `org.tuna.shell.mosaic overflow`.
    policy: MosaicOverflow,
    /// Each output's layout, by output name. An unplugged output keeps
    /// its entry while a window it had is open.
    outputs: BTreeMap<String, OutputLayout>,
    /// The primary output's name at the last arrangement.
    primary: Option<String>,
    /// The order the user's drops and swaps gave, by app, across relaunches.
    saved: SavedOrder,
    /// An interactive move or resize held a refresh back: arrange again
    /// once it ends.
    held: bool,
    /// Each window's own size: what it committed without Mosaic asking.
    own: HashMap<u64, (i32, i32)>,
    /// The sizes Mosaic asked each window for that it may still commit,
    /// oldest first, the last the current request; empty once the window
    /// is back at its own size or something else chose its size.
    requested: HashMap<u64, Vec<(i32, i32)>>,
    /// The size each window committed while maximized or fullscreen: until
    /// its client answers the restore, that is not its own size.
    covering: HashMap<u64, Size<i32, Logical>>,
    /// The windows the user floated above the mosaic (#2038).
    floated: std::collections::BTreeSet<u64>,
    /// The maximized and fullscreen windows when the floated ones were
    /// last stacked.
    covers: std::collections::BTreeSet<u64>,
    /// The windows `new-workspace` moved, by id, with the way back.
    moved: BTreeMap<u64, Moved>,
    /// The workspace moves waiting out [`MOVE_DEBOUNCE`], the next first.
    pending: Vec<Pending>,
    /// The windows drawn on their way to where Mosaic put them.
    springs: HashMap<u64, WindowSpring>,
    /// Frames that left a spring running, for the state snapshot.
    spring_frames: u64,
    /// How often the user let go of a dragged window, for
    /// [`crate::mosaic_events`].
    drops: u64,
}

/// A window drawn on its way to its place.
#[derive(Debug)]
struct WindowSpring {
    spring: ColumnSpring,
    /// Not stepped yet: the time since the last frame, which may be long
    /// ago, is not its own.
    fresh: bool,
}

/// One output's layout.
#[derive(Debug, Default)]
struct OutputLayout {
    /// Every window that has taken part here, in layout order: oldest
    /// first, until the user's drags change it. A window that moves to
    /// another output leaves it.
    order: Vec<u64>,
    /// The tiles last arranged, with their recency ranks. The ranks hold
    /// while the tiles are otherwise the same, so that focusing a window
    /// does not resize it under the pointer.
    ranked: Vec<Tile>,
    /// The inputs of the arrangement last applied.
    applied: Option<Inputs>,
    /// The last arrangement of each workspace; empty while unplugged.
    last: HashMap<u32, Applied>,
    /// The transient window in front on each workspace where any overflows.
    front: HashMap<u32, u64>,
    /// The maximized and fullscreen windows covering each workspace here:
    /// its arrangement is frozen while there are any.
    covered: HashMap<u32, Vec<u64>>,
    /// The windows no stash slot holds although the frozen arrangement
    /// has one for them: focused over the covering window, covering
    /// themselves, or under the user's grab.
    lifted: HashSet<u64>,
}

impl OutputLayout {
    /// This output's part of the state snapshot, for `workspace`.
    fn summary(&self, workspace: u32) -> serde_json::Map<String, serde_json::Value> {
        let last = self.last.get(&workspace);
        let stash: Vec<_> = last
            .map_or(&[][..], |l| &l.stash)
            .iter()
            .map(|(id, r, scale)| {
                serde_json::json!({
                    "id": id,
                    "rect": [r.x, r.y, r.w, r.h],
                    "scale": scale,
                })
            })
            .collect();
        let mut summary = serde_json::Map::new();
        for (key, value) in [
            (
                "work_area",
                serde_json::json!(last.map(|l| [l.work.x, l.work.y, l.work.w, l.work.h])),
            ),
            (
                "tiled",
                serde_json::json!(last
                    .map(|l| l.tiled.iter().map(|(id, _)| *id).collect::<Vec<_>>())
                    .unwrap_or_default()),
            ),
            (
                "overflow",
                serde_json::json!(last.map_or(&[][..], |l| &l.overflow)),
            ),
            (
                "shrink",
                serde_json::json!(last.map_or(mosaic_layout::NATURAL, |l| l.shrink)),
            ),
            (
                "front",
                serde_json::json!(last.and(self.front.get(&workspace))),
            ),
            ("stash", serde_json::json!(stash)),
        ] {
            summary.insert(key.to_owned(), value);
        }
        summary
    }
}

/// How long a window must not fit (or fit again) before it moves to
/// another workspace: MosaicWM's debounce.
const MOVE_DEBOUNCE: Duration = Duration::from_millis(200);

/// A window `new-workspace` moved to a workspace of its own.
#[derive(Debug)]
struct Moved {
    /// The workspace it came from and returns to.
    home: u32,
    /// The workspace it was moved to: found elsewhere, the user moved it.
    at: u32,
    /// Whether it fits at home, for these inputs of the layout.
    fits: Option<(Rect, Vec<Tile>, bool)>,
}

/// One workspace move waiting to be made.
#[derive(Debug, Clone, Copy)]
struct Pending {
    id: u64,
    /// Back home, else away to a new workspace.
    home: bool,
    due: Instant,
}

/// How far a committed size may be from one Mosaic asked for and still
/// be its answer: clients round (GTK's CSD by a pixel or two).
const SIZE_SLACK: i32 = 4;

/// Outstanding requests kept per window.
const MAX_ASKS: usize = 8;

/// The rectangle of a dialog that follows its parent: where it is while
/// floating, else the one it is restored to.
fn carried_rect(window: &mut super::ManagedWindow) -> Option<&mut Rectangle<i32, Logical>> {
    match window.layout {
        WindowLayout::Floating => Some(&mut window.geometry),
        _ => window.restore.as_mut(),
    }
}

/// Whether `layout` covers the work area.
fn covers(layout: WindowLayout) -> bool {
    matches!(layout, WindowLayout::Maximized | WindowLayout::Fullscreen)
}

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

/// What letting go of a dragged window does to the arrangement.
struct MosaicDrop {
    output: String,
    /// The window whose slot or miniature it is dropped on; `None` in
    /// free space.
    target: Option<u64>,
    /// The new order of the arranged windows.
    order: Vec<u64>,
    /// In a swap, the tiled window that makes room for the transient.
    swapped_out: Option<u64>,
}

/// The log line for window `id` dropped on `target`, or in free space.
fn drop_message(id: u64, target: Option<u64>, swap: bool) -> String {
    let Some(target) = target else {
        return format!("tuna-compositor: mosaic window {id} dropped in free space");
    };
    let did = if swap {
        "swapped with"
    } else {
        "dropped on the slot of"
    };
    format!("tuna-compositor: mosaic window {id} {did} {target}")
}

/// Every output's name and rectangle ([`State::output_slices`]).
type Outputs = [(String, Rectangle<i32, Logical>)];

#[derive(Debug, Clone, PartialEq, Eq)]
struct Inputs {
    workspace: u32,
    work: Rect,
    tiles: Vec<Tile>,
    /// The focused window, or the one its focused dialog belongs to, if it
    /// is one of the tiles: it decides which transient is in front.
    focused: Option<u64>,
}

#[derive(Debug, Clone)]
struct Applied {
    work: Rect,
    /// The tiled windows and their slots, in layout order.
    tiled: Vec<(u64, Rect)>,
    overflow: Vec<u64>,
    shrink: u32,
    /// Stashed transients in open order: id, slot, scale in permille.
    stash: Vec<(u64, Rect, u32)>,
}

impl WindowManager {
    /// Turn Mosaic on or off. On, the next refresh arranges the active
    /// workspace; off, it gives every window its own size back where it is,
    /// moved only as far as that size needs to fit the work area.
    pub fn set_mosaic(&mut self, enabled: bool) {
        if self.mosaic.enabled == enabled {
            return;
        }
        self.mosaic.enabled = enabled;
        for layout in self.mosaic.outputs.values_mut() {
            layout.applied = None;
            layout.last.clear();
            layout.front.clear();
            layout.covered.clear();
            layout.lifted.clear();
        }
        self.mosaic.restore = !enabled;
        eprintln!(
            "tuna-compositor: mosaic {}",
            if enabled { "enabled" } else { "disabled" }
        );
        // The stash slots are gone (or about to come): pick again.
        self.pointer_scene_dirty.set(true);
    }

    /// Whether Mosaic is the layout, or the one scroll mode goes back to.
    pub fn mosaic_enabled(&self) -> bool {
        self.mosaic.enabled
    }

    /// The slot an overflowing window behind the front transient of its
    /// workspace shows and takes input in, and its scale, while Mosaic is
    /// on. The window's geometry is not the slot. A workspace switch draws
    /// the slot elsewhere: see
    /// [`mosaic_drawn_stash`](Self::mosaic_drawn_stash). Under a maximized
    /// or fullscreen window it keeps the slot, unless it was focused over
    /// that window. A window the user floated has none, though the held
    /// layout may still list it.
    pub fn mosaic_stash(&self, id: u64) -> Option<(Rectangle<i32, Logical>, f64)> {
        if !self.mosaic_active()
            || self.window_layout(id) != Some(WindowLayout::Floating)
            || self.mosaic.floated.contains(&id)
        {
            return None;
        }
        let workspace = self.mosaic_workspace(id)?;
        // An output it left may still hold its slot on another workspace.
        let (slot, scale) = self
            .mosaic
            .outputs
            .values()
            .filter(|layout| layout.order.contains(&id) && !layout.lifted.contains(&id))
            .filter_map(|layout| layout.last.get(&workspace))
            .flat_map(|last| &last.stash)
            .find_map(|(stashed, slot, scale)| (*stashed == id).then_some((*slot, *scale)))?;
        Some((
            Rectangle::new((slot.x, slot.y).into(), (slot.w, slot.h).into()),
            f64::from(scale) / 1000.0,
        ))
    }

    /// The workspace `id` shows on: the active one if it is on all.
    fn mosaic_workspace(&self, id: u64) -> Option<u32> {
        if self.on_all_workspaces(id) {
            return Some(self.model.active_workspace());
        }
        Some(self.model.window(id)?.workspace)
    }

    /// The windows covering the workspace of `id` on its output.
    fn mosaic_covering(&self, id: u64) -> &[u64] {
        self.mosaic_workspace(id)
            .and_then(|workspace| {
                self.mosaic
                    .outputs
                    .values()
                    .filter(|layout| layout.order.contains(&id))
                    .find_map(|layout| layout.covered.get(&workspace))
            })
            .map_or(&[], Vec::as_slice)
    }

    /// Whether `id` is a miniature under a maximized or fullscreen window.
    /// It is stacked right below that window; the other miniatures are
    /// above every window.
    pub fn mosaic_stash_covered(&self, id: u64) -> bool {
        self.mosaic_stash(id).is_some() && !self.mosaic_covering(id).is_empty()
    }

    /// Put every covered miniature of `order` (bottom to top) right below
    /// the lowest window covering it, wherever it was stacked.
    pub(super) fn mosaic_stack_covered(&self, order: &mut Vec<u64>) {
        if !self.mosaic_active() {
            return;
        }
        let covered: Vec<u64> = order
            .iter()
            .copied()
            .filter(|id| self.mosaic_stash_covered(*id))
            .collect();
        for id in covered {
            let covering = self.mosaic_covering(id);
            let Some(from) = order.iter().position(|other| *other == id) else {
                continue;
            };
            order.remove(from);
            let to = order.iter().position(|other| covering.contains(other));
            order.insert(to.unwrap_or(from), id);
        }
    }

    /// [`mosaic_stash`](Self::mosaic_stash) where it is drawn this frame:
    /// the slot moves with its workspace while a switch slides.
    pub fn mosaic_drawn_stash(&self, id: u64) -> Option<(Rectangle<i32, Logical>, f64)> {
        let (mut slot, scale) = self.mosaic_stash(id)?;
        slot.loc += self.slide_offset(id);
        Some((slot, scale))
    }

    /// The floating dialogs (at any depth) of stashed windows. They wait
    /// with their parent, neither drawn nor taking input: a full-size
    /// dialog over a miniature would belong to nothing on screen.
    pub(crate) fn mosaic_hidden_dialogs(&self) -> HashSet<u64> {
        let stashed: HashSet<u64> = self
            .mosaic
            .outputs
            .values()
            .flat_map(|layout| layout.last.values())
            .flat_map(|last| &last.stash)
            .map(|(id, _, _)| *id)
            .filter(|id| self.mosaic_stash(*id).is_some())
            .collect();
        if stashed.is_empty() {
            return HashSet::new();
        }
        let mut parents = self.transient_parents();
        parents.retain(|id, _| self.window_layout(*id) == Some(WindowLayout::Floating));
        let mut hidden = crate::transient_family::inherit_flags(
            &parents,
            &stashed,
            self.windows.keys().copied(),
        );
        hidden.retain(|id| !stashed.contains(id));
        hidden
    }

    /// The stashed window dialog `id` waits hidden with, if it does.
    fn mosaic_waits_for(&self, id: u64, parents: &HashMap<u64, u64>) -> Option<u64> {
        if self.mosaic_stash(id).is_some() || self.window_layout(id) != Some(WindowLayout::Floating)
        {
            return None;
        }
        crate::transient_family::ancestors(id, parents)
            .into_iter()
            .find(|parent| self.mosaic_stash(*parent).is_some())
            .filter(|_| self.mosaic_hidden_dialogs().contains(&id))
    }

    /// Where the desktop has window `id`, and whether it shows there: at
    /// its geometry, in its stash slot, or, for the hidden dialog of a
    /// stashed window, at its place over that window's miniature.
    pub(super) fn mosaic_desktop_place(
        &self,
        id: u64,
        parents: &HashMap<u64, u64>,
    ) -> Option<(Rectangle<i32, Logical>, bool)> {
        let window = self.windows.get(&id)?;
        // A slot held under a covering window outlives minimizing.
        if window.minimized {
            return Some((window.geometry, true));
        }
        let parent = self.mosaic_waits_for(id, parents).unwrap_or(id);
        let place = self.mosaic_stash(parent).and_then(|(slot, scale)| {
            // Scaled from the geometry, as the overview draws from it.
            let offset = window.geometry.loc - self.windows.get(&parent)?.geometry.loc;
            let place = Rectangle::new(
                slot.loc.to_f64() + offset.to_f64().upscale(scale),
                window.geometry.size.to_f64().upscale(scale),
            );
            Some((place.to_i32_round(), parent == id))
        });
        Some(place.unwrap_or((window.geometry, true)))
    }

    /// Every window in the order the desktop paints them, bottom to top:
    /// as stacked, but miniatures (with their hidden dialogs) on top, or
    /// right below the window covering them.
    pub(super) fn mosaic_paint_order(&self, parents: &HashMap<u64, u64>) -> Vec<u64> {
        let mut order = self.stacking.clone();
        if self.mosaic_active() {
            self.mosaic_stack_covered(&mut order);
            order.sort_by_key(|id| {
                let miniature = self.mosaic_waits_for(*id, parents).unwrap_or(*id);
                self.mosaic_stash(miniature).is_some() && !self.mosaic_stash_covered(miniature)
            });
        }
        order
    }

    /// The active workspace's windows bottom to top with the rectangle
    /// each shows in: its geometry, or its stash slot.
    pub(super) fn presented_entries(&self) -> Vec<(u64, Window, Rectangle<i32, Logical>)> {
        let hidden = self.mosaic_hidden_dialogs();
        self.visible_entries()
            .into_iter()
            .filter(|(id, _, _)| !hidden.contains(id))
            .map(|(id, window, geometry)| {
                let rect = self.mosaic_stash(id).map_or(geometry, |(slot, _)| slot);
                (id, window, rect)
            })
            .collect()
    }

    /// Whether `surface` (a toplevel, or a subsurface of one) belongs to a
    /// stashed window.
    pub(super) fn mosaic_stashed_surface(&self, surface: &WlSurface) -> bool {
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        self.surface_index
            .get(&root)
            .is_some_and(|id| self.mosaic_stash(*id).is_some())
    }

    /// Where stashed window `id`'s `surface` is drawn: scaled, with its
    /// window geometry in the slot. `None` when it is not in the stash.
    pub(super) fn mosaic_stash_placement(
        &self,
        id: u64,
        surface: &WlSurface,
    ) -> Option<SurfacePlacement> {
        let (slot, scale) = self.mosaic_stash(id)?;
        let shadow = crate::popup::window_geometry_loc(surface);
        Some(SurfacePlacement {
            origin: stash_buffer(slot, scale, shadow, Size::default()).loc,
            scale: (scale, scale),
        })
    }

    /// Where the point `local` of window `id`'s `surface` shows: the
    /// inverse of [`input_origin`](Self::input_origin).
    pub fn surface_point(
        &self,
        id: u64,
        surface: &WlSurface,
        local: Point<f64, Logical>,
    ) -> Option<Point<f64, Logical>> {
        Some(self.drawn_placement(id, surface)?.to_global(local))
    }

    /// Workspaces were renumbered: each arrangement follows its own.
    pub(super) fn remap_mosaic(&mut self, indices: &[(u32, u32)]) {
        let remap: HashMap<u32, u32> = indices.iter().copied().collect();
        for layout in self.mosaic.outputs.values_mut() {
            layout.last = std::mem::take(&mut layout.last)
                .into_iter()
                .filter_map(|(workspace, last)| Some((*remap.get(&workspace)?, last)))
                .collect();
            layout.front = std::mem::take(&mut layout.front)
                .into_iter()
                .filter_map(|(workspace, front)| Some((*remap.get(&workspace)?, front)))
                .collect();
            layout.covered = std::mem::take(&mut layout.covered)
                .into_iter()
                .filter_map(|(workspace, by)| Some((*remap.get(&workspace)?, by)))
                .collect();
        }
    }

    /// Follow `org.tuna.shell.mosaic overflow`. Windows already moved to
    /// another workspace stay there.
    pub fn set_mosaic_overflow(&mut self, policy: MosaicOverflow) {
        if self.mosaic.policy == policy {
            return;
        }
        self.mosaic.policy = policy;
        self.mosaic_forget_moves();
        eprintln!("tuna-compositor: mosaic overflow {}", policy.nick());
    }

    /// Keep the order the user's drops and swaps give at `path`, and follow the one
    /// already there for windows that open from now on.
    pub fn set_mosaic_order_store(&mut self, path: PathBuf) {
        self.mosaic.saved = SavedOrder::attach(path);
    }

    /// Where the newcomer `id` joins an output's layout `order`, by the
    /// user's order of the windows arranged with it (`beside`): ahead of
    /// the first with a later place, else right behind the last with an
    /// earlier one, else last.
    fn mosaic_place(
        &self,
        saved: &mut SavedOrder,
        id: u64,
        order: &[u64],
        beside: impl Fn(&Self, u64) -> bool,
    ) -> usize {
        let beside: Vec<u64> = order
            .iter()
            .copied()
            .filter(|other| beside(self, *other))
            .collect();
        if let Some(app) = self.model.window(id).and_then(|w| w.app_id.as_deref()) {
            saved.take(id, app, |other| beside.contains(&other));
        }
        let Some(own) = saved.rank(id) else {
            return order.len();
        };
        let rank = |other: &u64| beside.contains(other).then(|| saved.rank(*other)).flatten();
        order
            .iter()
            .position(|other| rank(other).is_some_and(|r| r > own))
            .or_else(|| {
                let earlier = order.iter().rposition(|other| rank(other).is_some());
                earlier.map(|at| at + 1)
            })
            .unwrap_or(order.len())
    }

    /// What dropping window `id`, dragged with the pointer from `start` to
    /// `point`, does. A tiled window takes the slot of another in the
    /// order, or swaps with the transient whose miniature it is dropped on;
    /// in free space it takes the nearest place in the order. The transient
    /// in front swaps with the tiled window. `None` when the
    /// drop leaves the order alone. The layout is held during the drag, so
    /// both must still take part in it, and be in sight.
    fn mosaic_drop_target(
        &self,
        id: u64,
        start: Point<f64, Logical>,
        point: Point<f64, Logical>,
        outputs: &Outputs,
    ) -> Option<MosaicDrop> {
        if !self.mosaic_active() || self.overview_open {
            return None;
        }
        let workspace = self.model.active_workspace();
        // The output it now lies on: dropped on another one, it is not
        // part of the arrangement there yet, and joins it as the newest.
        let window = self.windows.get(&id)?;
        let (output, _) = Self::output_of(window.geometry, outputs)?;
        let layout = self.mosaic.outputs.get(output)?;
        let last = layout.last.get(&workspace)?;
        let applied = layout.applied.as_ref()?;
        if applied.workspace != workspace || self.mosaic_covered(workspace, output, outputs) {
            return None;
        }
        let over = |slot: &Rect| {
            let slot =
                Rectangle::<i32, Logical>::new((slot.x, slot.y).into(), (slot.w, slot.h).into());
            slot.to_f64().contains(point)
        };
        let member = |id: u64| self.mosaic_member(id, workspace, output, outputs);
        // A transient lies over the tiled windows, so a click or a nudge is
        // no swap; nor does one off the edge of a slot move the window.
        let travel = point - start;
        let dragged = travel.x.hypot(travel.y) > crate::overview::DRAG_THRESHOLD;
        // Under `new-workspace` the overflow is about to leave.
        let swaps = dragged && self.mosaic.policy == MosaicOverflow::Transient;
        let swap = |transient, tiled| {
            swaps
                .then(|| mosaic_layout::swap_order(applied.work, &applied.tiles, transient, tiled))
                .flatten()
        };
        // A miniature is painted above every tiled window, so it is what
        // the pointer is on.
        let miniature = last
            .stash
            .iter()
            .find(|(id, slot, _)| over(slot) && member(*id) && self.mosaic_stash(*id).is_some())
            .map(|(id, _, _)| *id);
        let tiled = || last.tiled.iter().find(|(_, slot)| over(slot));
        let Some(target) = miniature.or_else(|| tiled().map(|(id, _)| *id)) else {
            // The slot of a miniature that went away is no free space, as a
            // tiled window's is not.
            let work = Rectangle::<i32, Logical>::new(
                (applied.work.x, applied.work.y).into(),
                (applied.work.w, applied.work.h).into(),
            );
            let free =
                work.to_f64().contains(point) && !last.stash.iter().any(|(_, slot, _)| over(slot));
            if !dragged || !free || !member(id) {
                return None;
            }
            let at = (point.x, point.y);
            return Some(MosaicDrop {
                output: output.to_owned(),
                target: None,
                order: mosaic_layout::place_order(applied.work, &applied.tiles, id, at)?,
                swapped_out: None,
            });
        };
        if !member(id) || !member(target) {
            return None;
        }
        let (order, swapped_out) = if miniature.is_some() {
            (swap(target, id)?, Some(id))
        } else if layout.front.get(&workspace) == Some(&id) {
            (swap(id, target)?, Some(target))
        } else {
            let order = mosaic_layout::drop_order(applied.work, &applied.tiles, id, target)?;
            (order, None)
        };
        Some(MosaicDrop {
            output: output.to_owned(),
            target: Some(target),
            order,
            swapped_out,
        })
    }

    /// Where window `id`, dragged from `start`, lands if dropped with the
    /// pointer at `point` ([`mosaic_drop`](Self::mosaic_drop)): its
    /// rectangle in the layout the next refresh makes of the new order, or
    /// centred if it swaps places with a transient. `None` when the drop
    /// leaves the order alone.
    pub(super) fn mosaic_drop_preview(
        &self,
        state: &State,
        id: u64,
        start: Point<f64, Logical>,
        point: Point<f64, Logical>,
    ) -> Option<Rectangle<i32, Logical>> {
        let outputs = state.output_slices();
        let MosaicDrop {
            output,
            order: arranged,
            swapped_out,
            ..
        } = self.mosaic_drop_target(id, start, point, &outputs)?;
        let (_, area) = outputs.iter().find(|(name, _)| *name == output)?;
        let workspace = self.model.active_workspace();
        // The refresh catches up with the windows that joined, left or
        // chose another size during the drag: do the same on copies.
        let mut saved = self.mosaic.saved.detached();
        let order = self.mosaic_arranged_order(&output, &arranged, &outputs, &mut saved)?;
        let mut orders: BTreeMap<String, Vec<u64>> = self
            .mosaic
            .outputs
            .iter()
            .map(|(name, layout)| (name.clone(), layout.order.clone()))
            .collect();
        orders.insert(output.clone(), order);
        let orders = self.mosaic_next_orders(orders, &mut saved, &outputs);
        let tiles: Vec<Tile> = orders
            .get(&output)?
            .iter()
            .copied()
            .filter(|id| self.mosaic_member(*id, workspace, &output, &outputs))
            .filter_map(|id| {
                let own = match self.mosaic_size(id) {
                    Some(size) => self.mosaic_next_own(id, size),
                    None => *self.mosaic.own.get(&id)?,
                };
                Some(self.mosaic_tile_sized(id, own))
            })
            .collect();
        let tiles = self.mosaic_ranked(&output, tiles);
        let work = self.mosaic_work_area(state, workspace, &output, *area, &outputs);
        let arranged = mosaic_layout::layout(work, &tiles);
        let placed = arranged.placed.into_iter().find(|(tile, _)| *tile == id);
        let rect = match placed {
            Some((_, rect)) => rect,
            None if swapped_out == Some(id) => {
                let tile = tiles.iter().find(|tile| tile.id == id)?;
                let full = Self::mosaic_full_area(state, *area);
                mosaic_layout::kept_inside(full, mosaic_layout::centred(work, tile.w, tile.h))
            }
            None => return None,
        };
        Some(Rectangle::new(
            (rect.x, rect.y).into(),
            (rect.w, rect.h).into(),
        ))
    }

    /// The user dragged window `id` from `start` and dropped it with the
    /// pointer at `point`: make the change
    /// [`mosaic_drop_target`](Self::mosaic_drop_target) finds, if any. The
    /// next refresh applies it.
    pub(super) fn mosaic_drop(
        &mut self,
        state: &State,
        id: u64,
        start: Point<f64, Logical>,
        point: Point<f64, Logical>,
    ) {
        let outputs = state.output_slices();
        let Some(MosaicDrop {
            output,
            target,
            order: arranged,
            swapped_out,
        }) = self.mosaic_drop_target(id, start, point, &outputs)
        else {
            return;
        };
        if self.mosaic_reorder(&output, &arranged, &outputs) {
            // In front rather than a window that overflowed before it.
            if let Some(transient) = swapped_out {
                let workspace = self.model.active_workspace();
                if let Some(layout) = self.mosaic.outputs.get_mut(&output) {
                    layout.front.insert(workspace, transient);
                }
            }
            eprintln!("{}", drop_message(id, target, swapped_out.is_some()));
        }
    }

    /// The user arranged the active workspace's windows on `output` anew,
    /// by a drop or a keyboard swap: take the order `arranged` and save it.
    /// False when the output has no layout.
    fn mosaic_reorder(&mut self, output: &str, arranged: &[u64], outputs: &Outputs) -> bool {
        let mut saved = std::mem::take(&mut self.mosaic.saved);
        let order = self.mosaic_arranged_order(output, arranged, outputs, &mut saved);
        self.mosaic.saved = saved;
        let (Some(order), Some(layout)) = (order, self.mosaic.outputs.get_mut(output)) else {
            return false;
        };
        layout.order = order;
        true
    }

    /// The layout order of `output` once the active workspace's windows
    /// there are `arranged` anew, which `saved` remembers.
    fn mosaic_arranged_order(
        &self,
        output: &str,
        arranged: &[u64],
        outputs: &Outputs,
        saved: &mut SavedOrder,
    ) -> Option<Vec<u64>> {
        let workspace = self.model.active_workspace();
        let mut order = self.mosaic.outputs.get(output)?.order.clone();
        // They share out the places they had; other workspaces' windows
        // keep theirs.
        let mut next = arranged.iter().copied();
        for place in &mut order {
            if arranged.contains(place) {
                if let Some(id) = next.next() {
                    *place = id;
                }
            }
        }
        // The workspace's minimized and maximized windows as well: they
        // come back to their places.
        let windows = order
            .iter()
            .filter(|id| self.mosaic_beside(**id, workspace, output, outputs))
            .filter_map(|id| Some((*id, self.model.window(*id)?.app_id.clone()?)))
            .collect();
        saved.remember(windows);
        Some(order)
    }

    fn mosaic_forget_moves(&mut self) {
        self.mosaic.moved.clear();
        self.mosaic.pending.clear();
    }

    /// The overflow policy in force.
    pub fn mosaic_overflow(&self) -> MosaicOverflow {
        self.mosaic.policy
    }

    /// When the next workspace move of `new-workspace` is due.
    pub fn mosaic_deadline(&self) -> Option<Instant> {
        self.mosaic.pending.iter().map(|move_| move_.due).min()
    }

    /// Make the first workspace move due by `now`; true if one was made.
    /// One at a time: it changes what fits, so the next refresh decides
    /// again whether the others are still wanted.
    pub fn run_mosaic_timers(&mut self, state: &mut State, now: Instant) -> bool {
        let Some(index) = self.mosaic.pending.iter().position(|m| m.due <= now) else {
            return false;
        };
        let Pending { id, home, .. } = self.mosaic.pending.remove(index);
        if home {
            self.mosaic_move_home(state, id)
        } else {
            self.mosaic_move_away(state, id)
        }
    }

    /// Whether the user floated `id` above the mosaic; `None` for a window
    /// that would not be tiled anyway (Mosaic not arranging, a dialog).
    pub fn mosaic_floated(&self, id: u64) -> Option<bool> {
        (self.mosaic_active()
            && self.windows.contains_key(&id)
            && !self.is_launcher(id)
            && self.transient_parent(id).is_none())
        .then(|| self.mosaic.floated.contains(&id))
    }

    /// Whether [`Self::toggle_mosaic_float`] would act on `id`: not while it
    /// is maximized, fullscreen or tiled to an edge.
    pub fn mosaic_can_toggle(&self, id: u64) -> bool {
        self.mosaic_floated(id).is_some() && self.windows[&id].layout == WindowLayout::Floating
    }

    /// Take `id` out of the tiling, floating where it is at its own size,
    /// or put it back in its place in the order (#2038), if
    /// [`Self::mosaic_can_toggle`].
    pub(super) fn toggle_mosaic_float(&mut self, state: &State, id: u64) -> bool {
        if !self.mosaic_can_toggle(id) {
            return false;
        }
        // It leaves, or takes back, the slot a held layout has for it.
        self.pointer_scene_dirty.set(true);
        if self.mosaic.floated.remove(&id) {
            return true;
        }
        self.mosaic.floated.insert(id);
        // Its place is where the user put it: `new-workspace` neither moves
        // it nor brings it back.
        self.mosaic.moved.remove(&id);
        self.mosaic.pending.retain(|move_| move_.id != id);
        if self.mosaic.requested.contains_key(&id) {
            if let Some(own) = self.mosaic.own.get(&id).copied() {
                // The output it is tiled on: grown from its tile's corner,
                // it may lie mostly on the next one.
                let outputs = state.output_slices();
                let output = self
                    .windows
                    .get(&id)
                    .and_then(|window| Self::output_of(window.geometry, &outputs));
                self.mosaic_request_size(id, own);
                if let (Some((name, rect)), Some(workspace)) = (output, self.mosaic_workspace(id)) {
                    let full = Self::mosaic_full_area(state, *rect);
                    let work = self.mosaic_work_area(state, workspace, name, *rect, &outputs);
                    self.mosaic_keep_inside(id, full, work);
                }
            }
        }
        true
    }

    /// Move `id`, just grown, back inside `work`, its dialogs with it. One
    /// too large for `work` reaches beyond it, but stays inside `full`.
    fn mosaic_keep_inside(&mut self, id: u64, full: Rect, work: Rect) {
        let Some(window) = self.windows.get_mut(&id) else {
            return;
        };
        let Rectangle { loc: old, size } = window.geometry;
        let now = Rect::new(old.x, old.y, size.w, size.h);
        let kept = mosaic_layout::kept_inside(full, mosaic_layout::kept_inside(work, now));
        let (x, y) = (kept.x, kept.y);
        if (x, y) != (old.x, old.y) {
            window.geometry.loc = (x, y).into();
            let moved = HashMap::from([(id, (x - old.x, y - old.y))]);
            let carried = self.mosaic_carry_transients(&moved);
            if work != full {
                self.mosaic_keep_carried(full, &carried);
            }
        }
    }

    /// A floated window's size is its own, for when it is tiled again.
    fn mosaic_track_floated(&mut self) {
        for id in self.mosaic.floated.clone() {
            let floating = |w: &super::ManagedWindow| w.layout == WindowLayout::Floating;
            if self.windows.get(&id).is_some_and(floating) {
                if let Some(size) = self.mosaic_size(id) {
                    self.mosaic_track_own(id, size);
                }
            }
        }
    }

    /// Keep the floated windows, with their dialogs, above the mosaic on
    /// the active workspace. A maximized or fullscreen window is not
    /// part of it: the windows under it stay under it, and those over it
    /// stay over it.
    fn mosaic_stack_floated(&mut self, outputs: &Outputs) {
        self.mosaic
            .floated
            .retain(|id| self.windows.contains_key(id));
        if self.mosaic.floated.is_empty() {
            self.mosaic.covers.clear();
            return;
        }
        // Just maximized, the window with the focus, or whose dialog has it,
        // goes over the floated ones, which it was under as a tile.
        let covering = self.windows.iter().filter(|(_, w)| covers(w.layout));
        let covering = covering.map(|(id, _)| *id).collect();
        let before = std::mem::replace(&mut self.mosaic.covers, covering);
        let parents = self.transient_parents();
        if let Some(focused) = self.model.focused() {
            let newly = |id| self.mosaic.covers.contains(id) && !before.contains(id);
            if crate::transient_family::ancestors(focused, &parents)
                .iter()
                .any(newly)
            {
                self.raise_family(focused);
            }
        }
        let workspace = self.model.active_workspace();
        let flagged = |flag: &dyn Fn(u64) -> bool| {
            let own = self.windows.keys().copied().filter(|id| flag(*id));
            crate::transient_family::inherit_flags(
                &parents,
                &own.collect(),
                self.windows.keys().copied(),
            )
        };
        let floated = flagged(&|id| self.mosaic.floated.contains(&id));
        // Always on Top windows and launchers have layers of their own.
        let on_top = flagged(&|id| self.is_above(id) || self.is_launcher(id));
        let mut stacking = self.stacking.clone();
        for (output, _) in outputs {
            let slots: Vec<usize> = (0..stacking.len())
                .filter(|slot| {
                    let id = stacking[*slot];
                    !on_top.contains(&id) && self.mosaic_shows(id, workspace, output, outputs)
                })
                .collect();
            let mut ids: Vec<u64> = slots.iter().map(|slot| stacking[*slot]).collect();
            for run in ids.chunk_by_mut(|_, next| !covers(self.windows[next].layout)) {
                run.sort_by_key(|id| floated.contains(id) && !covers(self.windows[id].layout));
            }
            for (slot, id) in slots.into_iter().zip(ids) {
                stacking[slot] = id;
            }
        }
        if stacking != self.stacking {
            self.stacking = stacking;
            self.pointer_scene_dirty.set(true);
        }
    }

    /// Whether Mosaic is arranging windows now (on, and not in scroll mode).
    pub(super) fn mosaic_active(&self) -> bool {
        self.mosaic.enabled && self.mode != SessionMode::Scroll
    }

    /// Mosaic's arrangement now, for [`crate::mosaic_events`]; `None` when
    /// it is not arranging windows.
    pub fn mosaic_snapshot(&self) -> Option<crate::mosaic_events::Snapshot> {
        if !self.mosaic_active() {
            return None;
        }
        let active = self.model.active_workspace();
        let arranged: BTreeSet<u64> = self
            .windows
            .iter()
            .filter(|(id, window)| {
                window.layout == WindowLayout::Floating
                    && !window.unplaced
                    && !window.minimized
                    && !self.mosaic.floated.contains(*id)
                    && !self.is_launcher(**id)
                    && self.transient_parent(**id).is_none()
            })
            .map(|(id, _)| *id)
            .collect();
        // Only the active workspace's layout is up to date, and not where
        // a covering window holds it: it may list windows that have left.
        let laid_out = || {
            let outputs = self.mosaic.outputs.values();
            outputs
                .filter(|layout| !layout.covered.contains_key(&active))
                .filter_map(|layout| layout.last.get(&active))
        };
        let here = |id: &u64| arranged.contains(id) && self.mosaic_workspace(*id) == Some(active);
        let tiled = laid_out()
            .flat_map(|last| last.tiled.iter().map(|(id, _)| *id))
            .filter(here)
            .collect();
        let overflowed = laid_out()
            .flat_map(|last| last.overflow.iter().copied())
            .filter(here)
            .collect();
        // Not one back from scroll mode that is only choosing its size
        // again: it opened before.
        let unplaced = self
            .windows
            .iter()
            .filter(|(_, window)| window.unplaced && !window.awaits_own_size);
        Some(crate::mosaic_events::Snapshot {
            windows: self.windows.keys().copied().collect(),
            opening: unplaced
                .map(|(id, _)| *id)
                .chain(self.opening.keys().copied())
                .collect(),
            tiled,
            overflowed,
            workspace: active,
            everywhere: arranged
                .iter()
                .copied()
                .filter(|id| self.on_all_workspaces(*id))
                .collect(),
            arranged,
            drops: self.mosaic.drops,
            grabbed: self.grab_active(),
        })
    }

    /// Note that the user let go of window `id`, dragged by pointer or touch:
    /// one Mosaic would tile, not a dialog or a window floated above it.
    pub(super) fn note_mosaic_drop(&mut self, id: u64) {
        if self.mosaic_floated(id) == Some(false) {
            self.mosaic.drops = self.mosaic.drops.wrapping_add(1);
        }
    }

    /// Whether a window is still drawn on its way to its place.
    pub fn mosaic_animating(&self) -> bool {
        !self.mosaic.springs.is_empty()
    }

    /// Whether the springs still name window `id`.
    pub(super) fn mosaic_springs_name(&self, id: u64) -> bool {
        self.mosaic.springs.contains_key(&id)
    }

    /// Land `id`: it is drawn at its geometry from now on.
    pub(super) fn mosaic_land(&mut self, id: u64) {
        if self.mosaic.springs.remove(&id).is_some() {
            self.mosaic_moved();
        }
    }

    /// Windows are drawn elsewhere than last frame: the one under a
    /// resting pointer may be another, or be at another point of it.
    fn mosaic_moved(&self) {
        self.pointer_scene_dirty.set(true);
        self.pointer_scene_moved.set(true);
    }

    /// Land `id` with its parents and dialogs, which stay together: the
    /// user grabs it, or it is hidden.
    pub(super) fn mosaic_land_family(&mut self, id: u64) {
        if self.mosaic.springs.is_empty() {
            return;
        }
        let root = self.mosaic_root(id);
        let family: Vec<u64> = self
            .mosaic
            .springs
            .keys()
            .copied()
            .filter(|other| self.mosaic_root(*other) == root)
            .collect();
        for id in family {
            self.mosaic_land(id);
        }
    }

    /// Land every window, as when motion is turned off.
    pub(super) fn mosaic_land_all(&mut self) {
        if self.mosaic.springs.is_empty() {
            return;
        }
        self.mosaic.springs.clear();
        self.mosaic_moved();
    }

    /// End `id`'s spring where it is drawn, for the size-change transition
    /// that draws it from there on.
    pub(super) fn mosaic_take_spring(&mut self, id: u64) -> Option<Rectangle<i32, Logical>> {
        let own = self.mosaic.springs.remove(&id)?;
        self.mosaic_moved();
        Some(own.spring.value())
    }

    /// Advance the springs `dt` seconds, once per frame; true while any
    /// window is still short of its place. A spring whose target changed
    /// goes on from where the window is drawn, at its current speed. A
    /// window out of view or in the stash lands: nothing unseen keeps
    /// frames coming.
    pub fn step_mosaic(&mut self, dt: f64) -> bool {
        if self.mosaic.springs.is_empty() {
            return false;
        }
        let animate = self.animations_enabled && self.mode != SessionMode::Scroll;
        let shown: HashSet<u64> = self
            .render_entries()
            .iter()
            .map(|entry| entry.0)
            .filter(|id| self.mosaic_stash(*id).is_none())
            .collect();
        let windows = &self.windows;
        self.mosaic
            .springs
            .retain(|id, WindowSpring { spring, fresh }| {
                let Some(window) = windows.get(id).filter(|w| {
                    animate && w.layout == WindowLayout::Floating && shown.contains(id)
                }) else {
                    return false;
                };
                spring.retarget(window.geometry);
                std::mem::take(fresh) || spring.step(dt, true)
            });
        self.mosaic_moved();
        let running = self.mosaic_animating();
        self.mosaic.spring_frames += u64::from(running);
        running
    }

    /// Where `id` is drawn while it springs to its place; `None` when it
    /// does not. One in the stash is drawn in its slot instead.
    pub(super) fn mosaic_drawn(&self, id: u64) -> Option<Rectangle<i32, Logical>> {
        let own = self.mosaic.springs.get(&id)?;
        (self.mode != SessionMode::Scroll
            && self.window_layout(id) == Some(WindowLayout::Floating)
            && self.mosaic_stash(id).is_none())
        .then(|| own.spring.value())
    }

    /// How much to scale `id`, whose client committed `committed`, to draw
    /// it where it springs to its place; `None` when it does not.
    pub fn mosaic_scale(&self, id: u64, committed: Size<i32, Logical>) -> Option<(f64, f64)> {
        let drawn = self.mosaic_drawn(id)?.size;
        (committed.w > 0 && committed.h > 0).then(|| {
            (
                f64::from(drawn.w) / f64::from(committed.w),
                f64::from(drawn.h) / f64::from(committed.h),
            )
        })
    }

    /// Where every window of `output`'s last arrangement is drawn, and
    /// every dialog: each springs from there to its place in the next one,
    /// a dialog in step with the window it is over. Windows that join (just
    /// opened, restored or moved from another output) are not in it, nor is
    /// one whose size-change transition already draws its way, or that
    /// follows a drag. A stashed window is drawn in its slot, so it comes
    /// forward from its miniature, and the dialogs hidden with it as well.
    fn mosaic_departing(&self, output: &str) -> Vec<(u64, Rectangle<i32, Logical>)> {
        let Some(layout) = self
            .mosaic
            .outputs
            .get(output)
            .filter(|layout| self.animations_enabled && !layout.last.is_empty())
        else {
            return Vec::new();
        };
        let parents = self.transient_parents();
        layout
            .ranked
            .iter()
            .map(|tile| tile.id)
            .chain(parents.keys().copied())
            .filter(|id| !self.size_changes.holds(*id) && !self.toplevel_dragged(*id))
            // Its minimize effect starts from the slot by itself.
            .filter(|id| self.windows.get(id).is_some_and(|w| !w.minimized))
            .filter_map(|id| {
                if let Some((slot, _)) = self.mosaic_stash(id) {
                    return Some((id, slot));
                }
                let mut from = self.render_geometry(id)?;
                if let Some(parent) = self.mosaic_waits_for(id, &parents) {
                    from.loc += self.mosaic_stash(parent)?.0.loc - self.geometry(parent)?.loc;
                }
                Some((id, from))
            })
            .collect()
    }

    /// Start a spring for every window no longer drawn at its place. The
    /// first frame ([`Self::step_mosaic`]) points it there. One now in the
    /// stash is drawn in its slot at once, its dialogs hidden.
    fn mosaic_depart(&mut self, departing: Vec<(u64, Rectangle<i32, Logical>)>) {
        let hidden = self.mosaic_hidden_dialogs();
        for (id, from) in departing {
            if hidden.contains(&id) || self.mosaic_stash(id).is_some() {
                self.mosaic_land(id);
            } else if self.geometry(id).is_some_and(|to| to != from) {
                self.mosaic
                    .springs
                    .entry(id)
                    .or_insert_with(|| WindowSpring {
                        spring: ColumnSpring::new(from, from),
                        fresh: true,
                    });
            }
        }
    }

    /// The last arrangement, for `TUNA_COMPOSITOR_STATE`: the primary
    /// output's at the top level, and every output's under `outputs`.
    pub fn mosaic_summary(&self) -> serde_json::Value {
        let outputs = &self.mosaic.outputs;
        let active = self.model.active_workspace();
        let mut summary = self
            .mosaic
            .primary
            .as_ref()
            .and_then(|name| outputs.get(name))
            .map_or_else(
                || OutputLayout::default().summary(active),
                |layout| layout.summary(active),
            );
        let moved: Vec<_> = self
            .mosaic
            .moved
            .iter()
            .map(|(id, moved)| serde_json::json!({"id": id, "home": moved.home}))
            .collect();
        let own_sizes: serde_json::Map<_, _> = self
            .mosaic
            .own
            .iter()
            .map(|(id, (w, h))| (id.to_string(), serde_json::json!([w, h])))
            .collect();
        let drawn: serde_json::Map<_, _> = self
            .mosaic
            .springs
            .keys()
            .filter_map(|id| {
                let r = self.mosaic_drawn(*id)?;
                Some((
                    id.to_string(),
                    serde_json::json!([r.loc.x, r.loc.y, r.size.w, r.size.h]),
                ))
            })
            .collect();
        let connected: serde_json::Map<_, _> = outputs
            .iter()
            .filter(|(_, layout)| !layout.last.is_empty())
            .map(|(name, layout)| (name.clone(), layout.summary(active).into()))
            .collect();
        for (key, value) in [
            ("enabled", serde_json::json!(self.mosaic.enabled)),
            ("active", serde_json::json!(self.mosaic_active())),
            (
                "overflow_policy",
                serde_json::json!(self.mosaic.policy.nick()),
            ),
            ("moved", serde_json::json!(moved)),
            ("floated", serde_json::json!(self.mosaic.floated)),
            ("own_sizes", own_sizes.into()),
            ("drawn", drawn.into()),
            (
                "spring_frames",
                serde_json::json!(self.mosaic.spring_frames),
            ),
            ("outputs", connected.into()),
        ] {
            summary.insert(key.to_owned(), value);
        }
        summary.into()
    }

    /// Whether window `id` lies mostly on `output`.
    fn mosaic_on_output(&self, id: u64, output: &str, outputs: &Outputs) -> bool {
        self.windows
            .get(&id)
            .and_then(|window| Self::output_of(window.geometry, outputs))
            .is_some_and(|(name, _)| name == output)
    }

    /// Whether window `id`, in any state, is on `workspace` and `output`.
    fn mosaic_beside(&self, id: u64, workspace: u32, output: &str, outputs: &Outputs) -> bool {
        self.model
            .window(id)
            .is_some_and(|entry| entry.workspace == workspace || entry.on_all_workspaces)
            && self.mosaic_on_output(id, output, outputs)
    }

    /// Whether `id` takes part in the arrangement of `workspace` on
    /// `output`.
    fn mosaic_member(&self, id: u64, workspace: u32, output: &str, outputs: &Outputs) -> bool {
        let Some(window) = self.windows.get(&id) else {
            return false;
        };
        self.mosaic_beside(id, workspace, output, outputs)
            && window.layout == WindowLayout::Floating
            && !window.unplaced
            && !window.minimized
            && !window.scratch_overlay
            && window.surface.alive()
            && !self.mosaic.floated.contains(&id)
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

    /// The size `id` was just restored to, while its client still shows
    /// the maximized buffer: `committed` is that buffer's size.
    fn mosaic_restoring(
        &self,
        id: u64,
        committed: Size<i32, Logical>,
    ) -> Option<Size<i32, Logical>> {
        let covering = *self.mosaic.covering.get(&id)?;
        let restored = self.windows.get(&id)?.geometry.size;
        (covering == committed && restored != committed).then_some(restored)
    }

    /// `id`'s own size now that it `committed` this one: a committed size
    /// Mosaic did not ask for is the window's choice (or the user's). A
    /// commit answering one of Mosaic's requests (even an older one,
    /// overtaken by a newer layout before the client answered) leaves the
    /// own size alone.
    fn mosaic_next_own(&self, id: u64, committed: Size<i32, Logical>) -> (i32, i32) {
        let own = self.mosaic.own.get(&id).copied();
        if let Some(restored) = self.mosaic_restoring(id, committed) {
            return own.unwrap_or((restored.w, restored.h));
        }
        let committed = (committed.w, committed.h);
        let asks = self
            .mosaic
            .requested
            .get(&id)
            .map_or(&[][..], Vec::as_slice);
        match own {
            // Not answered yet, or answering a request.
            Some(own)
                if !asks.is_empty()
                    && (near(committed, own) || asks.iter().any(|ask| near(committed, *ask))) =>
            {
                own
            }
            // Something else chose this size.
            _ => committed,
        }
    }

    /// Follow `id`'s own size ([`mosaic_next_own`](Self::mosaic_next_own))
    /// and which of Mosaic's requests its commit answers.
    fn mosaic_track_own(&mut self, id: u64, committed: Size<i32, Logical>) {
        let own = self.mosaic_next_own(id, committed);
        let restoring = self.mosaic_restoring(id, committed).is_some();
        let before = self.mosaic.own.insert(id, own);
        if restoring {
            return;
        }
        // Its answer: not the stand-in `mosaic_size` gives before it.
        if self
            .windows
            .get(&id)
            .is_some_and(|w| !shows_managed_layout(&w.surface))
        {
            self.mosaic.covering.remove(&id);
        }
        let asks = self.mosaic.requested.get(&id);
        let Some(&last) = asks.and_then(|asks| asks.last()) else {
            return;
        };
        if near((committed.w, committed.h), last) {
            // The current request took effect: older ones are moot, and
            // back at its own size there is nothing left to track.
            if near(last, own) {
                self.mosaic.requested.remove(&id);
            } else {
                self.mosaic.requested.insert(id, vec![last]);
            }
        } else if before.is_some_and(|before| before != own) {
            // Something else chose this size.
            self.mosaic.requested.remove(&id);
        }
    }

    /// The tile for member `id`: its own size, and how far it may shrink.
    fn mosaic_tile(&self, id: u64) -> Option<Tile> {
        let own = *self.mosaic.own.get(&id)?;
        Some(self.mosaic_tile_sized(id, own))
    }

    /// The tile for member `id` if its own size is `(w, h)`.
    fn mosaic_tile_sized(&self, id: u64, (w, h): (i32, i32)) -> Tile {
        let (min, max) = self.size_hints(id);
        // A fixed-size window: its client's minimum and maximum agree.
        if min.w > 0 && min.h > 0 && (min.w, min.h) == (max.w, max.h) {
            return Tile::fixed(id, w, h);
        }
        Tile::shrinkable(id, w, h, min.w.max(MIN_TILE.0), min.h.max(MIN_TILE.1))
    }

    /// `tiles` with recency ranks for `output`'s layout: from the focus
    /// history (a dialog's use is its parent's; never focused is last), or
    /// those of the last layout if nothing else about the tiles changed.
    fn mosaic_ranked(&self, output: &str, tiles: Vec<Tile>) -> Vec<Tile> {
        let last = self
            .mosaic
            .outputs
            .get(output)
            .map_or(&[][..], |layout| &layout.ranked);
        if last
            .iter()
            .map(|t| t.with_recency(0))
            .eq(tiles.iter().copied())
        {
            return last.to_vec();
        }
        let used: Vec<u64> = self
            .focus_history
            .iter()
            .filter_map(|id| self.application_window(*id))
            .collect();
        tiles
            .into_iter()
            .map(|tile| {
                let rank = used.iter().position(|id| *id == tile.id);
                tile.with_recency(rank.unwrap_or(used.len()) as u32)
            })
            .collect()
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

    /// Give every window Mosaic shrank its own size back, and move those
    /// that then leave their output's work area just enough to fit it
    /// (#2246). One larger than the work area goes to its top left corner.
    fn mosaic_restore_sizes(&mut self, state: &State) {
        let shrunk: Vec<(u64, (i32, i32))> = self
            .mosaic
            .requested
            .keys()
            .filter_map(|id| Some((*id, *self.mosaic.own.get(id)?)))
            .collect();
        let mut moved = HashMap::new();
        for (id, own) in shrunk {
            let Some(shrunk) = self
                .windows
                .get(&id)
                .filter(|w| w.layout == WindowLayout::Floating)
                .map(|w| w.geometry)
            else {
                continue;
            };
            // The output it is on now, before it grows over another one.
            let work = self.window_work_area(state, id);
            self.mosaic_request_size(id, own);
            let (Some(work), Some(window)) = (work, self.windows.get_mut(&id)) else {
                continue;
            };
            let size = window.geometry.size;
            if size == shrunk.size || work.size.w <= 0 || work.size.h <= 0 {
                continue;
            }
            let fit =
                |at: i32, len: i32, start: i32, room: i32| at.min(start + room - len).max(start);
            let old = shrunk.loc;
            let x = fit(old.x, size.w, work.loc.x, work.size.w);
            let y = fit(old.y, size.h, work.loc.y, work.size.h);
            if (x, y) != (old.x, old.y) {
                window.geometry.loc = (x, y).into();
                moved.insert(id, (x - old.x, y - old.y));
            }
        }
        self.mosaic_carry_transients(&moved);
        self.pointer_scene_dirty.set(true);
    }

    /// Whether maximized or fullscreen window `id` covers the work area of
    /// `workspace` on `output`.
    fn mosaic_covers(&self, id: u64, workspace: u32, output: &str, outputs: &Outputs) -> bool {
        self.windows
            .get(&id)
            .is_some_and(|window| covers(window.layout))
            && self.mosaic_shows(id, workspace, output, outputs)
    }

    /// Whether window `id`, in any layout, is shown on `workspace` on
    /// `output`.
    fn mosaic_shows(&self, id: u64, workspace: u32, output: &str, outputs: &Outputs) -> bool {
        self.windows
            .get(&id)
            .is_some_and(|window| !window.minimized && window.surface.alive())
            && self.mosaic_beside(id, workspace, output, outputs)
    }

    /// The windows that cover the work area of `workspace` on `output`.
    fn mosaic_covered_by(&self, workspace: u32, output: &str, outputs: &Outputs) -> Vec<u64> {
        self.windows
            .keys()
            .copied()
            .filter(|id| self.mosaic_covers(*id, workspace, output, outputs))
            .collect()
    }

    /// Whether any window covers the work area of `workspace` on `output`.
    fn mosaic_covered(&self, workspace: u32, output: &str, outputs: &Outputs) -> bool {
        self.windows
            .keys()
            .any(|id| self.mosaic_covers(*id, workspace, output, outputs))
    }

    /// The work area of the output at `rect`, in global coordinates.
    fn mosaic_full_area(state: &State, rect: Rectangle<i32, Logical>) -> Rect {
        let work = Self::placement_work_area(state, Some(rect));
        Rect::new(work.loc.x, work.loc.y, work.size.w, work.size.h)
    }

    /// Where Mosaic lays `workspace` out on `output`, at `rect`, in global
    /// coordinates: the work area, or the half of it beside the windows
    /// tiled to the other side.
    fn mosaic_work_area(
        &self,
        state: &State,
        workspace: u32,
        output: &str,
        rect: Rectangle<i32, Logical>,
        outputs: &Outputs,
    ) -> Rect {
        let full = Self::mosaic_full_area(state, rect);
        let (mut left, mut right) = (false, false);
        // A dialog of a minimized window is out of sight with it.
        let hidden = self.hidden_by_minimize();
        for (id, window) in &self.windows {
            let WindowLayout::Tiled(side) = window.layout else {
                continue;
            };
            if !hidden.contains(id) && self.mosaic_shows(*id, workspace, output, outputs) {
                match side {
                    TileSide::Left | TileSide::TopLeft | TileSide::BottomLeft => left = true,
                    TileSide::Right | TileSide::TopRight | TileSide::BottomRight => right = true,
                }
            }
        }
        // The halves of `half_of`: the left one rounds down.
        let half = full.w / 2;
        let (x, w) = match (left, right) {
            (true, false) => (full.x + half, full.w - half),
            (false, true) => (full.x, half),
            _ => (full.x, full.w),
        };
        Rect::new(x, full.y, w, full.h)
    }

    /// The window focus counts for: a dialog's focus is its topmost
    /// parent's, so a stashed window's dialog brings the window forward.
    fn mosaic_focused(&self) -> Option<u64> {
        self.model.focused().map(|id| self.mosaic_root(id))
    }

    /// The topmost parent of dialog `id`, or `id` itself.
    fn mosaic_root(&self, id: u64) -> u64 {
        crate::transient_family::ancestors(id, &self.transient_parents())
            .last()
            .copied()
            .unwrap_or(id)
    }

    /// Have every output arrange again, whatever changed.
    fn mosaic_forget_applied(&mut self) {
        for layout in self.mosaic.outputs.values_mut() {
            layout.applied = None;
        }
    }

    /// Mosaic is not arranging: nothing is applied, covered or stashed.
    fn mosaic_forget_arrangement(&mut self) {
        for layout in self.mosaic.outputs.values_mut() {
            layout.lifted.clear();
            layout.ranked.clear();
            let covered = std::mem::take(&mut layout.covered);
            if layout.applied.take().is_some() || !covered.is_empty() {
                self.pointer_scene_dirty.set(true);
            }
        }
    }

    /// Re-arrange the active workspace when its inputs changed (a window
    /// mapped, closed, was resized, (un)minimized or (un)maximized; the
    /// workspace or the work area changed). Runs once per refresh.
    pub(super) fn refresh_mosaic(&mut self, state: &mut State) {
        if std::mem::take(&mut self.mosaic.restore) {
            self.mosaic_restore_sizes(state);
        }
        if !self.mosaic_active() {
            self.mosaic.held = false;
            self.mosaic_forget_arrangement();
            self.mosaic_forget_moves();
            self.mosaic.covering.clear();
            return;
        }
        self.mosaic_track_covering();
        self.arrange_mosaic(state);
        self.mosaic_stack_floated(&state.output_slices());
        self.plan_mosaic_moves(state);
    }

    /// Remember what every maximized or fullscreen window committed.
    fn mosaic_track_covering(&mut self) {
        let windows = &self.windows;
        self.mosaic
            .covering
            .retain(|id, _| windows.contains_key(id));
        for (id, window) in windows {
            if !covers(window.layout) {
                continue;
            }
            let committed = window
                .surface
                .wl_surface()
                .and_then(|surface| committed_size(surface.as_ref()));
            if let Some(size) = committed {
                self.mosaic.covering.insert(*id, size);
            }
        }
    }

    /// Lay the active workspace out on each output where anything changed.
    fn arrange_mosaic(&mut self, state: &mut State) {
        // Never move windows under the user's pointer grab: a resize
        // re-commits sizes and would re-arrange on every step.
        // What covers them can still change: the grab may have dragged a
        // window off maximize.
        if self.grab_active() {
            self.mosaic.held = true;
            self.mosaic_track_covered(&state.output_slices());
            return;
        }
        if std::mem::take(&mut self.mosaic.held) {
            self.mosaic_forget_applied();
        }
        self.mosaic_track_floated();
        let workspace = self.model.active_workspace();
        let outputs = state.output_slices();
        self.mosaic.primary = state.primary_output_name();
        self.mosaic_track_orders(&outputs);
        self.mosaic_track_covered(&outputs);
        for (output, rect) in &outputs {
            // A maximized or fullscreen window covers everything there:
            // hold the layout, and apply it once that window is restored.
            if !self.mosaic_covered(workspace, output, &outputs) {
                let full = Self::mosaic_full_area(state, *rect);
                let work = self.mosaic_work_area(state, workspace, output, *rect, &outputs);
                self.arrange_mosaic_output(workspace, output, full, work, &outputs);
            }
        }
    }

    /// Note what covers each workspace on each output, and which stashed
    /// windows are lifted out of their slot meanwhile. The slots take input
    /// or not with it, so the pointer picks again on a change.
    fn mosaic_track_covered(&mut self, outputs: &Outputs) {
        let mut workspaces = self.model.workspaces().to_vec();
        workspaces.push(self.model.active_workspace());
        let focused = self.mosaic_focused();
        let grabbed = self.grab_window().map(|id| self.mosaic_root(id));
        let height = |id: &u64| self.stacking.iter().position(|other| other == id);
        let mut tracked = Vec::new();
        for (output, _) in outputs {
            let Some(layout) = self.mosaic.outputs.get(output) else {
                continue;
            };
            let mut covered: HashMap<u32, Vec<u64>> = HashMap::new();
            for workspace in &workspaces {
                let mut by = self.mosaic_covered_by(*workspace, output, outputs);
                if !by.is_empty() {
                    by.sort_unstable();
                    covered.insert(*workspace, by);
                }
            }
            let lifted: HashSet<u64> = layout
                .order
                .iter()
                .copied()
                .filter(|id| {
                    let covering = self
                        .mosaic_workspace(*id)
                        .and_then(|workspace| covered.get(&workspace));
                    grabbed == Some(*id)
                        || covering.is_some_and(|covering| {
                            covering.contains(id)
                                || ((focused == Some(*id) || layout.lifted.contains(id))
                                    && covering.iter().all(|other| height(id) > height(other)))
                        })
                })
                .collect();
            if layout.covered != covered || layout.lifted != lifted {
                tracked.push((output.clone(), covered, lifted));
            }
        }
        for (output, covered, lifted) in tracked {
            if let Some(layout) = self.mosaic.outputs.get_mut(&output) {
                layout.covered = covered;
                layout.lifted = lifted;
                self.pointer_scene_dirty.set(true);
            }
        }
    }

    /// Follow windows opening, closing and changing output, and outputs
    /// coming and going.
    fn mosaic_track_orders(&mut self, outputs: &Outputs) {
        let mut layouts = std::mem::take(&mut self.mosaic.outputs);
        let mut saved = std::mem::take(&mut self.mosaic.saved);
        let orders = layouts
            .iter_mut()
            .map(|(name, layout)| (name.clone(), std::mem::take(&mut layout.order)))
            .collect();
        for (name, order) in self.mosaic_next_orders(orders, &mut saved, outputs) {
            layouts.entry(name).or_default().order = order;
        }
        self.mosaic.saved = saved;
        let mut workspaces = self.model.workspaces().to_vec();
        workspaces.push(self.model.active_workspace());
        let windows = &self.windows;
        self.mosaic.own.retain(|id, _| windows.contains_key(id));
        self.mosaic
            .requested
            .retain(|id, _| windows.contains_key(id));
        layouts.retain(|name, layout| {
            let connected = outputs.iter().any(|(output, _)| output == name);
            if !connected {
                layout.applied = None;
                layout.last.clear();
                layout.covered.clear();
                layout.lifted.clear();
            }
            layout.last.retain(|kept, _| workspaces.contains(kept));
            layout.front.retain(|kept, _| workspaces.contains(kept));
            connected || !layout.order.is_empty()
        });
        self.mosaic.outputs = layouts;
    }

    /// Every output's layout order after `orders`, by output name, with
    /// the windows there are now. `saved` places those that just opened.
    fn mosaic_next_orders(
        &self,
        mut orders: BTreeMap<String, Vec<u64>>,
        saved: &mut SavedOrder,
        outputs: &Outputs,
    ) -> BTreeMap<String, Vec<u64>> {
        // Windows already laid out somewhere: on another output they are
        // the newest, whatever place the user's drags gave their app.
        let known: Vec<u64> = orders.values().flatten().copied().collect();
        let windows = &self.windows;
        saved.retain_windows(|id| windows.contains_key(&id));
        let connected = |name: &String| outputs.iter().any(|(output, _)| output == name);
        for (name, order) in &mut orders {
            order.retain(|id| {
                windows.get(id).is_some_and(|window| {
                    // An unplugged output remembers its windows, which are
                    // on another one meanwhile.
                    !connected(name)
                        || Self::output_of(window.geometry, outputs)
                            .is_none_or(|(output, _)| output == name)
                })
            });
        }
        // Windows from an unplugged output come in that output's order,
        // then the others, oldest first. One that just opened takes the
        // place the user's drags gave its app.
        let mut ids: Vec<u64> = windows.keys().copied().collect();
        ids.sort_unstable();
        let unplugged: Vec<u64> = orders
            .iter()
            .filter(|(name, _)| !connected(name))
            .flat_map(|(_, order)| order.iter().copied())
            .collect();
        for (output, _) in outputs {
            let order = orders.entry(output.clone()).or_default();
            for id in unplugged.iter().chain(&ids) {
                let Some(workspace) = self.model.window(*id).map(|entry| entry.workspace) else {
                    continue;
                };
                if !order.contains(id) && self.mosaic_member(*id, workspace, output, outputs) {
                    let at = if known.contains(id) {
                        order.len()
                    } else {
                        self.mosaic_place(saved, *id, order, |wm, other| {
                            wm.mosaic_beside(other, workspace, output, outputs)
                        })
                    };
                    order.insert(at, *id);
                }
            }
        }
        orders
    }

    /// The windows arranged on `workspace` of `output`, in layout order.
    fn mosaic_members(&self, workspace: u32, output: &str, outputs: &Outputs) -> Vec<u64> {
        self.mosaic
            .outputs
            .get(output)
            .map_or(&[][..], |layout| &layout.order)
            .iter()
            .copied()
            .filter(|id| self.mosaic_member(*id, workspace, output, outputs))
            .collect()
    }

    /// Lay `workspace` out on `output`, if anything changed there.
    fn arrange_mosaic_output(
        &mut self,
        workspace: u32,
        output: &str,
        full: Rect,
        work: Rect,
        outputs: &Outputs,
    ) {
        let members = self.mosaic_members(workspace, output, outputs);
        for id in &members {
            if let Some(size) = self.mosaic_size(*id) {
                self.mosaic_track_own(*id, size);
            }
        }
        let tiles: Vec<Tile> = members
            .iter()
            .filter_map(|id| self.mosaic_tile(*id))
            .collect();
        let tiles = self.mosaic_ranked(output, tiles);
        let inputs = Inputs {
            workspace,
            work,
            focused: self
                .mosaic_focused()
                .filter(|id| tiles.iter().any(|tile| tile.id == *id)),
            tiles,
        };
        let Some(layout) = self.mosaic.outputs.get(output) else {
            return;
        };
        if layout.applied.as_ref() == Some(&inputs) {
            return;
        }
        let arranged = mosaic_layout::layout(work, &inputs.tiles);
        let mut targets: Vec<(u64, (i32, i32))> = arranged
            .placed
            .iter()
            .map(|(id, rect)| (*id, (rect.x, rect.y)))
            .collect();
        // Overflowing windows are transient: one is in front, the rest are
        // drawn in stash slots. Each keeps its own place on screen, centred
        // as it starts to overflow, as a new window would open in GNOME.
        let mut overflow: Vec<u64> = arranged.overflow.clone();
        overflow.sort_by_key(|id| layout.order.iter().position(|o| o == id));
        let previous = layout.last.get(&workspace);
        let previous_front = layout.front.get(&workspace).copied();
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
        let overflowing: &[u64] = previous.map_or(&[], |last| last.overflow.as_slice());
        let resized = previous.is_some_and(|last| last.work != work);
        let mut stash = Vec::new();
        let mut slot_index = 0;
        for id in &overflow {
            let Some(tile) = inputs.tiles.iter().find(|t| t.id == *id) else {
                continue;
            };
            // Also one the new work area no longer holds, as when a window
            // is tiled beside it.
            let outside = resized
                && self.windows.get(id).is_some_and(|window| {
                    let g = window.geometry;
                    !Rectangle::<i32, Logical>::new(
                        (work.x, work.y).into(),
                        (work.w, work.h).into(),
                    )
                    .contains_rect(g)
                });
            if !overflowing.contains(id) || outside {
                // One wider than the free half reaches under the tile.
                let rect = mosaic_layout::centred(work, tile.w, tile.h);
                let rect = mosaic_layout::kept_inside(full, rect);
                targets.push((*id, (rect.x, rect.y)));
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
        let departing = self.mosaic_departing(output);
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
        let carried = self.mosaic_carry_transients(&moved);
        if resized || work != full {
            self.mosaic_keep_carried(full, &carried);
        }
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
            "tuna-compositor: mosaic layout output={} workspace={} tiled={} overflow={} shelves={:?} shrink={}",
            output,
            workspace,
            arranged.placed.len(),
            arranged.overflow.len(),
            arranged.shelves,
            arranged.shrink,
        );
        if let Some(layout) = self.mosaic.outputs.get_mut(output) {
            layout.last.insert(
                workspace,
                Applied {
                    work,
                    tiled: arranged.placed,
                    overflow: arranged.overflow,
                    shrink: arranged.shrink,
                    stash,
                },
            );
            match front {
                Some(front) => layout.front.insert(workspace, front),
                None => layout.front.remove(&workspace),
            };
            layout.ranked.clone_from(&inputs.tiles);
            layout.applied = Some(inputs);
        }
        self.mosaic_depart(departing);
    }

    /// Super+Ctrl+arrow (#2034): focus the neighbour of the focused window
    /// in `direction`, or with `swap` change places with it. A dialog
    /// stands for the window it belongs to. False, with nothing done, when
    /// Mosaic is not arranging windows in view: the key goes on as usual.
    pub(super) fn mosaic_chord(
        &mut self,
        state: &mut State,
        direction: Direction,
        swap: bool,
    ) -> bool {
        if !self.mosaic_active() || self.overview_open || self.session_locked {
            return false;
        }
        // Windows may have changed since the last refresh.
        self.arrange_mosaic(state);
        let Some(mut focused) = self.model.focused() else {
            return true;
        };
        // Bounded: a parent cycle a client builds cannot spin here.
        for _ in 0..8 {
            let Some(parent) = self.transient_parent(focused) else {
                break;
            };
            focused = parent;
        }
        // The layout of the output the window is on.
        let outputs = state.output_slices();
        let Some((output, _)) = self
            .windows
            .get(&focused)
            .and_then(|window| Self::output_of(window.geometry, &outputs))
        else {
            return true;
        };
        let workspace = self.model.active_workspace();
        if self.grab_active() || self.mosaic_covered(workspace, output, &outputs) {
            // The layout is held: so are its windows.
            return true;
        }
        let Some(arranged) = self.mosaic.outputs.get(output) else {
            return true;
        };
        let Some(inputs) = arranged
            .applied
            .as_ref()
            .filter(|inputs| inputs.workspace == workspace)
        else {
            return true;
        };
        // The arrangement applied: the layout is a pure function.
        let current = mosaic_layout::layout(inputs.work, &inputs.tiles);
        if swap {
            let Some(order) = current.swapped(inputs.work, &inputs.tiles, focused, direction)
            else {
                return true;
            };
            self.mosaic_reorder(output, &order, &outputs);
            // The keyboard's drag and drop: the Mosaic tour takes either.
            self.mosaic.drops = self.mosaic.drops.wrapping_add(1);
            if let Some(layout) = self.mosaic.outputs.get_mut(output) {
                // The same tiles in the new order keep their recency ranks:
                // the layout applied is the one `swapped` checked.
                layout
                    .ranked
                    .sort_by_key(|tile| order.iter().position(|id| *id == tile.id));
            }
            self.arrange_mosaic(state);
            // The neighbour may now lie under a resting pointer: the window
            // that moved keeps the focus.
            self.stick_focus(self.model.focused());
        } else {
            let tiled = current.placed.iter().any(|(id, _)| *id == focused);
            let next = if tiled {
                current.neighbour(focused, direction)
            } else {
                self.mosaic_nearest(&current, focused, direction)
            };
            if next.is_some() {
                self.focus(state, next);
            }
        }
        true
    }

    /// The tiled window whose centre is nearest that of `id`, a window
    /// outside the arrangement (one that overflows), in `direction`.
    fn mosaic_nearest(&self, layout: &Layout, id: u64, direction: Direction) -> Option<u64> {
        let from = self.windows.get(&id)?.geometry;
        layout
            .placed
            .iter()
            .filter_map(|(id, r)| {
                let dx = i64::from(2 * r.x + r.w - 2 * from.loc.x - from.size.w);
                let dy = i64::from(2 * r.y + r.h - 2 * from.loc.y - from.size.h);
                let ahead = match direction {
                    Direction::Left => dx < 0,
                    Direction::Right => dx > 0,
                    Direction::Up => dy < 0,
                    Direction::Down => dy > 0,
                };
                ahead.then_some((dx * dx + dy * dy, *id))
            })
            .min()
            .map(|(_, id)| id)
    }

    /// Move every transient window (dialogs) by the delta Mosaic moved
    /// its nearest moved ancestor, so it stays over its parent. A tiled,
    /// maximized or fullscreen one keeps its rectangle: the one it is
    /// restored to moves instead. A dialog over that rectangle of the
    /// layout stays with it.
    /// Returns those it moved, each with its delta.
    fn mosaic_carry_transients(
        &mut self,
        moved: &HashMap<u64, (i32, i32)>,
    ) -> Vec<(u64, (i32, i32))> {
        if moved.is_empty() {
            return Vec::new();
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
                if self.mosaic_over_layout(child, parent) {
                    break;
                }
                current = parent;
            }
        }
        for &(child, (dx, dy)) in &shifts {
            let window = self.windows.get_mut(&child);
            if let Some(rect) = window.and_then(carried_rect) {
                rect.loc = (rect.loc.x + dx, rect.loc.y + dy).into();
            }
        }
        shifts
    }

    /// Whether dialog `child` is over the tiled, maximized or fullscreen
    /// rectangle of `parent`, rather than the one that is restored to.
    fn mosaic_over_layout(&self, child: u64, parent: u64) -> bool {
        let (Some(child), Some(parent)) = (self.windows.get(&child), self.windows.get(&parent))
        else {
            return false;
        };
        let g = child.geometry;
        let centre = g.loc + Point::from((g.size.w / 2, g.size.h / 2));
        parent.layout != WindowLayout::Floating
            && !parent
                .restore
                .is_some_and(|restore| restore.contains(centre))
    }

    /// Keep inside `full` the dialogs that following their parent to or from
    /// the side of a tile took out of it (#3895).
    fn mosaic_keep_carried(&mut self, full: Rect, carried: &[(u64, (i32, i32))]) {
        for &(id, (dx, dy)) in carried {
            let window = self.windows.get_mut(&id);
            let Some(rect) = window.and_then(carried_rect) else {
                continue;
            };
            let now = Rect::new(rect.loc.x, rect.loc.y, rect.size.w, rect.size.h);
            let before = Rect::new(now.x - dx, now.y - dy, now.w, now.h);
            if full.contains(&before) {
                let kept = mosaic_layout::kept_inside(full, now);
                rect.loc = (kept.x, kept.y).into();
            }
        }
    }

    /// `new-workspace` (#2177): note which windows should move to another
    /// workspace, and since when.
    fn plan_mosaic_moves(&mut self, state: &State) {
        // Nothing moves between workspaces under a grab, behind the lock
        // or in the overview, which shows them: look again afterwards.
        if self.mosaic.policy != MosaicOverflow::NewWorkspace
            || self.grab_active()
            || self.session_locked
            || self.overview_open
        {
            self.mosaic.pending.clear();
            return;
        }
        let mut wanted: Vec<(u64, bool)> = self
            .mosaic_returns(state)
            .into_iter()
            .map(|id| (id, true))
            .collect();
        wanted.extend(
            self.mosaic_departures(state)
                .into_iter()
                .map(|id| (id, false)),
        );
        let previous = std::mem::take(&mut self.mosaic.pending);
        self.mosaic.pending = wanted
            .into_iter()
            .map(|(id, home)| {
                previous
                    .iter()
                    .find(|old| (old.id, old.home) == (id, home))
                    .copied()
                    .unwrap_or_else(|| Pending {
                        id,
                        home,
                        due: Instant::now() + MOVE_DEBOUNCE,
                    })
            })
            .collect();
    }

    /// The active workspace's windows that must leave it: the covering
    /// ones, and those their output has no room for, newest first. Never a
    /// window that is already alone on its output there.
    fn mosaic_departures(&self, state: &State) -> Vec<u64> {
        // A fixed number of workspaces has no room for a new one.
        if self.model.fixed_workspace_count().is_some() {
            return Vec::new();
        }
        let workspace = self.model.active_workspace();
        let outputs = state.output_slices();
        let mut leaving: Vec<u64> = outputs
            .iter()
            .flat_map(|(output, _)| self.mosaic_output_departures(workspace, output, &outputs))
            .collect();
        leaving.sort_unstable_by(|a, b| b.cmp(a));
        leaving
    }

    /// [`mosaic_departures`](Self::mosaic_departures) of one output.
    fn mosaic_output_departures(
        &self,
        workspace: u32,
        output: &str,
        outputs: &Outputs,
    ) -> Vec<u64> {
        let shown: Vec<u64> = self
            .windows
            .keys()
            .copied()
            .filter(|id| {
                self.mosaic_shows(*id, workspace, output, outputs)
                    && self.transient_parent(*id).is_none()
                    && !self.is_launcher(*id)
                    && !self.mosaic.floated.contains(id)
                    && !self.on_all_workspaces(*id)
            })
            .collect();
        if shown.len() < 2 {
            return Vec::new();
        }
        let mut leaving: Vec<u64> = shown
            .iter()
            .copied()
            .filter(|id| covers(self.windows[id].layout))
            .collect();
        // While one covers the others the layout is held, and out of date.
        if leaving.is_empty() {
            let layout = self.mosaic.outputs.get(output);
            if let Some(last) = layout.and_then(|layout| layout.last.get(&workspace)) {
                leaving.extend(last.overflow.iter().filter(|id| shown.contains(id)));
            }
        }
        leaving
    }

    /// The moved windows that fit at home again, oldest first. Forgets
    /// those that closed or that the user moved to another workspace.
    fn mosaic_returns(&mut self, state: &State) -> Vec<u64> {
        let model = &self.model;
        self.mosaic.moved.retain(|id, moved| {
            moved.home != moved.at
                && model.workspaces().contains(&moved.home)
                && model
                    .window(*id)
                    .is_some_and(|entry| entry.workspace == moved.at)
        });
        if self.mosaic.moved.is_empty() {
            return Vec::new();
        }
        let outputs = state.output_slices();
        let moved: Vec<(u64, u32, u32)> = self
            .mosaic
            .moved
            .iter()
            .map(|(id, moved)| (*id, moved.home, moved.at))
            .collect();
        let mut returning = Vec::new();
        for (id, home, at) in moved {
            // Home is that workspace on the output the window is on now.
            let Some((output, rect)) = self
                .windows
                .get(&id)
                .and_then(|window| Self::output_of(window.geometry, &outputs))
            else {
                continue;
            };
            if !self.mosaic_member(id, at, output, &outputs)
                || self.mosaic_covered(home, output, &outputs)
            {
                continue;
            }
            let work = self.mosaic_work_area(state, home, output, *rect, &outputs);
            // The home layout with this window back in its place.
            let members: Vec<u64> = self
                .mosaic
                .outputs
                .get(output)
                .map_or(&[][..], |layout| &layout.order)
                .iter()
                .copied()
                .filter(|other| *other == id || self.mosaic_member(*other, home, output, &outputs))
                .collect();
            for member in &members {
                if let Some(size) = self.mosaic_size(*member) {
                    self.mosaic_track_own(*member, size);
                }
            }
            let tiles: Vec<Tile> = members
                .iter()
                .filter_map(|member| self.mosaic_tile(*member))
                .collect();
            let Some(entry) = self.mosaic.moved.get_mut(&id) else {
                continue;
            };
            // Searching for a layout is not for every loop iteration.
            let fits = match &entry.fits {
                Some((area, old, fits)) if (*area, old) == (work, &tiles) => *fits,
                _ => {
                    let arranged = mosaic_layout::layout(work, &tiles);
                    let fits = arranged.overflow.is_empty()
                        && arranged.placed.iter().any(|(placed, _)| *placed == id);
                    entry.fits = Some((work, tiles, fits));
                    fits
                }
            };
            if fits {
                returning.push(id);
            }
        }
        returning
    }

    /// `id` and the dialogs over it, which change workspace together.
    fn mosaic_family(&self, id: u64) -> Vec<u64> {
        let parents = self.transient_parents();
        let mut family: Vec<u64> = parents
            .keys()
            .copied()
            .filter(|child| crate::transient_family::ancestors(*child, &parents).contains(&id))
            .filter(|child| *child != id)
            .collect();
        family.sort_unstable();
        family.insert(0, id);
        family
    }

    /// Move `id` alone to a new workspace after the active one. The view
    /// follows a window that has the focus.
    fn mosaic_move_away(&mut self, state: &mut State, id: u64) -> bool {
        let from = self.model.active_workspace();
        let Some(at) = from.checked_add(1) else {
            return false;
        };
        let family = self.mosaic_family(id);
        let focused = self.model.focused().filter(|id| family.contains(id));
        if !self.insert_workspace_with(id, at) {
            return false;
        }
        self.mosaic_move_dialogs(&family, at);
        // Sent on again from a workspace of its own, it keeps its home.
        self.mosaic
            .moved
            .entry(id)
            .and_modify(|moved| moved.at = at)
            .or_insert(Moved {
                home: from,
                at,
                fits: None,
            });
        eprintln!("tuna-compositor: mosaic window {id} moved to new workspace {at}");
        if focused.is_some() && self.activate_workspace(at) {
            self.apply_focus(state, focused);
        }
        true
    }

    /// Bring `id` back to the workspace it was moved from. The view
    /// follows a window that has the focus.
    fn mosaic_move_home(&mut self, state: &mut State, id: u64) -> bool {
        let Some(Moved { home, .. }) = self.mosaic.moved.remove(&id) else {
            return false;
        };
        let family = self.mosaic_family(id);
        let focused = self.model.focused().filter(|id| family.contains(id));
        if !self.mosaic_set_workspace(id, home) {
            return false;
        }
        self.mosaic_move_dialogs(&family, home);
        eprintln!("tuna-compositor: mosaic window {id} returned to workspace {home}");
        if focused.is_some() {
            if self.activate_workspace(home) {
                self.apply_focus(state, focused);
            }
        } else if self.model.focused().is_none() && self.model.active_workspace() == home {
            self.focus_topmost(state, home);
        }
        true
    }

    fn mosaic_move_dialogs(&mut self, family: &[u64], workspace: u32) {
        for dialog in family.iter().skip(1) {
            self.mosaic_set_workspace(*dialog, workspace);
        }
    }

    fn mosaic_set_workspace(&mut self, id: u64, workspace: u32) -> bool {
        self.model.update(
            id,
            WindowUpdate {
                workspace: Some(workspace),
                ..Default::default()
            },
        )
    }

    /// Follow workspaces being renumbered (old index, new index); a
    /// window whose home is gone stays on its own workspace for good.
    pub(super) fn remap_mosaic_homes(&mut self, indices: &[(u32, u32)]) {
        let remap: HashMap<u32, u32> = indices.iter().copied().collect();
        self.mosaic.moved.retain(
            |_, moved| match (remap.get(&moved.home), remap.get(&moved.at)) {
                (Some(home), Some(at)) => {
                    (moved.home, moved.at) = (*home, *at);
                    true
                }
                _ => false,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_miniature_buffer_puts_the_window_geometry_in_the_slot() {
        let slot = Rectangle::new((8, 652).into(), (256, 140).into());
        // A 1280x700 window with a 20px shadow, drawn at a fifth.
        let buffer = stash_buffer(slot, 0.2, (20, 20).into(), (1320, 740).into());
        assert_eq!((buffer.loc.x, buffer.loc.y), (4.0, 648.0));
        assert_eq!((buffer.size.w, buffer.size.h), (264.0, 148.0));
    }

    #[test]
    fn mosaic_drop_message_tells_a_swap_from_a_reorder() {
        assert_eq!(
            drop_message(3, Some(1), true),
            "tuna-compositor: mosaic window 3 swapped with 1"
        );
        assert_eq!(
            drop_message(3, Some(1), false),
            "tuna-compositor: mosaic window 3 dropped on the slot of 1"
        );
        assert_eq!(
            drop_message(3, None, false),
            "tuna-compositor: mosaic window 3 dropped in free space"
        );
    }
}
