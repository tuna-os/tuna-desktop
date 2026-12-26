//! PaperWM's edge previews for the scroll-mode strip (#2011).
//!
//! With the next or previous column fully off screen, the pointer at that
//! edge of the screen shows a small preview of its window there
//! (`stackoverlay.js` `StackOverlay.showPreview`), and a click on it
//! focuses the column, which scrolls it into view. Nothing shows until the
//! pointer is at the edge, so the preview never covers a window in use.
//! Optionally, keeping the pointer at the edge does what the click does
//! ([`EdgePreviewSettings::timeout_enabled`]). PaperWM's
//! `edge-preview-timeout-continual`, which goes on to the next column while
//! the pointer stays, is left out on purpose: one activation per visit.

use std::time::{Duration, Instant};

use smithay::utils::{Logical, Point, Rectangle};

use super::{contains, SessionMode, WindowLayout, WindowManager};
use crate::{overview::Preview, State};

/// The preview's opacity (`clone.opacity = 255 * 0.95`).
const ALPHA: f32 = 0.95;
/// How close to the edge the pointer brings the preview up, in logical
/// pixels (`_pointerIsAtEdge`).
const EDGE: f64 = 2.0;

/// The `org.tuna.shell.strip edge-preview-*` keys; PaperWM's defaults.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EdgePreviewSettings {
    /// `edge-preview-enable`: whether previews show at all.
    pub enabled: bool,
    /// `edge-preview-scale`: the preview's size relative to the window.
    pub scale: f64,
    /// `edge-preview-click-enable`: whether the preview takes presses.
    pub click: bool,
    /// `edge-preview-timeout-enable`: whether dwelling at the edge activates.
    pub timeout_enabled: bool,
    /// `edge-preview-timeout`: how long that dwell is.
    pub timeout: Duration,
}

impl Default for EdgePreviewSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            scale: 0.15,
            click: true,
            timeout_enabled: false,
            timeout: Duration::from_millis(800),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Left,
    Right,
}

/// Where the pointer reached a screen edge.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct EdgeHover {
    /// The output whose edge it is.
    output: String,
    side: Side,
    /// The pointer's height there, which the preview is centred on.
    y: f64,
}

/// The pointer's stay at one screen edge, from reaching it to leaving it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct EdgeVisit {
    output: String,
    side: Side,
    /// The previewed window the dwell would activate, and since when; `None`
    /// once cancelled or done.
    dwell: Option<(u64, Instant)>,
    /// Whether a preview was activated: once per visit.
    activated: bool,
}

/// A window of `size` scaled to its preview on `side` of the output at
/// `screen`, centred on `y` within `work`'s height.
fn placement(
    side: Side,
    y: f64,
    size: (i32, i32),
    scale: f64,
    screen: Rectangle<i32, Logical>,
    work: Rectangle<i32, Logical>,
) -> Rectangle<f64, Logical> {
    let (w, h) = (f64::from(size.0) * scale, f64::from(size.1) * scale);
    let x = match side {
        Side::Left => f64::from(screen.loc.x),
        Side::Right => f64::from(screen.loc.x + screen.size.w) - w,
    };
    let top = f64::from(work.loc.y);
    let bottom = top + f64::from(work.size.h) - h;
    // The top wins when the work area is too short for it.
    let y = (y - h / 2.0).min(bottom).max(top);
    Rectangle::new((x, y).into(), (w, h).into())
}

impl WindowManager {
    /// Apply the `org.tuna.shell.strip edge-preview-*` keys. A scale out of
    /// range acts as the default. Returns whether a shown preview may look
    /// different.
    pub fn set_edge_previews(&mut self, mut settings: EdgePreviewSettings) -> bool {
        if !(0.05..=0.5).contains(&settings.scale) {
            settings.scale = EdgePreviewSettings::default().scale;
        }
        let before = std::mem::replace(&mut self.edge_previews, settings);
        if before == settings {
            return false;
        }
        if !settings.enabled || !settings.timeout_enabled {
            self.cancel_edge_dwell();
        }
        // What the preview covers for the pointer changes with it.
        self.pointer_scene_dirty.set(true);
        (before.enabled, before.scale) != (settings.enabled, settings.scale)
    }

