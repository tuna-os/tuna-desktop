//! The window moved with a client drag (`xdg_toplevel_drag_v1`, see
//! [`crate::toplevel_drag`]): Mutter's toplevel drag starts a window drag
//! (`start_window_drag` in `meta-wayland-toplevel-drag.c`, an unconstrained
//! move under the drag grab's pointer).
//!
//! "The pointer" below is what drives the drag: the finger of a touch
//! drag, else the mouse ([`WindowManager::client_dnd_pos`]).
//!
//! - A shown window attached during its source's drag starts moving at
//!   once; one attached before it is shown is placed with the pointer at
//!   its offset when it is (`calc_origin_for_dragged_window`) and moves
//!   from then on. Either way it then stays at pointer − offset, the
//!   offset being relative to its window geometry.
//! - A window that is maximized or tiled, when it is attached or made so
//!   during the drag, stays put until the pointer is [`SHAKE_THRESHOLD`] from where the attach offset is on
//!   screen: vertically for a maximized one, on either axis for a tiled
//!   one (`update_move`). It then takes its floating size and follows, the
//!   pointer at the proportion of the frame it was attached at
//!   (`calculate_window_position`), also when its client or a shortcut
//!   restores or re-tiles it first. A drop before that leaves its layout
//!   alone.
//! - A window still maximized moves to the output whose work area has the
//!   pointer in its top [`SHAKE_THRESHOLD`] pixels, maximized there, and
//!   the drag goes on as if it had been attached at that point. So does one
//!   shaken loose from maximized or a tile while edge tiling was off
//!   (`shaken_loose`), maximized again there; neither the output it is on
//!   nor the one the drag last maximized it on takes it, and it holds still
//!   in the top band of any output. The motion that frees it only restores
//!   it.
//! - The dragged window takes no part in the hit test (its actor is made
//!   non-reactive), so the drag finds the targets beneath it.
//! - The window drag raises and focuses the window as it begins
//!   (`meta_window_drag_begin`); without raise-on-click it raises at the
//!   end only if it barely moved.
//! - A drop leaves the window where it is, tiled or maximized if dropped
//!   on a screen edge (`end_grab_op`); Escape returns it to where its drag
//!   began, in the layout it had (`process_mouse_move_resize_grab`). One
//!   still shaken loose that started tiled is maximized instead, where it
//!   is; one that was tiled, then maximized again elsewhere, is tiled where
//!   it was.
//!   Destroying the toplevel drag, its source or the toplevel just stops.
//! - However the drag ends, the output it leaves a window it moved on is
//!   the one that window prefers when the monitors change.
//!
//! In scroll mode, which Mutter has no counterpart for, a window of the
//! floating layer is dragged as above. A strip window leaves the layout
//! and follows the pointer above the strip; the strip under it shows the
//! insert hint and scrolls at its edges, and a drop puts the window in it,
//! as a strip move does, also on another output. Escape returns one that
//! was shown to its column and view. A strip command, a workspace change or leaving
//! scroll mode lets go of it. Launchers, dialogs on their parent and
//! fullscreen columns stay put.

use smithay::utils::{Logical, Point, Rectangle, Size};

use super::{
    floating_rect, snap_target_for_outputs_with_corners, SessionMode, Snap, StripPointer,
    WindowLayout, WindowManager,
};
use crate::focus_policy::GRAB_RAISE_THRESHOLD;
use crate::toplevel_drag::DragEnd;
use crate::State;

/// `DRAG_THRESHOLD_TO_SHAKE_THRESHOLD_FACTOR`: how many drag thresholds
/// shake a maximized or tiled window loose.
const SHAKE_THRESHOLD_FACTOR: u32 = 6;
/// Pointer travel, in logical pixels, that does.
const SHAKE_THRESHOLD: u32 = GRAB_RAISE_THRESHOLD as u32 * SHAKE_THRESHOLD_FACTOR;

