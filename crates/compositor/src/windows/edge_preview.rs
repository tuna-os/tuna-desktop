//! PaperWM's edge previews for the scroll-mode strip (#2011).
//!
//! With the next or previous column fully off screen, the pointer at that
//! edge of the screen shows a small preview of its window there
//! (`stackoverlay.js` `StackOverlay.showPreview`), and a click on it
//! focuses the column, which scrolls it into view. Nothing shows until the
//! pointer is at the edge, so the preview never covers a window in use.
//! PaperWM's optional dwell activation is not implemented.

use smithay::utils::{Logical, Point, Rectangle};

use super::{contains, SessionMode, WindowLayout, WindowManager};
use crate::{overview::Preview, State};

/// PaperWM's default `edge-preview-scale`.
const SCALE: f64 = 0.15;
/// The preview's opacity (`clone.opacity = 255 * 0.95`).
const ALPHA: f32 = 0.95;
/// How close to the edge the pointer brings the preview up, in logical
/// pixels (`_pointerIsAtEdge`).
const EDGE: f64 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Left,
    Right,
}

/// Where the pointer reached a screen edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct EdgeHover {
    side: Side,
    /// The pointer's height there, which the preview is centred on.
    y: f64,
}

/// A window of `size` scaled to its preview on `side` of a screen
/// `screen_w` wide, centred on `y` within `work`'s height.
fn placement(
    side: Side,
    y: f64,
    size: (i32, i32),
    screen_w: i32,
    work: Rectangle<i32, Logical>,
) -> Rectangle<f64, Logical> {
    let (w, h) = (f64::from(size.0) * SCALE, f64::from(size.1) * SCALE);
    let x = match side {
        Side::Left => 0.0,
        Side::Right => f64::from(screen_w) - w,
    };
    let top = f64::from(work.loc.y);
    let bottom = top + f64::from(work.size.h) - h;
    // The top wins when the work area is too short for it.
    let y = (y - h / 2.0).min(bottom).max(top);
    Rectangle::new((x, y).into(), (w, h).into())
}

impl WindowManager {
    /// The edge preview shown this frame, if any.
    pub fn edge_preview(&self, state: &State) -> Option<Preview> {
        let EdgeHover { side, y } = self.edge_hover?;
        if self.mode != SessionMode::Scroll
            || self.overview_open
            || self.grab.is_some()
            || self.workspace_slide.running()
        {
            return None;
        }
        let screen_w = state.primary_size().w;
        // The shell, a popup or a window over the strip keeps its edge.
        let edge = match side {
            Side::Left => 0.5,
            Side::Right => f64::from(screen_w) - 0.5,
        };
        let edge = Point::from((edge, y));
        if self.chrome_at(state, edge).is_some()
            || self.popup_at(state, edge).is_some()
            || self
                .window_at(edge)
                .is_some_and(|id| self.window_layout(id) != Some(WindowLayout::Strip))
        {
            return None;
        }
        let (id, window) = self.edge_preview_target(state, side, screen_w)?;
        let exact = placement(
            side,
            y,
            (window.size.w, window.size.h),
            screen_w,
            Self::work_area(state),
        );
        Some(Preview {
            id,
            rect: exact.to_i32_round(),
            exact,
            scale: SCALE,
            active: false,
            alpha: ALPHA,
            clip: None,
        })
    }

    /// The window past `side` of the screen and where it is drawn: the one
    /// its column shows. `None` when a column crosses the edge, being its
    /// own preview, or when another output shows the column.
    fn edge_preview_target(
        &self,
        state: &State,
        side: Side,
        screen_w: i32,
    ) -> Option<(u64, Rectangle<i32, Logical>)> {
        let mut columns = self
            .strip_active_columns()
            .into_iter()
            .filter_map(|(_, mut members)| {
                members.retain(|id| self.windows.get(id).is_some_and(|w| !w.minimized));
                if members.is_empty() {
                    return None;
                }
                let id = self.tab_active(&members);
                Some((id, self.render_geometry(id)?))
            });
        // The column nearest the edge of those reaching past it.
        let (id, rect) = match side {
            Side::Left => columns.rfind(|(_, rect)| rect.loc.x < 0),
            Side::Right => {
                columns.find(|(_, rect)| rect.loc.x.saturating_add(rect.size.w) > screen_w)
            }
        }?;
        let shown = state
            .output_slices()
            .iter()
            .any(|(_, output)| output.overlaps(rect));
        (!shown).then_some((id, rect))
    }

    /// The pointer moved: at an edge it brings up that edge's preview,
    /// which stays while the pointer is on it. A pressed button or another
    /// pointer grab brings up none.
    pub(super) fn track_edge_hover(&mut self, state: &State) {
        let pos = self.pointer_pos;
        if self.mode != SessionMode::Scroll || self.pointer.as_ref().is_some_and(|p| p.is_grabbed())
        {
            self.edge_hover = None;
            return;
        }
        let at_edge = self.edge_hover_at(state, pos);
        if at_edge.is_some() || !self.on_edge_preview(state, pos) {
            self.edge_hover = at_edge;
        }
    }

    fn edge_hover_at(&self, state: &State, pos: Point<f64, Logical>) -> Option<EdgeHover> {
        let screen_w = f64::from(state.primary_size().w);
        let work = Self::work_area(state);
        let (top, bottom) = (work.loc.y, work.loc.y.saturating_add(work.size.h));
        if pos.y < f64::from(top) || pos.y >= f64::from(bottom) {
            return None;
        }
        let side = if (0.0..EDGE).contains(&pos.x) {
            Side::Left
        } else if (screen_w - EDGE..screen_w).contains(&pos.x) {
            Side::Right
        } else {
            return None;
        };
        Some(EdgeHover { side, y: pos.y })
    }

    /// Whether `pos` is on the edge preview; the shell and popups over it
    /// win.
    pub(super) fn on_edge_preview(&self, state: &State, pos: Point<f64, Logical>) -> bool {
        self.edge_preview(state)
            .is_some_and(|preview| contains(preview.rect, pos))
            && self.chrome_at(state, pos).is_none()
            && self.popup_at(state, pos).is_none()
    }

    /// A primary press or touch at `pos` on the edge preview focuses its
    /// window, scrolling the column into view. Returns whether it hit.
    pub(super) fn press_edge_preview(
        &mut self,
        state: &mut State,
        pos: Point<f64, Logical>,
    ) -> bool {
        if !self.on_edge_preview(state, pos) {
            return false;
        }
        let Some(preview) = self.edge_preview(state) else {
            return false;
        };
        // Still at the edge, the pointer brings up the next column's.
        self.edge_hover = self.edge_hover_at(state, pos);
        self.apply_focus_raise(state, Some(preview.id), false);
        // Focus alone leaves the view where it is when the window already
        // had it and was scrolled away.
        self.follow_strip_column(state, preview.id);
        self.relayout_strip(state);
        true
    }
}