    /// The edge preview shown this frame, if any.
    pub fn edge_preview(&self, state: &State) -> Option<Preview> {
        let EdgeHover {
            ref output,
            side,
            y,
        } = *self.edge_hover.as_ref()?;
        if !self.edge_previews.enabled
            || self.mode != SessionMode::Scroll
            || self.overview_open
            || self.grab.is_some()
            || self.workspace_slide.running()
        {
            return None;
        }
        let screen = Self::output_rect(state, output)?;
        // The shell, a popup or a window over the strip keeps its edge.
        let edge = match side {
            Side::Left => f64::from(screen.loc.x) + 0.5,
            Side::Right => f64::from(screen.loc.x + screen.size.w) - 0.5,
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
        let (id, window) = self.edge_preview_target(output, side, screen)?;
        let exact = placement(
            side,
            y,
            (window.size.w, window.size.h),
            self.edge_previews.scale,
            screen,
            Self::placement_work_area(state, Some(screen)),
        );
        Some(Preview {
            id,
            rect: exact.to_i32_round(),
            exact,
            scale: self.edge_previews.scale,
            active: false,
            alpha: ALPHA,
            clip: None,
        })
    }

    /// `output`'s rectangle in the global space.
    fn output_rect(state: &State, output: &str) -> Option<Rectangle<i32, Logical>> {
        state
            .outputs
            .iter()
            .find(|entry| entry.name == output)
            .map(|entry| Rectangle::new(entry.loc.into(), entry.size))
    }

    /// The window past `side` of `output` and where it is drawn: the one
    /// its column shows. `None` when the column crossing the edge still
    /// shows in part, being its own preview. A column cut off at the edge
    /// shows nothing on a neighbouring output its rectangle reaches.
    fn edge_preview_target(
        &self,
        output: &str,
        side: Side,
        screen: Rectangle<i32, Logical>,
    ) -> Option<(u64, Rectangle<i32, Logical>)> {
        // The preview is at `output`'s edges, so of its strip, whichever
        // output has the focus.
        let key = self.key_for(output, self.model.active_workspace());
        let mut columns = self
            .strip_columns_on(&key)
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
            Side::Left => columns.rfind(|(_, rect)| rect.loc.x < screen.loc.x),
            Side::Right => columns.find(|(_, rect)| {
                rect.loc.x.saturating_add(rect.size.w) > screen.loc.x + screen.size.w
            }),
        }?;
        self.shown_in(id, rect).is_none().then_some((id, rect))
    }

    /// The pointer moved: at an edge it brings up that edge's preview,
    /// which stays while the pointer is on it. A pressed button or another
    /// pointer grab brings up none. `moved` is whether it really did: motion
    /// is also re-delivered where the pointer already is, which starts no
    /// dwell.
    pub(super) fn track_edge_hover(&mut self, state: &State, moved: bool) {
        let pos = self.pointer_pos;
        if self.mode != SessionMode::Scroll || self.pointer.as_ref().is_some_and(|p| p.is_grabbed())
        {
            self.edge_hover = None;
            self.settle_edge_visit(state);
            return;
        }
        let at_edge = self.edge_hover_at(state, pos);
        if at_edge.is_some() || !self.on_edge_preview(state, pos) {
            self.edge_hover.clone_from(&at_edge);
        }
        self.settle_edge_visit(state);
        if !moved
            || self
                .edge_visit
                .as_ref()
                .is_some_and(|visit| visit.activated || visit.dwell.is_some())
        {
            return;
        }
        if let (Some(EdgeHover { output, side, .. }), Some(id)) =
            (at_edge, self.edge_dwell_target(state))
        {
            self.edge_visit = Some(EdgeVisit {
                output,
                side,
                dwell: Some((id, Instant::now())),
                activated: false,
            });
        }
    }

    /// The window whose preview a dwell may activate now: `None` with the
    /// dwell off, no preview shown, or a button, grab, popup or modal shell
    /// surface holding input.
    fn edge_dwell_target(&self, state: &State) -> Option<u64> {
        if !self.edge_previews.timeout_enabled
            || !self.pointer_input_free(state)
            || self.pointer.as_ref().is_some_and(|p| p.is_grabbed())
        {
            return None;
        }
        self.edge_preview(state).map(|preview| preview.id)
    }

    /// End the visit once the pointer is off its edge, and cancel its dwell
    /// once the preview it began on is not the one shown.
    fn settle_edge_visit(&mut self, state: &State) {
        let Some(visit) = &self.edge_visit else {
            return;
        };
        if self
            .edge_hover_at(state, self.pointer_pos)
            .is_none_or(|hover| hover.side != visit.side || hover.output != visit.output)
        {
            self.edge_visit = None;
        } else if visit
            .dwell
            .is_some_and(|(id, _)| self.edge_dwell_target(state) != Some(id))
        {
            self.cancel_edge_dwell();
        }
    }