/// A window following the drag-and-drop pointer.
#[derive(Debug, Clone, Copy)]
pub(super) struct ToplevelWindowDrag {
    pub(super) id: u64,
    /// Pointer hotspot relative to the window geometry when attached.
    offset: Point<i32, Logical>,
    /// The frame `offset` is a proportion of, for a window attached while
    /// maximized or tiled; otherwise `offset` holds at any size.
    frame: Option<Size<i32, Logical>>,
    /// Where `offset` was on screen when attached, which the travel that
    /// shakes the window loose counts from.
    anchor: Point<i32, Logical>,
    /// Whether it follows the pointer yet, or was held by its layout since
    /// the drag began.
    loose: bool,
    /// Mutter's `shaken_loose`: freed from maximized or a tile with edge
    /// tiling off, so the top of another output maximizes it again.
    shaken_loose: bool,
    /// Whether it was so freed from the tile its drag began in, which keeps
    /// `start`, and so the output Escape tiles it on.
    shaken_from_start_tile: bool,
    /// The output the window was last maximized on by the drag (Mutter's
    /// `target_monitor_number`), which does not take a shaken one again.
    maximized_on: Option<Rectangle<i32, Logical>>,
    /// The floating rectangle and the layout it had when the drag began.
    start: Rectangle<i32, Logical>,
    layout: WindowLayout,
    /// Where the drag last was. A lifted finger is gone by the time its
    /// drop is handled.
    pos: Point<f64, Logical>,
    /// Pointer when the drag began, and the furthest it went on either
    /// axis since (Mutter's drag threshold for raising at the end).
    pointer_start: Point<f64, Logical>,
    distance: f64,
    /// Set for a window taken out of scroll mode's strip.
    strip: Option<StripLift>,
}

/// Where a strip window was taken from.
#[derive(Debug, Clone, Copy)]
pub(super) struct StripLift {
    workspace: u32,
    /// The view offset, and whether the window was on screen, when the
    /// drag began: Escape brings both back.
    offset: f64,
    shown: bool,
}

impl WindowManager {
    /// Whether `id` is the window moved with the drag.
    pub(super) fn toplevel_dragged(&self, id: u64) -> bool {
        self.toplevel_drag.is_some_and(|drag| drag.id == id)
    }

    /// The strip window the drag has taken out of the layout.
    pub(super) fn toplevel_strip_dragged(&self) -> Option<u64> {
        let drag = self.toplevel_drag.filter(|drag| drag.strip.is_some())?;
        (self.window_layout(drag.id) == Some(WindowLayout::Strip)).then_some(drag.id)
    }

    /// Start moving toplevels attached since the last tick, if shown.
    /// Runs after new toplevels are mapped, before they are placed.
    pub(super) fn reconcile_toplevel_drag(&mut self, state: &mut State) {
        self.end_finished_toplevel_drag(state);
        let attached = state.protocols.toplevel_drag.take_attached();
        let Some((surface, offset)) = state.protocols.toplevel_drag.target() else {
            return;
        };
        if self.toplevel_drag.is_some() || !attached.contains(&surface) {
            return;
        }
        let Some(id) = self.surface_index.get(&surface).copied() else {
            return;
        };
        if self.windows.get(&id).is_some_and(|w| !w.unplaced) {
            self.start_toplevel_drag(state, id, offset, true);
        }
    }

    /// A window shown during its toplevel drag: where it goes, and the
    /// drag starts with it there.
    pub(super) fn place_toplevel_dragged(
        &self,
        state: &State,
        id: u64,
    ) -> Option<Point<i32, Logical>> {
        let (surface, offset) = state.protocols.toplevel_drag.target()?;
        if self.toplevel_drag.is_some()
            || self.surface_of(id).as_ref() != Some(&surface)
            || self.stays_put_in_scroll_mode(id)
        {
            return None;
        }
        Some(hotspot(self.client_dnd_pos(state), offset))
    }

    /// Begin the window drag of `id` once it is placed.
    pub(super) fn start_placed_toplevel_drag(&mut self, state: &mut State, id: u64) {
        if let Some((surface, offset)) = state.protocols.toplevel_drag.target() {
            if self.toplevel_drag.is_none() && self.surface_of(id).as_ref() == Some(&surface) {
                self.start_toplevel_drag(state, id, offset, false);
            }
        }
    }

    /// The drag moved: the window follows at its offset, once loose.
    pub(super) fn toplevel_drag_motion(&mut self, state: &mut State) {
        self.end_finished_toplevel_drag(state);
        let pos = self.client_dnd_pos(state);
        let Some(drag) = self.toplevel_drag.as_mut() else {
            return;
        };
        drag.pos = pos;
        drag.distance = drag
            .distance
            .max((pos.x - drag.pointer_start.x).abs())
            .max((pos.y - drag.pointer_start.y).abs());
        let ToplevelWindowDrag {
            id,
            offset,
            frame,
            anchor,
            ..
        } = *drag;
        if self.toplevel_drag.is_some_and(|drag| drag.strip.is_some()) {
            self.follow_lifted(state, id, offset);
            return;
        }
        let layout = self.window_layout(id);
        if !self.shake_loose(id, anchor) {
            self.move_held_to_pointer_output(state, id);
            return;
        }
        let shaken = !self.workspace_policy.edge_tiling;
        let from_tile = shaken && matches!(layout, Some(WindowLayout::Tiled(_)));
        if from_tile || layout == Some(WindowLayout::Maximized) {
            // Freed by this motion, which only restores it.
            if let Some(drag) = self.toplevel_drag.as_mut() {
                drag.shaken_loose |= shaken;
                drag.shaken_from_start_tile |=
                    from_tile && matches!(drag.layout, WindowLayout::Tiled(_));
            }
        } else if self.move_held_to_pointer_output(state, id) {
            return;
        }
        let pointer = hotspot(pos, (0, 0).into());
        if let Some(window) = self.windows.get_mut(&id) {
            let offset = match frame {
                Some(frame) => scaled_hotspot(offset, frame, window.geometry.size),
                None => offset,
            };
            window.geometry.loc = (
                pointer.x.saturating_sub(offset.x),
                pointer.y.saturating_sub(offset.y),
            )
                .into();
        }
        if let Some(drag) = self.toplevel_drag.as_mut() {
            drag.loose = true;
        }
    }

    /// Whether the window `id` floats, restoring a maximized or tiled one
    /// if the pointer is far enough from `anchor` (Mutter's `update_move`).
    fn shake_loose(&mut self, id: u64, anchor: Point<i32, Logical>) -> bool {
        let Some(pos) = self.toplevel_drag.map(|drag| drag.pos) else {
            return false;
        };
        let travel = hotspot(pos, anchor);
        let travel = match self.window_layout(id) {
            Some(WindowLayout::Floating) => return true,
            Some(WindowLayout::Maximized) => travel.y.unsigned_abs(),
            Some(WindowLayout::Tiled(_)) => travel.x.unsigned_abs().max(travel.y.unsigned_abs()),
            _ => return false,
        };
        travel >= SHAKE_THRESHOLD && self.restore_window(id)
    }