    /// Drop a running dwell: a button was pressed, the setting went off or
    /// the session locked.
    pub fn cancel_edge_dwell(&mut self) {
        if let Some(visit) = &mut self.edge_visit {
            visit.dwell = None;
        }
    }

    /// When the running dwell activates its preview.
    pub(super) fn edge_dwell_deadline(&self) -> Option<Instant> {
        let (_, since) = self.edge_visit.as_ref()?.dwell?;
        Some(since + self.edge_previews.timeout)
    }

    /// Activate the preview whose dwell is due, if the pointer is still at
    /// the edge and it still shows the same window. Returns whether it did.
    pub(super) fn run_edge_dwell(&mut self, state: &mut State, now: Instant) -> bool {
        self.settle_edge_visit(state);
        if self.edge_dwell_deadline().is_none_or(|due| now < due) {
            return false;
        }
        let Some((id, _)) = self.edge_visit.as_ref().and_then(|visit| visit.dwell) else {
            return false;
        };
        self.activate_edge_preview(state, id, self.pointer_pos);
        true
    }

    fn edge_hover_at(&self, state: &State, pos: Point<f64, Logical>) -> Option<EdgeHover> {
        let output = state
            .outputs
            .iter()
            .find(|entry| contains(Rectangle::new(entry.loc.into(), entry.size), pos))?;
        let rect = Rectangle::new(output.loc.into(), output.size);
        let screen = rect.to_f64();
        let (left, right) = (screen.loc.x, screen.loc.x + screen.size.w);
        let work = Self::placement_work_area(state, Some(rect));
        let (top, bottom) = (work.loc.y, work.loc.y.saturating_add(work.size.h));
        if pos.y < f64::from(top) || pos.y >= f64::from(bottom) {
            return None;
        }
        let side = if (left..left + EDGE).contains(&pos.x) {
            Side::Left
        } else if (right - EDGE..right).contains(&pos.x) {
            Side::Right
        } else {
            return None;
        };
        Some(EdgeHover {
            output: output.name.clone(),
            side,
            y: pos.y,
        })
    }

    /// Whether `pos` is on the edge preview; the shell and popups over it
    /// win.
    pub(super) fn on_edge_preview(&self, state: &State, pos: Point<f64, Logical>) -> bool {
        self.edge_preview(state)
            .is_some_and(|preview| contains(preview.rect, pos))
            && self.chrome_at(state, pos).is_none()
            && self.popup_at(state, pos).is_none()
    }

    /// Whether the edge preview takes a press at `pos`, over the window
    /// beneath.
    pub(super) fn edge_preview_takes_press(&self, state: &State, pos: Point<f64, Logical>) -> bool {
        self.edge_previews.click && self.on_edge_preview(state, pos)
    }

    /// A primary press or touch at `pos` on the edge preview activates it.
    /// Returns whether it hit.
    pub(super) fn press_edge_preview(
        &mut self,
        state: &mut State,
        pos: Point<f64, Logical>,
    ) -> bool {
        if !self.edge_preview_takes_press(state, pos) {
            return false;
        }
        let Some(preview) = self.edge_preview(state) else {
            return false;
        };
        self.activate_edge_preview(state, preview.id, pos);
        true
    }

    /// Focus the previewed window `id`, scrolling its column into view, for
    /// a press at `pos` or a dwell there.
    fn activate_edge_preview(&mut self, state: &mut State, id: u64, pos: Point<f64, Logical>) {
        // Still at the edge, the pointer brings up the next column's, which
        // a dwell leaves alone until the pointer has been away.
        self.edge_hover = self.edge_hover_at(state, pos);
        self.edge_visit = self.edge_hover_at(state, self.pointer_pos).map(
            |EdgeHover { output, side, .. }| EdgeVisit {
                output,
                side,
                dwell: None,
                activated: true,
            },
        );
        self.apply_focus_raise(state, Some(id), false);
        // Its output is the focused one, also when the window had the focus
        // already.
        self.focus_output_named(state, self.strip_owner(id).to_owned());
        // Focus alone leaves the view where it is when the window already
        // had it and was scrolled away.
        self.follow_strip_column(state, id);
        self.relayout_strip(state);
    }
}