    /// Take the dragged window `id`, if maximized or shaken loose, to the
    /// output whose work area has the pointer near its top (the end of
    /// `update_move`): it fills that work area, restores to its origin, and
    /// the travel and the attach point count from here on. Returns whether
    /// the window stays where it is rather than follow the pointer.
    fn move_held_to_pointer_output(&mut self, state: &State, id: u64) -> bool {
        let Some(drag) = self.toplevel_drag else {
            return false;
        };
        let (shaken, maximized_on) = (drag.shaken_loose, drag.maximized_on);
        let Some(window) = self.windows.get(&id).filter(|window| {
            window.layout == WindowLayout::Maximized
                || (shaken && window.layout == WindowLayout::Floating)
        }) else {
            return false;
        };
        let loose = window.layout == WindowLayout::Floating;
        let old = window.geometry;
        let restore = floating_rect(window);
        let pointer = hotspot(drag.pos, (0, 0).into());
        let outputs = state.output_slices();
        let Some((name, output, work)) = outputs.iter().find_map(|(name, output)| {
            let work = Self::placement_work_area(state, Some(*output));
            let top = Size::from((work.size.w, work.size.h.min(SHAKE_THRESHOLD as i32)));
            Rectangle::new(work.loc, top)
                .contains(pointer)
                .then_some((name, output, work))
        }) else {
            return false;
        };
        if Self::output_of(old, &outputs).is_some_and(|(_, current)| current == output)
            || (loose && maximized_on == Some(*output))
        {
            return true;
        }
        let restore = Rectangle::new(work.loc, restore.size);
        self.settle(id);
        if let Some(window) = self.windows.get_mut(&id) {
            window.preferred_output = Some(name.clone());
            window.restore = Some(restore);
            window.restore_unplaced = false;
            window.set_layout(WindowLayout::Maximized);
            // Not through `apply_layout`, which goes by the output most of
            // the restore rectangle is on: one wider than this output may
            // reach further into the next.
            window.geometry = work;
        }
        if let Some(drag) = self.toplevel_drag.as_mut() {
            drag.anchor = pointer;
            drag.offset = pointer - work.loc;
            drag.frame = Some(work.size);
            // Escape maximizes it here from now on; one that started
            // tiled goes back to its tile's output.
            if !drag.shaken_from_start_tile {
                drag.start = restore;
            }
            drag.maximized_on = Some(*output);
            if loose {
                // Held again, as one maximized all along.
                drag.loose = false;
                drag.shaken_loose = false;
            }
        }
        self.configure(id, self.model.focused() == Some(id));
        self.note_size_change(id, old);
        eprintln!("tuna-compositor: window {id} Maximized on {name}");
        true
    }

    /// Stop the window drag whose toplevel drag ended, or whose window
    /// left it.
    pub(super) fn end_finished_toplevel_drag(&mut self, state: &mut State) {
        let ended = state.protocols.toplevel_drag.take_ended();
        let Some(drag) = self.toplevel_drag else {
            return;
        };
        let surface = self.surface_of(drag.id);
        let target = state.protocols.toplevel_drag.target();
        let valid = self.toplevel_drag_valid(state, drag);
        if valid && surface.is_some() && target.map(|(s, _)| s) == surface {
            return;
        }
        let layout = self.window_layout(drag.id);
        let how = ended
            .filter(|(ended, _)| Some(ended) == surface.as_ref())
            .map(|(_, how)| how);
        if drag.strip.is_some() {
            // A drop, or a drag or source that went away, leaves it here.
            let drop = valid && surface.is_some() && how != Some(DragEnd::Cancelled);
            self.end_strip_toplevel_drag(state, drop);
            return;
        }
        self.toplevel_drag = None;
        if !valid {
            return;
        }
        match how {
            Some(DragEnd::Cancelled) => self.return_toplevel_dragged(state, drag),
            // Held by its layout to the end, or again, it keeps it.
            Some(DragEnd::Dropped)
                if drag.loose
                    && layout == Some(WindowLayout::Floating)
                    && self.workspace_policy.edge_tiling
                    && !self.is_launcher(drag.id) =>
            {
                match snap_target_for_outputs_with_corners(
                    drag.pos,
                    &state.output_slices(),
                    state.primary_size().w,
                    self.workspace_policy.corner_tiling,
                ) {
                    Some(Snap::Maximize) => {
                        self.set_maximized(state, drag.id, true);
                    }
                    Some(Snap::Tile(side)) => {
                        self.set_tiled(state, drag.id, side);
                    }
                    None => {}
                }
            }
            _ => {}
        }
        // A drag that moved the window picks the output it returns to
        // after a monitor change, however it ended (Escape included).
        if drag.loose || drag.maximized_on.is_some() {
            self.note_preferred_output(state, drag.id);
        }
        if self.focus_policy.grab_raises_at_end(drag.distance)
            && self.windows.contains_key(&drag.id)
        {
            self.raise_family(drag.id);
        }
    }

    /// Whether the window can still be moved the way its drag began.
    fn toplevel_drag_valid(&self, state: &State, drag: ToplevelWindowDrag) -> bool {
        let Some(lift) = drag.strip else {
            // Scroll mode moves only its floating layer like this.
            return self.mode != SessionMode::Scroll
                || (self.floats_over_strip(drag.id) && !self.stays_put_in_scroll_mode(drag.id));
        };
        self.mode == SessionMode::Scroll
            && !self.overview_open
            && !state.protocols.shortcut_locked
            && self.model.active_workspace() == lift.workspace
            && self
                .model
                .window(drag.id)
                .is_some_and(|entry| entry.workspace == lift.workspace)
            && self.strip_owner_present(drag.id)
            && self.window_layout(drag.id) == Some(WindowLayout::Strip)
    }

    /// The strip window the drag holds, as a strip move of it, with where
    /// it was lifted from and where the drag is.
    pub(super) fn toplevel_strip_move(
        &self,
        state: &State,
    ) -> Option<(StripPointer, StripLift, Point<f64, Logical>)> {
        let drag = self.toplevel_drag?;
        let lift = drag.strip?;
        let owner = StripPointer {
            id: drag.id,
            button: crate::focus_policy::BUTTON_LEFT,
            workspace: lift.workspace,
            work: self.strip_owner_work_area(state, drag.id),
            offset: lift.offset,
        };
        Some((owner, lift, drag.pos))
    }

    /// Let go of a strip window: with `drop`, into the strip where the
    /// pointer is; else back into the column it is still a member of.
    pub(super) fn end_strip_toplevel_drag(&mut self, state: &mut State, drop: bool) {
        let Some((owner, lift, pos)) = self.toplevel_strip_move(state) else {
            return;
        };
        let id = owner.id;
        self.toplevel_drag = None;
        self.pointer_scene_dirty.set(true);
        if drop {
            self.commit_strip_move(state, owner, pos, true);
        } else if self.mode == SessionMode::Scroll {
            if lift.shown
                && self.windows.contains_key(&id)
                && self.model.active_workspace() == lift.workspace
            {
                self.strip_view_mut(self.strip_key_of(id)).offset = lift.offset;
            } else {
                // The column takes its place again before the view goes to
                // the focused one.
                self.relayout_strip(state);
                self.follow_focus(state);
            }
            self.relayout_strip(state);
        }
    }

    /// Take the strip window `id` out of the layout to follow the pointer.
    fn start_strip_toplevel_drag(
        &mut self,
        state: &mut State,
        id: u64,
        offset: Point<i32, Logical>,
        shown: bool,
    ) {
        if !self.takes_column(id) {
            return;
        }
        let Some(window) = self.windows.get(&id) else {
            return;
        };
        let (geometry, layout) = (window.geometry, window.layout);
        let pos = self.client_dnd_pos(state);
        let drag = ToplevelWindowDrag {
            id,
            offset,
            frame: None,
            anchor: geometry.loc,
            loose: true,
            shaken_loose: false,
            shaken_from_start_tile: false,
            maximized_on: None,
            start: geometry,
            layout,
            pos,
            pointer_start: pos,
            distance: 0.0,
            strip: Some(StripLift {
                workspace: self.model.active_workspace(),
                offset: self.strip_offset_of(&self.strip_key_of(id)),
                shown,
            }),
        };
        if !self.toplevel_drag_valid(state, drag) {
            return;
        }
        self.cancel_strip_pointer(state);
        self.settle(id);
        self.column_animations.remove(&id);
        self.toplevel_drag = Some(drag);
        self.apply_focus_raise(state, Some(id), false);
        self.relayout_strip(state);
        self.follow_lifted(state, id, offset);
    }

    /// Put the lifted strip window, and its dialogs, at the pointer.
    fn follow_lifted(&mut self, state: &State, id: u64, offset: Point<i32, Logical>) {
        let Some(pos) = self.toplevel_drag.map(|drag| drag.pos) else {
            return;
        };
        let loc = hotspot(pos, offset);
        if let Some(window) = self.windows.get_mut(&id) {
            window.geometry.loc = loc;
        }
        self.center_scroll_dialogs(state);
        self.pointer_scene_dirty.set(true);
    }

    /// Escape: the window goes back to where its drag began, in the layout
    /// it had. One made fullscreen or a scroll column meanwhile stays so.
    fn return_toplevel_dragged(&mut self, state: &mut State, drag: ToplevelWindowDrag) {
        let Some(window) = self.windows.get_mut(&drag.id) else {
            return;
        };
        let layout = window.layout;
        // Mutter's `shaken_loose` wins over the initial tile: the window is
        // maximized on the output it is on.
        if drag.shaken_loose
            && matches!(drag.layout, WindowLayout::Tiled(_))
            && matches!(
                layout,
                WindowLayout::Floating | WindowLayout::Maximized | WindowLayout::Tiled(_)
            )
        {
            self.apply_layout(state, drag.id, WindowLayout::Maximized);
            return;
        }
        if layout == drag.layout && !drag.loose {
            return;
        }
        let floating = match layout {
            WindowLayout::Floating => &mut window.geometry,
            _ => window.restore.get_or_insert(drag.start),
        };
        floating.loc = drag.start.loc;
        if drag.layout == WindowLayout::Floating {
            return;
        }
        // The layout stashes this rectangle to restore.
        floating.size = drag.start.size;
        if matches!(
            layout,
            WindowLayout::Floating | WindowLayout::Maximized | WindowLayout::Tiled(_)
        ) {
            self.apply_layout(state, drag.id, drag.layout);
        }
    }

    /// Begin the window drag of `id`; `shown`, it was on screen when it
    /// was attached, so its layout holds it until it is shaken loose.
    fn start_toplevel_drag(
        &mut self,
        state: &mut State,
        id: u64,
        offset: Point<i32, Logical>,
        shown: bool,
    ) {
        if self.stays_put_in_scroll_mode(id) {
            return;
        }
        if self.mode == SessionMode::Scroll && !self.floats_over_strip(id) {
            self.start_strip_toplevel_drag(state, id, offset, shown);
            return;
        }
        let Some((layout, geometry)) = self.windows.get(&id).map(|w| (w.layout, w.geometry)) else {
            return;
        };
        let held = shown && matches!(layout, WindowLayout::Maximized | WindowLayout::Tiled(_));
        self.settle(id);
        self.mosaic_land_family(id);
        if !held && layout != WindowLayout::Floating {
            self.restore_window(id);
        }
        let Some(start) = self.windows.get(&id).map(floating_rect) else {
            return;
        };
        let pos = self.client_dnd_pos(state);
        self.toplevel_drag = Some(ToplevelWindowDrag {
            id,
            offset,
            frame: held.then_some(geometry.size),
            // The client picks the offset.
            anchor: (
                geometry.loc.x.saturating_add(offset.x),
                geometry.loc.y.saturating_add(offset.y),
            )
                .into(),
            loose: !held,
            shaken_loose: false,
            shaken_from_start_tile: false,
            maximized_on: None,
            start,
            layout,
            pos,
            pointer_start: pos,
            distance: 0.0,
            strip: None,
        });
        let raise = self.focus_policy.grab_raises_at_start();
        self.apply_focus_raise(state, Some(id), raise);
    }

    /// Whether scroll mode keeps `id` where it is during its drag: a
    /// launcher, or a dialog on its parent, floated or not.
    fn stays_put_in_scroll_mode(&self, id: u64) -> bool {
        self.mode == SessionMode::Scroll && (self.is_launcher(id) || self.scroll_attached(id))
    }
}

/// Window geometry origin with the pointer at `pos` being `offset` inside
/// it (Mutter truncates the pointer position).
fn hotspot(pos: Point<f64, Logical>, offset: Point<i32, Logical>) -> Point<i32, Logical> {
    (
        (pos.x as i32).saturating_sub(offset.x),
        (pos.y as i32).saturating_sub(offset.y),
    )
        .into()
}

/// The hotspot `offset` of a frame of size `from`, at the same proportion
/// of one of size `to`; outside the frame it is at the nearer edge.
fn scaled_hotspot(
    offset: Point<i32, Logical>,
    from: Size<i32, Logical>,
    to: Size<i32, Logical>,
) -> Point<i32, Logical> {
    let scale = |offset: i32, from: i32, to: i32| {
        let proportion = f64::from(offset) / f64::from(from.max(1));
        (proportion.clamp(0.0, 1.0) * f64::from(to)).round() as i32
    };
    (scale(offset.x, from.w, to.w), scale(offset.y, from.h, to.h)).into()
}
