//! Overview window previews (#54): the compositor half of GNOME's
//! Activities overview.
//!
//! In GNOME 51 the overview shows the active workspace as a large card
//! (the screen scaled down) holding live window previews spread so none
//! overlap, with the neighboring workspaces peeking in from the sides.
//! The shell draws the search entry above and the dash below; the
//! compositor draws the cards and previews because it owns the window
//! surfaces (no capture protocol, nothing privileged handed out).
//!
//! Everything here is pure geometry so it is unit-tested without a
//! renderer; the runtime draws [`OverviewLayout`] and hit-tests it.
//! Geometry follows GNOME Shell 51 (workspacesView.js), checked against
//! GNOME itself at 1280x800 (docs/gnome-parity.md): the card is the work
//! area below the top bar scaled by 0.72 (922x553 at 179,108); neighbors
//! sit one window picker (the card plus 20px each side) and 24px
//! (`WORKSPACE_MIN_SPACING`) away, scaled by 0.94
//! (`WORKSPACE_INACTIVE_SCALE`); and, as GNOME's dynamic workspaces
//! always keep one, an empty workspace follows the last occupied one.
//!
//! Scroll mode stacks the same cards and thumbnails in a column, as niri
//! does ([`WorkspaceAxis::Column`], #2004).

use smithay::utils::{Logical, Point, Rectangle, Size};
use tuna_shell_control::features::overview_preview_glide::PreviewGlide;
use tuna_shell_control::MotionPolicy;

/// Card size as a fraction of the work area (GNOME 51: 922x553 on a
/// 1280x768 work area).
pub const CARD_SCALE: f64 = 0.72;
/// Card top edge as a fraction of the output height (search sits above).
pub const CARD_TOP: f64 = 0.135;
/// The window picker's padding around the card, each side.
pub const PICKER_PAD_X: i32 = 20;
/// The window picker's padding above and below the card.
pub const PICKER_PAD_Y: i32 = 12;
/// Space between neighboring window pickers (`WORKSPACE_MIN_SPACING`).
pub const WORKSPACE_SPACING: i32 = 24;
/// Neighboring workspaces are drawn smaller (`WORKSPACE_INACTIVE_SCALE`).
pub const INACTIVE_SCALE: f64 = 0.94;

/// The way the overview's workspaces follow each other.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WorkspaceAxis {
    /// GNOME's row: the next workspace is beside the active one.
    #[default]
    Row,
    /// niri's column (scroll mode, #2004): the next workspace is below.
    Column,
}

/// A vertical scroll over the open overview, turned into workspace steps
/// (GNOME's workspaces display scrolls the same way, and the scroll-mode
/// column is the one place the scroll axis is the workspaces' own). Each
/// step moves the column one workspace, whatever the distance scrolled.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct WheelSteps {
    /// Scrolled since the last step, in the scroll's own units.
    scrolled: f64,
    /// When the last step was taken.
    last: Option<u32>,
}

impl WheelSteps {
    /// One wheel detent, in value120.
    pub const WHEEL_STEP: f64 = 120.0;
    /// A touchpad's or continuous device's distance for one workspace,
    /// in pixels.
    pub const SMOOTH_STEP: f64 = 60.0;
    /// Least time between two steps.
    pub const COOLDOWN_MS: u32 = 150;

    /// The workspaces to move, `1` down or `-1` up, or `0`, for a scroll
    /// of `vertical` (`stopped`: the fingers lifted) at `time`.
    pub fn feed(
        &mut self,
        vertical: f64,
        source: crate::windows::ScrollSource,
        stopped: bool,
        time: u32,
    ) -> i32 {
        if stopped {
            self.scrolled = 0.0;
        }
        if vertical == 0.0 || !vertical.is_finite() {
            return 0;
        }
        if vertical * self.scrolled < 0.0 {
            self.scrolled = 0.0;
        }
        self.scrolled += vertical;
        let step = match source {
            crate::windows::ScrollSource::Wheel => Self::WHEEL_STEP,
            _ => Self::SMOOTH_STEP,
        };
        if self.scrolled.abs() < step {
            return 0;
        }
        let direction = self.scrolled.signum() as i32;
        self.scrolled = 0.0;
        let cooling = self
            .last
            .is_some_and(|at| time.wrapping_sub(at) < Self::COOLDOWN_MS);
        if cooling {
            return 0;
        }
        self.last = Some(time);
        direction
    }

    /// Forget a half-made step: the overview closed, or scrolling moved on.
    pub fn reset(&mut self) {
        self.scrolled = 0.0;
    }
}

/// How [`layout_directed`] arranges the workspaces.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Arrangement {
    pub axis: WorkspaceAxis,
    /// Right-to-left text: mirrors a row, and moves a column's thumbnails
    /// to the left edge. A column's order never changes.
    pub rtl: bool,
}

impl Arrangement {
    /// The arrangement of a session in `mode`: a column in scroll mode,
    /// GNOME's row otherwise.
    pub fn of(mode: crate::windows::SessionMode, rtl: bool) -> Self {
        let axis = match mode {
            crate::windows::SessionMode::Scroll => WorkspaceAxis::Column,
            crate::windows::SessionMode::Gnome => WorkspaceAxis::Row,
        };
        Self { axis, rtl }
    }
}

/// One mapped window as the overview sees it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OverviewWindow {
    /// Compositor window id.
    pub id: u64,
    /// Workspace it lives on.
    pub workspace: u32,
    /// Its desktop geometry (global logical space).
    pub geometry: Rectangle<i32, Logical>,
    /// Where its monitor's content starts in `geometry`'s space, beyond the
    /// layout's `output`: the primary's position for a scroll-mode strip
    /// window and its dialogs, else zero. Workspace miniatures measure
    /// from here; the [`transition`] does not.
    pub origin: Point<i32, Logical>,
    /// Where the desktop draws it: `geometry`, or its slot in Mosaic's
    /// stash. Only the open and close [`transition`] starts from here.
    pub drawn: Rectangle<i32, Logical>,
    /// Whether the desktop shows it: a stashed window's dialogs wait
    /// hidden, and fade in and out with the overview.
    pub shown: bool,
    /// Its place in the desktop's paint order, bottom to top.
    pub depth: usize,
}

impl OverviewWindow {
    /// `geometry` as a workspace miniature places it.
    fn in_miniature(&self) -> Rectangle<i32, Logical> {
        Rectangle::new(self.geometry.loc - self.origin, self.geometry.size)
    }
}

/// A workspace drawn as a card.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorkspaceCard {
    /// Workspace id (for GNOME's trailing empty workspace, one past the
    /// last; switching to it creates it).
    pub workspace: u32,
    /// The workspace's [`WorkspaceKeys`](crate::layout_events::WorkspaceKeys)
    /// key, on the thumbnails the strip is followed by; `None` if not
    /// looked up.
    pub key: Option<u64>,
    /// Where the card sits on the output.
    pub rect: Rectangle<i32, Logical>,
    /// Whether this is the active (center) card.
    pub active: bool,
    /// Opacity while the card joins the overview transition.
    pub alpha: f32,
    /// The card's size once the transition settles. Transition frames
    /// resize `rect`; the drawn wallpaper card is rendered once at this
    /// size and scaled, rather than re-rendered for every frame's size.
    pub settled: Size<i32, Logical>,
    /// A thumbnail on its way out: still drawn, but its number may be
    /// another workspace's by now.
    pub leaving: bool,
}

impl WorkspaceCard {
    /// Whether a click, a drop or a drag can act on this thumbnail: not
    /// one that is leaving, nor one that cannot be seen.
    pub(crate) fn targetable(&self) -> bool {
        !self.leaving && self.alpha > 0.0
    }
}

/// One window preview: where to draw the window's surface and at what
/// scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Preview {
    /// Window id.
    pub id: u64,
    /// The preview's on-screen rectangle (scaled window), in whole
    /// pixels: what input hits.
    pub rect: Rectangle<i32, Logical>,
    /// Where the scaled window is drawn, unrounded: GNOME places a
    /// window's clone at fractional positions and sizes. `rect` is this
    /// snapped to pixels.
    pub exact: Rectangle<f64, Logical>,
    /// Surface scale (preview size over window size).
    pub scale: f64,
    /// Whether it sits on the active card (clickable to focus).
    pub active: bool,
    /// Opacity (a dragged preview fades).
    pub alpha: f32,
    /// The card or thumbnail rectangle this miniature is drawn inside.
    /// GNOME clips a workspace's clones to it; scroll mode lays strip
    /// columns out past the screen edges, which would otherwise spill
    /// over the neighbouring thumbnails and cards (#1674). `None` for
    /// the active card's previews and anything not in a miniature.
    pub clip: Option<Rectangle<i32, Logical>>,
}

/// GNOME's `.workspace-background` corner radius and `box-shadow`
/// (`_window-picker.scss:56-61`), in logical pixels.
const CARD_RADIUS: f64 = 30.0;
/// The shadow's corners are square although the card's are 30 px: St blurs
/// a rounded silhouette and nine-slices it stretched past that corner
/// (`st-theme-node-drawing.c`), and a square shape matches GNOME 51.2's
/// pixels (docs/parity/P-AN-07.md).
const CARD_SHADOW_CORNER: f64 = 0.0;
const CARD_SHADOW_Y: f64 = 4.0;
const CARD_SHADOW_BLUR: f64 = 16.0;
const CARD_SHADOW_SPREAD: f64 = 4.0;
const CARD_SHADOW_ALPHA: f64 = 0.2;

/// What decides how a scene's workspace cards are rounded and shadowed.
/// The default is the settled window picker.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CardLook {
    /// How far toward the desktop the overview is drawn: `1 - progress`.
    pub closed: f64,
    /// How far from the window picker toward the app grid.
    pub grid: f64,
}

/// How one frame draws a workspace card, in output pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CardStyle {
    /// The clip radius of the card's picture.
    pub radius: f64,
    /// Output pixels to a logical pixel of the shadow and its corners.
    pub factor: f64,
    /// The corner radius of the shadow's shape.
    pub corner_radius: f64,
    pub shadow_y: f64,
    pub shadow_blur: f64,
    pub shadow_spread: f64,
    pub shadow_alpha: f64,
}

/// GNOME 51's `rounded_clip_radius` at `look`, in the logical pixels of
/// the work area's picture: `lerp(0, 30, state)` (`workspace.js`
/// `_updateBorderRadius`), where the state runs 0 to 1 as the overview
/// opens and back to 0, as `(1 - p)^2`, on the way `p` to the app grid
/// (`workspacesView.js` `_updateWorkspacesState`).
pub fn clip_radius(look: CardLook) -> f64 {
    let picker = 1.0 - look.grid.clamp(0.0, 1.0);
    CARD_RADIUS * (1.0 - look.closed.clamp(0.0, 1.0)) * picker * picker
}

/// GNOME 51's card at `look` on an output of `scale`, `span` work area
/// widths wide. Mutter clips the picture before it is scaled into the
/// card (`meta-background-content.c`), so the drawn radius is
/// [`clip_radius`] times `span`. The shadow and its corners never scale
/// with the card, in the app grid either (measured from GNOME 51.2's
/// frames).
pub fn card_style(look: CardLook, span: f64, scale: f64) -> CardStyle {
    CardStyle {
        radius: clip_radius(look) * scale * span,
        factor: scale,
        corner_radius: CARD_SHADOW_CORNER * scale,
        shadow_y: CARD_SHADOW_Y * scale,
        shadow_blur: CARD_SHADOW_BLUR * scale,
        shadow_spread: CARD_SHADOW_SPREAD * scale,
        shadow_alpha: CARD_SHADOW_ALPHA,
    }
}

/// The shadow of the cards on an output of `scale`, reaching under the
/// curve of a card at its roundest.
pub fn card_shadow_template(scale: f64) -> tuna_wallpaper::ShadowSlices {
    let style = card_style(CardLook::default(), 1.0, scale);
    tuna_wallpaper::card_shadow(
        (CARD_RADIUS * scale) as f32,
        tuna_wallpaper::Shadow {
            corner: style.corner_radius as f32,
            dy: style.shadow_y as f32,
            blur: style.shadow_blur as f32,
            spread: style.shadow_spread as f32,
            alpha: style.shadow_alpha as f32,
        },
    )
}

impl OverviewLayout {
    /// How `card`, one of this scene's, is drawn at `scale`.
    pub fn card_style(&self, card: &WorkspaceCard, scale: f64) -> CardStyle {
        let span = self.area.map_or(1.0, |(_, work)| {
            f64::from(card.rect.size.w) / f64::from(work.size.w)
        });
        card_style(self.look, span, scale)
    }
}

/// The whole overview scene for one output.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OverviewLayout {
    /// Cards, active first.
    pub cards: Vec<WorkspaceCard>,
    /// Previews bottom to top (active card last, so it paints on top).
    pub previews: Vec<Preview>,
    /// The active preview under the pointer, grown (see [`grow_hovered`]).
    pub hovered: Option<u64>,
    /// GNOME's workspace thumbnails strip, in workspace order along `axis`
    /// (empty below [`THUMBNAILS_MIN_WORKSPACES`]).
    pub thumbnails: Vec<WorkspaceCard>,
    /// The new-workspace drop slot, visible only during a window drag.
    pub placeholder: Option<(u32, Rectangle<i32, Logical>)>,
    pub allow_workspace_insertion: bool,
    /// How the cards are rounded and shadowed.
    pub look: CardLook,
    /// The way `cards` and `thumbnails` run.
    pub axis: WorkspaceAxis,
    /// The width of the output the thumbnails strip is centered on.
    pub output_width: i32,
    /// The output and its work area, for the shapes GNOME derives from
    /// them (see [`shape_app_grid`]).
    pub area: Option<(Rectangle<i32, Logical>, Rectangle<i32, Logical>)>,
    /// The active workspace's windows, by id, as the window picker
    /// spreads them: whatever a drag or a hover does to their previews
    /// (see [`spread_in_box`]).
    pub windows: Vec<SpreadWindow>,
    /// The windows on a window picker row's neighbouring cards, each with
    /// its workspace: their previews are spread on those cards too.
    pub beside: Vec<(u32, SpreadWindow)>,
    /// The active card's row of previews when it is wider than the card
    /// and panned (scroll mode, see [`pan_row`]).
    pub row: Option<RowPan>,
}

impl OverviewLayout {
    /// Where a scroll-mode column's workspaces stop: the bottom of the top
    /// bar, which is transparent in the overview, so the workspace above
    /// would run through its clock (#3884). A row's neighbours never reach
    /// the bar.
    pub fn ceiling(&self) -> Option<i32> {
        self.area
            .filter(|_| self.axis == WorkspaceAxis::Column)
            .map(|(_, work_area)| work_area.loc.y)
    }

    /// Whether `clip` is a neighbouring card.
    fn is_neighbor_card(&self, clip: Rectangle<i32, Logical>) -> bool {
        self.cards.iter().any(|c| !c.active && c.rect == clip)
    }

    /// `clip` as drawn: a picker slot may reach into the margin round a
    /// neighbouring card, which GNOME does not clip. The margin shrinks
    /// away on the way to the app grid, as the slots close in on their
    /// places. Any other clip is as it is.
    fn margined(&self, clip: Rectangle<i32, Logical>) -> Rectangle<i32, Logical> {
        if self.axis != WorkspaceAxis::Row || !self.is_neighbor_card(clip) {
            return clip;
        }
        let picker = (1.0 - self.look.grid).clamp(0.0, 1.0);
        let pad = |full: i32| (f64::from(full) * picker).ceil() as i32;
        let margin = Point::from((pad(PICKER_PAD_X), pad(PICKER_PAD_Y)));
        Rectangle::new(clip.loc - margin, clip.size + (margin + margin).to_size())
    }

    /// The previews as drawn: miniatures are cut at the [`Self::ceiling`],
    /// and those wholly above it left out.
    pub fn drawn_previews(&self) -> Vec<Preview> {
        let ceiling = self.ceiling();
        self.previews
            .iter()
            .map(|preview| Preview {
                clip: preview.clip.map(|clip| {
                    if preview.active {
                        clip
                    } else {
                        self.margined(clip)
                    }
                }),
                ..*preview
            })
            .filter_map(|preview| {
                let (Some(top), Some(mut clip)) = (ceiling, preview.clip) else {
                    return Some(preview);
                };
                let cut = (top - clip.loc.y).max(0);
                clip.loc.y += cut;
                clip.size.h -= cut;
                (clip.size.h > 0).then_some(Preview {
                    clip: Some(clip),
                    ..preview
                })
            })
            .collect()
    }
}

/// A window the window picker spreads.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpreadWindow {
    pub id: u64,
    pub geometry: Rectangle<i32, Logical>,
    /// Where its workspace miniature places it, from the work area's
    /// corner.
    pub place: Rectangle<i32, Logical>,
}

/// GNOME shows the thumbnails strip once dynamic workspaces number more
/// than two (`NUM_WORKSPACES_THRESHOLD`, workspaceThumbnail.js).
pub const THUMBNAILS_MIN_WORKSPACES: usize = 3;
/// Thumbnail size as a fraction of the work area (`MAX_THUMBNAIL_SCALE`).
pub const THUMBNAIL_STRIP_SCALE: f64 = 0.034;
/// The strip's top edge as a fraction of the output height (below the
/// search entry: y 96 on 1280x800).
pub const THUMBNAILS_TOP: f64 = 0.12;
/// Padding inside the strip and spacing between thumbnails
/// (`.workspace-thumbnails { padding: 6px; spacing: 6px }`).
pub const THUMBNAILS_PAD: i32 = 6;
/// The active thumbnail's indicator border (`.workspace-thumbnail-indicator
/// { border: 3px; border-radius: 8px }`).
pub const THUMBNAIL_INDICATOR_BORDER: i32 = 3;
/// Corner radius of a thumbnail (`.workspace-thumbnail { border-radius: 4px }`).
pub const THUMBNAIL_RADIUS: i32 = 4;
/// Corner radius of the active indicator.
pub const THUMBNAIL_INDICATOR_RADIUS: i32 = 8;

/// How far the strip pushes the workspace card down (and shrinks it):
/// the strip's height plus the controls spacing.
fn thumbnails_offset(work_h: i32) -> i32 {
    thumbnail_size_for(1, work_h).1 + 2 * THUMBNAILS_PAD + THUMBNAILS_PAD
}

/// A thumbnail's size for an output `w` wide over a `work_h` work area
/// (`w` only matters for the width).
fn thumbnail_size_for(w: i32, work_h: i32) -> (i32, i32) {
    (
        (f64::from(w) * THUMBNAIL_STRIP_SCALE).floor() as i32,
        (f64::from(work_h) * THUMBNAIL_STRIP_SCALE).floor() as i32,
    )
}

/// GNOME's hover growth (`WINDOW_ACTIVE_SIZE_INC`): 5px each side of the
/// preview's longer side.
pub const HOVER_GROWTH: i32 = tuna_shell_control::PREVIEW_HOVER_GROWTH;

/// The topmost active preview under `pointer`: the one GNOME grows.
pub fn hovered_at(layout: &OverviewLayout, pointer: Point<f64, Logical>) -> Option<u64> {
    layout
        .previews
        .iter()
        .rev()
        .find(|p| {
            p.active
                && p.rect.to_f64().contains(pointer)
                && p.clip.is_none_or(|clip| clip.to_f64().contains(pointer))
        })
        .map(|p| p.id)
}

/// A scroll-mode card's row of previews that runs wider than the card, as
/// [`pan_row`] panned it: niri's overview scrolls the row sideways, and
/// the preview scrolled to the middle is the selected one (#4159).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowPan {
    /// The row's windows, left to right (the strip's order).
    pub ids: Vec<u64>,
    /// The pan that brings each of `ids` to the middle of the card,
    /// clamped to `0..=max`.
    pub stops: Vec<i32>,
    /// The selected window, the one the pan is on.
    pub selected: u64,
    /// How far the row is shifted left, in logical pixels.
    pub offset: i32,
    /// The pan that brings the row's right end to the card's.
    pub max: i32,
}

impl RowPan {
    /// The window `steps` columns from the selected one, stopping at the
    /// row's ends.
    pub fn step(&self, steps: i32) -> u64 {
        let at = self.ids.iter().position(|id| *id == self.selected);
        let to = at.unwrap_or(0) as i64 + i64::from(steps);
        self.ids[to.clamp(0, self.ids.len() as i64 - 1) as usize]
    }
}

/// Pans the active card's row of previews so that `selected` is in the
/// middle, as far as the row's ends allow, and clips the previews to the
/// card. Without a selection in the row, it rests at its left end.
/// A row that fits its card is left alone. Only scroll mode's overview
/// has a row to pan.
pub fn pan_row(layout: &mut OverviewLayout, selected: Option<u64>) {
    layout.row = None;
    let Some(card) = layout.cards.iter().find(|c| c.active).map(|c| c.rect) else {
        return;
    };
    if layout.axis != WorkspaceAxis::Column {
        return;
    }
    let mut row: Vec<usize> = (0..layout.previews.len())
        .filter(|i| layout.previews[*i].active)
        .collect();
    row.sort_by_key(|i| layout.previews[*i].rect.loc.x);
    let (Some(first), Some(last)) = (row.first(), row.last()) else {
        return;
    };
    let margin = PREVIEW_SPACING as i32;
    let left = layout.previews[*first].rect.loc.x;
    let right = row
        .iter()
        .map(|i| layout.previews[*i].rect.loc.x + layout.previews[*i].rect.size.w)
        .max()
        .unwrap_or(layout.previews[*last].rect.loc.x);
    let span = right - left + 2 * margin;
    if span <= card.size.w {
        return;
    }
    let max = span - card.size.w;
    let home = card.loc.x + margin - left;
    let middle = card.loc.x + card.size.w / 2;
    let stops: Vec<i32> = row
        .iter()
        .map(|i| {
            let p = &layout.previews[*i].rect;
            (p.loc.x + p.size.w / 2 + home - middle).clamp(0, max)
        })
        .collect();
    let ids: Vec<u64> = row.iter().map(|i| layout.previews[*i].id).collect();
    let chosen = selected.and_then(|id| ids.iter().position(|w| *w == id));
    // Before anything is chosen the row rests at its left end, and the
    // preview nearest the middle is the selected one.
    let at = chosen.unwrap_or_else(|| {
        let distance = |n: usize| {
            let p = &layout.previews[row[n]].rect;
            (p.loc.x + p.size.w / 2 + home - middle).abs()
        };
        (0..ids.len()).min_by_key(|n| distance(*n)).unwrap_or(0)
    });
    let offset = chosen.map_or(0, |at| stops[at]);
    for i in &row {
        let p = &mut layout.previews[*i];
        p.rect.loc.x += home - offset;
        p.exact.loc.x += f64::from(home - offset);
        p.clip = Some(card);
    }
    layout.row = Some(RowPan {
        selected: ids[at],
        ids,
        stops,
        offset,
        max,
    });
}

/// The preview `pointer` hovers when `held` was hovered until now:
/// GNOME's close button is a child of the preview it closes
/// (windowPreview.js), so the pointer on the hovered preview's close
/// button still hovers that preview, even where the button reaches past
/// it or over a neighbour. Otherwise [`hovered_at`]. Without this the
/// shell's chrome dropped the button the moment the pointer reached its
/// centre, just outside the preview, and the click fell through to the
/// overview (#1530).
pub fn hovered_holding(
    layout: &OverviewLayout,
    pointer: Point<f64, Logical>,
    held: Option<u64>,
) -> Option<u64> {
    let on_close = held.filter(|id| {
        close_button_of(layout, *id).is_some_and(|rect| rect.to_f64().contains(pointer))
    });
    on_close.or_else(|| hovered_at(layout, pointer))
}

/// Where the shell draws the close button of preview `id` once it is
/// hovered (grown as [`grow_preview`] does): the published preview's
/// [`tuna_shell_control::PreviewInfo::close_button`].
pub fn close_button_of(layout: &OverviewLayout, id: u64) -> Option<Rectangle<i32, Logical>> {
    let p = layout
        .previews
        .iter()
        .rev()
        .find(|p| p.active && p.id == id)?;
    let (gx, gy) = tuna_shell_control::preview_hover_growth(p.rect.size.w, p.rect.size.h, 1.0);
    let grown = tuna_shell_control::PreviewInfo {
        window: id,
        x: p.rect.loc.x - gx,
        y: p.rect.loc.y - gy,
        width: p.rect.size.w + 2 * gx,
        height: p.rect.size.h + 2 * gy,
    };
    let (x, y, w, h) = grown.close_button();
    Some(Rectangle::new((x, y).into(), (w, h).into()))
}

/// Grow the topmost active preview under `pointer`, as GNOME does
/// ([`grow_preview`]), and remember it as hovered.
pub fn grow_hovered(layout: &mut OverviewLayout, pointer: Point<f64, Logical>) {
    grow_hovered_holding(layout, pointer, None);
}

/// [`grow_hovered`], keeping `held` hovered while the pointer is on its
/// close button ([`hovered_holding`]).
pub fn grow_hovered_holding(
    layout: &mut OverviewLayout,
    pointer: Point<f64, Logical>,
    held: Option<u64>,
) {
    let Some(id) = hovered_holding(layout, pointer, held) else {
        return;
    };
    grow_preview(layout, id, 1.0);
    layout.hovered = Some(id);
}

/// Grow window `id`'s active preview by `amount` (0..1) of its hover:
/// GNOME's scale, by which the longer side gains [`HOVER_GROWTH`] a side,
/// part-way through its 200 ms tween. The surface scale follows
/// continuously; the rect snaps to whole logical pixels.
pub fn grow_preview(layout: &mut OverviewLayout, id: u64, amount: f64) {
    let amount = amount.clamp(0.0, 1.0);
    if amount <= 0.0 {
        return;
    }
    let Some(p) = layout
        .previews
        .iter_mut()
        .rev()
        .find(|p| p.active && p.id == id)
    else {
        return;
    };
    let longer = f64::from(p.rect.size.w.max(p.rect.size.h).max(1));
    let k = (longer + 2.0 * f64::from(HOVER_GROWTH) * amount) / longer;
    p.scale *= k;
    let (gx, gy) = tuna_shell_control::preview_hover_growth(p.rect.size.w, p.rect.size.h, amount);
    p.rect = Rectangle::new(
        (p.rect.loc.x - gx, p.rect.loc.y - gy).into(),
        (p.rect.size.w + 2 * gx, p.rect.size.h + 2 * gy).into(),
    );
    // The drawn window scales about its centre (`window_container`'s
    // pivot), keeping its aspect.
    let (ew, eh) = (p.exact.size.w * k, p.exact.size.h * k);
    p.exact = Rectangle::new(
        (
            p.exact.loc.x - (ew - p.exact.size.w) / 2.0,
            p.exact.loc.y - (eh - p.exact.size.h) / 2.0,
        )
            .into(),
        (ew, eh).into(),
    );
}

/// GNOME's window drag in the overview (windowPreview.js): the
/// dragged preview shrinks to fit [`WINDOW_DND_SIZE`] and fades to
/// [`DRAGGING_WINDOW_OPACITY`].
pub const WINDOW_DND_SIZE: f64 = 256.0;
/// Opacity of a dragged preview (100 of 255).
pub const DRAGGING_WINDOW_OPACITY: f32 = 100.0 / 255.0;
/// Pointer travel before a press on a preview becomes a drag
/// (`drag-threshold`).
pub const DRAG_THRESHOLD: f64 = 8.0;

/// Turn window `id`'s active preview into the dragged one: shrunk to
/// fit [`WINDOW_DND_SIZE`] about the point grabbed at `start`, that
/// point following the pointer to `pos`, faded, and drawn on top.
pub fn drag_preview(
    layout: &mut OverviewLayout,
    id: u64,
    start: Point<f64, Logical>,
    pos: Point<f64, Logical>,
) {
    drag_preview_shrinking(layout, id, start, pos, 1.0);
}

/// [`drag_preview`] part-way through GNOME's 250 ms drag shrink
/// (`SCALE_ANIMATION_TIME`): `shrink` 0 keeps the preview's size, 1 is
/// the full [`WINDOW_DND_SIZE`] fit. The opacity drops at once, as
/// GNOME's `dragActorOpacity` does.
pub fn drag_preview_shrinking(
    layout: &mut OverviewLayout,
    id: u64,
    start: Point<f64, Logical>,
    pos: Point<f64, Logical>,
    shrink: f64,
) {
    let Some(index) = layout.previews.iter().position(|p| p.active && p.id == id) else {
        return;
    };
    let mut p = layout.previews.remove(index);
    // From the unrounded rectangle, as GNOME fits and grabs the actor.
    let (w, h) = (p.exact.size.w, p.exact.size.h);
    let fit = (WINDOW_DND_SIZE / w.max(h).max(1.0)).min(1.0);
    let k = 1.0 + (fit - 1.0) * shrink.clamp(0.0, 1.0);
    let (fx, fy) = (
        (start.x - p.exact.loc.x) / w.max(1.0),
        (start.y - p.exact.loc.y) / h.max(1.0),
    );
    let (nw, nh) = ((w * k).round(), (h * k).round());
    p.rect = Rectangle::new(
        (
            (pos.x - fx * nw).round() as i32,
            (pos.y - fy * nh).round() as i32,
        )
            .into(),
        (nw as i32, nh as i32).into(),
    );
    let (ew, eh) = (w * k, h * k);
    p.exact = Rectangle::new((pos.x - fx * ew, pos.y - fy * eh).into(), (ew, eh).into());
    p.scale *= k;
    p.alpha = DRAGGING_WINDOW_OPACITY;
    p.clip = None;
    // Not a click target while it rides the pointer.
    p.active = false;
    layout.previews.push(p);
}

fn alpha_of_255(preview: &Preview) -> u8 {
    (f64::from(preview.alpha) * 255.0).floor() as u8
}

/// `drawn`'s place and its size over that of its slot in `base`, for the
/// app icon on it; `None` without a slot.
fn icon_glide(drawn: &Preview, base: &OverviewLayout) -> Option<PreviewGlide> {
    let slot = (base.previews.iter()).rfind(|p| p.active && p.id == drawn.id)?;
    Some(PreviewGlide {
        window: drawn.id,
        x: drawn.exact.loc.x,
        y: drawn.exact.loc.y,
        width: drawn.exact.size.w,
        height: drawn.exact.size.h,
        scale: drawn.exact.size.w / slot.exact.size.w,
    })
}

/// Insertion gaps before/between/after thumbnails. GNOME opens a slot
/// when the pointer enters a gap rather than an existing thumbnail.
pub fn insertion_target(layout: &OverviewLayout, pos: Point<f64, Logical>) -> Option<u32> {
    // Along the strip, then across it.
    let split = |x: f64, y: f64| match layout.axis {
        WorkspaceAxis::Row => (x, y),
        WorkspaceAxis::Column => (y, x),
    };
    let start = |rect: Rectangle<i32, Logical>| split(rect.loc.x.into(), rect.loc.y.into());
    let size = |rect: Rectangle<i32, Logical>| split(rect.size.w.into(), rect.size.h.into());
    let end = |rect| start(rect).0 + size(rect).0;
    let shown: Vec<_> = layout
        .thumbnails
        .iter()
        .filter(|t| t.targetable())
        .collect();
    let first = shown.first()?;
    let last = shown.last()?;
    // The trailing workspace, also while its thumbnail is still arriving.
    let trailing = layout.thumbnails.iter().rfind(|t| !t.leaving)?.workspace;
    let (along, across) = split(pos.x, pos.y);
    let (first_start, side) = start(first.rect);
    if across < side || across >= side + size(first.rect).1 {
        return None;
    }
    let pad = f64::from(THUMBNAILS_PAD);
    const CUT: f64 = 10.0;
    if along >= first_start - pad && along < first_start + CUT {
        return Some(first.workspace);
    }
    for pair in shown.windows(2) {
        if along >= end(pair[0].rect) && along < start(pair[1].rect).0 {
            return Some(pair[1].workspace);
        }
    }
    // The last shown thumbnail is GNOME's trailing empty workspace;
    // use its slot for an end drop rather than leaving an extra empty gap.
    let past = end(last.rect);
    (along >= past && along <= past + pad + size(last.rect).0).then_some(trailing)
}

/// Spread the thumbnails around a new-workspace slot, keeping their
/// miniature windows aligned with their cards.
pub fn show_placeholder(layout: &mut OverviewLayout, at: u32) {
    if !layout.allow_workspace_insertion {
        return;
    }
    let Some(first) = layout.thumbnails.first() else {
        return;
    };
    let first = first.rect;
    let gap = 18 + THUMBNAILS_PAD;
    let (step, slot): (Point<i32, Logical>, Size<i32, Logical>) = match layout.axis {
        WorkspaceAxis::Row => ((gap, 0).into(), (18, first.size.h).into()),
        WorkspaceAxis::Column => ((0, gap).into(), (first.size.w, 18).into()),
    };
    let loc = layout
        .thumbnails
        .iter()
        .find(|t| !t.leaving && t.workspace >= at)
        .map(|t| t.rect.loc)
        .unwrap_or_else(|| {
            let t = layout.thumbnails.last().unwrap().rect;
            match layout.axis {
                WorkspaceAxis::Row => (t.loc.x + t.size.w + THUMBNAILS_PAD, t.loc.y).into(),
                WorkspaceAxis::Column => (t.loc.x, t.loc.y + t.size.h + THUMBNAILS_PAD).into(),
            }
        });
    // Match each miniature against the original strip once. Moving it
    // first can otherwise place it inside the next thumbnail's old bounds.
    let mut after = false;
    let original_thumbnails: Vec<_> = layout
        .thumbnails
        .iter()
        .map(|thumb| {
            // A leaving one moves with its neighbours, whatever its number.
            after |= !thumb.leaving && thumb.workspace >= at;
            let offset = if after { step } else { Point::default() };
            (thumb.rect, offset)
        })
        .collect();
    for preview in &mut layout.previews {
        if !preview.active {
            // A strip column scrolled off screen starts outside its own
            // thumbnail, which its clip still names.
            if let Some((_, offset)) = original_thumbnails
                .iter()
                .find(|(rect, _)| preview.clip == Some(*rect))
                .or_else(|| {
                    original_thumbnails
                        .iter()
                        .find(|(rect, _)| rect.contains(preview.rect.loc))
                })
            {
                preview.rect.loc += *offset;
                preview.exact.loc += offset.to_f64();
                if let Some(clip) = &mut preview.clip {
                    clip.loc += *offset;
                }
            }
        }
    }
    for (thumb, (_, offset)) in layout.thumbnails.iter_mut().zip(original_thumbnails) {
        thumb.rect.loc += offset;
    }
    layout.placeholder = Some((at, Rectangle::new(loc, slot)));
}

/// The workspace a window dropped at `pos` goes to: a thumbnail, or a
/// neighboring card.
pub fn drop_target(layout: &OverviewLayout, pos: Point<f64, Logical>) -> Option<u32> {
    layout
        .thumbnails
        .iter()
        .find(|t| t.targetable() && t.rect.to_f64().contains(pos))
        .or_else(|| {
            layout
                .cards
                .iter()
                .find(|c| !c.active && c.rect.to_f64().contains(pos))
        })
        .map(|c| c.workspace)
}

/// GNOME's overview transition time (`ANIMATION_TIME`, 250 ms).
pub const TRANSITION_MS: f64 = 250.0;

/// GNOME's `EASE_OUT_QUAD` for the overview transition.
pub fn ease_out_quad(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t) * (1.0 - t)
}

/// GNOME's `EASE_OUT_SINE`: how the overview opens.
pub fn ease_out_sine(t: f64) -> f64 {
    (t.clamp(0.0, 1.0) * std::f64::consts::FRAC_PI_2).sin()
}

/// GNOME's `EASE_OUT_CUBIC`: gesture completion and workspace scrolls.
pub fn ease_out_cubic(t: f64) -> f64 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

/// The Clutter animation modes the overview uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Curve {
    EaseOutQuad,
    EaseOutSine,
    EaseOutCubic,
    Linear,
}

impl Curve {
    /// Eased fraction at linear time fraction `t`.
    pub fn apply(self, t: f64) -> f64 {
        match self {
            Curve::EaseOutQuad => ease_out_quad(t),
            Curve::EaseOutSine => ease_out_sine(t),
            Curve::EaseOutCubic => ease_out_cubic(t),
            Curve::Linear => t.clamp(0.0, 1.0),
        }
    }

    /// The name proofs and state snapshots use.
    pub fn name(self) -> &'static str {
        match self {
            Curve::EaseOutQuad => "ease-out-quad",
            Curve::EaseOutSine => "ease-out-sine",
            Curve::EaseOutCubic => "ease-out-cubic",
            Curve::Linear => "linear",
        }
    }
}

/// Closing eases with GNOME's `EASE_OUT_QUAD` (`animateFromOverview`).
pub const CLOSE_CURVE: Curve = Curve::EaseOutQuad;
/// Opening eases with `EASE_OUT_SINE` (`animateToOverview`).
pub const OPEN_CURVE: Curve = Curve::EaseOutSine;
/// Window picker and app grid swap (`SIDE_CONTROLS_ANIMATION_TIME`).
pub const SIDE_CONTROLS_MS: f64 = 250.0;
/// The app grid's own fade (appDisplay.js), drawn by the shell.
pub const APP_GRID_FADE_MS: f64 = 400.0;
/// The app grid fade waits this long after the swap starts.
pub const APP_GRID_FADE_DELAY_MS: f64 = 100.0;
/// Hover grow and overlay fade (`WINDOW_SCALE_TIME`,
/// `WINDOW_OVERLAY_FADE_TIME`).
pub const HOVER_MS: f64 = 200.0;
/// A preview stays hovered this long after the pointer leaves it
/// (`WINDOW_OVERLAY_IDLE_HIDE_TIMEOUT`, windowPreview.js). A timeout, not
/// an animation: no motion policy or slow-down factor changes it.
pub const HOVER_LEAVE_DELAY_MS: f64 = 750.0;
/// Thumbnails slide in and collapse (`SLIDE_ANIMATION_TIME`,
/// `RESCALE_ANIMATION_TIME`).
pub const THUMBNAIL_MS: f64 = 200.0;
/// The strip appearing or going (`expand-fraction`).
const STRIP_SHOW_MS: f64 = 250.0;
/// GNOME's `MAX_THUMBNAIL_SCALE`, of the work area: the strip's height.
const THUMBNAIL_MAX_SCALE: f64 = 0.05;
/// The share of the output's width GNOME's strip allots each thumbnail,
/// wider than the thumbnail itself; it places the strip while one is
/// added or removed (capture run 51787792910).
const THUMBNAIL_ALLOTMENT: f64 = 0.05;
/// A collapsed `slide-position` shrinks a thumbnail by this much.
const THUMBNAIL_SLIDE_SHRINK: f64 = 0.25;
/// A new window's preview scales in (workspace.js `_doAddWindow`).
pub const NEW_PREVIEW_MS: f64 = 250.0;
/// Drag shrink (`SCALE_ANIMATION_TIME`).
pub const DRAG_SCALE_MS: f64 = 250.0;
/// A drag dropped on nothing glides home (`SNAP_BACK_ANIMATION_TIME`).
pub const SNAP_BACK_MS: f64 = 250.0;
/// A drop that was accepted but changed nothing fades the preview back
/// in where it was (`REVERT_ANIMATION_TIME`).
pub const REVERT_MS: f64 = 750.0;
/// Workspace scroll inside the overview (`WORKSPACE_SWITCH_TIME`).
pub const WORKSPACE_SCROLL_MS: f64 = 250.0;
/// GNOME's `ControlsState` (overviewControls.js:33-37): the overview's
/// state adjustment runs from the desktop (0) through the window picker
/// (1) to the app grid (2), and its swipe snaps to each of them
/// (overviewControls.js:757-775).
pub const CONTROLS_WINDOW_PICKER: f64 = 1.0;
pub const CONTROLS_APP_GRID: f64 = 2.0;
const CONTROLS_STATES: usize = 3;

/// One eased value moving between two endpoints over a fixed time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tween {
    pub from: f64,
    pub to: f64,
    pub duration_ms: f64,
    pub elapsed_ms: f64,
    pub curve: Curve,
}

impl Tween {
    /// Resting at `value`.
    pub fn settled(value: f64) -> Self {
        Self {
            from: value,
            to: value,
            duration_ms: 0.0,
            elapsed_ms: 0.0,
            curve: Curve::EaseOutQuad,
        }
    }

    pub fn new(from: f64, to: f64, duration_ms: f64, curve: Curve) -> Self {
        Self {
            from,
            to,
            duration_ms,
            elapsed_ms: 0.0,
            curve,
        }
    }

    /// Linear time fraction, 0..1.
    pub fn time(&self) -> f64 {
        if self.duration_ms <= 0.0 {
            1.0
        } else {
            (self.elapsed_ms / self.duration_ms).clamp(0.0, 1.0)
        }
    }

    pub fn value(&self) -> f64 {
        self.from + (self.to - self.from) * self.curve.apply(self.time())
    }

    pub fn done(&self) -> bool {
        self.time() >= 1.0
    }

    pub fn step(&mut self, dt_ms: f64) {
        self.elapsed_ms += dt_ms.max(0.0);
    }

    /// Head for `to` from wherever the value is now (GNOME's `ease`
    /// replacing a running transition), or snap when `animate` is off.
    pub fn retarget(&mut self, to: f64, duration_ms: f64, curve: Curve, animate: bool) {
        if self.to == to {
            return;
        }
        *self = if animate {
            Self::new(self.value(), to, duration_ms, curve)
        } else {
            Self::settled(to)
        };
    }
}

/// Whether `preview` is a miniature in the thumbnails strip. Position
/// alone does not tell: a held or gliding preview crosses the strip too,
/// but only a miniature is both inactive and clipped to its card.
pub(crate) fn in_thumbnail(layout: &OverviewLayout, preview: &Preview) -> bool {
    if preview.active || preview.clip.is_none() {
        return false;
    }
    let center = preview.rect.loc
        + Point::<i32, Logical>::from((preview.rect.size.w / 2, preview.rect.size.h / 2));
    layout.thumbnails.iter().any(|t| t.rect.contains(center))
}

/// `rect` scaled by `k` about its center.
fn scale_about_center(rect: Rectangle<i32, Logical>, k: f64) -> Rectangle<i32, Logical> {
    let (w, h) = (
        (f64::from(rect.size.w) * k).round() as i32,
        (f64::from(rect.size.h) * k).round() as i32,
    );
    Rectangle::new(
        (
            rect.loc.x + (rect.size.w - w) / 2,
            rect.loc.y + (rect.size.h - h) / 2,
        )
            .into(),
        (w, h).into(),
    )
}

/// [`scale_about_center`], unrounded.
fn scale_exact_about_center(rect: Rectangle<f64, Logical>, k: f64) -> Rectangle<f64, Logical> {
    let (w, h) = (rect.size.w * k, rect.size.h * k);
    Rectangle::new(
        (
            rect.loc.x + (rect.size.w - w) / 2.0,
            rect.loc.y + (rect.size.h - h) / 2.0,
        )
            .into(),
        (w, h).into(),
    )
}

/// A thumbnail `fraction` collapsed along its strip: narrowed about its
/// center (workspaceThumbnail.js `collapse-fraction`), or flattened in a
/// column.
fn collapse(
    rect: Rectangle<i32, Logical>,
    fraction: f64,
    axis: WorkspaceAxis,
) -> Rectangle<i32, Logical> {
    let keep = |size: i32| (f64::from(size) * (1.0 - fraction.clamp(0.0, 1.0))).round() as i32;
    if axis == WorkspaceAxis::Column {
        let h = keep(rect.size.h);
        return Rectangle::new(
            (rect.loc.x, rect.loc.y + (rect.size.h - h) / 2).into(),
            (rect.size.w, h).into(),
        );
    }
    let w = keep(rect.size.w);
    Rectangle::new(
        (rect.loc.x + (rect.size.w - w) / 2, rect.loc.y).into(),
        (w, rect.size.h).into(),
    )
}

/// A thumbnail while the strip changes: GNOME's `slide-position` (1: faded
/// out, three quarters its size) and `collapse-fraction` (1: takes no
/// room), where they started, and whether it is leaving.
#[derive(Debug, Clone)]
struct StripSlot {
    /// A leaving one as it was last drawn. One that stays is drawn from
    /// the scene as it now is, found by this card's number.
    card: WorkspaceCard,
    /// A leaving one's miniature windows, placed on `card.rect`.
    windows: Vec<Preview>,
    slide: f64,
    collapse: f64,
    leaving: bool,
}

impl StripSlot {
    /// `slide-position` and `collapse-fraction` `ms` into the change. One
    /// that stays takes its room, then slides in; one that leaves slides
    /// out, then gives its room up (`_updateStates`).
    fn at(&self, ms: f64) -> (f64, f64) {
        let first = ease_out_quad(ms / THUMBNAIL_MS);
        let second = ease_out_quad((ms - THUMBNAIL_MS) / THUMBNAIL_MS);
        if self.leaving {
            (
                self.slide + (1.0 - self.slide) * first,
                self.collapse + (1.0 - self.collapse) * second,
            )
        } else {
            (self.slide * (1.0 - second), self.collapse * (1.0 - first))
        }
    }

    /// Whether a leaving thumbnail has given all its room up `ms` in.
    fn gone(&self, ms: f64) -> bool {
        self.leaving && self.at(ms).1 >= 1.0
    }
}

/// Whether `preview` is a window on one of `layout`'s thumbnails.
fn on_strip(layout: &OverviewLayout, preview: &Preview) -> bool {
    !preview.active
        && preview
            .clip
            .is_some_and(|clip| layout.thumbnails.iter().any(|t| t.rect == clip))
}

/// The miniature windows on `card`.
fn windows_on(layout: &OverviewLayout, card: &WorkspaceCard) -> Vec<Preview> {
    layout
        .previews
        .iter()
        .filter(|p| !p.active && p.clip == Some(card.rect))
        .copied()
        .collect()
}

/// The slots that take the drawn strip `from` to `to`'s, in strip order.
/// `running` is each of `from`'s thumbnails' slot when a change was still
/// under way, with its `slide` and `collapse` as drawn. Dynamic workspaces
/// are renumbered as they empty, so a thumbnail is followed by its
/// workspace's key; without keys, by the windows on it, then by its number.
/// Two empty ones can also pair: the trailing one may get a new key.
fn strip_slots(
    from: &OverviewLayout,
    to: &OverviewLayout,
    running: &[StripSlot],
) -> Vec<StripSlot> {
    let state = |i: usize| {
        running
            .get(i)
            .map_or((0.0, 0.0, false), |s| (s.slide, s.collapse, s.leaving))
    };
    let held: Vec<Vec<u64>> = from
        .thumbnails
        .iter()
        .map(|c| windows_on(from, c).iter().map(|p| p.id).collect())
        .collect();
    let wanted: Vec<Vec<u64>> = to
        .thumbnails
        .iter()
        .map(|c| windows_on(to, c).iter().map(|p| p.id).collect())
        .collect();
    // (same key, shared windows, same number, to, from), best pairs first.
    let mut pairs = Vec::new();
    for (t, card) in to.thumbnails.iter().enumerate() {
        for (f, old) in from.thumbnails.iter().enumerate() {
            let keys = card.key.zip(old.key);
            let keyed = keys.is_some_and(|(new, old)| new == old);
            // Keys that differ are two workspaces, whatever moved between.
            let shared = match keys {
                None => wanted[t].iter().filter(|id| held[f].contains(id)).count(),
                Some(_) => 0,
            };
            let same = keys.is_none() && card.workspace == old.workspace;
            // A leaving thumbnail is gone: it is not revived.
            let empty = wanted[t].is_empty() && held[f].is_empty();
            if !state(f).2 && (keyed || shared > 0 || same || empty) {
                pairs.push((keyed, shared, same, t, f));
            }
        }
    }
    pairs.sort_by_key(|&pair| std::cmp::Reverse(pair));
    let mut source = vec![None; to.thumbnails.len()];
    let mut taken = vec![false; from.thumbnails.len()];
    for (.., t, f) in pairs {
        if source[t].is_none() && !taken[f] {
            source[t] = Some(f);
            taken[f] = true;
        }
    }
    let mut slots: Vec<(Option<usize>, StripSlot)> = to
        .thumbnails
        .iter()
        .zip(&source)
        .map(|(card, source)| {
            // A new one starts slid out and collapsed (`addThumbnails`).
            let (slide, collapse) = source.map_or((1.0, 1.0), |f| (state(f).0, state(f).1));
            let slot = StripSlot {
                card: *card,
                windows: Vec::new(),
                slide,
                collapse,
                leaving: false,
            };
            (*source, slot)
        })
        .collect();
    for (f, old) in from.thumbnails.iter().enumerate() {
        if taken[f] {
            continue;
        }
        // After the last thumbnail that was before it.
        let at = slots
            .iter()
            .rposition(|(source, _)| source.is_some_and(|s| s < f))
            .map_or(0, |i| i + 1);
        let (slide, collapse, _) = state(f);
        let slot = StripSlot {
            card: WorkspaceCard {
                active: false,
                alpha: 1.0,
                leaving: true,
                ..*old
            },
            // Drawn already faded: the slot's `slide` fades them again.
            windows: windows_on(from, old)
                .into_iter()
                .map(|p| Preview { alpha: 1.0, ..p })
                .collect(),
            slide,
            collapse,
            leaving: true,
        };
        slots.insert(at, (Some(f), slot));
    }
    slots.into_iter().map(|(_, slot)| slot).collect()
}

/// Where each of `collapse`'s thumbnails starts along a row on an output
/// `output` wide, as GNOME's `ThumbnailsBox` allocates them, from the
/// output's left edge: the box gives each thumbnail [`THUMBNAIL_ALLOTMENT`]
/// and half the spacing to each neighbour, less its collapsed share, and
/// pads the row inside it for every thumbnail, collapsed or not.
fn gnome_strip_starts(output: i32, width: i32, collapse: &[f64]) -> Vec<i32> {
    let allot = (f64::from(output) * THUMBNAIL_ALLOTMENT).floor();
    let (pad, half) = (f64::from(THUMBNAILS_PAD), f64::from(THUMBNAILS_PAD) / 2.0);
    let count = collapse.len();
    let natural: f64 = collapse
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let neighbours = u8::from(i > 0) + u8::from(i + 1 < count);
            (allot + f64::from(neighbours) * half) * (1.0 - f)
        })
        .sum::<f64>()
        + 2.0 * pad;
    let inset = (pad + count as f64 * (allot - f64::from(width)) / 2.0).round();
    let first = ((f64::from(output) - natural) / 2.0).floor() + inset;
    strip_offsets(width, collapse)
        .into_iter()
        .map(|offset| first as i32 + offset)
        .collect()
}

/// Each thumbnail's distance from the first one's start, `size` along the
/// strip: a collapsed one gives up its size and the spacing before it.
fn strip_offsets(size: i32, collapse: &[f64]) -> Vec<i32> {
    let kept = |of: i32, f: f64| of - (f * f64::from(of)).round() as i32;
    let mut at = 0;
    collapse
        .iter()
        .enumerate()
        .map(|(i, &f)| {
            if i > 0 {
                at += kept(THUMBNAILS_PAD, f);
            }
            let start = at;
            at += kept(size, f);
            start
        })
        .collect()
}

/// Draw `slots`, `ms` into the change to `to`'s strip, onto `scene`. A row
/// follows GNOME's allocation, mirrored under right-to-left text; a column
/// (Tuna Desktop's own) stays centered on the room its thumbnails take.
/// Both end exactly on `to`.
fn draw_strip(scene: &mut OverviewLayout, to: &OverviewLayout, slots: &[StripSlot], ms: f64) {
    let slots: Vec<&StripSlot> = slots.iter().filter(|s| !s.gone(ms)).collect();
    let states: Vec<(f64, f64)> = slots.iter().map(|s| s.at(ms)).collect();
    let collapse: Vec<f64> = states.iter().map(|s| s.1).collect();
    let resting = vec![0.0; to.thumbnails.len()];
    let size = to.thumbnails[0].rect.size;
    let column = to.axis == WorkspaceAxis::Column;
    let start = to
        .thumbnails
        .iter()
        .map(|t| if column { t.rect.loc.y } else { t.rect.loc.x })
        .min()
        .unwrap_or(0);
    let rtl = !column
        && to.thumbnails.len() > 1
        && to.thumbnails[0].rect.loc.x > to.thumbnails[1].rect.loc.x;
    let places: Vec<i32> = if column {
        let extent = |f: &[f64]| {
            strip_offsets(size.h, f).last().map_or(0, |at| *at) + size.h
                - (f.last().copied().unwrap_or(0.0) * f64::from(size.h)).round() as i32
        };
        let first = start + (extent(&resting) - extent(&collapse)) / 2;
        strip_offsets(size.h, &collapse)
            .into_iter()
            .map(|at| first + at)
            .collect()
    } else {
        let rest = gnome_strip_starts(to.output_width, size.w, &resting);
        let total = strip_offsets(size.w, &resting).last().map_or(0, |at| *at) + size.w;
        gnome_strip_starts(to.output_width, size.w, &collapse)
            .into_iter()
            .map(|x| {
                let x = start + x - rest[0];
                if rtl {
                    2 * start + total - x - size.w
                } else {
                    x
                }
            })
            .collect()
    };
    // A leaving thumbnail draws no window that one of `to`'s shows: it
    // moved there, or came back since.
    let shown: Vec<u64> = to
        .thumbnails
        .iter()
        .flat_map(|t| windows_on(to, t))
        .map(|p| p.id)
        .collect();
    let mut previews = Vec::new();
    for ((slot, (slide, _)), at) in slots.iter().zip(states).zip(places) {
        // A leaving card's own place may be a scaled one: only the strip's
        // line is taken from `to`.
        let mut full = Rectangle::new(to.thumbnails[0].rect.loc, size);
        if column {
            full.loc.y = at;
        } else {
            full.loc.x = at;
        }
        let rect = scale_about_center(full, 1.0 - THUMBNAIL_SLIDE_SHRINK * slide);
        let live = to
            .thumbnails
            .iter()
            .find(|t| !slot.leaving && t.workspace == slot.card.workspace);
        let card = live.copied().unwrap_or(slot.card);
        let alpha = card.alpha * (1.0 - slide) as f32;
        scene.thumbnails.push(WorkspaceCard {
            rect,
            alpha,
            ..card
        });
        if alpha <= 0.0 {
            continue;
        }
        let windows = live.map_or_else(
            || {
                let kept = slot.windows.iter().filter(|p| !shown.contains(&p.id));
                kept.copied().collect()
            },
            |t| windows_on(to, t),
        );
        let old = card.rect.to_f64();
        let (kx, ky) = (
            f64::from(rect.size.w) / old.size.w.max(1.0),
            f64::from(rect.size.h) / old.size.h.max(1.0),
        );
        let place = |r: Rectangle<f64, Logical>| {
            Rectangle::new(
                (
                    f64::from(rect.loc.x) + (r.loc.x - old.loc.x) * kx,
                    f64::from(rect.loc.y) + (r.loc.y - old.loc.y) * ky,
                )
                    .into(),
                (r.size.w * kx, r.size.h * ky).into(),
            )
        };
        previews.extend(windows.iter().map(|p| Preview {
            rect: place(p.rect.to_f64()).to_i32_round(),
            exact: place(p.exact),
            scale: p.scale * kx,
            alpha: p.alpha * (1.0 - slide) as f32,
            clip: Some(rect),
            ..*p
        }));
    }
    // `to`'s slot moves with the thumbnails: it is spread again here.
    scene.placeholder = None;
    previews.append(&mut scene.previews);
    scene.previews = previews;
}

/// [`blend`] with the thumbnails and their miniatures left out, for
/// [`draw_strip`] or [`blend_strip_shown`] to add. A miniature is known
/// by its clip: an off-edge window's centre lies outside its thumbnail.
fn blend_beside_strip(
    from: &OverviewLayout,
    to: &OverviewLayout,
    p: f64,
    arrival: f64,
) -> OverviewLayout {
    let without = |layout: &OverviewLayout| {
        let mut rest = layout.clone();
        rest.previews.retain(|p| !on_strip(layout, p));
        rest.thumbnails.clear();
        rest
    };
    let mut scene = blend_arriving(&without(from), &without(to), p, arrival);
    scene.output_width = to.output_width;
    scene
}

/// How much of its way the card has come when GNOME's strip has eased
/// `e` of its way in, on a work area `work_h` tall: the controls give the
/// strip `e` of its preferred height (`MAX_THUMBNAIL_SCALE` of the work
/// area and its padding), in whole pixels and no more than that scale,
/// and `e` of the spacing under it (overviewControls.js `vfunc_allocate`).
fn strip_room(e: f64, work_h: i32) -> f64 {
    let max = f64::from(work_h) * THUMBNAIL_MAX_SCALE;
    let pad = f64::from(THUMBNAILS_PAD);
    let room = |e: f64| (e * (max + 2.0 * pad)).floor().min(max) + e * pad;
    room(e) / room(1.0)
}

/// GNOME spreads a neighbouring workspace's windows as the active one's
/// and then scales the workspace by [`INACTIVE_SCALE`] about its centre
/// (workspacesView.js `_updateWorkspacesState`). Its workspace lies one
/// pitch from the `active` card, on the side `card` is drawn: taken from
/// `active`, as `card`'s rounded rect is up to a pixel off. Each window's
/// rect and scale come back as drawn.
fn beside_slots(
    active: Rectangle<i32, Logical>,
    card: Rectangle<i32, Logical>,
    output: Rectangle<i32, Logical>,
    work_area: Rectangle<i32, Logical>,
    windows: &[(u64, Rectangle<i32, Logical>)],
) -> Vec<(u64, Rectangle<f64, Logical>, f64)> {
    let side =
        f64::from((2 * card.loc.x + card.size.w - 2 * active.loc.x - active.size.w).signum());
    let pitch = row_pitch(active.size.h, output.size.w, work_area.size.h);
    // GNOME's stable sequence, as on the active card: it breaks the ties
    // between windows with one centre, whatever their stacking.
    let mut windows = windows.to_vec();
    windows.sort_by_key(|w| w.0);
    let full = active.size.to_f64();
    let active = active.to_f64();
    let centre =
        active.loc + full.downscale(2.0).to_point() + Point::from((side * f64::from(pitch), 0.0));
    let loc: Point<i32, Logical> = (centre - full.downscale(2.0).to_point()).to_i32_round();
    let pad = Point::from((PICKER_PAD_X, PICKER_PAD_Y));
    let picker = Rectangle::new(loc - pad, full.to_i32_round() + (pad + pad).to_size());
    window_slots_along(
        work_area,
        output.size.h,
        picker,
        &windows,
        PREVIEW_SPACING,
        WorkspaceAxis::Row,
    )
    .into_iter()
    .filter_map(|(id, slot, scale)| {
        let (_, window) = windows.iter().find(|w| w.0 == id)?;
        let exact = Rectangle::new(slot.loc.to_f64(), window.size.to_f64().upscale(scale));
        let exact = Rectangle::new(
            centre + (exact.loc - centre).upscale(INACTIVE_SCALE),
            exact.size.upscale(INACTIVE_SCALE),
        );
        Some((id, exact, scale * INACTIVE_SCALE))
    })
    .collect()
}

/// [`blend`] for the thumbnails strip appearing or going, `ms` in, as the
/// GNOME 51 capture draws it (run 53140392834):
/// - the strip eases 250 ms `EASE_OUT_QUAD` (`expand-fraction`): the
///   thumbnails change height only, and the cards make [`strip_room`];
/// - each preview eases 200 ms `EASE_OUT_QUAD` (its allocation, which
///   is relative to its workspace) toward its slot in the card as it is
///   that frame, and moves with the card;
/// - a new preview scales in over 250 ms `EASE_OUT_CUBIC` in that slot,
///   and one whose window left the workspace is gone at once.
fn blend_strip_shown(from: &OverviewLayout, to: &OverviewLayout, ms: f64) -> OverviewLayout {
    let going = to.thumbnails.is_empty();
    let eased = ease_out_quad(ms / STRIP_SHOW_MS);
    let work_h = to.area.map_or(0, |(_, work_area)| work_area.size.h);
    let c = match work_h {
        0 => eased,
        _ if going => 1.0 - strip_room(1.0 - eased, work_h),
        _ => strip_room(eased, work_h),
    };
    let mut kept = from.clone();
    kept.previews.retain(|p| {
        // Or dragged: inactive and unclipped.
        let stays = |t: &Preview| t.id == p.id && (t.active || t.clip.is_none());
        !p.active || to.previews.iter().any(stays)
    });
    let mut out = blend_beside_strip(&kept, to, c, c);

    // The previews.
    let active = |l: &OverviewLayout| l.cards.iter().find(|c| c.active).map(|c| c.rect);
    if let (Some((output, work_area)), Some(end), Some(start)) = (to.area, active(to), active(from))
    {
        let sizes: Vec<_> = to.windows.iter().map(|w| (w.id, w.geometry)).collect();
        let slots = |card: Rectangle<i32, Logical>| {
            let pad = Point::from((PICKER_PAD_X, PICKER_PAD_Y));
            let picker = Rectangle::new(card.loc - pad, card.size + (pad + pad).to_size());
            window_slots_along(
                work_area,
                output.size.h,
                picker,
                &sizes,
                PREVIEW_SPACING,
                to.axis,
            )
        };
        let card = lerp_rect(start, end, c);
        let (now, rest) = (slots(card), slots(end));
        let allocated = ease_out_quad(ms / THUMBNAIL_MS);
        let arrival = ease_out_cubic(ms / NEW_PREVIEW_MS);
        for preview in out.previews.iter_mut().filter(|p| p.active) {
            let id = preview.id;
            let (Some(t), Some((_, now, scale)), Some((_, rest, rest_scale))) = (
                to.previews.iter().find(|p| p.active && p.id == id),
                now.iter().find(|s| s.0 == id),
                rest.iter().find(|s| s.0 == id),
            ) else {
                continue;
            };
            // `to`'s preview (hovered, maybe) moved with its slot.
            let k = scale / rest_scale;
            let center = |r: Rectangle<f64, Logical>| r.loc + r.size.downscale(2.0).to_point();
            let size = t.exact.size.upscale(k);
            let at = center(t.exact) + (center(now.to_f64()) - center(rest.to_f64()));
            let target = Rectangle::new(at - size.downscale(2.0).to_point(), size);
            let old = from.previews.iter().find(|p| p.active && p.id == id);
            preview.exact = match old {
                Some(o) => {
                    // From where it lay on its workspace.
                    let mut was = o.exact;
                    was.loc += (card.loc - start.loc).to_f64();
                    lerp_exact(was, target, allocated)
                }
                None => scale_exact_about_center(target, arrival),
            };
            preview.scale = match old {
                Some(o) => o.scale + (t.scale * k - o.scale) * allocated,
                None => t.scale * k * arrival,
            };
            preview.rect = preview.exact.to_i32_round();
            // A new one is on no other workspace's card.
            preview.clip = old.and(preview.clip);
            preview.alpha = match old {
                Some(o) => o.alpha + (t.alpha - o.alpha) * allocated as f32,
                None if arrival > 0.0 => t.alpha,
                None => 0.0,
            };
        }
    }

    // A neighbouring card's previews go the same way, on that card.
    if let (Some((output, work_area)), WorkspaceAxis::Row) = (to.area, to.axis) {
        let card_of = |l: &OverviewLayout, workspace| {
            let card = l.cards.iter().find(|c| c.workspace == workspace);
            card.filter(|c| !c.active).map(|c| c.rect)
        };
        let allocated = ease_out_quad(ms / THUMBNAIL_MS);
        let arrival = ease_out_cubic(ms / NEW_PREVIEW_MS);
        for end in to.cards.iter().filter(|c| !c.active) {
            let workspace = end.workspace;
            let Some(card) = card_of(&out, workspace) else {
                continue;
            };
            let sizes: Vec<_> = (to.beside.iter())
                .filter(|(ws, _)| *ws == workspace)
                .map(|(_, w)| (w.id, w.geometry))
                .collect();
            let (Some(active_now), Some(active_end)) = (active(&out), active(to)) else {
                continue;
            };
            let now = beside_slots(active_now, card, output, work_area, &sizes);
            let rest = beside_slots(active_end, end.rect, output, work_area, &sizes);
            let start = card_of(from, workspace);
            for preview in out.previews.iter_mut().filter(|p| !p.active) {
                let id = preview.id;
                let on = |v: &&Preview, card| !v.active && v.id == id && v.clip == Some(card);
                let (Some(t), Some((_, now, scale)), Some((_, rest, rest_scale))) = (
                    to.previews.iter().find(|v| on(v, end.rect)),
                    now.iter().find(|s| s.0 == id),
                    rest.iter().find(|s| s.0 == id),
                ) else {
                    continue;
                };
                let k = scale / rest_scale;
                let center = |r: Rectangle<f64, Logical>| r.loc + r.size.downscale(2.0).to_point();
                let size = t.exact.size.upscale(k);
                let at = center(t.exact) + (center(*now) - center(*rest));
                let target = Rectangle::new(at - size.downscale(2.0).to_point(), size);
                let old = start
                    .and_then(|start| Some((start, from.previews.iter().find(|v| on(v, start))?)));
                (preview.exact, preview.scale, preview.alpha) = match old {
                    Some((start, o)) => {
                        let mut was = o.exact;
                        was.loc += (card.loc - start.loc).to_f64();
                        (
                            lerp_exact(was, target, allocated),
                            o.scale + (t.scale * k - o.scale) * allocated,
                            o.alpha + (t.alpha - o.alpha) * allocated as f32,
                        )
                    }
                    None => (
                        scale_exact_about_center(target, arrival),
                        t.scale * k * arrival,
                        if arrival > 0.0 { t.alpha } else { 0.0 },
                    ),
                };
                preview.rect = preview.exact.to_i32_round();
                preview.clip = Some(card);
            }
        }
    }

    // The strip: whichever end has it, at its height this frame. One
    // turned back part way carries on from the height it had.
    let strip = if going { from } else { to };
    let height = |c: &WorkspaceCard| f64::from(c.rect.size.h) / f64::from(c.settled.h.max(1));
    let start = from.thumbnails.first().map_or(0.0, height);
    let fraction = if going {
        start * (1.0 - eased)
    } else {
        start + (1.0 - start) * eased
    };
    let mut miniatures = Vec::new();
    for card in &strip.thumbnails {
        let mut rect = card.rect;
        rect.size.h = (f64::from(card.settled.h) * fraction).round() as i32;
        out.thumbnails.push(WorkspaceCard {
            rect,
            leaving: going,
            ..*card
        });
        let ky = f64::from(rect.size.h) / f64::from(card.rect.size.h.max(1));
        miniatures.extend(
            windows_on(strip, card)
                .into_iter()
                .filter(|_| rect.size.h > 0)
                .map(|p| {
                    let mut exact = p.exact;
                    let top = f64::from(rect.loc.y);
                    exact.loc.y = top + (exact.loc.y - top) * ky;
                    exact.size.h *= ky;
                    Preview {
                        rect: exact.to_i32_round(),
                        exact,
                        clip: Some(rect),
                        ..p
                    }
                }),
        );
    }
    miniatures.append(&mut out.previews);
    out.previews = miniatures;
    out
}

/// GNOME's `BACKGROUND_MARGIN` (shell-workspace-background.c): what the
/// window picker's card leaves free above and below in its workspace box.
const BACKGROUND_MARGIN: f64 = 12.0;
/// How near the next whole pixel a card's top on the way to the app grid
/// is taken as that pixel.
const TOP_SNAP: f64 = 0.05;

/// Shape the cards of a `scene` [`blend`]ed `p` of the way from `from` to
/// `to`, the window picker and the app grid in either order, as GNOME 51
/// draws them.
///
/// GNOME blends the workspace boxes, not the cards
/// (workspacesView.js `vfunc_allocate`). Each workspace is allocated in
/// its blended box at whole pixels, the origin floored and the size
/// rounded up (Clutter `allocate_align_fill`), and its card is that less
/// a margin of [`BACKGROUND_MARGIN`] times `(1 - fit mode) * picker mode`
/// (`shell-workspace-background.c`, `_updateWorkspacesState`), `(1 - q)^2`
/// for `q` of the way to the grid. The card is rounded once, its top down:
/// GNOME's own floor of a box at rest in its parent lands there or a pixel
/// above, by float noise.
///
/// Cards that are not in both rests, and blends that do not start from
/// both (a reversed morph, the scroll-mode column), keep the straight
/// blend with the margin added back about its center.
fn shape_app_grid(scene: &mut OverviewLayout, from: &OverviewLayout, to: &OverviewLayout, p: f64) {
    if p >= 1.0 {
        return;
    }
    let (picker, grid, q) = if from.look.grid <= 0.0 {
        (from, to, p)
    } else {
        (to, from, 1.0 - p)
    };
    let rests = picker
        .area
        .filter(|_| grid.look.grid >= 1.0)
        .and_then(|(output, work_area)| {
            let row = CardRow::new(picker, 1.0, output, work_area)?;
            let active = grid.cards.iter().find(|c| c.active)?.rect.to_f64();
            Some((row, active))
        });
    for i in 0..scene.cards.len() {
        let old = scene.cards[i].rect;
        if old.size.h <= 0 {
            continue;
        }
        let workspace = scene.cards[i].workspace;
        let k = if scene.cards[i].active {
            1.0
        } else {
            INACTIVE_SCALE
        };
        let ends = rests.as_ref().and_then(|(row, active)| {
            let find = |l: &OverviewLayout| {
                let card = l.cards.iter().find(|c| c.workspace == workspace)?;
                Some(card.rect)
            };
            Some((row, active, find(picker)?, find(grid)?))
        });
        let rect = match ends {
            Some((row, active, at_picker, at_grid)) => row
                .toward_grid(at_picker, at_grid.to_f64(), *active, q, k)
                .to_i32_round(),
            None => {
                let grow = 2.0 * BACKGROUND_MARGIN * p * (1.0 - p);
                let old = old.to_f64();
                let (dw, dh) = (grow * k * old.size.w / old.size.h, grow * k);
                Rectangle::<f64, Logical>::new(
                    (old.loc.x - dw / 2.0, old.loc.y - dh / 2.0).into(),
                    (old.size.w + dw, old.size.h + dh).into(),
                )
                .to_i32_round()
            }
        };
        scene.cards[i].rect = rect;
        // What the card clips stays in place on it.
        let k = f64::from(rect.size.w) / f64::from(old.size.w.max(1));
        let carry = |r: Rectangle<f64, Logical>| {
            Rectangle::new(
                rect.loc.to_f64() + (r.loc - old.loc.to_f64()).upscale(k),
                r.size.upscale(k),
            )
        };
        for preview in scene.previews.iter_mut().filter(|v| v.clip == Some(old)) {
            preview.rect = carry(preview.rect.to_f64()).to_i32_round();
            preview.exact = carry(preview.exact);
            preview.scale *= k;
            preview.clip = Some(rect);
        }
    }
    if let Some((row, active)) = rests {
        let ends = SwapEnds { from, to, p };
        spread_in_box(scene, picker, grid, &ends, &row, active, q);
    }
}

/// The two frames an app-grid swap runs between, and how far it is.
struct SwapEnds<'a> {
    from: &'a OverviewLayout,
    to: &'a OverviewLayout,
    p: f64,
}

/// The active card's window previews `q` of the way from the window
/// picker to the app grid, as gnome-shell 51.0 allocates them
/// (`workspace.js` `WorkspaceLayout.vfunc_allocate`): every frame the
/// windows are spread anew in the workspace box as it stands
/// (`_getWindowSlots`), and each preview lies `(1 - q)^2` of the way from
/// its window's place on the workspace to its slot
/// (`workspacesView.js` `_updateWorkspacesState`: the fit mode's `1 - q`
/// times the workspace mode's).
///
/// The swap's two frames may be off that path: a preview hovered,
/// dragged, or still moving when the swap began. How each is off (its
/// center's offset, and its size as a ratio of the path's, which cannot
/// go below zero) is carried across, so the swap starts and ends exactly
/// on them.
fn spread_in_box(
    scene: &mut OverviewLayout,
    picker: &OverviewLayout,
    grid: &OverviewLayout,
    ends: &SwapEnds,
    row: &CardRow,
    active: Rectangle<f64, Logical>,
    q: f64,
) {
    let Some((output, work_area)) = picker.area else {
        return;
    };
    let (Some(at_picker), Some(at_grid)) = (
        picker.cards.iter().find(|c| c.active),
        grid.cards.iter().find(|c| c.active),
    ) else {
        return;
    };
    // A swap that changes workspace keeps the straight blend.
    if at_picker.workspace != at_grid.workspace {
        return;
    }
    let sizes: Vec<_> = picker.windows.iter().map(|w| (w.id, w.geometry)).collect();
    // The workspace box and each preview's place in it at `q`.
    let allocate = |q: f64| {
        let bounds = row.grid_box(at_picker.rect, active, active, q);
        let area = Rectangle::new((0, 0).into(), bounds.size.to_i32_round());
        let shrink = bounds.size.w / f64::from(work_area.size.w);
        let mode = (1.0 - q) * (1.0 - q);
        let lerp = |a: f64, b: f64| a + (b - a) * mode;
        let previews: Vec<(u64, Rectangle<f64, Logical>)> = window_slots_along(
            work_area,
            output.size.h,
            area,
            &sizes,
            PREVIEW_SPACING,
            picker.axis,
        )
        .into_iter()
        .filter_map(|(id, slot, scale)| {
            let window = picker.windows.iter().find(|w| w.id == id)?;
            let place = window.place.to_f64();
            let size = place.size.upscale(scale);
            let exact = Rectangle::new(
                (
                    bounds.loc.x + lerp(place.loc.x * shrink, f64::from(slot.loc.x)),
                    bounds.loc.y + lerp(place.loc.y * shrink, f64::from(slot.loc.y)),
                )
                    .into(),
                (
                    lerp(place.size.w * shrink, size.w),
                    lerp(place.size.h * shrink, size.h),
                )
                    .into(),
            );
            Some((id, exact))
        })
        .collect();
        (bounds, previews)
    };
    let from_picker = ends.from.look.grid <= 0.0;
    let (from_q, to_q) = if from_picker { (0.0, 1.0) } else { (1.0, 0.0) };
    let (bounds, previews) = allocate(q);
    let (_, at_from) = allocate(from_q);
    let (_, at_to) = allocate(to_q);
    // GNOME lets the icon and title below a window reach out of the box
    // until the grid (`set_clip`).
    let mut clip = bounds;
    clip.size.h += ICON_OVERHANG * (1.0 - q);
    for (id, path) in previews {
        // The window's preview on the active card of an end frame.
        let on_card = |layout: &OverviewLayout, in_picker: bool| {
            let card = if in_picker { at_picker } else { at_grid };
            layout
                .previews
                .iter()
                .rfind(|v| {
                    v.id == id
                        && if in_picker {
                            // Or dragged: inactive and unclipped.
                            v.active || v.clip.is_none()
                        } else {
                            v.clip == Some(card.rect)
                        }
                })
                .copied()
        };
        let (Some(from), Some(to)) = (
            on_card(ends.from, from_picker),
            on_card(ends.to, !from_picker),
        ) else {
            continue;
        };
        let Some(window) = picker.windows.iter().find(|w| w.id == id) else {
            continue;
        };
        // How an end frame lies off the path: its center's offset, and its
        // size as a ratio of the path's. A ratio, unlike an offset, cannot
        // take the size below zero part way.
        let off = |end: Rectangle<f64, Logical>, at: &[(u64, Rectangle<f64, Logical>)]| {
            at.iter()
                .find(|(w, _)| *w == id)
                .map_or([0.0, 0.0, 1.0, 1.0], |(_, at)| {
                    let ratio = |end: f64, at: f64| if at > 0.0 { end / at } else { 1.0 };
                    [
                        end.loc.x + end.size.w / 2.0 - at.loc.x - at.size.w / 2.0,
                        end.loc.y + end.size.h / 2.0 - at.loc.y - at.size.h / 2.0,
                        ratio(end.size.w, at.size.w),
                        ratio(end.size.h, at.size.h),
                    ]
                })
        };
        let lerp = |a: f64, b: f64| a + (b - a) * ends.p;
        let (a, b) = (off(from.exact, &at_from), off(to.exact, &at_to));
        let carried: [f64; 4] = std::array::from_fn(|i| lerp(a[i], b[i]));
        // Surface pixels to logical ones at an end: a preview just starting
        // to scale in has no width to tell it from, so the window's does.
        let per_width = |end: &Preview| {
            if end.exact.size.w > 0.0 {
                end.scale / end.exact.size.w
            } else {
                1.0 / f64::from(window.geometry.size.w.max(1))
            }
        };
        let per_width = lerp(per_width(&from), per_width(&to));
        // The arriving scene's preview paints above any leaving one.
        let Some(preview) = scene
            .previews
            .iter_mut()
            .rfind(|v| v.id == id && v.active == to.active)
        else {
            continue;
        };
        let (w, h) = (path.size.w * carried[2], path.size.h * carried[3]);
        preview.exact = Rectangle::new(
            (
                path.loc.x + (path.size.w - w) / 2.0 + carried[0],
                path.loc.y + (path.size.h - h) / 2.0 + carried[1],
            )
                .into(),
            (w, h).into(),
        );
        preview.rect = preview.exact.to_i32_round();
        preview.scale = per_width * w;
        // A dragged preview is out of the box. Any other is cut where
        // GNOME's path leaves it, and given room only for what the end
        // frames carry it further.
        let dragged = !to.active && to.clip.is_none() && !from_picker;
        preview.clip = (!dragged).then(|| widened(clip, preview.exact, path).to_i32_up());
    }
}

/// `clip`, each side moved out by what `drawn` reaches past it further
/// than `path` does.
fn widened(
    clip: Rectangle<f64, Logical>,
    drawn: Rectangle<f64, Logical>,
    path: Rectangle<f64, Logical>,
) -> Rectangle<f64, Logical> {
    // How far a rectangle reaches past the left, top, right and bottom.
    let past = |r: Rectangle<f64, Logical>| {
        [
            clip.loc.x - r.loc.x,
            clip.loc.y - r.loc.y,
            r.loc.x + r.size.w - clip.loc.x - clip.size.w,
            r.loc.y + r.size.h - clip.loc.y - clip.size.h,
        ]
        .map(|d| d.max(0.0))
    };
    let (drawn, path) = (past(drawn), past(path));
    let [left, top, right, bottom] = std::array::from_fn(|i| (drawn[i] - path[i]).max(0.0));
    Rectangle::new(
        (clip.loc.x - left, clip.loc.y - top).into(),
        (clip.size.w + left + right, clip.size.h + top + bottom).into(),
    )
}

/// The scene `p` of the way from `from` to `to` (both settled overview
/// scenes): cards and thumbnails matched by workspace, previews by
/// window and by whether they sit in the strip. What only `to` has
/// arrives (a new window's preview scales in from its center, GNOME's
/// `_doAddWindow`; a new thumbnail widens out of nothing; anything else
/// fades in); what only `from` had leaves the same way in reverse.
pub fn blend(from: &OverviewLayout, to: &OverviewLayout, p: f64) -> OverviewLayout {
    blend_arriving(from, to, p, p)
}

/// [`blend`] with a new window's preview scaled in `arrival` of the way,
/// which may ease on its own curve.
fn blend_arriving(
    from: &OverviewLayout,
    to: &OverviewLayout,
    p: f64,
    arrival: f64,
) -> OverviewLayout {
    let arriving = |t: &Preview| Preview {
        rect: scale_about_center(t.rect, arrival),
        exact: scale_exact_about_center(t.exact, arrival),
        scale: t.scale * arrival,
        alpha: if arrival > 0.0 { t.alpha } else { 0.0 },
        ..*t
    };
    if p >= 1.0 {
        // The rest has landed; a new preview may still be scaling in.
        let mut out = to.clone();
        if arrival < 1.0 {
            for t in out.previews.iter_mut().filter(|t| t.active) {
                let strip = in_thumbnail(to, t);
                if !from
                    .previews
                    .iter()
                    .any(|o| o.id == t.id && in_thumbnail(from, o) == strip)
                {
                    *t = arriving(t);
                }
            }
            for t in out.previews.iter_mut().filter(|t| !t.active) {
                if joins_beside(from, to, t) && !from.previews.iter().any(|o| o.id == t.id) {
                    *t = arriving(t);
                }
            }
        }
        return out;
    }
    let p = p.max(0.0);
    let a = p as f32;
    // A clip running from a neighbouring card to another shape takes that
    // card's margin with it; between two such cards it stays on the card.
    let run = |a, b| {
        if from.is_neighbor_card(a) && to.is_neighbor_card(b) {
            lerp_rect(a, b, p)
        } else {
            lerp_rect(from.margined(a), to.margined(b), p)
        }
    };
    let mix = |x: f32, y: f32| x + (y - x) * a;
    let mut out = OverviewLayout {
        output_width: to.output_width,
        area: to.area,
        windows: to.windows.clone(),
        beside: to.beside.clone(),
        hovered: to.hovered,
        placeholder: to.placeholder,
        allow_workspace_insertion: to.allow_workspace_insertion,
        axis: to.axis,
        look: CardLook {
            closed: from.look.closed + (to.look.closed - from.look.closed) * p,
            grid: from.look.grid + (to.look.grid - from.look.grid) * p,
        },
        ..Default::default()
    };
    for c in &to.cards {
        out.cards.push(
            match from.cards.iter().find(|o| o.workspace == c.workspace) {
                Some(o) => WorkspaceCard {
                    rect: lerp_rect(o.rect, c.rect, p),
                    alpha: mix(o.alpha, c.alpha),
                    ..*c
                },
                None => WorkspaceCard {
                    alpha: c.alpha * a,
                    ..*c
                },
            },
        );
    }
    for o in &from.cards {
        if !to.cards.iter().any(|c| c.workspace == o.workspace) {
            out.cards.push(WorkspaceCard {
                active: false,
                alpha: o.alpha * (1.0 - a),
                ..*o
            });
        }
    }
    for t in &to.thumbnails {
        out.thumbnails.push(
            match from.thumbnails.iter().find(|o| o.workspace == t.workspace) {
                Some(o) => WorkspaceCard {
                    rect: lerp_rect(o.rect, t.rect, p),
                    alpha: mix(o.alpha, t.alpha),
                    ..*t
                },
                None => WorkspaceCard {
                    rect: collapse(t.rect, 1.0 - p, to.axis),
                    alpha: t.alpha * a,
                    ..*t
                },
            },
        );
    }
    for o in &from.thumbnails {
        if !to.thumbnails.iter().any(|t| t.workspace == o.workspace) {
            out.thumbnails.push(WorkspaceCard {
                rect: collapse(o.rect, p, from.axis),
                active: false,
                alpha: o.alpha * (1.0 - a),
                leaving: true,
                ..*o
            });
        }
    }
    // Leaving previews paint underneath the arriving scene.
    for o in &from.previews {
        let strip = in_thumbnail(from, o);
        if !to
            .previews
            .iter()
            .any(|t| t.id == o.id && in_thumbnail(to, t) == strip)
        {
            out.previews.push(Preview {
                active: false,
                alpha: o.alpha * (1.0 - a),
                ..*o
            });
        }
    }
    for t in &to.previews {
        let strip = in_thumbnail(to, t);
        let old = from
            .previews
            .iter()
            .find(|o| o.id == t.id && in_thumbnail(from, o) == strip);
        out.previews.push(match old {
            Some(o) => Preview {
                rect: lerp_rect(o.rect, t.rect, p),
                exact: lerp_exact(o.exact, t.exact, p),
                scale: o.scale + (t.scale - o.scale) * p,
                alpha: mix(o.alpha, t.alpha),
                clip: match (o.clip, t.clip) {
                    (Some(a), Some(b)) => Some(run(a, b)),
                    // A swap turned back or replaced part way, on to the
                    // picker: what was cut comes into view, not at once.
                    (Some(a), None) if t.active => to
                        .area
                        .map(|(output, _)| lerp_rect(from.margined(a), output, p)),
                    // A workspace swipe taking the active card away:
                    // its card closes in on the window as it goes.
                    (None, Some(b)) if o.active && !strip => to
                        .area
                        .map(|(output, _)| lerp_rect(output, to.margined(b), p)),
                    _ => t.clip,
                },
                ..*t
            },
            None if t.active || joins_beside(from, to, t) => arriving(t),
            None => Preview {
                alpha: t.alpha * a,
                ..*t
            },
        });
    }
    out
}

/// Whether `to`'s preview `t` is on a window picker card that is a
/// neighbour in both scenes: one new there is a new window, which scales
/// in as on the active card. A card a workspace switch brings in is not.
fn joins_beside(from: &OverviewLayout, to: &OverviewLayout, t: &Preview) -> bool {
    to.axis == WorkspaceAxis::Row
        && to.look.grid <= 0.0
        && to.cards.iter().any(|c| {
            !c.active
                && t.clip == Some(c.rect)
                && from
                    .cards
                    .iter()
                    .any(|o| !o.active && o.workspace == c.workspace)
        })
}

/// Why the settled overview scene changed shape, which decides how
/// GNOME animates the change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MorphCause {
    /// Window picker and app grid swapped (250 ms `EASE_OUT_SINE`).
    AppGrid,
    /// The active workspace changed (250 ms `EASE_OUT_CUBIC`).
    Workspace,
    /// The thumbnails strip appeared or went: 250 ms, with each part on
    /// its own ease ([`blend_strip_shown`]).
    Thumbnails,
    /// Thumbnails were added to or removed from the strip: two chained
    /// 200 ms eases, timed by [`StripSlot::at`].
    ThumbnailChange,
    /// Previews came or went, a new window's scaling in (250 ms).
    Windows,
    /// A drag dropped on nothing glides home (250 ms).
    SnapBack,
}

impl MorphCause {
    pub fn timing(self) -> (f64, Curve) {
        match self {
            MorphCause::AppGrid => (SIDE_CONTROLS_MS, Curve::EaseOutSine),
            MorphCause::Workspace => (WORKSPACE_SCROLL_MS, Curve::EaseOutCubic),
            // Time itself: the parts ease on their own.
            MorphCause::Thumbnails => (STRIP_SHOW_MS, Curve::Linear),
            // Time itself: each of its two steps eases on its own.
            MorphCause::ThumbnailChange => (2.0 * THUMBNAIL_MS, Curve::Linear),
            MorphCause::Windows => (NEW_PREVIEW_MS, Curve::EaseOutQuad),
            MorphCause::SnapBack => (SNAP_BACK_MS, Curve::EaseOutQuad),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            MorphCause::AppGrid => "app-grid",
            MorphCause::Workspace => "workspace",
            MorphCause::Thumbnails | MorphCause::ThumbnailChange => "thumbnails",
            MorphCause::Windows => "windows",
            MorphCause::SnapBack => "snap-back",
        }
    }
}

/// A swipe driving GNOME's overview controls state (0 desktop, 1 window
/// picker, 2 app grid): where it began, the bounds GNOME's tracker keeps
/// it in, the finger travel toward the app grid so far, and its recent
/// `(time, delta)` events.
#[derive(Debug, Clone)]
struct Swipe {
    initial: f64,
    bounds: (f64, f64),
    state: f64,
    travel: f64,
    history: crate::workspace_slide::SwipeHistory,
}

/// The open overview's workspaces scrolled by a swipe
/// (`WorkspacesView`'s scroll adjustment, workspacesView.js:960-1002):
/// the drawn position along `workspaces` (fractional while between
/// two), held by the fingers or easing out a release.
#[derive(Debug, Clone)]
struct Scroll {
    workspaces: Vec<u32>,
    position: Tween,
    /// Touchpad units of travel for one workspace, for the held movement
    /// and the release alike.
    distance: f64,
    /// The fingers hold it: the closest workspace when they went down
    /// and their recent `(time, delta)` events.
    held: Option<(f64, crate::workspace_slide::SwipeHistory)>,
}

/// What a settled scene's shape is, to notice when it changes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SceneShape {
    app_grid: bool,
    active: Option<u32>,
    thumbnails: Vec<u32>,
    previews: Vec<u64>,
    /// The neighbouring cards' windows, which are spread too: in a window
    /// picker row only, so a change of layout is not one of windows.
    beside: Option<Vec<(u32, u64)>>,
}

impl SceneShape {
    fn of(layout: &OverviewLayout, app_grid: bool) -> Self {
        let mut previews: Vec<u64> = layout
            .previews
            .iter()
            .filter(|p| p.active)
            .map(|p| p.id)
            .collect();
        previews.sort_unstable();
        let mut beside: Vec<_> = layout.beside.iter().map(|(ws, w)| (*ws, w.id)).collect();
        beside.sort_unstable();
        let spread = layout.axis == WorkspaceAxis::Row && layout.look.grid <= 0.0;
        Self {
            app_grid,
            active: layout.cards.iter().find(|c| c.active).map(|c| c.workspace),
            thumbnails: layout.thumbnails.iter().map(|t| t.workspace).collect(),
            previews,
            beside: spread.then_some(beside),
        }
    }

    fn cause(&self, next: &Self) -> Option<MorphCause> {
        if self.app_grid != next.app_grid {
            Some(MorphCause::AppGrid)
        } else if self.active != next.active {
            Some(MorphCause::Workspace)
        } else if self.thumbnails != next.thumbnails {
            Some(
                if self.thumbnails.is_empty() || next.thumbnails.is_empty() {
                    MorphCause::Thumbnails
                } else {
                    MorphCause::ThumbnailChange
                },
            )
        } else if self.previews != next.previews
            || matches!((&self.beside, &next.beside), (Some(a), Some(b)) if a != b)
        {
            Some(MorphCause::Windows)
        } else {
            None
        }
    }
}

/// Where a released overview swipe settles and how long it takes
/// (`SwipeTracker._getEndProgress` and `_endGesture` over the overview's
/// hidden/open snap points): `progress` now, `initial` where it began,
/// `velocity` in touchpad units per ms toward open over `distance`.
/// The same tracker as the workspace swipe ([`crate::workspace_slide`]),
/// over the overview's two snap points. GNOME breaks an exact half-way
/// tie toward closed; Tuna Desktop has always opened there, and keeps
/// doing so.
pub fn swipe_release(progress: f64, initial: f64, velocity: f64, distance: f64) -> (f64, f64) {
    crate::workspace_slide::swipe_release_over(
        progress,
        initial.round().clamp(0.0, 1.0),
        2,
        velocity,
        false,
        distance,
    )
}

/// Samples of one timed open or close, for proofs to check the curve.
#[derive(Debug, Clone, PartialEq)]
struct Trace {
    tween: Tween,
    samples: Vec<(f64, f64)>,
}

const TRACE_SAMPLES: usize = 64;

/// A released swipe: where it went, how fast and for how long.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Release {
    from: f64,
    target: f64,
    velocity: f64,
    duration_ms: f64,
}

/// What the overview should be doing this frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OverviewCues {
    pub open: bool,
    pub app_grid: bool,
    pub search: bool,
    /// GNOME's motion policy: fade-only keeps the fades and snaps
    /// everything that moves or scales; durations take the slow-down.
    pub motion: MotionPolicy,
}

/// Every overview animation in one place (GNOME 51's timings): the
/// open/close transition and the swipe that drives it, plus the
/// settled scene's own motion (picker and app grid, workspace scroll,
/// thumbnails, new previews, hover, drag and search). The runtime feeds
/// it frame times and cues; [`OverviewMotion::scene`] draws from it.
/// Nothing here runs while the overview is fully closed.
#[derive(Debug, Clone)]
pub struct OverviewMotion {
    progress: Tween,
    /// A swipe holds the controls state.
    swipe: Option<Swipe>,
    /// GNOME's controls state while a swipe holds it (settled) or its
    /// release eases it out: the transition draws its part up to the
    /// window picker, the app grid the rest (overviewControls.js:776-797).
    drive: Option<Tween>,
    /// The open overview's workspaces under a swipe.
    scroll: Option<Scroll>,
    scroll_release: Option<Release>,
    open_trace: Option<Trace>,
    close_trace: Option<Trace>,
    release: Option<Release>,
    shape: Option<SceneShape>,
    morph: Option<(OverviewLayout, Tween, MorphCause)>,
    last_morph: Option<MorphCause>,
    /// A running thumbnail add or removal: its slots and its time, 0 to 1
    /// over [`MorphCause::ThumbnailChange`]'s. It runs beside `morph`, so
    /// that another change of the scene does not cut it short.
    strip: Option<(Vec<StripSlot>, Tween)>,
    pending: Option<MorphCause>,
    last_scene: Option<OverviewLayout>,
    search: Tween,
    hovered: Option<u64>,
    hover: Vec<(u64, Tween)>,
    /// How long the pointer has been off the still hovered preview.
    hover_leave: Option<f64>,
    /// The last step ran the delay out; one more frame tells the shell.
    hover_left: bool,
    drag_shrink: Tween,
    dragging: bool,
    /// The dragged preview's window, as of the last step.
    held: Option<u64>,
    /// The window whose preview glides home from a drop onto nothing.
    snap_back: Option<u64>,
    revert: Option<(u64, Tween)>,
    /// The window a scroll-mode card's row of previews is panned to, with
    /// the workspace it is on (see [`pan_row`]).
    row_selected: Option<(u32, u64)>,
}

impl Default for OverviewMotion {
    fn default() -> Self {
        Self {
            progress: Tween::settled(0.0),
            swipe: None,
            drive: None,
            scroll: None,
            scroll_release: None,
            open_trace: None,
            close_trace: None,
            release: None,
            shape: None,
            morph: None,
            last_morph: None,
            strip: None,
            pending: None,
            last_scene: None,
            search: Tween::settled(0.0),
            hovered: None,
            hover: Vec::new(),
            hover_leave: None,
            hover_left: false,
            drag_shrink: Tween::settled(0.0),
            dragging: false,
            held: None,
            snap_back: None,
            revert: None,
            row_selected: None,
        }
    }
}

impl OverviewMotion {
    /// The preview hovered as of the last [`OverviewMotion::step_scene`].
    pub fn hovered(&self) -> Option<u64> {
        self.hovered
    }

    /// Hover `scene`'s preview for the shell's chrome, fully grown: the
    /// one under `pointer`, else the one still hovered while its leave
    /// delay runs. While a drag revert fades back in (`reverting()`),
    /// GNOME keeps overlays off until `window-drag-end` fires.
    pub fn grow_published(&self, scene: &mut OverviewLayout, pointer: Point<f64, Logical>) {
        if self.reverting() {
            return;
        }
        let id = hovered_holding(scene, pointer, self.hovered).or_else(|| {
            self.hovered
                .filter(|id| scene.previews.iter().any(|p| p.active && p.id == *id))
        });
        if let Some(id) = id {
            grow_preview(scene, id, 1.0);
            scene.hovered = Some(id);
        }
    }

    /// Whether any of the overview's tweens still moves (or a motion is
    /// pending). The loop keeps the frame cadence until they settle (#503).
    pub(crate) fn animating(&self) -> bool {
        !self.progress.done()
            || self.drive.as_ref().is_some_and(|tween| !tween.done())
            || self
                .scroll
                .as_ref()
                .is_some_and(|scroll| !scroll.position.done())
            || !self.search.done()
            || !self.drag_shrink.done()
            || self.hover.iter().any(|(_, tween)| !tween.done())
            || self.hover_leave.is_some()
            || self.hover_left
            || self
                .morph
                .as_ref()
                .is_some_and(|(_, tween, _)| !tween.done())
            || self.revert.as_ref().is_some_and(|(_, tween)| !tween.done())
            || self.strip.as_ref().is_some_and(|(_, tween)| !tween.done())
            || self.pending.is_some()
    }

    /// The drawn transition: 0 the desktop, 1 the overview.
    pub fn progress(&self) -> f64 {
        self.progress.value()
    }

    /// GNOME's controls state as drawn (0 the desktop, 1 the window
    /// picker, 2 the app grid): a swipe's while one drives it, else the
    /// transition, at the app grid when the settled overview shows it.
    pub fn controls_state(&self, app_grid: bool) -> f64 {
        match &self.drive {
            Some(drive) => drive.value(),
            None if app_grid && self.progress.value() >= CONTROLS_WINDOW_PICKER => {
                CONTROLS_APP_GRID
            }
            None => self.progress.value(),
        }
    }

    /// How far toward the app grid a swipe draws the overview (0 the
    /// window picker, 1 the app grid; GNOME interpolates the workspaces'
    /// fit mode with the state, overviewControls.js:588-600), or `None`
    /// while no swipe drives it and the settled state decides.
    pub fn app_grid_progress(&self) -> Option<f64> {
        self.drive
            .as_ref()
            .map(|drive| (drive.value() - CONTROLS_WINDOW_PICKER).clamp(0.0, 1.0))
    }

    /// Where a swipe draws the open overview's workspaces: the strip and
    /// the position along it (fractional between two), or `None` while
    /// the active workspace decides.
    pub fn workspace_scroll(&self) -> Option<(&[u32], f64)> {
        self.scroll
            .as_ref()
            .map(|scroll| (scroll.workspaces.as_slice(), scroll.position.value()))
    }

    /// The overview at rest as a swipe draws it, `layout(workspace,
    /// app_grid)` laying out the resting overview on `workspace` in the
    /// app grid or the window picker. A swipe across the controls states
    /// draws between the window picker and the app grid (GNOME lerps the
    /// workspaces' fit mode with the state, overviewControls.js:588-600),
    /// one across workspaces between the two it lies between (the scroll
    /// adjustment, workspacesView.js:509-540); otherwise `active` and
    /// `app_grid` decide.
    pub fn resting(
        &self,
        active: u32,
        app_grid: bool,
        layout: impl Fn(u32, bool) -> OverviewLayout,
    ) -> OverviewLayout {
        let state = |workspace| match self.app_grid_progress() {
            None => layout(workspace, app_grid),
            Some(p) if p <= 0.0 => layout(workspace, false),
            Some(p) if p >= 1.0 => layout(workspace, true),
            Some(p) => {
                let mut scene = blend(&layout(workspace, false), &layout(workspace, true), p);
                shape_app_grid(
                    &mut scene,
                    &layout(workspace, false),
                    &layout(workspace, true),
                    p,
                );
                scene
            }
        };
        let Some((strip, at)) = self
            .workspace_scroll()
            .filter(|(strip, _)| !strip.is_empty())
        else {
            return state(active);
        };
        let last = strip.len() - 1;
        let (lo, hi) = (
            (at.floor().max(0.0) as usize).min(last),
            (at.ceil().max(0.0) as usize).min(last),
        );
        let t = at - at.floor();
        if lo == hi || t <= 0.0 {
            state(strip[lo])
        } else {
            blend(&state(strip[lo]), &state(strip[hi]), t)
        }
    }

    /// Whether search has fully faded the workspaces out.
    pub fn search_covers(&self) -> bool {
        self.search.value() >= 1.0
    }

    /// Jump everything to its end state (motion turned off).
    pub fn snap(&mut self, open: bool) {
        self.progress = Tween::settled(if open { 1.0 } else { 0.0 });
        if self.swipe.is_none() {
            self.drive = None;
        }
        if let Some(scroll) = self.scroll.as_mut().filter(|s| s.held.is_none()) {
            scroll.position = Tween::settled(scroll.position.to);
        }
        self.search = Tween::settled(self.search.to);
        self.morph = None;
        self.revert = None;
        self.snap_back = None;
        self.drag_shrink = Tween::settled(self.drag_shrink.to);
        for (_, t) in &mut self.hover {
            *t = Tween::settled(t.to);
        }
    }

    /// Advance the open/close transition by `dt_ms` toward `open`:
    /// opening eases out-sine, closing out-quad, 250 ms either way from
    /// wherever it is (GNOME's `animateToOverview`/`animateFromOverview`).
    pub fn step_progress(&mut self, dt_ms: f64, open: bool, motion: MotionPolicy) {
        let animate = motion.allows_motion();
        if self.swipe.is_some() {
            return;
        }
        if let Some(drive) = self.drive.as_mut() {
            // A released swipe eases out toward its target under every
            // policy (its duration already scaled); anything moving the
            // overview the other way (a key, a click) takes over from
            // where it is drawn.
            if (drive.to >= CONTROLS_WINDOW_PICKER) == open {
                drive.step(dt_ms);
                self.progress = Tween::settled(drive.value().min(CONTROLS_WINDOW_PICKER));
                return;
            }
            self.drive = None;
        }
        let target = if open { 1.0 } else { 0.0 };
        let retargeted = self.progress.to != target;
        if retargeted {
            let curve = if open { OPEN_CURVE } else { CLOSE_CURVE };
            self.progress
                .retarget(target, motion.adjust_ms(TRANSITION_MS), curve, animate);
            let trace = Some(Trace {
                tween: self.progress,
                samples: Vec::new(),
            });
            if animate {
                if open {
                    self.open_trace = trace;
                } else {
                    self.close_trace = trace;
                }
            }
        } else if !animate {
            self.progress = Tween::settled(target);
        }
        // dt_ms is time since the last rendered frame, not since this
        // target was requested. After settled idle it can span seconds.
        // A new transition starts from the last drawn value at this frame;
        // only subsequent frames advance it. The same boundary applies to
        // reversal, so pre-request time cannot consume the replacement tween.
        self.progress.step(if retargeted { 0.0 } else { dt_ms });
        let (t, value) = (self.progress.elapsed_ms, self.progress.value());
        for trace in [&mut self.open_trace, &mut self.close_trace]
            .into_iter()
            .flatten()
        {
            if trace.tween.from == self.progress.from
                && trace.tween.to == self.progress.to
                && trace.tween.curve == self.progress.curve
                && trace.samples.len() < TRACE_SAMPLES
                && trace.samples.last().is_none_or(|(last, _)| *last < t)
                && t <= trace.tween.duration_ms + 50.0
            {
                trace.samples.push((t, value));
            }
        }
    }

    /// Whether a swipe holds the controls state.
    pub fn swiping(&self) -> bool {
        self.swipe.is_some()
    }

    /// A swipe took the overview's vertical axis at `time` (GNOME's
    /// `gestureBegin`, overviewControls.js:757-775): it starts from the
    /// controls state as drawn (the app grid when `app_grid` and the
    /// overview rests open), kept within the snap points either side of
    /// the closest one (no long swipes, swipeTracker.js:547-565), so a
    /// swipe from the desktop stops at the window picker and one from
    /// the window picker reaches the desktop or the app grid. Its
    /// velocity history starts from a still sample (swipeTracker.js:509-513).
    pub fn swipe_begin(&mut self, time: u32, app_grid: bool) {
        let initial = self.controls_state(app_grid);
        let mut history = crate::workspace_slide::SwipeHistory::default();
        history.append(time, 0.0);
        self.swipe = Some(Swipe {
            initial,
            bounds: crate::workspace_slide::swipe_bounds(initial, CONTROLS_STATES),
            state: initial,
            travel: 0.0,
            history,
        });
        self.drive = Some(Tween::settled(initial));
    }

    /// The swipe has travelled `travel` touchpad units toward the app
    /// grid in all, at `time`, over `distance` units per state. The
    /// state moves by each step's share and stays within the swipe's
    /// bounds (`_updateGesture`, swipeTracker.js:567-576); without
    /// [`swipe_begin`](Self::swipe_begin) the swipe begins here, short of
    /// the app grid. It follows the fingers under every motion policy:
    /// GNOME sets the state adjustment directly (overview.js:359-380,
    /// overviewControls.js:777-779), which no animation setting touches.
    pub fn swipe_update(&mut self, time: u32, travel: f64, distance: f64) {
        if self.swipe.is_none() {
            self.swipe_begin(time, false);
        }
        let Some(swipe) = self.swipe.as_mut() else {
            return;
        };
        let delta = travel - swipe.travel;
        swipe.history.append(time, delta);
        swipe.travel = travel;
        let (low, high) = swipe.bounds;
        swipe.state = (swipe.state + delta / distance.max(1.0)).clamp(low, high);
        let state = swipe.state;
        self.drive = Some(Tween::settled(state));
        self.progress = Tween::settled(state.min(CONTROLS_WINDOW_PICKER));
    }

    /// The swipe ended at `time`: finish at the controls state GNOME's
    /// tracker lands on (`_getEndProgress` over the desktop, window
    /// picker and app grid within the swipe's bounds, swipeTracker.js:601-658),
    /// carrying the fingers' velocity into an `EASE_OUT_CUBIC` of
    /// matching duration (`gestureEnd`, overviewControls.js:781-797);
    /// back to the state it began nearest when `cancelled`. The duration
    /// takes the slow-down factor and is zero with animations off
    /// (animationUtils.js:23-33); reduced motion leaves it as it is.
    /// Returns the state it settles at and the ease's duration (ms), or
    /// `None` without a swipe.
    pub fn swipe_end(
        &mut self,
        time: u32,
        cancelled: bool,
        distance: f64,
        motion: MotionPolicy,
    ) -> Option<(f64, f64)> {
        let Swipe {
            initial,
            bounds,
            state,
            mut history,
            ..
        } = self.swipe.take()?;
        let velocity = history.velocity(time);
        let (target, duration) = crate::workspace_slide::release_within(
            state,
            initial.round().clamp(0.0, CONTROLS_APP_GRID),
            bounds,
            CONTROLS_STATES,
            velocity,
            cancelled,
            distance,
        );
        let duration = motion.adjust_ms(duration);
        let drive = if duration > 0.0 {
            Tween::new(state, target, duration, Curve::EaseOutCubic)
        } else {
            Tween::settled(target)
        };
        self.progress = Tween::settled(drive.value().min(CONTROLS_WINDOW_PICKER));
        self.drive = Some(drive);
        self.release = Some(Release {
            from: state,
            target,
            velocity,
            duration_ms: duration,
        });
        Some((target, duration))
    }

    /// A swipe took the open overview's workspaces at `time`
    /// (`_switchWorkspaceBegin`, workspacesView.js:960-982): every one
    /// of `workspaces` is a snap point, and the strip starts where it is
    /// drawn (a release still easing is caught mid-flight) or at
    /// `active`. `distance` is the travel for one workspace, in touchpad
    /// units, until the fingers lift.
    pub fn scroll_begin(&mut self, time: u32, workspaces: Vec<u32>, active: u32, distance: f64) {
        let at = match &self.scroll {
            Some(scroll) if scroll.workspaces == workspaces => scroll.position.value(),
            _ => workspaces.iter().position(|w| *w == active).unwrap_or(0) as f64,
        };
        let mut history = crate::workspace_slide::SwipeHistory::default();
        history.append(time, 0.0);
        self.scroll = Some(Scroll {
            workspaces,
            position: Tween::settled(at),
            distance,
            held: Some((at.round(), history)),
        });
    }

    /// The fingers moved the strip `delta` touchpad units toward the next
    /// workspace at `time` (`_switchWorkspaceUpdate`, workspacesView.js:984-987).
    /// It follows them under every motion policy and across as many
    /// workspaces as they travel: the overview's tracker allows long
    /// swipes, bounded only by the first and last workspace
    /// (workspacesView.js:876, swipeTracker.js:547-549, 567-576).
    pub fn scroll_update(&mut self, time: u32, delta: f64) {
        let Some(scroll) = self.scroll.as_mut() else {
            return;
        };
        let Some((_, history)) = scroll.held.as_mut() else {
            return;
        };
        history.append(time, delta);
        let last = scroll.workspaces.len().saturating_sub(1) as f64;
        let at = (scroll.position.value() + delta / scroll.distance).clamp(0.0, last);
        scroll.position = Tween::settled(at);
    }

    /// The fingers lifted at `time`: the strip eases `EASE_OUT_CUBIC` to
    /// where GNOME's tracker projects their velocity, possibly several
    /// workspaces on (`_switchWorkspaceEnd`, workspacesView.js:989-1002;
    /// swipeTracker.js:601-658), or back to the workspace it began
    /// nearest when `cancelled`. The duration takes the slow-down factor
    /// and is zero with animations off. Returns the workspace it settles
    /// on, or `None` without a held scroll.
    pub fn scroll_end(&mut self, time: u32, cancelled: bool, motion: MotionPolicy) -> Option<u32> {
        let scroll = self.scroll.as_mut()?;
        let (initial, mut history) = scroll.held.take()?;
        let at = scroll.position.value();
        let velocity = history.velocity(time);
        let slots = scroll.workspaces.len();
        let (end, duration) = crate::workspace_slide::release_within(
            at,
            initial,
            (0.0, slots.saturating_sub(1) as f64),
            slots,
            velocity,
            cancelled,
            scroll.distance,
        );
        let duration = motion.adjust_ms(duration);
        scroll.position = if duration > 0.0 {
            Tween::new(at, end, duration, Curve::EaseOutCubic)
        } else {
            Tween::settled(end)
        };
        self.scroll_release = Some(Release {
            from: at,
            target: end,
            velocity,
            duration_ms: duration,
        });
        scroll.workspaces.get(end as usize).copied()
    }

    /// A preview drag began: start GNOME's shrink.
    pub fn drag_begin(&mut self, motion: MotionPolicy) {
        // An earlier drop's revert ends with the new drag.
        self.revert = None;
        self.snap_back = None;
        self.held = None;
        self.dragging = true;
        self.drag_shrink = Tween::settled(0.0);
        self.drag_shrink.retarget(
            1.0,
            motion.adjust_ms(DRAG_SCALE_MS),
            Curve::EaseOutQuad,
            motion.allows_motion(),
        );
    }

    /// A drag dropped on nothing: glide the preview home from where it
    /// was drawn.
    pub fn drag_snap_back(&mut self, motion: MotionPolicy) {
        self.drag_released();
        if motion.allows_motion() {
            self.pending = Some(MorphCause::SnapBack);
            self.snap_back = self.held;
        }
    }

    /// A drop that changed nothing: the preview reappears in its slot
    /// and fades in over 750 ms.
    /// A fade, so fade-only keeps it.
    pub fn drag_revert(&mut self, id: u64, motion: MotionPolicy) {
        self.drag_released();
        if motion.allows_fades() {
            let duration = motion.adjust_ms(REVERT_MS);
            self.revert = Some((id, Tween::new(0.0, 1.0, duration, Curve::EaseOutQuad)));
        }
    }

    /// Whether a revert's 750 ms fade is still running. GNOME's window
    /// drag ends (`_onWindowDragEnd`, so the dash fades back) only once
    /// that transition completes.
    pub fn reverting(&self) -> bool {
        self.revert.as_ref().is_some_and(|(_, t)| !t.done())
    }

    /// The reverting preview and its opacity, of 255, as GNOME draws it
    /// and the app icon on it; `None` once the revert is over. A drop onto
    /// nothing fades the icon too ([`OverviewMotion::snap_back_opacity`]).
    pub fn revert_opacity(&self) -> Option<(u64, u8)> {
        let (id, tween) = self.revert.as_ref().filter(|(_, t)| !t.done())?;
        Some((*id, (tween.value() * 255.0).floor() as u8))
    }

    /// The preview gliding home from a drop onto nothing and its drawn
    /// opacity, of 255, which GNOME's app icon on it shares; `None` once
    /// it is opaque or nothing glides.
    pub fn snap_back_opacity(&self) -> Option<(u64, u8)> {
        let (preview, alpha) = self.snapping_back()?;
        Some((preview.id, alpha))
    }

    /// Where that preview is drawn, for the app icon on it: GNOME's is a
    /// child of the drag actor (windowPreview.js, dnd.js), so it takes the
    /// actor's eased position and scale. `base` holds the slot it glides
    /// to. `None` exactly when [`OverviewMotion::snap_back_opacity`] is, or
    /// without a slot.
    pub fn snap_back_glide(&self, base: &OverviewLayout) -> Option<PreviewGlide> {
        let (drawn, _) = self.snapping_back()?;
        // The slot with its hover growth, which is the window's alone in
        // GNOME: the icon goes down with it and keeps its size.
        let mut slot = base.clone();
        for (id, tween) in &self.hover {
            grow_preview(&mut slot, *id, tween.value());
        }
        icon_glide(drawn, &slot)
    }

    /// The preview gliding home, as last drawn, and its opacity of 255.
    fn snapping_back(&self) -> Option<(&Preview, u8)> {
        let id = self.snap_back?;
        let scene = self.last_scene.as_ref()?;
        // The gliding preview is the slot's, so active, wherever it is
        // drawn; the strip's miniature is not. Before the glide's first
        // frame the last scene is the drag's, which holds it inactive.
        let held = self.pending == Some(MorphCause::SnapBack);
        let preview = scene
            .previews
            .iter()
            .rfind(|p| p.id == id && (held || p.active))?;
        let alpha = alpha_of_255(preview);
        (alpha < u8::MAX).then_some((preview, alpha))
    }

    /// The preview riding the pointer, as last drawn. A drag draws it
    /// whatever the motion policy.
    fn held_preview(&self) -> Option<&Preview> {
        let id = self.held.filter(|_| self.dragging)?;
        let scene = self.last_scene.as_ref()?;
        // The strip's miniatures of it are clipped to their thumbnails.
        (scene.previews.iter()).rfind(|p| p.id == id && !p.active && p.clip.is_none())
    }

    /// Where the app icon of a preview off its slot goes: the held one's,
    /// or a snap-back's ([`OverviewMotion::snap_back_glide`]).
    pub fn preview_glide(&self, base: &OverviewLayout) -> Option<PreviewGlide> {
        match self.held_preview() {
            // The drag ends the hover growth, so the slot is as it rests.
            Some(held) => icon_glide(held, base),
            None => self.snap_back_glide(base),
        }
    }

    /// The preview drawn less than opaque by a drag or after one, for its
    /// app icon.
    pub fn preview_opacity(&self) -> Option<(u64, u8)> {
        self.revert_opacity()
            .or_else(|| self.held_preview().map(|p| (p.id, alpha_of_255(p))))
            .or_else(|| self.snap_back_opacity())
    }

    /// Whether GNOME's window drag is on, which dims the dash: a preview
    /// is held (`dragged`), or a drop that changed nothing is still
    /// fading back in. Every other drop ends it at once.
    pub fn window_drag(&self, dragged: bool) -> bool {
        dragged || self.reverting()
    }

    /// A drop that moved the window: the scene's own change animates it.
    pub fn drag_released(&mut self) {
        // The drag is over, and so is any earlier drop's revert: only
        // `drag_revert` starts one, after this.
        self.revert = None;
        self.snap_back = None;
        self.dragging = false;
        self.drag_shrink = Tween::settled(0.0);
    }

    /// Advance the settled scene's motion by `dt_ms`. `base` is the
    /// overview as it would rest (`layout` or `app_grid_layout`, or
    /// between them and between workspaces where a swipe draws it),
    /// `drag` the dragged window and its grab point.
    pub fn step_scene(
        &mut self,
        dt_ms: f64,
        base: &OverviewLayout,
        cues: OverviewCues,
        drag: Option<(u64, Point<f64, Logical>)>,
        pointer: Point<f64, Logical>,
    ) {
        if self.progress.value() <= 0.0 && !cues.open {
            self.reset_scene();
            return;
        }
        let motion = cues.motion;
        let animate = motion.allows_motion();
        let shape = SceneShape::of(base, cues.app_grid);
        // A swipe draws its own way between the window picker and the app
        // grid, and between workspaces, so the scene it draws changes
        // shape under the fingers: no morph over it.
        let swiped = self.drive.is_some() || self.scroll.is_some();
        let cause = self.pending.take().or_else(|| {
            self.shape
                .as_ref()
                .filter(|_| !swiped)
                .and_then(|old| old.cause(&shape))
        });
        // Whether the thumbnails changed, and if so whether the strip stays.
        let strip_change = self
            .shape
            .as_ref()
            .filter(|old| old.thumbnails != shape.thumbnails)
            .map(|old| !old.thumbnails.is_empty() && !shape.thumbnails.is_empty());
        let from = self.last_scene.take();
        if let Some(stays) = strip_change {
            // Whatever else changed with them. A change under way carries
            // on from where it is drawn.
            let old = self.strip.take();
            let was_changing = old.is_some();
            let running: Vec<StripSlot> = old.map_or_else(Vec::new, |(slots, t)| {
                let ms = t.value() * 2.0 * THUMBNAIL_MS;
                slots
                    .into_iter()
                    .filter(|slot| !slot.gone(ms))
                    .map(|slot| {
                        let (slide, collapse) = slot.at(ms);
                        StripSlot {
                            slide,
                            collapse,
                            ..slot
                        }
                    })
                    .collect()
            });
            // The strip appearing or going is the whole scene's morph.
            match &from {
                Some(from) if animate && !swiped && stays => {
                    let duration = motion.adjust_ms(MorphCause::ThumbnailChange.timing().0);
                    self.strip = Some((
                        strip_slots(from, base, &running),
                        Tween::new(0.0, 1.0, duration, Curve::Linear),
                    ));
                }
                // A morph begun beside a change holds its frames' strip.
                _ if was_changing => self.morph = None,
                _ => {}
            }
        }
        if let (Some(cause), Some(from), true) = (cause, from, animate) {
            let (duration, curve) = cause.timing();
            let duration = motion.adjust_ms(duration);
            self.morph = Some((from, Tween::new(0.0, 1.0, duration, curve), cause));
            self.last_morph = Some(cause);
        }
        self.shape = Some(shape);
        self.settle_swipes();
        if let Some(scroll) = self.scroll.as_mut() {
            scroll.position.step(dt_ms);
        }
        self.search.retarget(
            if cues.search { 1.0 } else { 0.0 },
            motion.adjust_ms(SIDE_CONTROLS_MS),
            Curve::EaseOutQuad,
            motion.allows_fades(),
        );
        // Advance any running revert first: GNOME suppresses preview
        // hover until the 750 ms revert completes (`window-drag-end`),
        // then starts the 200 ms hover/overlay return at that instant.
        let revert_left = self
            .revert
            .as_ref()
            .map(|(_, t)| (t.duration_ms - t.elapsed_ms).max(0.0));
        if let Some((_, tween)) = self.revert.as_mut() {
            tween.step(dt_ms);
        }
        if self.revert.as_ref().is_some_and(|(_, t)| t.done()) {
            self.revert = None;
        }
        let revert_overshoot = revert_left
            .filter(|_| self.revert.is_none())
            .map(|left| (dt_ms - left).max(0.0));
        // GNOME grows the preview under the pointer once settled, and
        // waits out an idle timeout before it lets the last one go.
        let settled = self.progress.value() >= 1.0 && drag.is_none() && !self.reverting();
        let prev_hovered = self.hovered;
        let under = settled
            .then(|| hovered_holding(base, pointer, self.hovered))
            .flatten();
        // A row panned by the wheel has a selected preview: while the
        // pointer is on no other one, that is the active preview, so the
        // shell draws and activates it as it does a hovered one (#4159).
        // Only the window picker's panned row on the workspace the
        // selection was made on has one: not a closing overview, the app
        // grid, a search, a row that fits its card, or another workspace.
        let chosen = (settled && cues.open && !cues.app_grid && !cues.search)
            .then(|| {
                let workspace = base.cards.iter().find(|c| c.active)?.workspace;
                let (on, id) = self.row_selected?;
                (on == workspace && base.row.as_ref().is_some_and(|row| row.selected == id))
                    .then_some(id)
            })
            .flatten();
        let left = self.hovered.filter(|id| {
            under.is_none()
                && chosen.is_none()
                && settled
                && cues.open
                && base.previews.iter().any(|p| p.active && p.id == *id)
        });
        // The frame that first sees the pointer gone counts none of the
        // time before it.
        let waited = left.map(|_| self.hover_leave.map_or(0.0, |t| t + dt_ms));
        let expired = left.filter(|_| waited.is_some_and(|t| t >= HOVER_LEAVE_DELAY_MS));
        self.hover_left = expired.is_some();
        self.hover_leave = waited.filter(|_| expired.is_none());
        self.hovered = under.or(chosen).or(left.filter(|_| expired.is_none()));
        if let Some(id) = self.hovered {
            if !self.hover.iter().any(|(h, _)| *h == id) {
                self.hover.push((id, Tween::settled(0.0)));
            }
        }
        for (id, tween) in &mut self.hover {
            let target = if Some(*id) == self.hovered { 1.0 } else { 0.0 };
            tween.retarget(
                target,
                motion.adjust_ms(HOVER_MS),
                Curve::EaseOutQuad,
                animate,
            );
            // A delayed leave starts on this frame, from full size; a
            // post-revert hover starts when the revert finished.
            let step = if expired == Some(*id) {
                0.0
            } else if Some(*id) == self.hovered && prev_hovered != self.hovered {
                revert_overshoot.unwrap_or(dt_ms)
            } else {
                dt_ms
            };
            tween.step(step);
        }
        self.hover
            .retain(|(id, t)| Some(*id) == self.hovered || t.value() > 0.0);
        if drag.is_none() && self.dragging {
            self.drag_released();
        }
        self.search.step(dt_ms);
        self.drag_shrink.step(dt_ms);
        if let Some((_, tween, _)) = self.morph.as_mut() {
            tween.step(dt_ms);
        }
        if let Some((_, tween)) = self.strip.as_mut() {
            tween.step(dt_ms);
        }
        if self.morph.as_ref().is_some_and(|(_, t, _)| t.done()) {
            self.morph = None;
        }
        // Kept while a morph begun beside it still blends from its frames.
        if self.morph.is_none() && self.strip.as_ref().is_some_and(|(_, t)| t.done()) {
            self.strip = None;
        }
        if let Some((id, _)) = drag {
            self.held = Some(id);
        }
        if self.morph.is_none() || !cues.open {
            self.snap_back = None;
        }
        self.last_scene = Some(self.settled_scene(base, drag, pointer));
    }

    /// Forget the scene's motion (the overview closed).
    pub fn reset_scene(&mut self) {
        self.shape = None;
        self.morph = None;
        self.strip = None;
        self.pending = None;
        self.last_scene = None;
        self.search = Tween::settled(0.0);
        self.hovered = None;
        self.hover.clear();
        self.hover_leave = None;
        self.hover_left = false;
        self.revert = None;
        self.scroll = None;
        self.row_selected = None;
        self.settle_swipes();
        self.drag_released();
    }

    /// Pans `workspace`'s row of previews in `scene` to the window the
    /// scrolling chose, if it chose one there.
    pub fn pan_row(&self, scene: &mut OverviewLayout, workspace: u32) {
        let selected = self
            .row_selected
            .filter(|(w, _)| *w == workspace)
            .map(|(_, id)| id);
        pan_row(scene, selected);
    }

    /// Selects `window` on `workspace`: the row pans to it.
    pub fn select_in_row(&mut self, workspace: u32, window: u64) {
        self.row_selected = Some((workspace, window));
    }

    /// Forget a swipe's controls state and workspace scroll once its
    /// release has eased out (the settled state takes over).
    fn settle_swipes(&mut self) {
        if self.swipe.is_none() && self.drive.as_ref().is_some_and(Tween::done) {
            self.drive = None;
        }
        if self
            .scroll
            .as_ref()
            .is_some_and(|scroll| scroll.held.is_none() && scroll.position.done())
        {
            self.scroll = None;
        }
    }

    /// The overview scene before the open/close transition and search
    /// fade: hover, drag, revert and any running morph applied.
    fn settled_scene(
        &self,
        base: &OverviewLayout,
        drag: Option<(u64, Point<f64, Logical>)>,
        pointer: Point<f64, Logical>,
    ) -> OverviewLayout {
        let mut scene = base.clone();
        let strip = self.strip.as_ref().filter(|_| !base.thumbnails.is_empty());
        let spread = |scene: &mut OverviewLayout| {
            if let Some(at) = insertion_target(scene, pointer) {
                show_placeholder(scene, at);
            }
        };
        match drag {
            Some((id, start)) => {
                // A changing strip is spread where it is drawn, below.
                if strip.is_none() {
                    spread(&mut scene);
                }
                drag_preview_shrinking(&mut scene, id, start, pointer, self.drag_shrink.value());
            }
            None => {
                for (id, tween) in &self.hover {
                    grow_preview(&mut scene, *id, tween.value());
                }
                scene.hovered = self.hovered;
            }
        }
        if let Some((id, tween)) = self.revert {
            for p in scene.previews.iter_mut().filter(|p| p.id == id && p.active) {
                p.alpha *= tween.value() as f32;
            }
        }
        // Where the changing strip is drawn from, and how far into it.
        let strip = strip.map(|(slots, t)| (scene.clone(), slots, t.value() * 2.0 * THUMBNAIL_MS));
        if let Some((from, tween, cause)) = &self.morph {
            // Beside a changing strip the rest takes a 200 ms ease.
            let p = match cause {
                MorphCause::ThumbnailChange => ease_out_quad(tween.value() * 2.0),
                _ => tween.value(),
            };
            // GNOME scales a new window's preview in on its own curve,
            // whatever the thumbnails do beside it.
            let arrival = match cause {
                MorphCause::Windows => ease_out_cubic(tween.time()),
                MorphCause::ThumbnailChange => {
                    ease_out_cubic(tween.time() * 2.0 * THUMBNAIL_MS / NEW_PREVIEW_MS)
                }
                _ => p,
            };
            let mut drawn = if *cause == MorphCause::Thumbnails {
                blend_strip_shown(from, &scene, tween.value() * STRIP_SHOW_MS)
            } else if strip.is_some() {
                blend_beside_strip(from, &scene, p, arrival)
            } else {
                blend_arriving(from, &scene, p, arrival)
            };
            if *cause == MorphCause::AppGrid {
                shape_app_grid(&mut drawn, from, &scene, p);
            }
            scene = drawn;
        } else if strip.is_some() {
            // At 1, `blend` returns its target: only the strip is taken out.
            scene = blend_beside_strip(&scene, &scene, 1.0, 1.0);
        }
        if let Some((to, slots, ms)) = strip {
            draw_strip(&mut scene, &to, slots, ms);
            if let Some((id, _)) = drag {
                // The dragged preview rides the pointer: not spread.
                let held = scene
                    .previews
                    .iter()
                    .rposition(|p| p.id == id && !p.active && p.clip.is_none())
                    .map(|i| scene.previews.remove(i));
                spread(&mut scene);
                scene.previews.extend(held);
            }
        }
        scene
    }

    /// The overview as drawn this frame from its resting `base`, on an
    /// `output` whose work area starts `work_top` down.
    pub fn scene(
        &self,
        base: &OverviewLayout,
        drag: Option<(u64, Point<f64, Logical>)>,
        pointer: Point<f64, Logical>,
        output: Rectangle<i32, Logical>,
        work_top: i32,
        windows: &[OverviewWindow],
    ) -> OverviewLayout {
        let mut scene = self.settled_scene(base, drag, pointer);
        // Search fades the workspaces out (`_onSearchChanged`). GNOME 51
        // paints them with that fade twice over (the capture's
        // `paint_opacity`); the thumbnails strip fades once.
        let shown = 1.0 - self.search.value() as f32;
        if shown < 1.0 {
            let strip: Vec<bool> = scene
                .previews
                .iter()
                .map(|p| in_thumbnail(&scene, p))
                .collect();
            for (p, strip) in scene.previews.iter_mut().zip(strip) {
                p.alpha *= if strip { shown } else { shown * shown };
            }
            for c in &mut scene.cards {
                c.alpha *= shown * shown;
            }
            for c in &mut scene.thumbnails {
                c.alpha *= shown;
            }
        }
        let progress = self.progress.value();
        if progress < 1.0 {
            scene = transition(&scene, progress, output, work_top, windows);
            // Only while the clones move over the desktop: settled, the
            // previews keep layout order, which is also their keyboard
            // order (the window picker focuses the first; G-CTRL-ALT-TAB).
            stack_active_previews(&mut scene, windows);
        }
        scene
    }

    /// Timings and samples for state snapshots and proofs.
    pub fn diagnostics(&self) -> serde_json::Value {
        let trace = |t: &Option<Trace>| {
            t.as_ref().map(|t| {
                serde_json::json!({
                    "from": t.tween.from,
                    "to": t.tween.to,
                    "curve": t.tween.curve.name(),
                    "duration_ms": t.tween.duration_ms,
                    "samples": t.samples,
                })
            })
        };
        serde_json::json!({
            "open": trace(&self.open_trace),
            "close": trace(&self.close_trace),
            "running": (!self.progress.done()).then(|| serde_json::json!({
                "from": self.progress.from,
                "to": self.progress.to,
                "curve": self.progress.curve.name(),
                "duration_ms": self.progress.duration_ms,
            })),
            "release": self.release.map(|r| serde_json::json!({
                "from": r.from,
                "target": r.target,
                "velocity": r.velocity,
                "duration_ms": r.duration_ms,
                "curve": Curve::EaseOutCubic.name(),
            })),
            "drive": self.drive.map(|t| serde_json::json!({
                "state": t.value(),
                "from": t.from,
                "to": t.to,
                "duration_ms": t.duration_ms,
                "held": self.swipe.is_some(),
            })),
            "scroll": self.scroll.as_ref().map(|s| serde_json::json!({
                "workspaces": s.workspaces,
                "position": s.position.value(),
                "to": s.position.to,
                "duration_ms": s.position.duration_ms,
                "held": s.held.is_some(),
            })),
            "scroll_release": self.scroll_release.map(|r| serde_json::json!({
                "from": r.from,
                "target": r.target,
                "velocity": r.velocity,
                "duration_ms": r.duration_ms,
                "curve": Curve::EaseOutCubic.name(),
            })),
            "morph": self.morph.as_ref().map(|(_, t, cause)| serde_json::json!({
                "cause": cause.name(),
                "curve": t.curve.name(),
                "duration_ms": t.duration_ms,
                "time": t.time(),
            })),
            "last_morph": self.last_morph.map(|cause| {
                let (duration, curve) = cause.timing();
                serde_json::json!({
                    "cause": cause.name(),
                    "curve": curve.name(),
                    "duration_ms": duration,
                })
            }),
            "search": self.search.value(),
            "hover": self.hover.iter().map(|(id, t)| serde_json::json!([id, t.value()])).collect::<Vec<_>>(),
            "drag_shrink": self.drag_shrink.value(),
            "revert": self.revert.map(|(id, t)| serde_json::json!([id, t.value()])),
        })
    }
}

fn lerp_rect(
    a: Rectangle<i32, Logical>,
    b: Rectangle<i32, Logical>,
    p: f64,
) -> Rectangle<i32, Logical> {
    let l = |x: i32, y: i32| (f64::from(x) + (f64::from(y) - f64::from(x)) * p).round() as i32;
    Rectangle::new(
        (l(a.loc.x, b.loc.x), l(a.loc.y, b.loc.y)).into(),
        (l(a.size.w, b.size.w), l(a.size.h, b.size.h)).into(),
    )
}

/// [`lerp_rect`], unrounded.
fn lerp_exact(
    a: Rectangle<f64, Logical>,
    b: Rectangle<f64, Logical>,
    p: f64,
) -> Rectangle<f64, Logical> {
    let l = |x: f64, y: f64| x + (y - x) * p;
    Rectangle::new(
        (l(a.loc.x, b.loc.x), l(a.loc.y, b.loc.y)).into(),
        (l(a.size.w, b.size.w), l(a.size.h, b.size.h)).into(),
    )
}

/// GNOME 51's row of workspace cards part-way open. It interpolates the
/// workspace box (the card and its [`PICKER_PAD_Y`] margins) from the
/// work area to its rest, at a whole pixel height
/// (`overviewControls.js` `vfunc_allocate`).
struct CardRow {
    output: Rectangle<i32, Logical>,
    /// The resting active card's centre.
    centre: f64,
    /// From one resting card's centre to the next's.
    pitch: f64,
    top: f64,
    height: f64,
    /// The margin above and below the card.
    margin: f64,
    /// The work area's width over its height.
    aspect: (f64, f64),
}

impl CardRow {
    /// `None` unless `layout` is a window picker row at rest on a
    /// workspace: a workspace scroll blends the cards between their two
    /// rests instead.
    fn new(
        layout: &OverviewLayout,
        p: f64,
        output: Rectangle<i32, Logical>,
        work_area: Rectangle<i32, Logical>,
    ) -> Option<Self> {
        if layout.axis != WorkspaceAxis::Row || layout.look.grid > 0.0 {
            return None;
        }
        let active = layout.cards.iter().find(|c| c.active)?.rect;
        let centre = f64::from(active.loc.x) + f64::from(active.size.w) / 2.0;
        let rest_h = active.size.h + 2 * PICKER_PAD_Y;
        let aspect = (f64::from(work_area.size.w), f64::from(work_area.size.h));
        let pitch =
            (f64::from(rest_h) * aspect.0 / aspect.1).floor() + f64::from(WORKSPACE_SPACING);
        // Whole pixels: within 2 px of a slot is on it.
        let at_rest = (centre - f64::from(output.loc.x) - f64::from(output.size.w) / 2.0).abs()
            <= 1.0
            && layout.cards.iter().all(|c| {
                let dx = f64::from(c.rect.loc.x) + f64::from(c.rect.size.w) / 2.0 - centre;
                (dx - (dx / pitch).round() * pitch).abs() <= 2.0
            });
        if !at_rest {
            return None;
        }
        let lerp = |a: i32, b: i32| f64::from(a) + f64::from(b - a) * p;
        Some(Self {
            output,
            centre,
            pitch,
            top: lerp(work_area.loc.y, active.loc.y - PICKER_PAD_Y),
            height: lerp(work_area.size.h, rest_h).round(),
            margin: f64::from(PICKER_PAD_Y) * p,
            aspect,
        })
    }

    /// The workspace box of the card resting at `rest` in the window
    /// picker and at `grid` in the app grid, `q` of the way to the grid,
    /// at whole pixels but for the top. `self` is the picker's row (`p`
    /// 1); `active` is the grid's active card.
    fn grid_box(
        &self,
        rest: Rectangle<i32, Logical>,
        grid: Rectangle<f64, Logical>,
        active: Rectangle<f64, Logical>,
        q: f64,
    ) -> Rectangle<f64, Logical> {
        let lerp = |a: f64, b: f64| a + (b - a) * q;
        let aspect = self.aspect.0 / self.aspect.1;
        let origin = f64::from(self.output.loc.x);
        let picker_x = (f64::from(self.output.size.w) - self.height * aspect) / 2.0
            + self.slot(rest) * (self.height * aspect + f64::from(WORKSPACE_SPACING));
        // GNOME centres the grid's row on the output with unrounded
        // widths (`_getFirstFitAllWorkspaceBox`); slots lie half pitches
        // apart from its middle.
        let middle = f64::from(self.output.size.w) / 2.0;
        let pitch = active.size.w + f64::from(WORKSPACE_SPACING);
        let slot = (2.0 * (grid.loc.x + grid.size.w / 2.0 - origin - middle) / pitch).round() / 2.0;
        let grid_w = active.size.h * aspect;
        let grid_x = middle - grid_w / 2.0 + slot * (grid_w + f64::from(WORKSPACE_SPACING));
        let box_h = lerp(self.height, active.size.h);
        Rectangle::new(
            (
                lerp(picker_x, grid_x).floor() + origin,
                lerp(self.top, active.loc.y),
            )
                .into(),
            ((box_h * aspect).ceil(), box_h.ceil()).into(),
        )
    }

    /// The card in [`CardRow::grid_box`] ([`shape_app_grid`]), at
    /// workspace scale `k`, unrounded but for the top.
    fn toward_grid(
        &self,
        rest: Rectangle<i32, Logical>,
        grid: Rectangle<f64, Logical>,
        active: Rectangle<f64, Logical>,
        q: f64,
        k: f64,
    ) -> Rectangle<f64, Logical> {
        let bounds = self.grid_box(rest, grid, active, q);
        let margin = BACKGROUND_MARGIN * (1.0 - q) * (1.0 - q);
        let card_h = bounds.size.h - 2.0 * margin;
        let card_w = bounds.size.w * card_h / bounds.size.h;
        let card = Rectangle::new(
            (
                bounds.loc.x + (bounds.size.w - card_w) / 2.0,
                bounds.loc.y + margin,
            )
                .into(),
            (card_w, card_h).into(),
        );
        let mut card = scale_exact_about_center(card, k);
        // Down to the whole pixel, but for a top all but on the next one: the
        // card nearly at rest is drawn at rest, as GNOME's 107.98 is.
        card.loc.y = (card.loc.y + TOP_SNAP).floor();
        card
    }

    /// How many workspace pitches the card resting at `rest` is from the
    /// active one.
    fn slot(&self, rest: Rectangle<i32, Logical>) -> f64 {
        let dx = f64::from(rest.loc.x) + f64::from(rest.size.w) / 2.0 - self.centre;
        (dx / self.pitch).round()
    }

    /// The card resting at `rest`, as drawn now.
    fn card(&self, rest: Rectangle<i32, Logical>) -> Rectangle<i32, Logical> {
        let slot = self.slot(rest);
        // The workspace's preferred width is rounded up, but the row is
        // placed with the unrounded one (workspacesView.js
        // `_getFirstFitSingleWorkspaceBox`), then floored.
        let unrounded = self.height * self.aspect.0 / self.aspect.1;
        let width = unrounded.ceil();
        let x = ((f64::from(self.output.size.w) - unrounded) / 2.0
            + slot * (unrounded + f64::from(WORKSPACE_SPACING)))
        .floor()
            + f64::from(self.output.loc.x);
        // shell-workspace-background.c: the margin keeps the aspect.
        let height = self.height - 2.0 * self.margin;
        let card_width = width * height / self.height;
        let card = Rectangle::new(
            (x + (width - card_width) / 2.0, self.top + self.margin).into(),
            (card_width, height).into(),
        );
        let k = if slot == 0.0 { 1.0 } else { INACTIVE_SCALE };
        scale_exact_about_center(card, k).to_i32_round()
    }
}

/// The overview part-way open (GNOME's transition): at drawn progress
/// `p` (0 the desktop, 1 the overview) the active workspace card grows
/// out of the work area (`output` below `work_top`) and each window on
/// it glides from where it sits on the desktop into its preview.
/// A neighbouring card shrinks with it, opaque, from the same place
/// beside the work area as it takes beside the card: one workspace pitch
/// along the [`WorkspaceAxis`] and at [`INACTIVE_SCALE`]
/// (workspacesView.js `vfunc_allocate`, `_updateWorkspacesState`). The
/// thumbnails slide and fade in from the output's edge they rest nearest
/// to; hover growth waits for completion.
///
/// The card shows the desktop below the bar, so it starts as that part
/// of the output and its picture lines up with the desktop's at both
/// ends: GNOME's hidden-state workspace box is the work area
/// (`overviewControls.js` `_computeWorkspacesBoxForState`) and the
/// workspace background is allocated to it
/// (`shell-workspace-background.c`).
pub fn transition(
    layout: &OverviewLayout,
    p: f64,
    output: Rectangle<i32, Logical>,
    work_top: i32,
    windows: &[OverviewWindow],
) -> OverviewLayout {
    if p >= 1.0 {
        return layout.clone();
    }
    let p = p.max(0.0);
    let top = work_top.clamp(0, (output.size.h - 1).max(0));
    let work_area = Rectangle::new(
        (output.loc.x, output.loc.y + top).into(),
        (output.size.w, output.size.h - top).into(),
    );
    let column = layout.axis == WorkspaceAxis::Column;
    let slide = |thumbnail: &WorkspaceCard| {
        let mut start = thumbnail.rect;
        if !column {
            start.loc.y = output.loc.y - start.size.h;
        } else if start.loc.x < output.loc.x + output.size.w / 2 {
            start.loc.x = output.loc.x - start.size.w;
        } else {
            start.loc.x = output.loc.x + output.size.w;
        }
        lerp_rect(start, thumbnail.rect, p)
    };
    // Twice a card's center along the axis: whole, for exact comparisons.
    let along = |r: Rectangle<i32, Logical>| {
        if column {
            2 * r.loc.y + r.size.h
        } else {
            2 * r.loc.x + r.size.w
        }
    };
    let current = along(
        layout
            .cards
            .iter()
            .find(|c| c.active)
            .map_or(work_area, |c| c.rect),
    );
    let row = CardRow::new(layout, p, output, work_area);
    // Only a window picker row at rest spreads a neighbour's windows.
    let spread = layout.axis == WorkspaceAxis::Row && layout.look.grid <= 0.0;
    let closed_row = CardRow::new(layout, 0.0, output, work_area);
    let neighbor_at = |card: &WorkspaceCard, row: &Option<CardRow>, p: f64| {
        if let Some(row) = row {
            return row.card(card.rect);
        }
        let at = along(card.rect);
        let between = layout
            .cards
            .iter()
            .map(|c| along(c.rect))
            .filter(|c| (*c > current && *c < at) || (*c < current && *c > at))
            .count();
        let slots = (between as i32 + 1) * (at - current).signum();
        let mut start = work_area;
        if column {
            start.loc.y += slots * (work_area.size.h + WORKSPACE_SPACING);
        } else {
            start.loc.x += slots * (work_area.size.w + WORKSPACE_SPACING);
        }
        let start = scale_exact_about_center(start.to_f64(), INACTIVE_SCALE);
        lerp_exact(start, card.rect.to_f64(), p).to_i32_round()
    };
    let neighbor = |card: &WorkspaceCard| neighbor_at(card, &row, p);
    let mut out = OverviewLayout {
        output_width: layout.output_width,
        area: layout.area,
        windows: layout.windows.clone(),
        beside: layout.beside.clone(),
        allow_workspace_insertion: layout.allow_workspace_insertion,
        axis: layout.axis,
        look: CardLook {
            closed: 1.0 - (1.0 - layout.look.closed) * p,
            ..layout.look
        },
        cards: layout
            .cards
            .iter()
            .filter(|c| c.active || p > 0.0)
            .map(|c| WorkspaceCard {
                rect: if c.active {
                    row.as_ref()
                        .map_or_else(|| lerp_rect(work_area, c.rect, p), |r| r.card(c.rect))
                } else {
                    neighbor(c)
                },
                ..*c
            })
            .collect(),
        thumbnails: layout
            .thumbnails
            .iter()
            .filter(|_| p > 0.0)
            .map(|c| WorkspaceCard {
                rect: slide(c),
                alpha: c.alpha * p as f32,
                ..*c
            })
            .collect(),
        ..Default::default()
    };
    for preview in &layout.previews {
        if !preview.active {
            if p == 0.0 {
                continue;
            }
            // Thumbnail clones and neighbouring workspace clones travel with
            // their own card, in place on it and in their stacking order.
            let center = preview.rect.loc
                + Point::<i32, Logical>::from((preview.rect.size.w / 2, preview.rect.size.h / 2));
            // The miniature it is clipped to: a scroll-mode column can lie
            // past its card. Else the one under it.
            let on = |c: &&WorkspaceCard| preview.clip == Some(c.rect);
            let under = |c: &&WorkspaceCard| c.rect.contains(center);
            let strip = || layout.thumbnails.iter();
            let beside = || layout.cards.iter().filter(|c| !c.active);
            let (owner, thumbnail) = if let Some(c) = strip().find(on) {
                (Some(c), true)
            } else if let Some(c) = beside().find(on) {
                (Some(c), false)
            } else if let Some(c) = strip().find(under) {
                (Some(c), true)
            } else {
                (beside().find(under), false)
            };
            let Some(owner) = owner else {
                out.previews.push(Preview {
                    alpha: preview.alpha * p as f32,
                    ..*preview
                });
                continue;
            };
            let (to, alpha) = if thumbnail {
                (slide(owner), preview.alpha * p as f32)
            } else {
                (neighbor(owner), preview.alpha)
            };
            // A neighbour's picker preview glides from the window's
            // place on its card to its slot, as the active card's do.
            let window = windows.iter().find(|w| w.id == preview.id);
            if let (true, false, Some(window)) = (spread, thumbnail, window) {
                let start = neighbor_at(owner, &closed_row, 0.0).to_f64();
                let k = start.size.w / f64::from(work_area.size.w.max(1));
                let drawn = window.drawn.to_f64();
                let desktop = Rectangle::new(
                    start.loc + (drawn.loc - work_area.loc.to_f64()).upscale(k),
                    drawn.size.upscale(k),
                );
                let exact = lerp_exact(desktop, preview.exact, p);
                out.previews.push(Preview {
                    rect: exact.to_i32_round(),
                    exact,
                    scale: exact.size.w / f64::from(window.geometry.size.w.max(1)),
                    clip: Some(to),
                    alpha: if window.shown {
                        alpha
                    } else {
                        alpha * p as f32
                    },
                    ..*preview
                });
                continue;
            }
            let k = f64::from(to.size.w) / f64::from(owner.rect.size.w.max(1));
            let carry = |r: Rectangle<f64, Logical>| {
                Rectangle::new(
                    to.loc.to_f64() + (r.loc - owner.rect.loc.to_f64()).upscale(k),
                    r.size.upscale(k),
                )
            };
            out.previews.push(Preview {
                rect: carry(preview.rect.to_f64()).to_i32_round(),
                exact: carry(preview.exact),
                scale: preview.scale * k,
                clip: preview.clip.map(|clip| {
                    if clip == owner.rect {
                        to
                    } else {
                        carry(clip.to_f64()).to_i32_round()
                    }
                }),
                alpha,
                ..*preview
            });
            continue;
        }
        let Some(window) = windows.iter().find(|w| w.id == preview.id) else {
            continue;
        };
        if !window.shown && p == 0.0 {
            continue;
        }
        let rect = lerp_rect(window.drawn, preview.rect, p);
        // Relative to the real size, whatever size the desktop draws.
        let scale = f64::from(rect.size.w) / f64::from(window.geometry.size.w.max(1));
        out.previews.push(Preview {
            rect,
            exact: lerp_exact(window.drawn.to_f64(), preview.exact, p),
            scale,
            // A box still cutting the preview (a swap part way) lets go
            // of the window as it returns to the desktop.
            clip: preview.clip.map(|clip| lerp_rect(output, clip, p)),
            alpha: if window.shown {
                preview.alpha
            } else {
                preview.alpha * p as f32
            },
            ..*preview
        });
    }
    out
}

/// Put the active workspace's window clones in the desktop's paint order
/// ([`OverviewWindow::depth`], then `windows`, bottom to top), leaving
/// every other preview where it is drawn: neighbouring and thumbnail
/// clones below, a dragged clone on top. The layout assigns slots in creation order (GNOME's stable
/// sequence), but GNOME stacks the clones as the windows are stacked
/// (workspace.js `syncStacking`, run on every restack), so while a
/// swipe holds them over the desktop the focused window stays on top.
/// In creation order a window opened later was drawn over the focused
/// one at the start of a swipe, as if the focused window had vanished
/// (#1512).
pub fn stack_active_previews(layout: &mut OverviewLayout, windows: &[OverviewWindow]) {
    let slots: Vec<usize> = layout
        .previews
        .iter()
        .enumerate()
        .filter(|(_, p)| p.active)
        .map(|(i, _)| i)
        .collect();
    let rank = |id: u64| {
        windows
            .iter()
            .position(|w| w.id == id)
            .map_or((usize::MAX, 0), |at| (windows[at].depth, at))
    };
    let mut active: Vec<Preview> = slots.iter().map(|i| layout.previews[*i]).collect();
    active.sort_by_key(|p| rank(p.id));
    for (slot, preview) in slots.into_iter().zip(active) {
        layout.previews[slot] = preview;
    }
}

/// What a press at a point means in the overview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverviewHit {
    /// A window preview on the active card: focus it, close overview.
    Window(u64),
    /// A neighboring workspace card: switch to it.
    Workspace(u32),
    /// Empty space on the active card or the backdrop: close overview.
    Dismiss,
}

/// The work area the overview lays out in: `output` below `work_top`.
/// `None` when nothing is left of it (no output at all, or one no taller
/// than the top bar): GNOME then has no workspaces view, so the layout
/// entry points lay nothing out rather than scale an empty rectangle.
fn work_area(output: Rectangle<i32, Logical>, work_top: i32) -> Option<Rectangle<i32, Logical>> {
    let height = output.size.h.saturating_sub(work_top);
    (output.size.w > 0 && height > 0).then(|| {
        Rectangle::new(
            (output.loc.x, output.loc.y + work_top).into(),
            (output.size.w, height).into(),
        )
    })
}

/// The card for the workspace `offset` places from the active one: the
/// work area (`output` below `work_top`) scaled down, neighbors one
/// picker pitch away along `axis` and shrunk about their center.
fn card_rect(
    output: Rectangle<i32, Logical>,
    work_top: i32,
    offset: i32,
    shift: i32,
    axis: WorkspaceAxis,
) -> Rectangle<i32, Logical> {
    let work_h = (output.size.h - work_top).max(1);
    let full_w = (f64::from(output.size.w) * CARD_SCALE).round();
    let full_h = (f64::from(work_h) * CARD_SCALE).round();
    // The thumbnails strip takes `shift` off the top; the card keeps its
    // aspect (GNOME 51: 922x553 becomes 849x509 at y 152).
    let h = (full_h as i32 - shift).max(1);
    let w = (full_w * f64::from(h) / full_h.max(1.0)).round() as i32;
    let x = output.loc.x + (output.size.w - w) / 2;
    let y = output.loc.y + (f64::from(output.size.h) * CARD_TOP).round() as i32 + shift;
    if offset == 0 {
        return Rectangle::new((x, y).into(), (w, h).into());
    }
    let (dx, dy) = match axis {
        // GNOME's pitch is the workspace plus its spacing, and the
        // workspace's width is the work area's aspect of its height (the
        // card and its margin), floored: 961 at 1280x800, not the card
        // plus 40.
        WorkspaceAxis::Row => (offset * row_pitch(h, output.size.w, work_h), 0),
        WorkspaceAxis::Column => (0, offset * (h + 2 * PICKER_PAD_Y + WORKSPACE_SPACING)),
    };
    let (cx, cy) = (
        f64::from(x) + f64::from(w) / 2.0 + f64::from(dx),
        f64::from(y) + f64::from(h) / 2.0 + f64::from(dy),
    );
    let (sw, sh) = (
        (f64::from(w) * INACTIVE_SCALE).round(),
        (f64::from(h) * INACTIVE_SCALE).round(),
    );
    Rectangle::new(
        (
            (cx - sw / 2.0).round() as i32,
            (cy - sh / 2.0).round() as i32,
        )
            .into(),
        (sw as i32, sh as i32).into(),
    )
}

/// From one resting card's centre to the next's in a row of cards `h`
/// tall: GNOME's workspace (the card and its margins at the work area's
/// aspect, floored) and its spacing.
fn row_pitch(h: i32, output_w: i32, work_h: i32) -> i32 {
    let aspect = f64::from(output_w) / f64::from(work_h);
    (f64::from(h + 2 * PICKER_PAD_Y) * aspect).floor() as i32 + WORKSPACE_SPACING
}

/// Workspaces as the overview shows them: the model's, plus GNOME's
/// trailing empty one after an occupied last workspace, and never fewer
/// than two (`MIN_NUM_WORKSPACES`).
pub fn shown_workspaces(workspaces: &[u32], windows: &[OverviewWindow]) -> Vec<u32> {
    let mut shown = workspaces.to_vec();
    if shown.is_empty() {
        shown.push(0);
    }
    if let Some(&last) = shown.last() {
        if shown.len() < 2 || windows.iter().any(|w| w.workspace == last) {
            shown.push(last + 1);
        }
    }
    shown
}

/// Preview scale cap (`WINDOW_PREVIEW_MAXIMUM_SCALE`).
const MAX_PREVIEW_SCALE: f64 = 0.95;
/// How far the app icon hangs below its window: 30% of 64px
/// (`ICON_OVERLAP`) and GNOME's 5px hover growth
/// (`WINDOW_ACTIVE_SIZE_INC`).
const ICON_OVERHANG: f64 = (1.0 - 0.7) * 64.0 + 5.0;
/// Space between previews: the window picker's 6px plus the preview
/// chrome's largest overhang (`_adjustSpacingAndPadding`): half the 42px
/// close button and the hover growth, more than [`ICON_OVERHANG`].
const PREVIEW_SPACING: f64 = 6.0 + 42.0 / 2.0 + 5.0;

/// The narrowest a strip window's preview is drawn, as a fraction of the
/// picker's width, before the row runs wider than the card and pans
/// instead of shrinking further (niri's overview, #4159).
const ROW_MIN_PREVIEW_WIDTH: f64 = 0.22;
/// GNOME's layout tradeoff weights (`LAYOUT_SCALE_WEIGHT`, `_SPACE_`).
const LAYOUT_SCALE_WEIGHT: f64 = 1.0;
const LAYOUT_SPACE_WEIGHT: f64 = 0.1;
/// The least [`window_scale_for`] gives. gnome-shell yields a
/// non-positive scale here (a window three monitor heights tall or
/// more); such a window gets (near) no weight in the row. The value is
/// gnome-shell's own at 2.98 monitor heights, so the floor continues
/// its lerp; being positive, it keeps every row's width and height sum
/// positive, so the fits that divide by them stay finite and no preview
/// comes out negative.
const MIN_WINDOW_SCALE: f64 = 0.01;

/// gnome-shell's `_computeWindowScale`: small windows grow a little,
/// lerp(1.5, 1, height / monitor height). As there, a window taller
/// than the monitor extrapolates below 1 (0.61 for a 1920px window on a
/// 1080px monitor), down to [`MIN_WINDOW_SCALE`].
fn window_scale_for(height: i32, monitor_height: i32) -> f64 {
    let ratio = f64::from(height) / f64::from(monitor_height);
    (1.5 + (1.0 - 1.5) * ratio).max(MIN_WINDOW_SCALE)
}

struct Row {
    windows: Vec<usize>,
    full_width: f64,
    full_height: f64,
}

/// GNOME 51's window spread (workspace.js `UnalignedLayoutStrategy`
/// with `_createBestLayout`), ported arithmetic for arithmetic so ties
/// break the same way: the layout scale is fitted to the work area,
/// then the rows are fitted into `area` (the window picker). Returns
/// each window's on-screen preview and scale.
pub fn window_slots(
    workarea: Rectangle<i32, Logical>,
    monitor_height: i32,
    area: Rectangle<i32, Logical>,
    windows: &[(u64, Rectangle<i32, Logical>)],
) -> Vec<(u64, Rectangle<i32, Logical>, f64)> {
    window_slots_spaced(workarea, monitor_height, area, windows, PREVIEW_SPACING)
}

/// GNOME's screenshot window selector (screenshot.js
/// `UIWindowSelectorLayout`): the same spread, its windows carrying no
/// chrome, so only the 6px selection borders keep them apart.
pub const SELECTOR_SPACING: f64 = 12.0;

/// [`window_slots`] with `spacing` logical pixels between previews.
/// Nothing is laid out without a monitor, a work area and a picker area
/// to lay it out in; previews that the spacing leaves no room for come
/// back empty (zero-sized) rather than negative.
pub fn window_slots_spaced(
    workarea: Rectangle<i32, Logical>,
    monitor_height: i32,
    area: Rectangle<i32, Logical>,
    windows: &[(u64, Rectangle<i32, Logical>)],
    spacing: f64,
) -> Vec<(u64, Rectangle<i32, Logical>, f64)> {
    window_slots_along(
        workarea,
        monitor_height,
        area,
        windows,
        spacing,
        WorkspaceAxis::Row,
    )
}

/// [`window_slots_spaced`] for windows laid out as `axis` says. GNOME's
/// spread deals windows out to its rows by their vertical position. In
/// scroll mode ([`WorkspaceAxis::Column`]) the windows are a strip, a
/// single line left to right, whose columns differ in height and in the
/// order they were opened: the previews keep to one row, however many
/// there are, in the strip's order (niri's overview, #4159).
fn window_slots_along(
    workarea: Rectangle<i32, Logical>,
    monitor_height: i32,
    area: Rectangle<i32, Logical>,
    windows: &[(u64, Rectangle<i32, Logical>)],
    spacing: f64,
    axis: WorkspaceAxis,
) -> Vec<(u64, Rectangle<i32, Logical>, f64)> {
    let degenerate = |r: &Rectangle<i32, Logical>| r.size.w <= 0 || r.size.h <= 0;
    if windows.is_empty() || monitor_height <= 0 || degenerate(&workarea) || degenerate(&area) {
        return Vec::new();
    }
    let window_scale = |r: &Rectangle<i32, Logical>| window_scale_for(r.size.h, monitor_height);
    // What `extent` leaves for the previews once their `gaps` are taken
    // out: nothing when the gaps alone overflow it, never less.
    let room = |extent: f64, gaps: f64| (extent - gaps).max(0.0);
    let center = |r: &Rectangle<i32, Logical>| {
        (
            f64::from(r.loc.x) + f64::from(r.size.w) / 2.0,
            f64::from(r.loc.y) + f64::from(r.size.h) / 2.0,
        )
    };
    let compute_layout = |num_rows: usize| -> Vec<Row> {
        let mut total_width = 0.0;
        for (_, r) in windows {
            total_width += f64::from(r.size.w) * window_scale(r);
        }
        let ideal = total_width / num_rows as f64;
        let mut sorted: Vec<usize> = (0..windows.len()).collect();
        sorted.sort_by(|a, b| {
            let (a, b) = (center(&windows[*a].1), center(&windows[*b].1));
            let by_y = a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal);
            match axis {
                WorkspaceAxis::Row => by_y,
                WorkspaceAxis::Column => {
                    a.0.partial_cmp(&b.0)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then(by_y)
                }
            }
        });
        let mut rows = Vec::new();
        let mut idx = 0;
        for i in 0..num_rows {
            let mut row = Row {
                windows: Vec::new(),
                full_width: 0.0,
                full_height: 0.0,
            };
            while idx < sorted.len() {
                let r = &windows[sorted[idx]].1;
                let s = window_scale(r);
                let width = f64::from(r.size.w) * s;
                let height = f64::from(r.size.h) * s;
                row.full_height = row.full_height.max(height);
                let keep = if row.full_width + width <= ideal {
                    true
                } else {
                    let old = row.full_width / ideal;
                    let new = (row.full_width + width) / ideal;
                    (1.0 - new).abs() < (1.0 - old).abs()
                };
                if keep || i == num_rows - 1 {
                    row.windows.push(sorted[idx]);
                    row.full_width += width;
                    idx += 1;
                } else {
                    break;
                }
            }
            rows.push(row);
        }
        for row in &mut rows {
            row.windows.sort_by(|a, b| {
                center(&windows[*a].1)
                    .0
                    .partial_cmp(&center(&windows[*b].1).0)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
        }
        rows
    };
    let scale_and_space = |rows: &[Row], w: f64, h: f64| {
        let max_row = rows.iter().fold(
            &rows[0],
            |m, r| if r.full_width > m.full_width { r } else { m },
        );
        let grid_width = max_row.full_width;
        let grid_height: f64 = rows.iter().map(|r| r.full_height).sum();
        let hspacing = (max_row.windows.len() as f64 - 1.0) * spacing;
        let vspacing = (rows.len() as f64 - 1.0) * spacing;
        let scale = (room(w, hspacing) / grid_width)
            .min(room(h, vspacing) / grid_height)
            .min(MAX_PREVIEW_SCALE);
        let space = (grid_width * scale + hspacing) * (grid_height * scale + vspacing) / (w * h);
        (scale, space)
    };
    let better = |old_scale: f64, old_space: f64, scale: f64, space: f64| {
        let space_power = (space - old_space) * LAYOUT_SPACE_WEIGHT;
        let scale_power = (scale - old_scale) * LAYOUT_SCALE_WEIGHT;
        if scale > old_scale && space > old_space {
            true
        } else if scale > old_scale {
            scale_power > space_power
        } else if space > old_space {
            space_power > scale_power
        } else {
            false
        }
    };
    let (ww, wh) = (f64::from(workarea.size.w), f64::from(workarea.size.h));
    let mut best: Option<(Vec<Row>, f64, f64)> = None;
    let mut last_columns = usize::MAX;
    for num_rows in 1.. {
        // A strip is one line: scroll mode never tries a wrapped spread.
        if axis == WorkspaceAxis::Column && num_rows > 1 {
            break;
        }
        let columns = windows.len().div_ceil(num_rows);
        if columns == last_columns {
            break;
        }
        let rows = compute_layout(num_rows);
        let (scale, space) = scale_and_space(&rows, ww, wh);
        if let Some((_, s, sp)) = &best {
            if !better(*s, *sp, scale, space) {
                break;
            }
        }
        best = Some((rows, scale, space));
        last_columns = columns;
    }
    let Some((rows, scale, _)) = best else {
        return Vec::new();
    };
    // A strip's row is not shrunk to fit the card: past a least preview
    // width it runs wider than the card, which pans (see [`pan_row`]).
    let overflows = axis == WorkspaceAxis::Column;
    let scale = if overflows {
        let row = &rows[0];
        let narrowest = windows
            .iter()
            .map(|(_, r)| f64::from(r.size.w) * window_scale(r))
            .fold(f64::INFINITY, f64::min);
        let tallest = room(wh, 0.0) / row.full_height;
        let least = ROW_MIN_PREVIEW_WIDTH * f64::from(area.size.w) / narrowest;
        scale.max(least.min(tallest).min(MAX_PREVIEW_SCALE))
    } else {
        scale
    };

    // computeWindowSlots: fit the rows into the picker area.
    let (ax, ay, aw, ah) = (
        f64::from(area.loc.x),
        f64::from(area.loc.y),
        f64::from(area.size.w),
        f64::from(area.size.h),
    );
    let row_width = |r: &Row| r.full_width * scale + (r.windows.len() as f64 - 1.0) * spacing;
    let row_height = |r: &Row| r.full_height * scale;
    let height_without: f64 = rows.iter().map(row_height).sum();
    let vertical_spacing = (rows.len() as f64 - 1.0) * spacing;
    let add_v = (1.0f64).min(room(ah, vertical_spacing) / height_without);
    let mut compensation = 0.0;
    let mut y = 0.0;
    let mut placed = Vec::new();
    for r in &rows {
        let hs = (r.windows.len() as f64 - 1.0) * spacing;
        let without = row_width(r) - hs;
        let add_h = if overflows {
            1.0
        } else {
            (1.0f64).min(room(aw, hs) / without)
        };
        let additional = if add_h < add_v {
            compensation += (add_v - add_h) * row_height(r);
            add_h
        } else {
            add_v
        };
        let x = ax + ((aw - (without * additional + hs)).max(0.0)) / 2.0;
        let ry = ay + ((ah - (height_without + vertical_spacing)).max(0.0)) / 2.0 + y;
        y += row_height(r) * additional + spacing;
        placed.push((x, ry, additional));
    }
    compensation /= 2.0;
    let mut out = Vec::new();
    for (r, (row_x, row_y, additional)) in rows.iter().zip(placed) {
        let row_y = row_y + compensation;
        let rh = row_height(r) * additional;
        let mut x = row_x;
        for &i in &r.windows {
            let (id, geo) = windows[i];
            let mut s = scale * window_scale(&geo) * additional;
            let cell_w = f64::from(geo.size.w) * s;
            let cell_h = f64::from(geo.size.h) * s;
            s = s.min(MAX_PREVIEW_SCALE);
            let clone_w = f64::from(geo.size.w) * s;
            let clone_h = f64::from(geo.size.h) * s;
            let clone_x = (x + (cell_w - clone_w) / 2.0).floor();
            let clone_y = if rows.len() == 1 {
                (row_y + (rh - clone_h) / 2.0).floor()
            } else {
                (row_y + rh - cell_h).floor()
            };
            out.push((
                id,
                Rectangle::new(
                    (clone_x as i32, clone_y as i32).into(),
                    (clone_w.round() as i32, clone_h.round() as i32).into(),
                ),
                s,
            ));
            x += cell_w + spacing;
        }
    }
    out
}

/// The overview scene: the active card with its windows spread GNOME's
/// way ([`window_slots`]), neighbors peeking in with theirs in place.
/// Empty when `output` has no work area below `work_top` (every output
/// unplugged): GNOME has no workspaces view without a monitor.
pub fn layout(
    output: Rectangle<i32, Logical>,
    work_top: i32,
    workspaces: &[u32],
    active: u32,
    windows: &[OverviewWindow],
) -> OverviewLayout {
    layout_with_policy(output, work_top, workspaces, active, windows, true)
}

pub fn layout_with_policy(
    output: Rectangle<i32, Logical>,
    work_top: i32,
    workspaces: &[u32],
    active: u32,
    windows: &[OverviewWindow],
    dynamic: bool,
) -> OverviewLayout {
    layout_directed(
        output,
        work_top,
        workspaces,
        active,
        windows,
        dynamic,
        Arrangement::default(),
    )
}

/// [`layout_with_policy`] in a given [`Arrangement`]. In a row with `rtl`
/// the previous workspace peeks in on the right and the next on the
/// left, and the thumbnails strip runs right to left, as GNOME's
/// workspaces view and thumbnails box mirror under an RTL locale. In a
/// column the previous workspace peeks in from above and the next from
/// below, and the thumbnails stand beside the active card.
pub fn layout_directed(
    output: Rectangle<i32, Logical>,
    work_top: i32,
    workspaces: &[u32],
    active: u32,
    windows: &[OverviewWindow],
    dynamic: bool,
    arrangement: Arrangement,
) -> OverviewLayout {
    let mut out = OverviewLayout {
        allow_workspace_insertion: dynamic,
        axis: arrangement.axis,
        ..Default::default()
    };
    let workspaces = if dynamic {
        shown_workspaces(workspaces, windows)
    } else {
        workspaces.to_vec()
    };
    let index = workspaces.iter().position(|w| *w == active).unwrap_or(0);
    let axis = arrangement.axis;
    let side = if arrangement.rtl && axis == WorkspaceAxis::Row {
        -1
    } else {
        1
    };
    let neighbors = [
        (index.checked_sub(1), -side),
        (Some(index + 1).filter(|i| *i < workspaces.len()), side),
    ];
    // No output (every monitor unplugged), or none of it below the top
    // bar: no workspaces view, nothing to lay out.
    let Some(workarea) = work_area(output, work_top) else {
        return out;
    };
    out.area = Some((output, workarea));
    let work_h = workarea.size.h;
    let strip = workspaces.len() >= THUMBNAILS_MIN_WORKSPACES;
    // A row of thumbnails takes its height off the card; a column stands
    // in the margin beside it.
    let shift = if strip && axis == WorkspaceAxis::Row {
        thumbnails_offset(work_h)
    } else {
        0
    };
    if strip {
        thumbnails(
            &mut out,
            output,
            work_top,
            &workspaces,
            active,
            windows,
            arrangement,
        );
    }
    let active_card = card_rect(output, work_top, 0, shift, axis);
    for (slot, offset) in neighbors {
        let Some(slot) = slot else { continue };
        let workspace = workspaces[slot];
        let rect = card_rect(output, work_top, offset, shift, axis);
        let scale = f64::from(rect.size.w) / f64::from(output.size.w.max(1));
        out.cards.push(WorkspaceCard {
            key: None,
            workspace,
            rect,
            active: false,
            alpha: 1.0,
            settled: rect.size,
            leaving: false,
        });
        // The window picker's row spreads them; a column (scroll mode)
        // leaves them in place.
        let slots = (axis == WorkspaceAxis::Row).then(|| {
            let sizes: Vec<_> = (windows.iter())
                .filter(|w| w.workspace == workspace)
                .map(|w| (w.id, w.geometry))
                .collect();
            beside_slots(active_card, rect, output, workarea, &sizes)
        });
        for w in windows.iter().filter(|w| w.workspace == workspace) {
            let geometry = w.in_miniature();
            let (drawn, exact, scale) = if let Some(slots) = &slots {
                out.beside.push((
                    workspace,
                    SpreadWindow {
                        id: w.id,
                        geometry: w.geometry,
                        place: geometry,
                    },
                ));
                let Some((_, exact, scale)) = slots.iter().find(|s| s.0 == w.id) else {
                    continue;
                };
                (exact.to_i32_round(), *exact, *scale)
            } else {
                let x =
                    rect.loc.x + (f64::from(geometry.loc.x - output.loc.x) * scale).round() as i32;
                let y = rect.loc.y
                    + (f64::from(geometry.loc.y - output.loc.y - work_top) * scale).round() as i32;
                let size = (
                    (f64::from(geometry.size.w) * scale).round() as i32,
                    (f64::from(geometry.size.h) * scale).round() as i32,
                );
                (
                    Rectangle::new((x, y).into(), size.into()),
                    in_card(rect, geometry, output, work_top, (scale, scale)),
                    scale,
                )
            };
            out.previews.push(Preview {
                id: w.id,
                rect: drawn,
                exact,
                scale,
                active: false,
                alpha: 1.0,
                clip: Some(rect),
            });
        }
    }
    out.cards.insert(
        0,
        WorkspaceCard {
            key: None,
            workspace: active,
            rect: active_card,
            active: true,
            alpha: 1.0,
            settled: active_card.size,
            leaving: false,
        },
    );
    // GNOME lays the windows out in the window picker: the card plus
    // PICKER_PAD_X / PICKER_PAD_Y around it.
    let picker = Rectangle::new(
        (
            active_card.loc.x - PICKER_PAD_X,
            active_card.loc.y - PICKER_PAD_Y,
        )
            .into(),
        (
            active_card.size.w + 2 * PICKER_PAD_X,
            active_card.size.h + 2 * PICKER_PAD_Y,
        )
            .into(),
    );
    let mut mine: Vec<(u64, Rectangle<i32, Logical>)> = windows
        .iter()
        .filter(|w| w.workspace == active)
        .map(|w| (w.id, w.geometry))
        .collect();
    // GNOME sorts by stable sequence: creation order (Tuna Desktop ids rise).
    mine.sort_by_key(|(id, _)| *id);
    out.windows = windows
        .iter()
        .filter(|w| w.workspace == active)
        .map(|w| {
            let mut place = w.in_miniature();
            place.loc -= output.loc + Point::from((0, work_top));
            SpreadWindow {
                id: w.id,
                geometry: w.geometry,
                place,
            }
        })
        .collect();
    out.windows.sort_by_key(|w| w.id);
    for (id, rect, scale) in window_slots_along(
        workarea,
        output.size.h,
        picker,
        &mine,
        PREVIEW_SPACING,
        axis,
    ) {
        // GNOME floors the clone's position, not its size.
        let size = mine
            .iter()
            .find(|(w, _)| *w == id)
            .map_or(rect.size.to_f64(), |(_, g)| g.size.to_f64().upscale(scale));
        out.previews.push(Preview {
            id,
            rect,
            exact: Rectangle::new(rect.loc.to_f64(), size),
            scale,
            active: true,
            alpha: 1.0,
            clip: None,
        });
    }
    out
}

/// Where a window at `window` (global) lands in a workspace miniature at
/// `card` showing `output`'s work area below `work_top`, scaled by
/// `(sx, sy)`, unrounded (the clone's fractional placement).
fn in_card(
    card: Rectangle<i32, Logical>,
    window: Rectangle<i32, Logical>,
    output: Rectangle<i32, Logical>,
    work_top: i32,
    (sx, sy): (f64, f64),
) -> Rectangle<f64, Logical> {
    Rectangle::new(
        (
            f64::from(card.loc.x) + f64::from(window.loc.x - output.loc.x) * sx,
            f64::from(card.loc.y) + f64::from(window.loc.y - output.loc.y - work_top) * sy,
        )
            .into(),
        (f64::from(window.size.w) * sx, f64::from(window.size.h) * sy).into(),
    )
}

/// GNOME's thumbnails strip (workspaceThumbnail.js `ThumbnailsBox`):
/// one 0.034-scale thumbnail per shown workspace, 6px apart, centered
/// below the search entry, windows in place on each (43x26 at y 102 on
/// 1280x800). Miniature windows go in as inactive previews. A column has
/// the same thumbnails one above the other, centered in the margin beside
/// the active card: on its right, or its left under `rtl`.
fn thumbnails(
    out: &mut OverviewLayout,
    output: Rectangle<i32, Logical>,
    work_top: i32,
    workspaces: &[u32],
    active: u32,
    windows: &[OverviewWindow],
    arrangement: Arrangement,
) {
    let work_h = (output.size.h - work_top).max(1);
    let (w, h) = thumbnail_size_for(output.size.w, work_h);
    let n = workspaces.len() as i32;
    let rtl = arrangement.rtl;
    let (first, step): (Point<i32, Logical>, Point<i32, Logical>) = match arrangement.axis {
        WorkspaceAxis::Row => {
            let total = n * w + (n - 1) * THUMBNAILS_PAD;
            let start = output.loc.x + (output.size.w - total + 1) / 2;
            let top = output.loc.y
                + (f64::from(output.size.h) * THUMBNAILS_TOP).round() as i32
                + THUMBNAILS_PAD;
            ((start, top).into(), (w + THUMBNAILS_PAD, 0).into())
        }
        WorkspaceAxis::Column => {
            let card = card_rect(output, work_top, 0, 0, WorkspaceAxis::Column);
            let total = n * h + (n - 1) * THUMBNAILS_PAD;
            let inset = (card.loc.x - output.loc.x - w) / 2;
            let x = if rtl {
                output.loc.x + inset
            } else {
                output.loc.x + output.size.w - inset - w
            };
            let y = card.loc.y + (card.size.h - total) / 2;
            ((x, y).into(), (0, h + THUMBNAILS_PAD).into())
        }
    };
    out.output_width = output.size.w;
    let scale = f64::from(w) / f64::from(output.size.w.max(1));
    // Each thumbnail scales its work area by its own size on each axis
    // (ThumbnailsBox `roundedHScale`, `roundedVScale`).
    let scale_xy = (scale, f64::from(h) / f64::from(work_h));
    for (i, &workspace) in workspaces.iter().enumerate() {
        let mirrored = rtl && arrangement.axis == WorkspaceAxis::Row;
        let slot = if mirrored {
            workspaces.len() - 1 - i
        } else {
            i
        } as i32;
        let rect = Rectangle::new(
            (first.x + slot * step.x, first.y + slot * step.y).into(),
            (w, h).into(),
        );
        out.thumbnails.push(WorkspaceCard {
            key: None,
            workspace,
            rect,
            active: workspace == active,
            alpha: 1.0,
            settled: rect.size,
            leaving: false,
        });
        for win in windows.iter().filter(|w| w.workspace == workspace) {
            let geometry = win.in_miniature();
            let x = rect.loc.x + (f64::from(geometry.loc.x - output.loc.x) * scale).round() as i32;
            let y = rect.loc.y
                + (f64::from(geometry.loc.y - output.loc.y - work_top) * scale).round() as i32;
            out.previews.push(Preview {
                id: win.id,
                rect: Rectangle::new(
                    (x, y).into(),
                    (
                        ((f64::from(geometry.size.w) * scale).round() as i32).max(1),
                        ((f64::from(geometry.size.h) * scale).round() as i32).max(1),
                    )
                        .into(),
                ),
                exact: in_card(rect, geometry, output, work_top, scale_xy),
                scale,
                active: false,
                alpha: 1.0,
                clip: Some(rect),
            });
        }
    }
}

/// One solid color (RGBA, 0..1) over a set of rectangles.
pub type DecorFill = ([f32; 4], Vec<Rectangle<i32, Logical>>);

/// Coverage of St's corner texture for a box with `radius` and `border`
/// (`crate::st_corner`); `hollow` for a border without background.
/// Cached: the strip draws the same two every frame.
fn corner_coverage(radius: i32, border: i32, hollow: bool) -> std::rc::Rc<Vec<f32>> {
    use std::{cell::RefCell, collections::HashMap, rc::Rc};
    type Cache = HashMap<(i32, i32, bool), Rc<Vec<f32>>>;
    thread_local! { static CACHE: RefCell<Cache> = RefCell::new(HashMap::new()); }
    CACHE.with(|cache| {
        cache
            .borrow_mut()
            .entry((radius, border, hollow))
            .or_insert_with(|| {
                const WHITE: [f32; 4] = [1.0; 4];
                let background = if hollow { [0.0; 4] } else { WHITE };
                let corner = crate::st_corner::corner(
                    radius.unsigned_abs(),
                    border.unsigned_abs(),
                    WHITE,
                    background,
                );
                Rc::new(corner.texels.iter().map(|t| t[3]).collect())
            })
            .clone()
    })
}

/// Corner-square pixels with their coverage, 0..1.
type CornerCoverage = Vec<((i32, i32), f32)>;

/// A rounded box as St paints it (`st_theme_node_paint_borders`): the
/// spans it covers fully, and each pixel of its four r×r corner squares
/// with the coverage of the matching quarter of the corner texture. A
/// `hollow` box is only its `border` (no background).
fn st_box(
    rect: Rectangle<i32, Logical>,
    radius: i32,
    border: i32,
    hollow: bool,
) -> (Vec<Rectangle<i32, Logical>>, CornerCoverage) {
    let Rectangle { loc, size } = rect;
    // st_theme_node_reduce_border_radius: corners never overlap.
    let r = radius.min(size.w / 2).min(size.h / 2).max(0);
    let border = border.min(r);
    let span = |x0: i32, x1: i32, y: i32| Rectangle::new((x0, y).into(), (x1 - x0, 1).into());
    let mut spans = Vec::new();
    for row in 0..size.h {
        let y = loc.y + row;
        let in_corner_band = row < r || row >= size.h - r;
        let in_border_band = row < border || row >= size.h - border;
        if in_corner_band {
            if !hollow || in_border_band {
                spans.push(span(loc.x + r, loc.x + size.w - r, y));
            }
        } else if hollow {
            spans.push(span(loc.x, loc.x + border, y));
            spans.push(span(loc.x + size.w - border, loc.x + size.w, y));
        } else {
            spans.push(span(loc.x, loc.x + size.w, y));
        }
    }
    spans.retain(|s| s.size.w > 0);
    let mut corners = Vec::new();
    if r > 0 {
        let coverage = corner_coverage(r, border, hollow);
        let n = (2 * r) as usize;
        // Each corner square shows the texture's quarter on that side.
        for (qx, qy, x, y) in [
            (0, 0, loc.x, loc.y),
            (r, 0, loc.x + size.w - r, loc.y),
            (0, r, loc.x, loc.y + size.h - r),
            (r, r, loc.x + size.w - r, loc.y + size.h - r),
        ] {
            for dy in 0..r {
                for dx in 0..r {
                    let texel = ((qy + dy) as usize) * n + (qx + dx) as usize;
                    corners.push(((x + dx, y + dy), coverage[texel]));
                }
            }
        }
    }
    (spans, corners)
}

/// The strip as solid fills, bottom to top: each thumbnail's background,
/// then the active indicator's ring, then the antialiased pixels of their
/// rounded corners (St's cairo corner textures, composited over what
/// lies beneath). RGBA, 0..1.
pub fn thumbnail_decor(layout: &OverviewLayout, accent: [f32; 3]) -> Vec<DecorFill> {
    // `.workspace-thumbnail` background on the dark overview (#46464e);
    // the indicator in GNOME's accent.
    const FILL: [f32; 4] = [70.0 / 255.0, 70.0 / 255.0, 78.0 / 255.0, 1.0];
    const BACKDROP: [f32; 3] = [34.0 / 255.0, 34.0 / 255.0, 38.0 / 255.0];
    let [ar, ag, ab] = accent;
    let accent = [ar, ag, ab, 1.0];
    if layout.thumbnails.is_empty() {
        return Vec::new();
    }
    let over = |under: [f32; 3], color: [f32; 4], coverage: f32| {
        [0, 1, 2].map(|i| under[i] + (color[i] - under[i]) * coverage)
    };
    // Corner pixels by position: their colour, and whether it differs
    // from the backdrop already there.
    let mut edges = std::collections::BTreeMap::new();
    let mut fills = Vec::new();
    for t in layout.thumbnails.iter().filter(|t| t.alpha > 0.0) {
        // `border: 1px solid transparent` draws in the background colour.
        let (spans, corners) = st_box(t.rect, THUMBNAIL_RADIUS, 1, false);
        fills.push((t.alpha, spans));
        for (at, coverage) in corners {
            edges.insert(
                at,
                (over(BACKDROP, FILL, coverage), coverage > 0.0, t.alpha),
            );
        }
    }
    let mut ring = Vec::new();
    let mut ring_alpha = 1.0;
    let ringed = layout.thumbnails.iter().find(|t| t.active && t.alpha > 0.0);
    if let Some(t) = ringed {
        ring_alpha = t.alpha;
        let b = THUMBNAIL_INDICATOR_BORDER;
        let outer = Rectangle::new(
            (t.rect.loc.x - b, t.rect.loc.y - b).into(),
            (t.rect.size.w + 2 * b, t.rect.size.h + 2 * b).into(),
        );
        let (spans, corners) = st_box(outer, THUMBNAIL_INDICATOR_RADIUS, b, true);
        ring = spans;
        for ((x, y), coverage) in corners {
            if coverage <= 0.0 {
                continue;
            }
            let under = match edges.get(&(x, y)) {
                Some(&(color, _, _)) => color,
                None if t.rect.contains((x, y)) => [FILL[0], FILL[1], FILL[2]],
                None => BACKDROP,
            };
            edges.insert((x, y), (over(under, accent, coverage), true, t.alpha));
        }
    }
    // Decor is painted with GLES clear, so blend into the overview backdrop
    // explicitly (clear does not alpha-blend like surface render elements).
    let fade = |color: [f32; 4], alpha: f32| {
        [
            BACKDROP[0] + (color[0] - BACKDROP[0]) * alpha,
            BACKDROP[1] + (color[1] - BACKDROP[1]) * alpha,
            BACKDROP[2] + (color[2] - BACKDROP[2]) * alpha,
            1.0,
        ]
    };
    // One fill per distinct opacity: one, but while thumbnails come and go.
    let mut decor: Vec<DecorFill> = Vec::new();
    for (alpha, spans) in fills {
        let color = fade(FILL, alpha);
        match decor.iter_mut().find(|(c, _)| *c == color) {
            Some((_, rects)) => rects.extend(spans),
            None => decor.push((color, spans)),
        }
    }
    decor.push((fade(accent, ring_alpha), ring));
    // One fill per distinct edge colour, at the 8-bit level it lands on:
    // corners repeat the same few.
    let mut by_color: Vec<DecorFill> = Vec::new();
    for ((x, y), ([r, g, b], drawn, alpha)) in edges {
        if !drawn {
            continue;
        }
        let color = fade([r, g, b, 1.0], alpha).map(|c| (c * 255.0).round() / 255.0);
        let pixel = Rectangle::new((x, y).into(), (1, 1).into());
        match by_color.iter_mut().find(|(c, _)| *c == color) {
            Some((_, rects)) => rects.push(pixel),
            None => by_color.push((color, vec![pixel])),
        }
    }
    decor.extend(by_color);
    if let Some((_, rect)) = layout.placeholder {
        // GNOME's workspace-placeholder.svg: a fading vertical line,
        // a radial halo and a small solid white center. CSS reserves 18px.
        // In a column the line lies across, along the slot.
        let column = layout.axis == WorkspaceAxis::Column;
        let length = if column { rect.size.w } else { rect.size.h };
        let scale = f64::from(length) / 76.0;
        let cx = f64::from(rect.loc.x) + f64::from(rect.size.w) / 2.0;
        let cy = f64::from(rect.loc.y) + f64::from(rect.size.h) / 2.0;
        for y in rect.loc.y..rect.loc.y + rect.size.h {
            for x in rect.loc.x..rect.loc.x + rect.size.w {
                let dx = (f64::from(x) + 0.5 - cx).abs();
                let dy = (f64::from(y) + 0.5 - cy).abs();
                let distance = dx.hypot(dy);
                let (off, along) = if column { (dy, dx) } else { (dx, dy) };
                let line = (scale + 0.5 - off).clamp(0.0, 1.0)
                    * (1.0 - along / (38.0 * scale)).clamp(0.0, 1.0)
                    * 0.49375;
                let glow = (1.0 - distance / (13.5 * scale)).clamp(0.0, 1.0) * 0.43125;
                let dot = (4.57692 * scale + 0.5 - distance).clamp(0.0, 1.0);
                let alpha = 1.0 - (1.0 - line) * (1.0 - glow) * (1.0 - dot);
                if alpha > 0.0 {
                    decor.push((
                        fade(
                            [
                                34.0 / 255.0 + (1.0 - 34.0 / 255.0) * alpha as f32,
                                34.0 / 255.0 + (1.0 - 34.0 / 255.0) * alpha as f32,
                                38.0 / 255.0 + (1.0 - 38.0 / 255.0) * alpha as f32,
                                1.0,
                            ],
                            // The strip's own fade, not one thumbnail's.
                            layout
                                .thumbnails
                                .iter()
                                .map(|t| t.alpha)
                                .fold(0.0, f32::max),
                        ),
                        vec![Rectangle::new((x, y).into(), (1, 1).into())],
                    ));
                }
            }
        }
    }
    decor
}

/// Thumbnail scale of the work area in the app grid state.
pub const THUMBNAIL_SCALE: f64 = tuna_shell_control::app_grid::SMALL_WORKSPACE_RATIO;

/// GNOME's app grid state (`ControlsState.APP_GRID`, workspacesView.js
/// fit-all mode): every workspace as a small card along the top, 0.15 of
/// the work area (192x115 at y 102 on 1280x800), slots 24px apart, the
/// row centered, inactive ones at 0.94, windows in place on each.
pub fn app_grid_layout(
    output: Rectangle<i32, Logical>,
    work_top: i32,
    workspaces: &[u32],
    active: u32,
    windows: &[OverviewWindow],
) -> OverviewLayout {
    app_grid_layout_with_policy(output, work_top, workspaces, active, windows, true)
}

pub fn app_grid_layout_with_policy(
    output: Rectangle<i32, Logical>,
    work_top: i32,
    workspaces: &[u32],
    active: u32,
    windows: &[OverviewWindow],
    dynamic: bool,
) -> OverviewLayout {
    app_grid_layout_directed(
        output, work_top, workspaces, active, windows, dynamic, false,
    )
}

/// [`app_grid_layout_with_policy`] under the shell's text direction: with
/// `rtl` the row of workspace cards runs right to left.
pub fn app_grid_layout_directed(
    output: Rectangle<i32, Logical>,
    work_top: i32,
    workspaces: &[u32],
    active: u32,
    windows: &[OverviewWindow],
    dynamic: bool,
    rtl: bool,
) -> OverviewLayout {
    let mut out = OverviewLayout {
        allow_workspace_insertion: dynamic,
        ..Default::default()
    };
    let shown = if dynamic {
        shown_workspaces(workspaces, windows)
    } else {
        workspaces.to_vec()
    };
    let Some(workarea) = work_area(output, work_top) else {
        return out;
    };
    out.area = Some((output, workarea));
    let work_h = workarea.size.h;
    let w = (f64::from(output.size.w) * THUMBNAIL_SCALE).round();
    out.look = CardLook {
        closed: 0.0,
        grid: 1.0,
    };
    // The strip sits a fixed band below the work area's top, as GNOME's
    // workspaces box does; the shell places the icon grid below it with
    // the same numbers (`tuna_shell_control::app_grid`).
    let (strip_top, strip_h) = tuna_shell_control::app_grid::workspace_strip(work_h);
    let h = f64::from(strip_h);
    let spacing = f64::from(WORKSPACE_SPACING);
    let n = shown.len() as f64;
    let total = n * w + (n - 1.0) * spacing;
    let start = f64::from(output.loc.x) + f64::from(output.size.w) / 2.0 - total / 2.0;
    let top = f64::from(workarea.loc.y + strip_top);
    for (i, &workspace) in shown.iter().enumerate() {
        let is_active = workspace == active;
        let slot = if rtl { shown.len() - 1 - i } else { i };
        let (cx, cy) = (start + slot as f64 * (w + spacing) + w / 2.0, top + h / 2.0);
        let k = if is_active { 1.0 } else { INACTIVE_SCALE };
        let (sw, sh) = ((w * k).round(), (h * k).round());
        let rect = Rectangle::new(
            (
                (cx - sw / 2.0).floor() as i32,
                (cy - sh / 2.0).floor() as i32,
            )
                .into(),
            (sw as i32, sh as i32).into(),
        );
        let card = WorkspaceCard {
            key: None,
            workspace,
            rect,
            active: is_active,
            alpha: 1.0,
            settled: rect.size,
            leaving: false,
        };
        if is_active {
            out.cards.insert(0, card);
        } else {
            out.cards.push(card);
        }
        let scale = sw / f64::from(output.size.w.max(1));
        for win in windows.iter().filter(|w| w.workspace == workspace) {
            let geometry = win.in_miniature();
            let x = rect.loc.x + (f64::from(geometry.loc.x - output.loc.x) * scale).round() as i32;
            let y = rect.loc.y
                + (f64::from(geometry.loc.y - output.loc.y - work_top) * scale).round() as i32;
            out.previews.push(Preview {
                id: win.id,
                rect: Rectangle::new(
                    (x, y).into(),
                    (
                        (f64::from(geometry.size.w) * scale).round() as i32,
                        (f64::from(geometry.size.h) * scale).round() as i32,
                    )
                        .into(),
                ),
                exact: in_card(rect, geometry, output, work_top, (scale, scale)),
                scale,
                active: false,
                alpha: 1.0,
                clip: Some(rect),
            });
        }
    }
    out
}

/// What a press at `pos` hits: the topmost active preview, else a
/// neighboring card, else dismissal.
pub fn hit(layout: &OverviewLayout, pos: Point<f64, Logical>) -> OverviewHit {
    if let Some(p) = layout
        .previews
        .iter()
        .rev()
        .find(|p| p.active && p.rect.to_f64().contains(pos))
    {
        return OverviewHit::Window(p.id);
    }
    if let Some(t) = layout
        .thumbnails
        .iter()
        .find(|t| t.targetable() && t.rect.to_f64().contains(pos))
    {
        return OverviewHit::Workspace(t.workspace);
    }
    if let Some(card) = layout
        .cards
        .iter()
        .find(|c| !c.active && c.rect.to_f64().contains(pos))
    {
        return OverviewHit::Workspace(card.workspace);
    }
    OverviewHit::Dismiss
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace_slide::TOUCHPAD_BASE_WIDTH;

    #[test]
    fn fixed_workspace_layout_has_exact_slots_and_no_insertion_placeholder() {
        let windows = [win(1, 3, 10, 30, 300, 200)];
        let overview = layout_with_policy(output(), 24, &[0, 1, 2, 3], 3, &windows, false);
        assert_eq!(overview.thumbnails.len(), 4);
        let app_grid = app_grid_layout_with_policy(output(), 24, &[0, 1, 2, 3], 3, &windows, false);
        assert_eq!(app_grid.cards.len(), 4);
        assert!(app_grid.thumbnails.is_empty());
        for mut layout in [overview, app_grid] {
            assert!(layout.cards.iter().all(|card| card.workspace < 4));
            show_placeholder(&mut layout, 4);
            assert!(layout.placeholder.is_none());
            assert!(!transition(&layout, 0.5, output(), 32, &windows).allow_workspace_insertion);
        }
        let single = layout_with_policy(output(), 24, &[0], 0, &[], false);
        assert_eq!(single.cards.len(), 1);
        assert!(single.thumbnails.is_empty());
    }

    const FULL: MotionPolicy = MotionPolicy {
        level: tuna_shell_control::motion::MotionLevel::Full,
        slowdown_milli: 1000,
    };
    const OFF: MotionPolicy = MotionPolicy {
        level: tuna_shell_control::motion::MotionLevel::Off,
        slowdown_milli: 1000,
    };
    const FADE_ONLY: MotionPolicy = MotionPolicy {
        level: tuna_shell_control::motion::MotionLevel::FadeOnly,
        slowdown_milli: 1000,
    };

    const BLUE: [f32; 3] = [53.0 / 255.0, 132.0 / 255.0, 228.0 / 255.0];

    fn output() -> Rectangle<i32, Logical> {
        Rectangle::new((0, 0).into(), (1280, 800).into())
    }

    fn win(id: u64, ws: u32, x: i32, y: i32, w: i32, h: i32) -> OverviewWindow {
        let geometry = Rectangle::new((x, y).into(), (w, h).into());
        OverviewWindow {
            id,
            workspace: ws,
            geometry,
            origin: (0, 0).into(),
            drawn: geometry,
            shown: true,
            depth: 0,
        }
    }

    #[test]
    fn a_held_swipe_keeps_window_clones_in_stacking_order() {
        // #1512: window 1 opened first but is focused, so it is stacked
        // above window 2 (bottom to top: 2, 1). Both cover the same spot.
        let windows = [win(2, 0, 300, 150, 800, 500), win(1, 0, 50, 100, 800, 600)];
        let base = layout(output(), 32, &[0], 0, &windows);
        let mut motion = OverviewMotion::default();
        motion.swipe_begin(0, false);
        for (travel, progress) in [(0.0, 0.0), (30.0, 0.1), (150.0, 0.5)] {
            motion.swipe_update(10, travel, 300.0);
            let scene = motion.scene(&base, None, AWAY, output(), 32, &windows);
            let drawn: Vec<u64> = scene
                .previews
                .iter()
                .filter(|p| p.active)
                .map(|p| p.id)
                .collect();
            assert_eq!(
                drawn,
                [2, 1],
                "clone order at progress {progress}: bottom to top"
            );
        }
        // Stacking settled clones gives the same order (the scene leaves
        // settled previews in layout order, their keyboard order).
        let settled = transition(&base, 1.0, output(), 32, &windows);
        let mut stacked = settled.clone();
        stack_active_previews(&mut stacked, &windows);
        let ids: Vec<u64> = stacked
            .previews
            .iter()
            .filter(|p| p.active)
            .map(|p| p.id)
            .collect();
        assert_eq!(ids, [2, 1]);
        // A dragged clone (inactive, pushed last) stays on top.
        let mut dragged = settled;
        drag_preview_shrinking(
            &mut dragged,
            2,
            (300.0, 300.0).into(),
            (320.0, 320.0).into(),
            0.0,
        );
        stack_active_previews(&mut dragged, &windows);
        assert_eq!(
            dragged.previews.last().map(|p| (p.id, p.active)),
            Some((2, false))
        );
    }

    #[test]
    fn active_card_matches_gnome_51() {
        let l = layout(output(), 32, &[0], 0, &[]);
        assert_eq!(l.cards.len(), 2, "GNOME keeps two workspaces, even empty");
        // GNOME Shell 51 at 1280x800: workspace-background 922x553 at 179,108.
        assert_eq!(
            l.cards[0].rect,
            Rectangle::new((179, 108).into(), (922, 553).into())
        );
    }

    #[test]
    fn gnomes_empty_next_workspace_peeks_in() {
        // One occupied workspace: GNOME shows the empty one after it,
        // 0.94 scale, at 1192,125 867x520.
        let l = layout(output(), 32, &[0], 0, &[win(1, 0, 100, 100, 640, 420)]);
        assert_eq!(l.cards.len(), 2);
        let next = l.cards.iter().find(|c| !c.active).unwrap();
        assert_eq!(next.workspace, 1);
        assert_eq!(
            next.rect,
            Rectangle::new((1192, 125).into(), (867, 520).into())
        );
        assert_eq!(
            shown_workspaces(&[0, 1], &[win(1, 0, 0, 0, 1, 1)]),
            vec![0, 1]
        );
    }

    #[test]
    fn single_window_is_centered_and_never_past_gnomes_cap() {
        let l = layout(output(), 32, &[0], 0, &[win(1, 0, 190, 32, 900, 768)]);
        let p = l.previews[0];
        assert!(p.scale <= MAX_PREVIEW_SCALE + f64::EPSILON);
        let card = l.cards[0].rect;
        let center = |r: Rectangle<i32, Logical>| (r.loc.x + r.size.w / 2, r.loc.y + r.size.h / 2);
        let (pc, cc) = (center(p.rect), center(card));
        assert!(
            (pc.0 - cc.0).abs() <= 1 && (pc.1 - cc.1).abs() <= 1,
            "{pc:?} vs {cc:?}"
        );
    }

    #[test]
    fn spread_previews_never_overlap_and_stay_in_the_picker() {
        let ws: Vec<OverviewWindow> = (0..5)
            .map(|i| win(i, 0, 40 * i as i32, 40, 800, 600))
            .collect();
        let l = layout(output(), 32, &[0], 0, &ws);
        // GNOME lays previews out in the window picker, the card plus
        // its padding, so they may overhang the card itself.
        let card = l.cards[0].rect;
        let picker = Rectangle::new(
            (card.loc.x - PICKER_PAD_X, card.loc.y - PICKER_PAD_Y).into(),
            (
                card.size.w + 2 * PICKER_PAD_X,
                card.size.h + 2 * PICKER_PAD_Y,
            )
                .into(),
        );
        let active: Vec<_> = l.previews.iter().filter(|p| p.active).collect();
        assert_eq!(active.len(), 5);
        for (i, a) in active.iter().enumerate() {
            assert!(
                picker.contains_rect(a.rect),
                "{:?} inside {:?}",
                a.rect,
                picker
            );
            for b in &active[i + 1..] {
                assert!(
                    !a.rect.overlaps(b.rect),
                    "{:?} overlaps {:?}",
                    a.rect,
                    b.rect
                );
            }
        }
    }

    #[test]
    fn neighbors_peek_from_the_sides() {
        let l = layout(
            output(),
            32,
            &[0, 1, 2],
            1,
            &[win(7, 0, 0, 32, 640, 400), win(8, 2, 0, 32, 640, 400)],
        );
        assert_eq!(l.cards.len(), 3);
        let active = l.cards[0].rect;
        let left = l.cards.iter().find(|c| c.workspace == 0).unwrap().rect;
        let right = l.cards.iter().find(|c| c.workspace == 2).unwrap().rect;
        assert!(left.loc.x + left.size.w < active.loc.x);
        assert!(right.loc.x > active.loc.x + active.size.w);
        // Only the edges of the neighbors are on screen.
        assert!(left.loc.x + left.size.w > 0);
        assert!(right.loc.x < 1280);
        // Two on the neighbor cards, two more in the thumbnails strip.
        assert_eq!(l.previews.iter().filter(|p| !p.active).count(), 4);
    }

    #[test]
    fn thumbnails_strip_matches_gnome_51() {
        // GNOME Shell 51 at 1280x800, three workspaces, a window moved
        // to the second: 43x26 thumbnails at x 570/619/668, y 102; the
        // card shrinks to 849x509 at y 152 and the right peek starts
        // at x 1153.
        let l = layout(
            output(),
            32,
            &[0, 1],
            0,
            &[win(1, 0, 320, 182, 640, 420), win(2, 1, 320, 182, 640, 420)],
        );
        let thumbs: Vec<_> = l.thumbnails.iter().map(|t| (t.workspace, t.rect)).collect();
        assert_eq!(
            thumbs,
            vec![
                (0, Rectangle::new((570, 102).into(), (43, 26).into())),
                (1, Rectangle::new((619, 102).into(), (43, 26).into())),
                (2, Rectangle::new((668, 102).into(), (43, 26).into())),
            ]
        );
        assert!(l.thumbnails[0].active);
        let card = l.cards[0].rect;
        assert_eq!((card.loc.y, card.size.w, card.size.h), (152, 849, 509));
        let right = l.cards.iter().find(|c| c.workspace == 1).unwrap().rect;
        assert_eq!(right.loc.x, 1153, "{right:?}");
        // A press on a thumbnail switches to its workspace.
        assert_eq!(hit(&l, (690.0, 110.0).into()), OverviewHit::Workspace(2));
    }

    /// #1674: miniatures are clipped to their own thumbnail or card; the
    /// active card's previews and a dragged one are not.
    #[test]
    fn miniature_previews_are_clipped_to_their_thumbnail_or_card() {
        let windows = [
            win(1, 0, -1458, 32, 826, 736),
            win(2, 1, 16, 32, 616, 736),
            win(3, 2, 16, 32, 616, 736),
        ];
        let l = layout(output(), 32, &[0, 1], 0, &windows);
        for p in &l.previews {
            if p.active {
                assert_eq!(p.clip, None);
                continue;
            }
            let owner = l
                .thumbnails
                .iter()
                .chain(l.cards.iter())
                .find(|c| c.rect.contains(p.rect.loc) || Some(c.rect) == p.clip)
                .unwrap();
            assert_eq!(p.clip, Some(owner.rect), "preview {}", p.id);
        }
        // Window 1 sits far left of the screen: its miniature starts
        // left of thumbnail 0 but is clipped to it.
        let off = l.previews.iter().find(|p| p.id == 1 && !p.active);
        let thumb0 = l.thumbnails[0].rect;
        assert!(off.is_some_and(|p| p.clip == Some(thumb0)));
        assert!(l
            .previews
            .iter()
            .filter(|p| !p.active)
            .all(|p| p.clip.is_some()));
    }

    #[test]
    fn a_dragged_preview_shrinks_fades_and_follows_the_pointer() {
        let mut l = layout(output(), 32, &[0], 0, &[win(1, 0, 320, 182, 640, 420)]);
        let before = l.previews.iter().find(|p| p.active).copied().unwrap();
        // Grab the preview's center, then move far away.
        let start = Point::from((
            f64::from(before.rect.loc.x + before.rect.size.w / 2),
            f64::from(before.rect.loc.y + before.rect.size.h / 2),
        ));
        let pos = Point::from((300.0, 500.0));
        drag_preview(&mut l, 1, start, pos);
        let p = *l.previews.last().unwrap();
        assert_eq!(p.id, 1);
        assert!(p.rect.size.w.max(p.rect.size.h) <= WINDOW_DND_SIZE as i32);
        assert!((p.alpha - DRAGGING_WINDOW_OPACITY).abs() < f32::EPSILON);
        assert!(!p.active, "a dragged preview is no click target");
        // The grabbed point (the center) stays under the pointer.
        let center = (
            p.rect.loc.x + p.rect.size.w / 2,
            p.rect.loc.y + p.rect.size.h / 2,
        );
        assert!((center.0 - 300).abs() <= 1 && (center.1 - 500).abs() <= 1);
        // The surface scale shrank with the rect.
        let k = f64::from(p.rect.size.w) / f64::from(before.rect.size.w);
        assert!((p.scale - before.scale * k).abs() < 0.01);
    }

    #[test]
    fn drops_land_on_thumbnails_and_neighbor_cards() {
        let l = layout(
            output(),
            32,
            &[0, 1],
            0,
            &[win(1, 0, 320, 182, 640, 420), win(2, 1, 320, 182, 640, 420)],
        );
        // The third thumbnail is GNOME's trailing empty workspace.
        assert_eq!(drop_target(&l, (690.0, 110.0).into()), Some(2));
        assert_eq!(drop_target(&l, (640.0, 115.0).into()), Some(1));
        // The right neighbor's peek.
        assert_eq!(drop_target(&l, (1200.0, 400.0).into()), Some(1));
        // The active card is no drop target.
        assert_eq!(drop_target(&l, (640.0, 400.0).into()), None);
    }

    #[test]
    fn the_transition_grows_the_card_and_glides_windows_like_gnome() {
        let windows = [win(1, 0, 320, 182, 640, 420)];
        let open = layout(output(), 32, &[0], 0, &windows);
        let target = open.previews.iter().find(|p| p.active).copied().unwrap();
        // Closed: the card is the work area (GNOME's hidden-state
        // workspace box), so its picture of the desktop below the bar
        // lies where the desktop shows it; the window where it sits.
        let closed = transition(&open, 0.0, output(), 32, &windows);
        assert_eq!(closed.cards.len(), 1);
        assert_eq!(
            closed.cards[0].rect,
            Rectangle::new((0, 32).into(), (1280, 768).into())
        );
        assert_eq!(closed.previews[0].rect, windows[0].geometry);
        assert!((closed.previews[0].scale - 1.0).abs() < 1e-9);
        // Half way: half way between.
        let half = transition(&open, 0.5, output(), 32, &windows);
        let mid_x = (windows[0].geometry.loc.x + target.rect.loc.x) / 2;
        assert!((half.previews[0].rect.loc.x - mid_x).abs() <= 1);
        assert!(half.previews[0].scale < 1.0 && half.previews[0].scale > target.scale);
        // Open: exactly the overview.
        assert_eq!(transition(&open, 1.0, output(), 32, &windows), open);
        assert!((ease_out_quad(0.5) - 0.75).abs() < 1e-9);
        assert_eq!(ease_out_quad(2.0), 1.0);
    }

    /// GNOME 51's overview opening and closing
    /// (`tests/gnome-reference/overview-motion.js`): the card it measured
    /// is the empty next workspace's, 0.94 of the active one a workspace
    /// pitch along, which shrinks with it from the whole work area.
    #[test]
    fn opening_and_closing_match_the_gnome_51_capture() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/gnome-reference/overview-motion-reference.json"
        ))
        .unwrap();
        assert_eq!(reference["gnome"]["monitor"], "1280x800");
        let number = |v: &serde_json::Value| v.as_f64().unwrap();
        let open = layout(output(), 32, &[0], 0, &[]);
        for (name, opening) in [("open", true), ("close", false)] {
            let direction = &reference["directions"][name];
            let mut motion = OverviewMotion::default();
            if !opening {
                opened(&mut motion);
            }
            motion.step_progress(0.0, opening, FULL);
            let ours = motion.diagnostics();
            let gnome = &direction["transitions"][0];
            assert_eq!(ours[name]["duration_ms"], number(&gnome["duration_ms"]));
            assert_eq!(
                ours[name]["curve"].as_str().unwrap(),
                gnome["mode"]
                    .as_str()
                    .unwrap()
                    .to_lowercase()
                    .replace('_', "-")
            );
            let samples = direction["samples"].as_array().unwrap();
            assert_eq!(samples.len(), 7);
            let mut at = 0.0;
            for sample in samples {
                let t = number(&sample["t_ms"]);
                motion.step_progress(t - at, opening, FULL);
                // The corner and shadow the frame is drawn with.
                let progress = motion.progress().max(1e-9);
                let look = transition(&open, progress, output(), 32, &[]).look;
                let style = card_style(look, 1.0, 1.0);
                assert!(
                    (clip_radius(look) - number(&sample["clip_radius"])).abs() <= 0.05,
                    "{name} {t} ms: radius {}, GNOME {}",
                    clip_radius(look),
                    sample["clip_radius"]
                );
                // The card's border radius. St's shadow corners are not
                // drawn with it (see `card_style`).
                for corner in sample["corner_radius"].as_array().unwrap() {
                    assert_eq!(CARD_RADIUS, number(corner), "{name} {t} ms");
                }
                assert_eq!(style.corner_radius, 0.0, "{name} {t} ms");
                let shadow = &sample["box_shadow"];
                assert_eq!(number(&shadow["x"]), 0.0);
                assert_eq!(shadow["inset"], false);
                assert_eq!(style.shadow_y, number(&shadow["y"]));
                assert_eq!(style.shadow_blur, number(&shadow["blur"]));
                assert_eq!(style.shadow_spread, number(&shadow["spread"]));
                assert_eq!(
                    (style.shadow_alpha * 255.0).round(),
                    number(&shadow["color"][3])
                );
                at = t;
                // Closed, the card is off the output and not drawn.
                let progress = motion.progress().max(1e-9);
                let frame = transition(&open, progress, output(), 32, &[]);
                let card = frame.cards.iter().find(|c| !c.active).unwrap();
                assert_eq!(card.alpha, 1.0, "{name} {t} ms: GNOME does not fade it");
                let drawn = [
                    card.rect.loc.x,
                    card.rect.loc.y,
                    card.rect.size.w,
                    card.rect.size.h,
                ];
                for (ours, gnome) in drawn.into_iter().zip(sample["rect"].as_array().unwrap()) {
                    // Whole-pixel rounding only, at rest and between the
                    // ends: 0.5 px at worst (docs/parity/P-AN-07.md).
                    assert!(
                        (f64::from(ours) - number(gnome)).abs() <= 0.5,
                        "{name} {t} ms: {drawn:?}, GNOME {}",
                        sample["rect"]
                    );
                }
            }
        }
    }

    /// The shadow and corners follow the output's scale and never the
    /// card's size, which the transition changes.
    #[test]
    fn card_shadows_do_not_scale_with_the_card() {
        let open = layout(output(), 32, &[0], 0, &[]);
        for scale in [1.0, 1.25, 2.0] {
            let settled = card_style(open.look, 1.0, scale);
            assert_eq!(settled.radius, 30.0 * scale);
            for p in [0.0, 0.25, 0.5, 1.0] {
                let frame = transition(&open, p, output(), 32, &[]);
                for card in &frame.cards {
                    let style = frame.card_style(card, scale);
                    assert_eq!(
                        CardStyle {
                            radius: settled.radius,
                            ..style
                        },
                        settled
                    );
                    let span = f64::from(card.rect.size.w) / 1280.0;
                    assert!((style.radius - 30.0 * scale * p * span).abs() < 1e-9);
                }
            }
        }
    }

    /// Tuna's computed shadow profile around `card` (levels of the blue
    /// channel over a background of 38) against `measured`, within two
    /// levels: outward from the bottom, left and top edges, then along the
    /// diagonal past the top corners and the bottom corners. `measured`
    /// holds, in that order, the bottom, left and top edges, the top
    /// corners and the bottom corners (distances in pixels past an edge,
    /// or past both edges of a corner, 0 being the pixel next to it).
    fn assert_shadow_profile(
        name: &str,
        layout: &OverviewLayout,
        card: &WorkspaceCard,
        measured: [&[i32]; 5],
    ) {
        let template = card_shadow_template(1.0);
        let (size, margin) = (template.size as i32, template.margin as i32);
        let middle = margin + template.inner as i32;
        let edges = [0, 4, 8, 12, 16, 20, 24];
        let corners = [0, 2, 4, 8, 12];
        let factor = layout.card_style(card, 1.0).factor;
        // The template's pixel `d` output pixels before or after the
        // card, as drawn `factor` times its size.
        let step = |d: i32| ((f64::from(d) + 0.5) / factor) as i32;
        let before = |d: i32| margin - 1 - step(d);
        let after = |d: i32| size - margin + step(d);
        let level = |x: i32, y: i32| {
            let alpha = if (0..size).contains(&x) && (0..size).contains(&y) {
                template.pixels[((y * size + x) * 4 + 3) as usize]
            } else {
                0
            };
            (38.0 * (1.0 - f64::from(alpha) / 255.0)).round() as i32
        };
        let edge = [
            edges.map(|d| level(middle, after(d))).to_vec(),
            edges.map(|d| level(before(d), middle)).to_vec(),
            edges[..6]
                .iter()
                .map(|&d| level(middle, before(d)))
                .collect(),
        ];
        let corner = [
            (corners.map(|d| level(before(d), before(d))), measured[3]),
            (corners.map(|d| level(after(d), before(d))), measured[3]),
            (corners.map(|d| level(before(d), after(d))), measured[4]),
            (corners.map(|d| level(after(d), after(d))), measured[4]),
        ];
        let drawn = edge
            .into_iter()
            .zip(measured)
            .chain(corner.map(|(drawn, measured)| (drawn.to_vec(), measured)));
        for (drawn, measured) in drawn {
            assert_eq!(drawn.len(), measured.len());
            assert!(
                drawn.iter().zip(measured).all(|(a, b)| (a - b).abs() <= 2),
                "{name}: drawn {drawn:?}, GNOME {measured:?}"
            );
        }
    }

    /// GNOME's app grid cards are square, under the picker's shadow at
    /// its full size. Measured from the pixels of GNOME 51.2's
    /// `overview-app-grid-show-settled.png` and `-0000.png` (run
    /// 51590356307, 1280x800, scale 1): the blue channel outward from the
    /// 192 px wide grid card and the 922 px wide picker card, over a
    /// background of 38. The two agree within one level, and the grid's
    /// neighbouring card within one of those; the left and right corners
    /// of each are equal. The tolerance is two levels: one of 8-bit
    /// rounding and one between St's blur and Tuna's. A card-scaled shadow
    /// is gone 4 px from the grid card, and one with 30 px corners is
    /// three levels light below the card's corners.
    #[test]
    fn app_grid_cards_are_square_over_the_gnome_51_shadow() {
        let picker = layout(output(), 32, &[0], 0, &[]);
        let grid = app_grid_layout(output(), 32, &[0], 0, &[]);
        // Distances in pixels past an edge, or past both edges of a corner.
        // Below, left, above, above left and right, below left and right.
        let grid_measured: [&[i32]; 5] = [
            &[31, 32, 33, 34, 35, 36, 37],
            &[32, 33, 34, 35, 36, 37, 38],
            &[33, 34, 35, 36, 37, 38],
            &[36, 37, 37, 38, 38],
            &[34, 35, 36, 37, 38],
        ];
        let picker_measured: [&[i32]; 5] = [
            &[31, 32, 32, 34, 35, 36, 37],
            &[32, 32, 34, 35, 36, 37, 38],
            &[32, 34, 35, 36, 37, 38],
            &[36, 36, 37, 38, 38],
            &[34, 35, 36, 37, 38],
        ];
        for (name, layout, measured) in [
            ("grid", &grid, grid_measured),
            ("picker", &picker, picker_measured),
        ] {
            for card in &layout.cards {
                assert_shadow_profile(name, layout, card, measured);
            }
        }
        let rest = grid.card_style(&grid.cards[0], 2.0);
        assert_eq!((rest.radius, rest.corner_radius), (0.0, 0.0));
        // Closing from the grid stays square.
        let half = transition(&grid, 0.5, output(), 32, &[]);
        assert_eq!(half.card_style(&half.cards[0], 1.0).radius, 0.0);
    }

    /// The picker's card is rounded (21.6 px drawn) over the shadow's
    /// square corner, so the shadow has to reach under the card's curve:
    /// no gap and no fringe. Measured on the diagonal from each corner
    /// pixel of the card inward in GNOME 51.2's
    /// `overview-app-grid-show-0000.png`, the pixels its curve leaves.
    #[test]
    fn the_shadow_fills_the_picker_cards_rounded_corners_as_gnome_51() {
        let template = card_shadow_template(1.0);
        let (size, margin) = (template.size, template.margin);
        let above = [35, 35, 34, 34, 33, 33];
        let below = [33, 33, 33, 32, 32, 32];
        for (k, (above, below)) in (0..).zip(above.into_iter().zip(below)) {
            let (near, far) = (margin + k, size - margin - 1 - k);
            for (x, y, gnome) in [
                (near, near, above),
                (far, near, above),
                (near, far, below),
                (far, far, below),
            ] {
                let alpha = template.pixels[((y * size + x) * 4 + 3) as usize];
                let level = (38.0 * (1.0 - f64::from(alpha) / 255.0)).round() as i32;
                assert!(
                    (level - gnome).abs() <= 2,
                    "{k} px in at {x},{y}: drawn {level}, GNOME {gnome}"
                );
            }
        }
    }

    /// The corner radius measured from the pixels of GNOME 51.2's
    /// `overview-app-grid-{show,hide}-*.png` frames (run 51590356307,
    /// 1280x800, scale 1): a circle fitted to the card's top corners at
    /// `tests/gnome-reference/overview-transitions-reference.json`'s card
    /// rectangle. The two corners agree within 0.5 px; with one rounded
    /// card edge the measurement is good to 0.75 px.
    #[test]
    fn the_app_grid_card_radius_matches_the_gnome_51_capture() {
        // At 0, 50, 100, 150, 200, 250, 300, 400 and 500 ms.
        let show = [21.75, 7.6, 2.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let hide = [0.0, 0.5, 5.0, 12.0, 18.75, 21.75, 21.75, 21.75, 21.75];
        let picker = layout(output(), 32, &[0], 0, &[]);
        let grid = app_grid_layout(output(), 32, &[0], 0, &[]);
        for (name, showing, measured) in [
            ("app-grid-show", true, show),
            ("app-grid-hide", false, hide),
        ] {
            let gnome = transitions_capture(name);
            let mut motion = OverviewMotion::default();
            opened(&mut motion);
            motion.step_scene(0.0, &picker, cues(false, false), None, AWAY);
            let (to, swap) = if showing {
                (&grid, cues(true, false))
            } else {
                motion.step_scene(0.0, &grid, cues(true, false), None, AWAY);
                motion.step_scene(250.0, &grid, cues(true, false), None, AWAY);
                (&picker, cues(false, false))
            };
            motion.step_scene(0.0, to, swap, None, AWAY);
            let times = gnome["t_ms"].as_array().unwrap();
            assert_eq!(times.len(), measured.len());
            let mut at = 0.0;
            for (t, measured) in times.iter().zip(measured) {
                let t = t.as_f64().unwrap();
                motion.step_scene(t - at, to, swap, None, AWAY);
                at = t;
                let scene = motion.scene(to, None, AWAY, output(), 32, &[]);
                let card = scene.cards.iter().find(|c| c.active).unwrap();
                let radius = scene.card_style(card, 1.0).radius;
                assert!(
                    (radius - measured).abs() <= 0.75,
                    "{name} {t} ms: radius {radius}, GNOME {measured}"
                );
            }
        }
    }

    /// GNOME 51.2's `swipe-overview-return-held-{0,1}.png` (run
    /// 51628801683, image 526d2a699eb5498dd165a1b6d662ac103d9b1f2fb1beeb250fa2903febbdc053,
    /// 1280x800, scale 1): a three-finger swipe up from the desktop held at
    /// state 0.2 and 0.4 over a fixture of two workspaces with a window each
    /// and GNOME's trailing empty one. Per frame: the travel in touchpad
    /// units, GNOME's card (x, y, width, height), the radius of circles fitted
    /// to its top corners (the area they cut off the card's corner pixels
    /// gives 5.66 and 10.67 px, the row-by-row fit 5.8 and 10.8; the two top
    /// corners agree within 0.01), and the blue channel's shadow profile over
    /// a background of 38 (see [`assert_shadow_profile`]; the bottom, left,
    /// right and top edges and both top and bottom corners read the same
    /// along their length). The pixels inside the rounded corners that the
    /// card's curve leaves, diagonally from each corner pixel, are 35 (top)
    /// and 33 (bottom), the shadow's own; the bottom-left corner of
    /// frame 0 lies on a lighter wallpaper and is not read.
    #[allow(clippy::type_complexity)]
    const HELD_SWIPE_FRAMES: [(f64, [i32; 4], f64, [&[i32]; 5], &[i32], &[i32]); 2] = [
        (
            60.0,
            [43, 56, 1194, 716],
            5.75,
            [
                &[31, 31, 32, 34, 35, 36, 37],
                &[32, 32, 34, 35, 36, 37, 38],
                &[33, 34, 35, 36, 37, 38],
                &[36, 36, 37, 38, 38],
                &[34, 35, 36, 37, 38],
            ],
            &[35],
            &[33],
        ),
        (
            120.0,
            [86, 80, 1108, 664],
            10.75,
            [
                &[31, 31, 32, 34, 35, 36, 37],
                &[32, 32, 34, 35, 36, 37, 38],
                &[33, 34, 35, 36, 37, 38],
                &[36, 36, 37, 38, 38],
                &[34, 35, 35, 37, 38],
            ],
            &[35, 35, 34],
            &[33, 33, 34],
        ),
    ];

    /// A swipe held between the desktop and the window picker draws the
    /// card as GNOME 51.2 does: its rectangle, the corner radius (the
    /// function of the state `the_app_grid_card_radius_matches_the_gnome_51_capture`
    /// holds on the way to the grid, here at 0.2 and 0.4 of the way up) and
    /// the shadow, which does not follow the card's size. Pixels of Tuna's
    /// are not compared, nor a held swipe between the picker and the app
    /// grid, which `swipe-motion.js` does not hold.
    #[test]
    fn a_held_swipe_draws_the_card_as_the_gnome_51_capture() {
        let windows = [win(1, 0, 320, 182, 640, 420), win(2, 1, 320, 182, 640, 420)];
        let open = layout(output(), 32, &[0, 1], 0, &windows);
        assert_eq!(open.cards.len(), 2, "the strip's three workspaces");
        assert_eq!(open.thumbnails.len(), 3);
        for (travel, rect, radius, profile, inside_above, inside_below) in HELD_SWIPE_FRAMES {
            let mut motion = OverviewMotion::default();
            motion.swipe_begin(0, false);
            motion.swipe_update(10, travel, 300.0);
            let state = travel / 300.0;
            assert!((motion.progress() - state).abs() < 1e-9);
            let scene = motion.scene(&open, None, AWAY, output(), 32, &windows);
            assert_eq!(scene.thumbnails.len(), 3);
            let card = scene.cards.iter().find(|c| c.active).unwrap();
            let name = format!("held at {state}");
            let drawn = [
                card.rect.loc.x,
                card.rect.loc.y,
                card.rect.size.w,
                card.rect.size.h,
            ];
            assert_eq!(drawn, rect, "{name}");
            let style = scene.card_style(card, 1.0);
            assert!(
                (style.radius - radius).abs() <= 0.75,
                "{name}: radius {}, GNOME {radius}",
                style.radius
            );
            assert_eq!(style.corner_radius, 0.0, "{name}");
            assert_shadow_profile(&name, &scene, card, profile);
            // The shadow's square corner fills what the curve leaves.
            let template = card_shadow_template(1.0);
            let (size, margin) = (template.size, template.margin);
            let level = |x: u32, y: u32| {
                let alpha = template.pixels[((y * size + x) * 4 + 3) as usize];
                (38.0 * (1.0 - f64::from(alpha) / 255.0)).round() as i32
            };
            for (k, (above, below)) in (0..).zip(inside_above.iter().zip(inside_below.iter())) {
                let (near, far) = (margin + k, size - margin - 1 - k);
                for (x, y, gnome) in [
                    (near, near, above),
                    (far, near, above),
                    (near, far, below),
                    (far, far, below),
                ] {
                    assert!(
                        (level(x, y) - gnome).abs() <= 2,
                        "{name}: {k} px in at {x},{y}: drawn {}, GNOME {gnome}",
                        level(x, y)
                    );
                }
            }
        }
    }

    /// GNOME 51.2's `app_grid_swipe` (`app-grid-swipe-return`, run
    /// 52026252748, image
    /// f34243522b1fdaea21486b02973f59154b2493f9ccdbe05f5d3064220e82ba74,
    /// 1280x800, scale 1): synthetic three-finger `TOUCHPAD_SWIPE` events
    /// from the settled window picker toward the app grid, held at state
    /// 1.2 (`t=400`, `overview-app-grid-swipe-held-0.png`) and 1.4
    /// (`t=600`, `overview-app-grid-swipe-held-1.png`) and released at
    /// `t=616` back to the window picker. Per hold: sample time (ms),
    /// tracker progress, GNOME's active card `[x, y, w, h]`, corner radius
    /// fitted to the top corners of the held PNG (area-cut / row-by-row:
    /// held-0 TL 10.94/11.06, TR 11.89/11.86; held-1 TL 5.17/5.21, TR
    /// 4.24/4.37), and the shadow profile over a background of 38 (with
    /// the inside-corner pixels left by the curve).
    #[allow(clippy::type_complexity)]
    const HELD_APP_GRID_SWIPE_FRAMES: [(u32, f64, [f64; 4], f64, [&[i32]; 5], &[i32], &[i32]); 2] = [
        (
            400,
            1.2,
            [226.793, 104.8789, 782.4141, 469.6406],
            11.41,
            [
                &[31, 32, 33, 34, 35, 36, 37],
                &[31, 32, 34, 35, 36, 37, 38],
                &[32, 34, 35, 36, 37, 38],
                &[36, 36, 37, 38, 38],
                &[34, 35, 36, 37, 38],
            ],
            &[35, 35, 34],
            &[34, 33, 33],
        ),
        (
            600,
            1.4,
            [277.1875, 101.7188, 639.625, 384.3594],
            4.71,
            [
                &[31, 32, 33, 34, 35, 36, 37],
                &[32, 33, 34, 35, 36, 37, 38],
                &[32, 34, 35, 36, 37, 38],
                &[36, 36, 37, 38, 38],
                &[34, 35, 36, 37, 38],
            ],
            &[35],
            &[34, 33],
        ),
    ];

    /// The release of the same swipe, in the capture from main after
    /// #4053 (run 53102721115, GNOME 51.2, image
    /// 71201c39af68fb8658efe5d9ed0f2105fe280a529285ade7b156c49a06d1b546,
    /// artifact `gnome51-overview-transitions`, not committed). Per sample
    /// of `app_grid_swipe.release`: time since the release (ms), state,
    /// active card `[x, y, w, h]`, and the corner radius fitted to the two
    /// top corners of `overview-app-grid-swipe-release-*.png` (their mean;
    /// the corners differ by at most 1 px).
    const RELEASED_APP_GRID_SWIPE_FRAMES: [(u32, f64, [f64; 4], f64); 9] = [
        (0, 1.4, [277.1875, 101.7188, 639.625, 384.3594], 5.05),
        (50, 1.268, [243.707, 104.0391, 734.5859, 441.1367], 8.8),
        (100, 1.1688, [218.7969, 105.3047, 804.4062, 483.418], 13.5),
        (150, 1.0977, [202.2891, 106.3555, 854.4219, 512.4609], 16.75),
        (200, 1.05, [191.0625, 107.1289, 887.875, 532.3398], 18.75),
        (250, 1.0211, [184.1523, 106.625, 907.6953, 545.0039], 20.1),
        (300, 1.0063, [179.7227, 107.8867, 917.5547, 551.3008], 20.85),
        (350, 1.0008, [178.9766, 107.9844, 922.0469, 553.0391], 21.65),
        (400, 1.0, [179.0078, 108.0, 921.9844, 553.0], 21.6),
    ];

    /// The card's shadow in the same release frames, at the times of
    /// [`RELEASED_APP_GRID_SWIPE_FRAMES`]: the blue channel of
    /// `overview-app-grid-swipe-release-*.png` (run 53102721115, GNOME
    /// 51.2, image
    /// 71201c39af68fb8658efe5d9ed0f2105fe280a529285ade7b156c49a06d1b546)
    /// over a background of 38. Per frame: the profile as
    /// [`assert_shadow_profile`] takes it (the left edge and left corners;
    /// the right ones are within one level), then the pixels the curves
    /// leave inside the top and the bottom corners, as
    /// [`assert_shadow_inside_corners`] takes them (as many as both
    /// corners leave clear of the card). No sample is covered by another
    /// card, the dash, the search entry or an app icon.
    #[allow(clippy::type_complexity)]
    const RELEASED_APP_GRID_SWIPE_SHADOWS: [([&[i32]; 5], &[i32], &[i32]); 9] = [
        // 0 ms
        (
            [
                &[31, 32, 33, 34, 35, 36, 37],
                &[32, 33, 34, 35, 36, 37, 38],
                &[32, 34, 35, 36, 37, 38],
                &[36, 36, 37, 38, 38],
                &[34, 35, 36, 37, 38],
            ],
            &[35],
            &[34],
        ),
        // 50 ms
        (
            [
                &[31, 32, 32, 34, 35, 36, 37],
                &[31, 32, 34, 35, 36, 37, 38],
                &[33, 34, 35, 36, 37, 38],
                &[36, 36, 37, 38, 38],
                &[34, 35, 36, 37, 38],
            ],
            &[35, 35],
            &[33, 33],
        ),
        // 100 ms
        (
            [
                &[31, 31, 32, 34, 35, 36, 37],
                &[31, 32, 34, 35, 36, 37, 38],
                &[33, 34, 35, 36, 37, 38],
                &[36, 36, 37, 38, 38],
                &[34, 35, 35, 37, 38],
            ],
            &[35, 35, 34, 34],
            &[33, 33, 32],
        ),
        // 150 ms
        (
            [
                &[31, 31, 32, 34, 35, 36, 37],
                &[32, 33, 34, 35, 36, 37, 38],
                &[33, 34, 35, 36, 37, 38],
                &[36, 37, 37, 38, 38],
                &[34, 35, 36, 37, 38],
            ],
            &[35, 35, 34, 34, 34],
            &[33, 33, 32, 32],
        ),
        // 200 ms
        (
            [
                &[31, 31, 32, 34, 35, 36, 37],
                &[32, 32, 34, 35, 36, 37, 38],
                &[33, 34, 35, 36, 37, 38],
                &[36, 36, 37, 38, 38],
                &[34, 35, 36, 37, 38],
            ],
            &[35, 35, 34, 34, 33],
            &[33, 33, 32, 32, 32],
        ),
        // 250 ms
        (
            [
                &[31, 32, 33, 34, 35, 36, 37],
                &[32, 33, 34, 35, 36, 37, 38],
                &[32, 34, 35, 36, 37, 38],
                &[36, 36, 37, 38, 38],
                &[34, 35, 36, 37, 38],
            ],
            &[35, 35, 34, 34, 33],
            &[34, 33, 33, 32, 32, 32],
        ),
        // 300 ms
        (
            [
                &[31, 32, 32, 34, 35, 36, 37],
                &[31, 32, 34, 35, 36, 37, 38],
                &[32, 34, 35, 36, 37, 38],
                &[36, 36, 37, 38, 38],
                &[34, 35, 35, 37, 38],
            ],
            &[35, 35, 34, 34, 33, 33],
            &[33, 33, 32, 32, 32, 31],
        ),
        // 350 ms
        (
            [
                &[31, 32, 32, 34, 35, 36, 37],
                &[32, 32, 34, 35, 36, 37, 38],
                &[32, 34, 35, 36, 37, 38],
                &[36, 36, 37, 38, 38],
                &[34, 35, 36, 37, 38],
            ],
            &[35, 35, 34, 34, 33, 33],
            &[33, 33, 32, 32, 32, 32],
        ),
        // 400 ms
        (
            [
                &[31, 32, 32, 34, 35, 36, 37],
                &[32, 32, 34, 35, 36, 37, 38],
                &[32, 34, 35, 36, 37, 38],
                &[36, 36, 37, 38, 38],
                &[34, 35, 36, 37, 38],
            ],
            &[35, 35, 34, 34, 33, 33],
            &[33, 33, 33, 32, 32, 32],
        ),
    ];

    /// Tuna's computed shadow on the diagonals inward from the card's
    /// corner pixels (levels of the blue channel over a background of 38),
    /// within two levels of the pixels GNOME's corner curves leave.
    fn assert_shadow_inside_corners(name: &str, above: &[i32], below: &[i32]) {
        let template = card_shadow_template(1.0);
        let (size, margin) = (template.size, template.margin);
        let level = |x: u32, y: u32| {
            let alpha = template.pixels[((y * size + x) * 4 + 3) as usize];
            (38.0 * (1.0 - f64::from(alpha) / 255.0)).round() as i32
        };
        for (levels, top) in [(above, true), (below, false)] {
            for (k, gnome) in (0..).zip(levels) {
                let (near, far) = (margin + k, size - margin - 1 - k);
                let y = if top { near } else { far };
                for x in [near, far] {
                    assert!(
                        (level(x, y) - gnome).abs() <= 2,
                        "{name}: {k} px in at {x},{y}: drawn {}, GNOME {gnome}",
                        level(x, y)
                    );
                }
            }
        }
    }

    /// A held three-finger swipe from the window picker toward the app
    /// grid (`app-grid-swipe-return`, GNOME 51.2 run 52026252748):
    /// replaying the `BEGIN`/`UPDATE`/`END` events through `TouchpadSwipe`
    /// and `OverviewMotion` matches GNOME's `tracker_progress`, active card
    /// rectangle, corner radius (within 0.75 px), shadow profile (within
    /// two 8-bit levels), and release target/duration (`1.0`, `400 ms`).
    /// Each sampled frame of the release ([`RELEASED_APP_GRID_SWIPE_FRAMES`])
    /// matches in state, card rectangle (0.9 px), corner radius (0.75 px)
    /// and shadow ([`RELEASED_APP_GRID_SWIPE_SHADOWS`], two levels).
    #[test]
    fn an_app_grid_swipe_draws_the_card_and_releases_as_the_gnome_51_capture() {
        use crate::touchpad_swipe::{Step, TouchpadSwipe, TOUCHPAD_BASE_HEIGHT};

        let events = [
            ("BEGIN", 0_u32, 0.0_f64),
            ("UPDATE", 100, -8.0),
            ("UPDATE", 200, -12.0),
            ("UPDATE", 300, -24.0),
            ("UPDATE", 400, -24.0),
            ("UPDATE", 500, -30.0),
            ("UPDATE", 600, -30.0),
            ("END", 616, 0.0),
        ];
        let resting = |motion: &OverviewMotion| {
            motion.resting(0, false, |workspace, app_grid| {
                if app_grid {
                    app_grid_layout(output(), 32, &[0, 1], workspace, &[])
                } else {
                    layout(output(), 32, &[0, 1], workspace, &[])
                }
            })
        };
        let mut swipe = TouchpadSwipe::default();
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        let picker = resting(&motion);
        motion.step_scene(0.0, &picker, cues(false, false), None, AWAY);

        let mut travel = 0.0;
        let mut held_seen = 0usize;
        let mut released = None;
        for (phase, time, dy) in events {
            match phase {
                "BEGIN" => assert!(swipe.begin(3)),
                "UPDATE" => {
                    if let Step::Update {
                        orientation,
                        delta,
                        begin,
                    } = swipe.update(0.0, dy, true, false).unwrap()
                    {
                        assert_eq!(orientation, crate::touchpad_swipe::Orientation::Vertical);
                        if begin {
                            motion.swipe_begin(time, false);
                        }
                        travel += delta;
                        motion.swipe_update(time, travel, TOUCHPAD_BASE_HEIGHT);
                    }
                }
                "END" => {
                    assert_eq!(
                        swipe.end(),
                        Some(Some(crate::touchpad_swipe::Orientation::Vertical))
                    );
                    released = motion.swipe_end(time, false, TOUCHPAD_BASE_HEIGHT, FULL);
                }
                _ => unreachable!(),
            }
            for &(
                hold_t,
                gnome_state,
                gnome_rect,
                gnome_radius,
                profile,
                inside_above,
                inside_below,
            ) in &HELD_APP_GRID_SWIPE_FRAMES
            {
                if hold_t != time {
                    continue;
                }
                held_seen += 1;
                let name = format!("app-grid swipe held at {time} ms");
                assert!(
                    (motion.controls_state(false) - gnome_state).abs() <= 0.001,
                    "{name}: state {}, GNOME {gnome_state}",
                    motion.controls_state(false)
                );
                assert_eq!(motion.progress(), 1.0, "{name}");
                assert!(
                    (motion.app_grid_progress().unwrap() - (gnome_state - 1.0)).abs() <= 0.001,
                    "{name}"
                );
                let base = resting(&motion);
                let scene = motion.scene(&base, None, AWAY, output(), 32, &[]);
                assert!(scene.thumbnails.is_empty(), "{name}");
                let card = scene.cards.iter().find(|c| c.active).unwrap();
                assert_eq!(card.alpha, 1.0, "{name}");
                let drawn = [
                    card.rect.loc.x,
                    card.rect.loc.y,
                    card.rect.size.w,
                    card.rect.size.h,
                ];
                for (ours, theirs) in drawn.into_iter().zip(gnome_rect) {
                    assert!(
                        (f64::from(ours) - theirs).abs() <= 0.9,
                        "{name}: rect {drawn:?}, GNOME {gnome_rect:?}"
                    );
                }
                let style = scene.card_style(card, 1.0);
                assert!(
                    (style.radius - gnome_radius).abs() <= 0.75,
                    "{name}: radius {}, GNOME {gnome_radius}",
                    style.radius
                );
                assert_eq!(style.corner_radius, 0.0, "{name}");
                assert_shadow_profile(&name, &scene, card, profile);
                assert_shadow_inside_corners(&name, inside_above, inside_below);
            }
        }
        assert_eq!(held_seen, HELD_APP_GRID_SWIPE_FRAMES.len());
        let (target, duration) = released.unwrap();
        assert_eq!(target, 1.0);
        assert!((duration - 400.0).abs() <= 1.0, "release ms {duration}");
        let mut at = 0;
        for ((time, gnome_state, gnome_rect, gnome_radius), (profile, above, below)) in
            RELEASED_APP_GRID_SWIPE_FRAMES
                .into_iter()
                .zip(RELEASED_APP_GRID_SWIPE_SHADOWS)
        {
            motion.step_progress(f64::from(time - at), true, FULL);
            at = time;
            let name = format!("app-grid swipe released, {time} ms");
            let state = motion.controls_state(false);
            assert!(
                (state - gnome_state).abs() <= 0.001,
                "{name}: state {state}, GNOME {gnome_state}"
            );
            let base = resting(&motion);
            let scene = motion.scene(&base, None, AWAY, output(), 32, &[]);
            let card = scene.cards.iter().find(|c| c.active).unwrap();
            let drawn = [
                card.rect.loc.x,
                card.rect.loc.y,
                card.rect.size.w,
                card.rect.size.h,
            ];
            let radius = scene.card_style(card, 1.0).radius;
            for (ours, theirs) in drawn.into_iter().zip(gnome_rect) {
                assert!(
                    (f64::from(ours) - theirs).abs() <= 0.9,
                    "{name}: rect {drawn:?}, GNOME {gnome_rect:?}"
                );
            }
            assert!(
                (radius - gnome_radius).abs() <= 0.75,
                "{name}: radius {radius}, GNOME {gnome_radius}"
            );
            assert_shadow_profile(&name, &scene, card, profile);
            assert_shadow_inside_corners(&name, above, below);
        }
        motion.step_progress(duration - f64::from(at), true, FULL);
        assert_eq!(motion.controls_state(false), 1.0);
        let settled = resting(&motion);
        let scene = motion.scene(&settled, None, AWAY, output(), 32, &[]);
        let card = scene.cards.iter().find(|c| c.active).unwrap();
        let drawn = [
            card.rect.loc.x,
            card.rect.loc.y,
            card.rect.size.w,
            card.rect.size.h,
        ];
        assert_eq!(drawn, [179, 108, 922, 553]);
    }

    /// GNOME 51's `direction` of
    /// `tests/gnome-reference/overview-transitions.js`.
    fn transitions_capture(direction: &str) -> serde_json::Value {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/gnome-reference/overview-transitions-reference.json"
        ))
        .unwrap();
        assert_eq!(reference["gnome"]["monitor"], "1280x800");
        reference["directions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["name"] == direction)
            .unwrap()
            .clone()
    }

    /// The window picker and app grid swap, both ways. Compared at every
    /// sampled time: the duration, delay, easing, controls state and the
    /// active workspace card. Not compared, as the compositor does not
    /// draw it: the app display's slide from the output's bottom edge,
    /// which is the GTK shell's (docs/parity/P-AN-07.md records it open).
    /// GNOME's thumbnails box fades while invisible, so nothing is drawn.
    #[test]
    fn the_app_grid_swap_matches_the_gnome_51_capture() {
        let picker = layout(output(), 32, &[0], 0, &[]);
        let grid = app_grid_layout(output(), 32, &[0], 0, &[]);
        for (name, showing) in [("app-grid-show", true), ("app-grid-hide", false)] {
            let gnome = transitions_capture(name);
            let number = |v: &serde_json::Value| v.as_f64().unwrap();
            let mut motion = OverviewMotion::default();
            opened(&mut motion);
            motion.step_scene(0.0, &picker, cues(false, false), None, AWAY);
            let (to, swap) = if showing {
                (&grid, cues(true, false))
            } else {
                motion.step_scene(0.0, &grid, cues(true, false), None, AWAY);
                motion.step_scene(250.0, &grid, cues(true, false), None, AWAY);
                (&picker, cues(false, false))
            };
            motion.step_scene(0.0, to, swap, None, AWAY);
            let ours = motion.diagnostics()["morph"].clone();
            let transition = &gnome["transitions"][0];
            assert_eq!(number(&transition["delay_ms"]), 0.0);
            assert_eq!(ours["duration_ms"], number(&transition["duration_ms"]));
            assert_eq!(
                ours["curve"].as_str().unwrap(),
                transition["mode"]
                    .as_str()
                    .unwrap()
                    .to_lowercase()
                    .replace('_', "-")
            );
            let mut at = 0.0;
            for (i, t) in gnome["t_ms"].as_array().unwrap().iter().enumerate() {
                let t = number(t);
                motion.step_scene(t - at, to, swap, None, AWAY);
                at = t;
                let eased = ease_out_sine(t / SIDE_CONTROLS_MS);
                let state = if showing { 1.0 + eased } else { 2.0 - eased };
                // GNOME's samples are rounded to 4 decimals.
                assert!((state - number(&gnome["state"][i])).abs() <= 1e-3);
                let scene = motion.scene(to, None, AWAY, output(), 32, &[]);
                let card = scene.cards.iter().find(|c| c.active).unwrap();
                assert_eq!(f64::from(card.alpha) * 255.0, 255.0);
                assert!(scene.thumbnails.is_empty());
                assert_eq!(gnome["thumbnails"]["visible"][i], false);
                let drawn = [
                    card.rect.loc.x,
                    card.rect.loc.y,
                    card.rect.size.w,
                    card.rect.size.h,
                ];
                let rect = gnome["card"]["rect"][i].as_array().unwrap();
                for (ours, gnome) in drawn.into_iter().zip(rect) {
                    // One rounding here: 0.86 px at worst, where
                    // GNOME's float noise floors the card's top a pixel
                    // apart between frames (docs/parity/P-AN-07.md).
                    assert!(
                        (f64::from(ours) - number(gnome)).abs() <= 0.9,
                        "{name} {t} ms: {drawn:?}, GNOME {rect:?}"
                    );
                }
            }
        }
    }

    /// The window previews on the active card during the picker/app-grid
    /// swap, on GNOME 51.2: directions `app-grid-show-windows` and
    /// `app-grid-hide-windows` of `gnome-reference-capture.yml` run
    /// 51927462332 (1280x800, a 640x360 window at 40,80 and a 360x560 one
    /// at 540,80; opacity 255 throughout). Rectangles and opacity are
    /// compared at every sampled time; pixels are not.
    ///
    /// Positions are within GNOME's whole-pixel floor of the box, sizes
    /// within a whole pixel.
    #[test]
    fn the_app_grid_swap_previews_match_the_gnome_51_capture() {
        const T_MS: [f64; 9] = [0.0, 50.0, 100.0, 150.0, 200.0, 250.0, 300.0, 400.0, 500.0];
        type Samples = [[f64; 4]; 9];
        const GRID: [[f64; 4]; 2] = [[442.0, 109.1992, 96.0, 54.0], [517.0, 109.1992, 54.0, 84.0]];
        const PICKER: [[f64; 4]; 2] = [[163.0, 213.0, 608.0, 342.0], [807.0, 141.0, 313.0, 487.0]];
        const SHOW: [Samples; 2] = [
            [
                PICKER[0],
                [255.8242, 153.0586, 408.0, 230.0],
                [335.2305, 126.1055, 266.0, 149.0],
                [393.207, 113.707, 171.0, 96.0],
                [429.1719, 110.3867, 115.0, 65.0],
                GRID[0],
                GRID[0],
                GRID[0],
                GRID[0],
            ],
            [
                PICKER[1],
                [638.0352, 128.2305, 218.0, 339.0],
                [559.8984, 119.9883, 146.0, 228.0],
                [529.3711, 112.8672, 96.0, 149.0],
                [519.1875, 110.3516, 65.0, 101.0],
                GRID[1],
                GRID[1],
                GRID[1],
                GRID[1],
            ],
        ];
        const HIDE: [Samples; 2] = [
            [
                GRID[0],
                [362.1562, 119.8867, 220.0, 124.0],
                [286.1914, 140.5977, 352.0, 198.0],
                [220.8008, 171.8477, 481.0, 270.0],
                [174.7578, 199.0039, 579.0, 326.0],
                PICKER[0],
                PICKER[0],
                PICKER[0],
                PICKER[0],
            ],
            [
                GRID[1],
                [542.3477, 117.0234, 122.0, 190.0],
                [602.4219, 124.707, 190.0, 296.0],
                [691.4258, 133.2305, 252.0, 392.0],
                [772.7344, 137.4961, 296.0, 461.0],
                PICKER[1],
                PICKER[1],
                PICKER[1],
                PICKER[1],
            ],
        ];
        let windows = [win(1, 0, 40, 80, 640, 360), win(2, 0, 540, 80, 360, 560)];
        let picker = layout(output(), 32, &[0], 0, &windows);
        let grid = app_grid_layout(output(), 32, &[0], 0, &windows);
        let mut wrong = Vec::new();
        for (window, gnome) in PICKER.iter().enumerate() {
            let id = window as u64 + 1;
            let r = picker.previews.iter().find(|p| p.id == id).unwrap().exact;
            let drawn = [r.loc.x, r.loc.y, r.size.w, r.size.h];
            if drawn
                .into_iter()
                .zip(gnome)
                .zip([1.01, 1.01, 1.0, 1.0])
                .any(|((a, b), tolerance)| (a - b).abs() > tolerance)
            {
                wrong.push(format!(
                    "picker rest window {id}: {drawn:?}, GNOME {gnome:?}"
                ));
            }
        }
        for (name, showing, gnome) in [("show", true, SHOW), ("hide", false, HIDE)] {
            let mut motion = OverviewMotion::default();
            opened(&mut motion);
            motion.step_scene(0.0, &picker, cues(false, false), None, AWAY);
            let (to, swap) = if showing {
                (&grid, cues(true, false))
            } else {
                motion.step_scene(0.0, &grid, cues(true, false), None, AWAY);
                motion.step_scene(250.0, &grid, cues(true, false), None, AWAY);
                (&picker, cues(false, false))
            };
            motion.step_scene(0.0, to, swap, None, AWAY);
            let mut at = 0.0;
            for (i, t) in T_MS.into_iter().enumerate() {
                motion.step_scene(t - at, to, swap, None, AWAY);
                at = t;
                let scene = motion.scene(to, None, AWAY, output(), 32, &[]);
                for (window, samples) in gnome.iter().enumerate() {
                    let id = window as u64 + 1;
                    let preview = scene.previews.iter().rfind(|p| p.id == id).unwrap();
                    assert_eq!(f64::from(preview.alpha) * 255.0, 255.0);
                    let r = preview.exact;
                    let drawn = [r.loc.x, r.loc.y, r.size.w, r.size.h];
                    let off = drawn
                        .into_iter()
                        .zip(samples[i])
                        .zip([1.01, 1.01, 1.0, 1.0])
                        .any(|((a, b), tolerance)| (a - b).abs() > tolerance);
                    // Nothing of the window is cut away.
                    let cut = preview.clip.is_some_and(|c| !c.to_f64().contains_rect(r));
                    if off || cut {
                        wrong.push(format!(
                            "{name} {t} ms window {id}: {drawn:?}, GNOME {:?}, clip {:?}",
                            samples[i], preview.clip
                        ));
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// Window 1 (640x360) and window 2 (360x560) on workspace 0, laid out
    /// in the window picker and the app grid.
    fn swap_rests(windows: &[OverviewWindow]) -> (OverviewLayout, OverviewLayout) {
        (
            layout(output(), 32, &[0], 0, windows),
            app_grid_layout(output(), 32, &[0], 0, windows),
        )
    }

    fn two_windows() -> [OverviewWindow; 2] {
        [win(1, 0, 40, 80, 640, 360), win(2, 0, 540, 80, 360, 560)]
    }

    /// A point on window 1's preview in the window picker.
    const ON_WINDOW_1: Point<f64, Logical> = Point::new(400.0, 380.0);

    fn drawn_preview(
        motion: &OverviewMotion,
        base: &OverviewLayout,
        drag: Option<(u64, Point<f64, Logical>)>,
        pointer: Point<f64, Logical>,
        id: u64,
    ) -> Rectangle<f64, Logical> {
        let scene = motion.scene(base, drag, pointer, output(), 32, &[]);
        scene.previews.iter().rfind(|p| p.id == id).unwrap().exact
    }

    fn assert_no_jump(a: Rectangle<f64, Logical>, b: Rectangle<f64, Logical>, what: &str) {
        let off = [
            a.loc.x - b.loc.x,
            a.loc.y - b.loc.y,
            a.size.w - b.size.w,
            a.size.h - b.size.h,
        ];
        assert!(off.iter().all(|d| d.abs() <= 1.5), "{what}: {a:?} to {b:?}");
    }

    /// An overview resting in the app grid, or in the picker.
    fn resting_in(
        base: &OverviewLayout,
        grid: bool,
        pointer: Point<f64, Logical>,
    ) -> OverviewMotion {
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, base, cues(grid, false), None, pointer);
        motion.step_scene(HOVER_MS, base, cues(grid, false), None, pointer);
        motion
    }

    #[test]
    fn a_drag_during_the_app_grid_swap_leaves_the_other_previews_alone() {
        let (picker, grid) = swap_rests(&two_windows());
        let drag = Some((1, ON_WINDOW_1));
        // Out of the grid, the drag starting part way.
        let mut plain = resting_in(&grid, true, AWAY);
        let mut dragged = plain.clone();
        for (at, dt) in [0.0, 125.0, 50.0, 74.99, 0.01].into_iter().enumerate() {
            let held = drag.filter(|_| at > 0);
            plain.step_scene(dt, &picker, cues(false, false), None, AWAY);
            dragged.step_scene(dt, &picker, cues(false, false), held, ON_WINDOW_1);
            assert_no_jump(
                drawn_preview(&plain, &picker, None, AWAY, 2),
                drawn_preview(&dragged, &picker, held, ON_WINDOW_1, 2),
                &format!("to the picker, frame {at}"),
            );
        }
        // Into the grid with a preview already held.
        let mut plain = resting_in(&picker, false, AWAY);
        let mut dragged = plain.clone();
        dragged.step_scene(250.0, &picker, cues(false, false), drag, ON_WINDOW_1);
        for (at, dt) in [0.0, 125.0, 124.99, 0.01].into_iter().enumerate() {
            plain.step_scene(dt, &grid, cues(true, false), None, AWAY);
            dragged.step_scene(dt, &grid, cues(true, false), drag, ON_WINDOW_1);
            assert_no_jump(
                drawn_preview(&plain, &grid, None, AWAY, 2),
                drawn_preview(&dragged, &grid, drag, ON_WINDOW_1, 2),
                &format!("to the grid, frame {at}"),
            );
        }
    }

    #[test]
    fn a_drag_starting_during_the_app_grid_swap_picks_the_preview_up_where_it_is() {
        let (picker, grid) = swap_rests(&two_windows());
        let mut motion = resting_in(&grid, true, AWAY);
        motion.step_scene(0.0, &picker, cues(false, false), None, AWAY);
        motion.step_scene(125.0, &picker, cues(false, false), None, AWAY);
        let last = drawn_preview(&motion, &picker, None, AWAY, 1);
        let drag = Some((1, ON_WINDOW_1));
        motion.step_scene(0.0, &picker, cues(false, false), drag, ON_WINDOW_1);
        assert_no_jump(
            last,
            drawn_preview(&motion, &picker, drag, ON_WINDOW_1, 1),
            "picked up",
        );
    }

    #[test]
    fn a_hovered_preview_keeps_its_growth_through_the_app_grid_swap() {
        let (picker, grid) = swap_rests(&two_windows());
        let at = ON_WINDOW_1;
        // Into the picker, the pointer resting where window 1 lands.
        let mut motion = resting_in(&grid, true, at);
        motion.step_scene(0.0, &picker, cues(false, false), None, at);
        motion.step_scene(249.99, &picker, cues(false, false), None, at);
        let last = drawn_preview(&motion, &picker, None, at, 1);
        motion.step_scene(0.01, &picker, cues(false, false), None, at);
        let rest = drawn_preview(&motion, &picker, None, at, 1);
        assert!(rest.size.w > 615.0, "hovered: {rest:?}");
        assert_no_jump(last, rest, "arriving in the picker");
        // And out of it.
        motion.step_scene(0.0, &grid, cues(true, false), None, at);
        assert_no_jump(
            rest,
            drawn_preview(&motion, &grid, None, at, 1),
            "leaving the picker",
        );
    }

    #[test]
    fn the_app_grid_swap_starts_from_an_unfinished_morph() {
        let windows = two_windows();
        let (alone, _) = swap_rests(&windows[1..]);
        let (picker, grid) = swap_rests(&windows);
        let mut motion = resting_in(&alone, false, AWAY);
        // Window 1 opens; the grid is asked for before window 2 has moved
        // over.
        motion.step_scene(0.0, &picker, cues(false, false), None, AWAY);
        motion.step_scene(100.0, &picker, cues(false, false), None, AWAY);
        let last = drawn_preview(&motion, &picker, None, AWAY, 2);
        motion.step_scene(0.0, &grid, cues(true, false), None, AWAY);
        assert_no_jump(
            last,
            drawn_preview(&motion, &grid, None, AWAY, 2),
            "first frame",
        );
    }

    /// A window that opened `step` ms ago is still scaling in, from almost
    /// nothing, when the swap starts.
    #[test]
    fn a_window_still_scaling_in_keeps_a_real_size_through_the_app_grid_swap() {
        let pairs = [
            two_windows(),
            [win(1, 0, 40, 80, 300, 200), win(2, 0, 90, 60, 1100, 700)],
        ];
        for windows in pairs {
            let (alone_picker, alone_grid) = swap_rests(&windows[1..]);
            let (picker, grid) = swap_rests(&windows);
            for (to_grid, slowdown_milli, step) in [true, false]
                .into_iter()
                .flat_map(|to_grid| [1000, 5000].map(|s| (to_grid, s)))
                .flat_map(|(to_grid, s)| [0.0, 1.0, 4.17, 6.94, 16.67].map(|t| (to_grid, s, t)))
            {
                let what = format!(
                    "{:?}, to grid {to_grid}, slow-down {slowdown_milli}, step {step}",
                    windows[0].geometry.size
                );
                let motion_policy = MotionPolicy {
                    slowdown_milli,
                    ..FULL
                };
                let cue = |app_grid| OverviewCues {
                    motion: motion_policy,
                    ..cues(app_grid, false)
                };
                let (alone, opened_in, to) = if to_grid {
                    (&alone_picker, &picker, &grid)
                } else {
                    (&alone_grid, &grid, &picker)
                };
                let mut motion = resting_in(alone, !to_grid, AWAY);
                motion.step_scene(0.0, opened_in, cue(!to_grid), None, AWAY);
                motion.step_scene(step, opened_in, cue(!to_grid), None, AWAY);
                let drawn = |motion: &OverviewMotion, base: &OverviewLayout, id| {
                    let scene = motion.scene(base, None, AWAY, output(), 32, &[]);
                    *scene.previews.iter().rfind(|p| p.id == id).unwrap()
                };
                let before = [1, 2].map(|id| drawn(&motion, opened_in, id));
                motion.step_scene(0.0, to, cue(to_grid), None, AWAY);
                for (before, id) in before.into_iter().zip([1, 2]) {
                    let first = drawn(&motion, to, id);
                    assert_no_jump(before.exact, first.exact, &what);
                    assert!((first.scale - before.scale).abs() <= 0.01, "{what}");
                }
                for frame in 0..=260 {
                    let dt = f64::from(slowdown_milli) / 1000.0;
                    motion.step_scene(dt, to, cue(to_grid), None, AWAY);
                    for id in [1, 2] {
                        let preview = drawn(&motion, to, id);
                        let size = preview.exact.size;
                        assert!(
                            size.w > 0.0 && size.h > 0.0 && preview.scale > 0.0,
                            "{what}, frame {frame}, window {id}: {size:?} {}",
                            preview.scale
                        );
                        assert!(preview.scale.is_finite(), "{what}");
                    }
                }
                for (window, id) in windows.iter().zip([1, 2]) {
                    let (end, rest) = (drawn(&motion, to, id), to.previews.iter());
                    let rest = rest.rev().find(|p| p.id == window.id).unwrap();
                    assert_no_jump(end.exact, rest.exact, &what);
                }
            }
        }
    }

    /// Window 1 hangs 320 px off the screen's left edge, so GNOME's path
    /// takes it outside the workspace box part way.
    fn hanging_off() -> [OverviewWindow; 2] {
        [
            win(1, 0, -320, 100, 640, 400),
            win(2, 0, 700, 200, 400, 300),
        ]
    }

    /// What of window `id`'s preview is drawn.
    fn visible(scene: &OverviewLayout, id: u64) -> Rectangle<f64, Logical> {
        let preview = scene.previews.iter().rfind(|p| p.id == id).unwrap();
        match preview.clip {
            Some(clip) => preview
                .exact
                .intersection(clip.to_f64())
                .unwrap_or_default(),
            None => preview.exact,
        }
    }

    fn shown_scene(motion: &OverviewMotion, base: &OverviewLayout) -> OverviewLayout {
        motion.scene(base, None, AWAY, output(), 32, &[])
    }

    #[test]
    fn a_window_off_the_screen_is_cut_by_the_workspace_box_through_the_app_grid_swap() {
        let (picker, grid) = swap_rests(&hanging_off());
        for to_grid in [true, false] {
            let (from, to) = if to_grid {
                (&picker, &grid)
            } else {
                (&grid, &picker)
            };
            let mut motion = resting_in(from, !to_grid, AWAY);
            let rest = shown_scene(&motion, from);
            motion.step_scene(0.0, to, cues(to_grid, false), None, AWAY);
            let first = shown_scene(&motion, to);
            for id in [1, 2] {
                assert_no_jump(visible(&rest, id), visible(&first, id), "leaving a rest");
            }
            let mut last = first;
            for ms in 1..250 {
                motion.step_scene(1.0, to, cues(to_grid, false), None, AWAY);
                last = shown_scene(&motion, to);
                let eased = ease_out_sine(f64::from(ms) / SIDE_CONTROLS_MS);
                let q = if to_grid { eased } else { 1.0 - eased };
                // The workspace box: the card with its margin back, and
                // the room for the icon below.
                let card = last.cards.iter().find(|c| c.active).unwrap().rect.to_f64();
                let margin = BACKGROUND_MARGIN * (1.0 - q) * (1.0 - q);
                let side = margin * card.size.w / card.size.h;
                let room = ICON_OVERHANG * (1.0 - q);
                let bounds = Rectangle::<f64, Logical>::new(
                    (card.loc.x - side - 2.0, card.loc.y - margin - 2.0).into(),
                    (
                        card.size.w + 2.0 * side + 4.0,
                        card.size.h + 2.0 * margin + room + 4.0,
                    )
                        .into(),
                );
                for id in [1, 2] {
                    let part = visible(&last, id);
                    assert!(
                        bounds.contains_rect(part),
                        "to grid {to_grid}, {ms} ms, window {id}: {part:?} outside {bounds:?}"
                    );
                }
            }
            motion.step_scene(1.0, to, cues(to_grid, false), None, AWAY);
            let settled = shown_scene(&motion, to);
            for id in [1, 2] {
                assert_no_jump(visible(&last, id), visible(&settled, id), "arriving");
            }
        }
    }

    /// The swap to the picker turned back part way, or replaced by a
    /// window closing: what was cut does not appear at once.
    #[test]
    fn an_interrupted_app_grid_swap_keeps_what_it_cut_hidden_at_first() {
        let windows = hanging_off();
        let (picker, grid) = swap_rests(&windows);
        let (without, _) = swap_rests(&windows[..1]);
        for (base, app_grid) in [(&grid, true), (&without, false)] {
            let mut motion = resting_in(&grid, true, AWAY);
            motion.step_scene(0.0, &picker, cues(false, false), None, AWAY);
            motion.step_scene(100.0, &picker, cues(false, false), None, AWAY);
            let last = shown_scene(&motion, &picker);
            let cut = last.previews.iter().rfind(|p| p.id == 1).unwrap().exact;
            assert!(visible(&last, 1).size.w < cut.size.w, "nothing cut");
            motion.step_scene(0.0, base, cues(app_grid, false), None, AWAY);
            assert_no_jump(
                visible(&last, 1),
                visible(&shown_scene(&motion, base), 1),
                &format!("turned to app grid {app_grid}"),
            );
        }
    }

    /// Closing the overview during the swap to the picker: the windows fly
    /// back to the desktop whole.
    #[test]
    fn closing_during_the_app_grid_swap_returns_whole_windows_to_the_desktop() {
        let windows = two_windows();
        let (picker, grid) = swap_rests(&windows);
        let mut motion = resting_in(&grid, true, AWAY);
        motion.step_scene(0.0, &picker, cues(false, false), None, AWAY);
        motion.step_scene(100.0, &picker, cues(false, false), None, AWAY);
        let scene = shown_scene(&motion, &picker);
        for step in 0..=10 {
            let p = f64::from(step) / 10.0;
            let frame = transition(&scene, p, output(), 32, &windows);
            for id in [1, 2] {
                let exact = frame.previews.iter().rfind(|v| v.id == id).unwrap().exact;
                assert_no_jump(exact, visible(&frame, id), &format!("{p} open"));
            }
        }
    }

    /// GNOME takes a dragged preview out of the workspace, so its box never
    /// cuts it.
    #[test]
    fn a_dragged_preview_is_not_clipped_during_the_app_grid_swap() {
        let (picker, grid) = swap_rests(&hanging_off());
        let grab = Point::new(300.0, 380.0);
        let drag = Some((1, grab));
        let mut motion = resting_in(&grid, true, AWAY);
        motion.step_scene(0.0, &picker, cues(false, false), drag, grab);
        for _ in 0..24 {
            motion.step_scene(10.0, &picker, cues(false, false), drag, grab);
            let scene = motion.scene(&picker, drag, grab, output(), 32, &[]);
            let held = scene.previews.iter().rfind(|p| p.id == 1).unwrap();
            assert_eq!(held.clip, None);
        }
    }

    #[test]
    fn a_window_closing_on_the_way_to_the_grid_does_not_move_the_others() {
        let windows = two_windows();
        let (picker, grid) = swap_rests(&windows);
        let (_, without) = swap_rests(&windows[1..]);
        let mut motion = resting_in(&picker, false, AWAY);
        motion.step_scene(0.0, &grid, cues(true, false), None, AWAY);
        motion.step_scene(100.0, &grid, cues(true, false), None, AWAY);
        let last = drawn_preview(&motion, &grid, None, AWAY, 2);
        motion.step_scene(0.0, &without, cues(true, false), None, AWAY);
        assert_no_jump(
            last,
            drawn_preview(&motion, &without, None, AWAY, 2),
            "window 1 closing",
        );
    }

    /// Part way between the picker and the grid, a neighbouring card's
    /// window keeps its place on the card, either direction, right to left
    /// too.
    #[test]
    fn app_grid_swap_carries_clipped_windows_with_their_cards() {
        let windows = [win(1, 1, 320, 182, 640, 420)];
        for rtl in [false, true] {
            let arrangement = Arrangement {
                rtl,
                ..Default::default()
            };
            let picker = layout_directed(output(), 32, &[0, 1], 0, &windows, true, arrangement);
            let grid = app_grid_layout_directed(output(), 32, &[0, 1], 0, &windows, true, rtl);
            // Where the window sits on its card, in the card's widths.
            let placed = |scene: &OverviewLayout| {
                let card = scene.cards.iter().find(|c| c.workspace == 1).unwrap().rect;
                let preview = scene
                    .previews
                    .iter()
                    .find(|p| p.id == 1 && !in_thumbnail(scene, p))
                    .unwrap();
                assert_eq!(preview.clip, Some(card), "rtl {rtl}");
                let at = preview.exact.loc - card.loc.to_f64();
                (
                    at.x / f64::from(card.size.w),
                    at.y / f64::from(card.size.w),
                    preview.exact.size.w / f64::from(card.size.w),
                )
            };
            for (from, to) in [(&picker, &grid), (&grid, &picker)] {
                for p in [0.25, 0.5, 0.75] {
                    let mut scene = blend(from, to, p);
                    // From its picker slot to its place in the grid, and
                    // wherever that is on the card, shaping keeps it there.
                    let rest = placed(&scene);
                    shape_app_grid(&mut scene, from, to, p);
                    let got = placed(&scene);
                    for (got, rest) in [(got.0, rest.0), (got.1, rest.1), (got.2, rest.2)] {
                        assert!((got - rest).abs() <= 0.01, "rtl {rtl} {p}: {got} {rest}");
                    }
                }
            }
        }
    }

    /// Search fading the workspaces out and back. Compared at every
    /// sampled time: the duration, delay, easing, the card's rectangle and
    /// its paint opacity (the workspaces fade under two fading parents).
    /// Not compared, as the GTK shell draws them: the search results' and
    /// app grid's own fades (`crates/shell-gtk/src/search_fade.rs`).
    #[test]
    fn search_fades_match_the_gnome_51_capture() {
        let base = layout(output(), 32, &[0], 0, &[]);
        for (name, searching) in [("search-show", true), ("search-clear", false)] {
            let gnome = transitions_capture(name);
            let number = |v: &serde_json::Value| v.as_f64().unwrap();
            for transition in gnome["transitions"].as_array().unwrap() {
                assert_eq!(number(&transition["duration_ms"]), SIDE_CONTROLS_MS);
                assert_eq!(number(&transition["delay_ms"]), 0.0);
                assert_eq!(transition["mode"], "EASE_OUT_QUAD");
            }
            let mut motion = OverviewMotion::default();
            opened(&mut motion);
            motion.step_scene(0.0, &base, cues(false, !searching), None, AWAY);
            motion.step_scene(250.0, &base, cues(false, !searching), None, AWAY);
            motion.step_scene(0.0, &base, cues(false, searching), None, AWAY);
            let mut at = 0.0;
            for (i, t) in gnome["t_ms"].as_array().unwrap().iter().enumerate() {
                let t = number(t);
                motion.step_scene(t - at, &base, cues(false, searching), None, AWAY);
                at = t;
                let scene = motion.scene(&base, None, AWAY, output(), 32, &[]);
                let card = scene.cards.iter().find(|c| c.active).unwrap();
                // GNOME truncates each of the two parents' opacity, and
                // their product, to a byte.
                let parent = (f64::from(card.alpha).sqrt() * 255.0).floor();
                let painted = (parent * parent / 255.0).floor();
                assert!(
                    (painted - number(&gnome["card"]["paint_opacity"][i])).abs() <= 1.0,
                    "{name} {t} ms: {painted}, GNOME {}",
                    gnome["card"]["paint_opacity"]
                );
                let drawn = [
                    card.rect.loc.x,
                    card.rect.loc.y,
                    card.rect.size.w,
                    card.rect.size.h,
                ];
                let rect = gnome["card"]["rect"][i].as_array().unwrap();
                for (ours, gnome) in drawn.into_iter().zip(rect) {
                    // The settled picker card, in whole pixels.
                    assert!(
                        (f64::from(ours) - number(gnome)).abs() <= 1.0,
                        "{name} {t} ms: {drawn:?}, GNOME {rect:?}"
                    );
                }
                // The radius does not change as the card fades: a circle
                // fitted to the top corners of GNOME's frames is 21.75 px
                // wherever the card still stands 27 levels off the
                // background (to 100 ms of the fade out, from 50 ms of
                // the fade in), good to 0.75 px. Fainter frames do not
                // tell.
                assert!((scene.card_style(card, 1.0).radius - 21.75).abs() <= 0.75);
            }
        }
    }

    #[test]
    fn neighbouring_cards_carry_their_windows_through_the_transition() {
        // Every neighbour comes from its own workspace pitch, whichever
        // side or axis it is on, with its windows in place on it.
        let windows = [
            win(1, 0, 320, 182, 640, 420),
            win(2, 2, 320, 182, 640, 420),
            // A strip column past the right screen edge.
            win(3, 2, 1400, 182, 640, 420),
        ];
        for mode in [
            crate::windows::SessionMode::Gnome,
            crate::windows::SessionMode::Scroll,
        ] {
            let open = layout_directed(
                output(),
                32,
                &[0, 1, 2],
                1,
                &windows,
                true,
                Arrangement::of(mode, false),
            );
            let start = transition(&open, 1e-9, output(), 32, &windows);
            let active = start.cards.iter().find(|c| c.active).unwrap().rect;
            for (window, workspace, side, at) in
                [(1, 0, -1, 320.0), (2, 2, 1, 320.0), (3, 2, 1, 1400.0)]
            {
                let card = start
                    .cards
                    .iter()
                    .find(|c| c.workspace == workspace)
                    .unwrap();
                assert_eq!((card.rect.size.w, card.rect.size.h), (1203, 722));
                let (from, to) = (center(active), center(card.rect));
                let expected = match open.axis {
                    WorkspaceAxis::Row => (side * (1280 + WORKSPACE_SPACING), 0),
                    WorkspaceAxis::Column => (0, side * (768 + WORKSPACE_SPACING)),
                };
                assert!(
                    (to.x - from.x - f64::from(expected.0)).abs() <= 1.0
                        && (to.y - from.y - f64::from(expected.1)).abs() <= 1.0,
                    "{mode:?} {side}: {from:?} to {to:?}"
                );
                let preview = start
                    .previews
                    .iter()
                    .find(|p| p.id == window && p.clip == Some(card.rect))
                    .unwrap();
                assert_eq!(preview.alpha, 1.0);
                assert!((preview.scale - INACTIVE_SCALE).abs() < 0.002);
                let x = f64::from(card.rect.loc.x) + at * INACTIVE_SCALE;
                let y = f64::from(card.rect.loc.y) + 150.0 * INACTIVE_SCALE;
                assert!((preview.exact.loc.x - x).abs() < 1.5, "{preview:?}");
                assert!((preview.exact.loc.y - y).abs() < 1.0, "{preview:?}");
                assert!((preview.exact.size.w - 640.0 * INACTIVE_SCALE).abs() < 1.5);
            }
        }
    }

    #[test]
    fn a_neighbouring_cards_window_is_spread_in_a_picker_slot() {
        let windows = [win(1, 0, 320, 182, 640, 420), win(2, 1, 100, 50, 500, 350)];
        let open = layout(output(), 32, &[0, 1], 0, &windows);
        let card = |l: &OverviewLayout, w| *l.cards.iter().find(|c| c.workspace == w).unwrap();
        let of = |l: &OverviewLayout, id| *l.previews.iter().rfind(|p| p.id == id).unwrap();
        let near = |a: Rectangle<f64, Logical>, b: Rectangle<f64, Logical>, what: &str| {
            let off = (a.loc.x - b.loc.x).abs().max((a.loc.y - b.loc.y).abs());
            let off = off.max((a.size.w - b.size.w).abs());
            assert!(
                off.max((a.size.h - b.size.h).abs()) <= 1.5,
                "{what}: {a:?} {b:?}"
            );
        };
        // One window: centred on its card at GNOME's cap, then at 0.94.
        let (neighbour, rest) = (card(&open, 1).rect.to_f64(), of(&open, 2));
        let size = Size::<f64, Logical>::from((500.0, 350.0)).upscale(0.95 * INACTIVE_SCALE);
        let centred = neighbour.loc + (neighbour.size.to_point() - size.to_point()).downscale(2.0);
        near(rest.exact, Rectangle::new(centred, size), "at rest");
        assert!(!rest.active && rest.clip == Some(card(&open, 1).rect));

        // The open and close transition glides it from its desktop place.
        let closed = transition(&open, 1e-9, output(), 32, &windows);
        let half = transition(&open, 0.5, output(), 32, &windows);
        near(
            of(&half, 2).exact,
            lerp_exact(of(&closed, 2).exact, rest.exact, 0.5),
            "half open",
        );

        // A held workspace swipe carries it to the active slot and the
        // leaving window to its neighbour slot, neither jumping nor cut.
        let next = layout(output(), 32, &[0, 1], 1, &windows);
        for (from, to) in [(&open, &next), (&next, &open)] {
            for id in [1, 2] {
                for (t, end) in [(1e-6, from), (1.0 - 1e-6, to)] {
                    near(of(&blend(from, to, t), id).exact, of(end, id).exact, "end");
                }
                for t in [0.001, 0.25, 0.5, 0.75, 0.999] {
                    let scene = blend(from, to, t);
                    let p = of(&scene, id);
                    let drawn = scene.drawn_previews();
                    let clip = drawn.iter().rfind(|p| p.id == id).unwrap().clip;
                    assert!(
                        clip.is_none_or(|c| c.to_f64().contains_rect(p.exact)),
                        "{id} at {t}: {:?} cut by {clip:?}",
                        p.exact
                    );
                }
            }
        }
    }

    /// The preview of `id` and the clip it is drawn with.
    fn drawn_cut(scene: &OverviewLayout, id: u64) -> [f64; 4] {
        let drawn = scene.drawn_previews();
        let p = drawn.iter().rfind(|p| p.id == id).unwrap();
        let Some(clip) = p.clip.map(|c| c.to_f64()) else {
            return [0.0; 4];
        };
        let (a, b) = (p.exact.loc, p.exact.loc + p.exact.size.to_point());
        let end = clip.loc + clip.size.to_point();
        [clip.loc.x - a.x, clip.loc.y - a.y, b.x - end.x, b.y - end.y].map(|d| d.max(0.0))
    }

    /// Windows whose slots reach into the margin round a neighbouring
    /// card: one maximized, and a tiled pair.
    fn margin_windows(workspace: u32, first: u64) -> [Vec<OverviewWindow>; 2] {
        [
            vec![win(first, workspace, 0, 32, 1280, 768)],
            vec![
                win(first, workspace, 0, 32, 640, 768),
                win(first + 1, workspace, 640, 32, 640, 768),
            ],
        ]
    }

    #[test]
    fn a_swipe_does_not_cut_a_slot_reaching_into_the_margin() {
        for (zero, one) in margin_windows(0, 1).into_iter().zip(margin_windows(1, 11)) {
            let windows = [zero, one].concat();
            let at = |active| layout(output(), 32, &[0, 1], active, &windows);
            let (a, b) = (at(0), at(1));
            for (from, to) in [(&a, &b), (&b, &a)] {
                // Held, and turned back part way.
                let turned = blend(from, to, 0.6);
                for t in [0.001, 0.05, 0.5, 0.95, 0.999] {
                    for (scene, what) in [
                        (blend(from, to, t), "held"),
                        (blend(&turned, from, t), "back"),
                    ] {
                        for w in &windows {
                            let cut = drawn_cut(&scene, w.id);
                            assert!(
                                cut.iter().all(|c| *c <= 1.0),
                                "{what} {t} {}: {cut:?}",
                                w.id
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_app_grid_morph_does_not_cut_a_slot_reaching_into_the_margin() {
        for windows in margin_windows(1, 1) {
            for rtl in [false, true] {
                let arrangement = Arrangement {
                    rtl,
                    ..Default::default()
                };
                let picker = layout_directed(output(), 32, &[0, 1], 0, &windows, true, arrangement);
                let grid = app_grid_layout_directed(output(), 32, &[0, 1], 0, &windows, true, rtl);
                for (from, to) in [(&picker, &grid), (&grid, &picker)] {
                    for p in [0.001, 0.1, 0.25, 0.5, 0.75, 0.9, 0.999] {
                        let mut scene = blend(from, to, p);
                        shape_app_grid(&mut scene, from, to, p);
                        for w in &windows {
                            let cut = drawn_cut(&scene, w.id);
                            assert!(
                                cut.iter().all(|c| *c <= 1.0),
                                "rtl {rtl} {p} {}: {cut:?}",
                                w.id
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn same_centred_windows_keep_their_order_when_their_workspace_becomes_active() {
        // Stacked 3 under 2: not their id order.
        let windows = [win(3, 1, 0, 32, 1280, 768), win(2, 1, 0, 32, 1280, 768)];
        let left = |active| {
            let l = layout(output(), 32, &[0, 1], active, &windows);
            let x = |id| l.previews.iter().rfind(|p| p.id == id).unwrap().exact.loc.x;
            x(2) < x(3)
        };
        assert_eq!(left(0), left(1));
    }

    #[test]
    fn a_neighbouring_cards_previews_move_when_a_window_there_comes_or_goes() {
        let both = [win(1, 1, 0, 32, 640, 768), win(2, 1, 640, 32, 640, 768)];
        let at = |windows: &[OverviewWindow]| layout(output(), 32, &[0, 1], 0, windows);
        // The preview on the neighbouring card, not the one on the strip.
        let of = |l: &OverviewLayout, id| {
            let on_card = |p: &&Preview| p.id == id && !in_thumbnail(l, p);
            *l.previews.iter().find(on_card).unwrap()
        };
        for (before, after) in [(&both[..], &both[..1]), (&both[..1], &both[..])] {
            let (before, after) = (at(before), at(after));
            let mut motion = OverviewMotion::default();
            opened(&mut motion);
            let step = |motion: &mut OverviewMotion, ms, base: &OverviewLayout| {
                motion.step_scene(ms, base, cues(false, false), None, AWAY);
                motion.settled_scene(base, None, AWAY)
            };
            step(&mut motion, 0.0, &before);
            let first = step(&mut motion, 0.0, &after);
            assert_eq!(motion.diagnostics()["morph"]["cause"], "windows");
            assert_eq!(of(&first, 1).exact, of(&before, 1).exact);
            if after.previews.len() > before.previews.len() {
                assert_eq!(of(&first, 2).exact.size.w, 0.0, "the new one scales in");
            }
            let half = step(&mut motion, NEW_PREVIEW_MS / 2.0, &after);
            assert_ne!(of(&half, 1).exact, of(&before, 1).exact);
            assert_ne!(of(&half, 1).exact, of(&after, 1).exact);
            let last = step(&mut motion, NEW_PREVIEW_MS, &after);
            for (_, w) in &after.beside {
                assert_eq!(of(&last, w.id).exact, of(&after, w.id).exact);
            }
        }
    }

    #[test]
    fn transition_frames_keep_each_cards_settled_size() {
        let windows = [win(1, 0, 320, 182, 640, 420), win(2, 1, 320, 182, 640, 420)];
        let open = layout(output(), 32, &[0, 1, 2], 0, &windows);
        for card in open.cards.iter().chain(&open.thumbnails) {
            assert_eq!(card.settled, card.rect.size);
        }
        for p in [0.0, 0.3, 0.7] {
            let frame = transition(&open, p, output(), 32, &windows);
            for (drawn, settled) in [
                (&frame.cards, &open.cards),
                (&frame.thumbnails, &open.thumbnails),
            ] {
                for card in drawn {
                    let settled = settled
                        .iter()
                        .find(|c| c.workspace == card.workspace)
                        .unwrap();
                    assert_eq!(card.settled, settled.rect.size);
                }
            }
        }
        // The growing active card changes size; only its settled size is cached.
        let closed = transition(&open, 0.0, output(), 32, &windows);
        assert_ne!(closed.cards[0].rect.size, closed.cards[0].settled);
    }

    #[test]
    fn neighboring_workspaces_and_thumbnails_follow_intermediate_swipe_progress() {
        let windows = [win(1, 0, 320, 182, 640, 420), win(2, 1, 320, 182, 640, 420)];
        let open = layout(output(), 32, &[0, 1], 0, &windows);
        let closed = transition(&open, 0.0, output(), 32, &windows);
        assert!(closed.thumbnails.is_empty());
        assert_eq!(closed.cards.len(), 1);
        let early = transition(&open, 0.25, output(), 32, &windows);
        let half = transition(&open, 0.5, output(), 32, &windows);
        assert_eq!(half.cards.len(), open.cards.len());
        assert_eq!(half.thumbnails.len(), 3);
        assert_eq!(half.thumbnails[0].alpha, 0.5);
        assert!(early.thumbnails[0].rect.loc.y < half.thumbnails[0].rect.loc.y);
        assert!(half.thumbnails[0].rect.loc.y < open.thumbnails[0].rect.loc.y);
        let neighbor = half.cards.iter().find(|c| !c.active).unwrap();
        let destination = open.cards.iter().find(|c| !c.active).unwrap();
        // GNOME never fades a neighbouring workspace, only the strip.
        assert_eq!(neighbor.alpha, 1.0);
        assert!(neighbor.rect.loc.x > destination.rect.loc.x);
        let neighbor_preview = half
            .previews
            .iter()
            .find(|p| p.id == 2 && p.rect.loc.x > 1000)
            .unwrap();
        assert_eq!(neighbor_preview.alpha, 1.0);
        let fill = thumbnail_decor(&half, BLUE)[0].0;
        assert!(fill[0] > 34.0 / 255.0 && fill[0] < 70.0 / 255.0);
        assert_eq!(transition(&open, 1.0, output(), 32, &windows), open);
    }

    #[test]
    fn two_workspaces_have_no_strip() {
        let l = layout(output(), 32, &[0], 0, &[win(1, 0, 0, 32, 640, 400)]);
        assert!(l.thumbnails.is_empty());
        assert!(thumbnail_decor(&l, BLUE).is_empty());
        assert_eq!(l.cards[0].rect.loc.y, 108);
    }

    #[test]
    fn rtl_mirrors_neighbors_thumbnails_and_app_grid_row() {
        let ws = [0, 1, 2, 3];
        let x_of = |cards: &[WorkspaceCard], w| {
            cards.iter().find(|c| c.workspace == w).unwrap().rect.loc.x
        };
        let ltr = layout_directed(output(), 24, &ws, 1, &[], false, Arrangement::default());
        let mirrored = Arrangement {
            rtl: true,
            ..Default::default()
        };
        let rtl = layout_directed(output(), 24, &ws, 1, &[], false, mirrored);
        // The previous workspace peeks in on the left, the next on the right.
        assert!(x_of(&ltr.cards, 0) < x_of(&ltr.cards, 1));
        assert!(x_of(&ltr.cards, 1) < x_of(&ltr.cards, 2));
        // Mirrored under RTL; the active card stays centered.
        assert!(x_of(&rtl.cards, 0) > x_of(&rtl.cards, 1));
        assert!(x_of(&rtl.cards, 1) > x_of(&rtl.cards, 2));
        assert_eq!(x_of(&ltr.cards, 1), x_of(&rtl.cards, 1));
        // The thumbnails strip keeps its extent but runs right to left.
        for pair in ltr.thumbnails.windows(2) {
            assert!(pair[0].rect.loc.x < pair[1].rect.loc.x);
        }
        for pair in rtl.thumbnails.windows(2) {
            assert!(pair[0].rect.loc.x > pair[1].rect.loc.x);
        }
        assert_eq!(
            ltr.thumbnails.first().unwrap().rect.loc.x,
            rtl.thumbnails.last().unwrap().rect.loc.x
        );
        let grid = app_grid_layout_directed(output(), 24, &ws, 1, &[], false, true);
        let mut by_ws: Vec<_> = grid
            .cards
            .iter()
            .map(|c| (c.workspace, c.rect.loc.x))
            .collect();
        by_ws.sort();
        for pair in by_ws.windows(2) {
            assert!(pair[0].1 > pair[1].1, "app grid row runs right to left");
        }
        // LTR stays the default.
        assert_eq!(
            layout_with_policy(output(), 24, &ws, 1, &[], false).cards,
            ltr.cards
        );
    }

    /// The overview with four workspaces and the second active.
    fn arranged(mode: crate::windows::SessionMode, rtl: bool) -> OverviewLayout {
        let windows = [
            win(1, 0, 100, 100, 600, 400),
            win(2, 1, 100, 100, 600, 400),
            win(3, 2, 100, 100, 600, 400),
        ];
        let arrangement = Arrangement::of(mode, rtl);
        layout_directed(output(), 32, &[0, 1, 2], 1, &windows, true, arrangement)
    }

    fn center(rect: Rectangle<i32, Logical>) -> Point<f64, Logical> {
        rect.loc.to_f64() + rect.size.to_f64().downscale(2.0).to_point()
    }

    fn order(cards: &[WorkspaceCard], key: impl Fn(&WorkspaceCard) -> i32) -> Vec<u32> {
        let mut cards = cards.to_vec();
        cards.sort_by_key(key);
        cards.iter().map(|c| c.workspace).collect()
    }

    use crate::windows::{ScrollSource, SessionMode};

    #[test]
    fn scroll_mode_stacks_workspaces_in_gnomes_order() {
        let row = arranged(SessionMode::Gnome, false);
        let column = arranged(SessionMode::Scroll, false);
        let ids = |l: &OverviewLayout| {
            let mut ids: Vec<_> = l.previews.iter().map(|p| (p.id, p.active)).collect();
            ids.sort();
            ids
        };
        assert_eq!(ids(&row), ids(&column), "the same windows either way");
        assert_eq!(order(&row.cards, |c| c.rect.loc.x), [0, 1, 2]);
        assert_eq!(order(&row.thumbnails, |c| c.rect.loc.x), [0, 1, 2, 3]);
        assert_eq!(order(&column.cards, |c| c.rect.loc.y), [0, 1, 2]);
        assert_eq!(order(&column.thumbnails, |c| c.rect.loc.y), [0, 1, 2, 3]);

        // The strip leaves the active card GNOME's full size, and the
        // neighbours peek in from above and below it.
        let card = |w| column.cards.iter().find(|c| c.workspace == w).unwrap().rect;
        let active = card(1);
        assert_eq!(active, Rectangle::new((179, 108).into(), (922, 553).into()));
        for neighbour in [card(0), card(2)] {
            assert!((center(neighbour).x - center(active).x).abs() <= 1.0);
            assert!(neighbour.overlaps(output()), "{neighbour:?} peeks in");
            assert!(!neighbour.overlaps(active));
        }
        // The thumbnails line up beside the picker, clear of every card.
        let x = column.thumbnails[0].rect.loc.x;
        for t in &column.thumbnails {
            assert_eq!(t.rect.loc.x, x);
            assert!(output().contains_rect(t.rect));
            assert!(t.rect.loc.x > active.loc.x + active.size.w + PICKER_PAD_X);
            assert!(column.cards.iter().all(|c| !c.rect.overlaps(t.rect)));
        }
    }

    /// The active workspace's previews read left to right, top to bottom:
    /// by row, then by column within the row.
    fn reading_order(layout: &OverviewLayout) -> Vec<u64> {
        let mut active: Vec<_> = layout.previews.iter().filter(|p| p.active).collect();
        active.sort_by_key(|p| (p.rect.loc.y, p.rect.loc.x));
        active.iter().map(|p| p.id).collect()
    }

    /// #3884: the workspace above stops below the top bar.
    #[test]
    fn a_columns_workspaces_stop_below_the_top_bar() {
        let column = arranged(SessionMode::Scroll, false);
        let above = column.cards.iter().find(|c| c.workspace == 0).unwrap().rect;
        assert!(above.loc.y < 32, "it reaches under the bar: {above:?}");
        assert_eq!(column.ceiling(), Some(32));
        let drawn = column.drawn_previews();
        assert!(drawn.iter().filter_map(|p| p.clip).all(|c| c.loc.y >= 32));
        assert!(drawn
            .iter()
            .any(|p| p.clip.is_some_and(|c| c.loc.y == 32 && c.size.h > 0)));

        let row = arranged(SessionMode::Gnome, false);
        assert_eq!(row.ceiling(), None);
        assert_eq!(row.drawn_previews().len(), row.previews.len());
    }

    #[test]
    fn scroll_mode_previews_keep_the_strips_horizontal_order() {
        // Six equal columns, opened in an order that is not the strip's.
        // The strip runs 4, 2, 5, 3, 1, 6 from left to right.
        let xs = [
            (1, 2000),
            (2, 100),
            (3, 1500),
            (4, -900),
            (5, 700),
            (6, 3000),
        ];
        let windows: Vec<_> = xs
            .iter()
            .map(|&(id, x)| win(id, 0, x, 100, 600, 400))
            .collect();
        let layout = |mode| {
            let arrangement = Arrangement::of(mode, false);
            layout_directed(output(), 32, &[0, 1], 0, &windows, true, arrangement)
        };
        let column = layout(SessionMode::Scroll);
        // One row (#4159): the equal columns share a top.
        let tops: Vec<_> = column
            .previews
            .iter()
            .filter(|p| p.active)
            .map(|p| p.rect.loc.y)
            .collect();
        assert_eq!(tops.len(), 6);
        assert!(tops.iter().all(|t| *t == tops[0]), "one row: {tops:?}");
        assert_eq!(reading_order(&column), [4, 2, 5, 3, 1, 6]);
        // GNOME's own spread is not reordered, and it wraps.
        let gnome = layout(SessionMode::Gnome);
        assert!(gnome
            .previews
            .iter()
            .filter(|p| p.active)
            .any(|p| p.rect.loc.y != tops[0]));
        assert_ne!(
            reading_order(&layout(SessionMode::Gnome)),
            [4, 2, 5, 3, 1, 6]
        );
    }

    #[test]
    fn a_vertical_scroll_steps_the_column_one_workspace_at_a_time() {
        let mut wheel = WheelSteps::default();
        // A detent is a step, down for positive.
        assert_eq!(wheel.feed(120.0, ScrollSource::Wheel, false, 1000), 1);
        // Another detent inside the cooldown waits; a later one steps.
        assert_eq!(wheel.feed(120.0, ScrollSource::Wheel, false, 1050), 0);
        assert_eq!(wheel.feed(-120.0, ScrollSource::Wheel, false, 1300), -1);
        // A high-resolution wheel adds its fractions up to a detent.
        assert_eq!(wheel.feed(40.0, ScrollSource::Wheel, false, 2000), 0);
        assert_eq!(wheel.feed(40.0, ScrollSource::Wheel, false, 2010), 0);
        assert_eq!(wheel.feed(40.0, ScrollSource::Wheel, false, 2020), 1);
        // Several detents at once are still one workspace.
        assert_eq!(wheel.feed(360.0, ScrollSource::Wheel, false, 3000), 1);
        // A touchpad scrolls by pixels, and lifting the fingers drops the rest.
        assert_eq!(wheel.feed(20.0, ScrollSource::Finger, false, 4000), 0);
        assert_eq!(wheel.feed(0.0, ScrollSource::Finger, true, 4010), 0);
        assert_eq!(
            wheel.feed(
                WheelSteps::SMOOTH_STEP - 20.0,
                ScrollSource::Finger,
                false,
                4020
            ),
            0
        );
        assert_eq!(wheel.feed(20.0, ScrollSource::Finger, false, 4030), 1);
        // Turning round starts again.
        assert_eq!(wheel.feed(30.0, ScrollSource::Finger, false, 5000), 0);
        assert_eq!(
            wheel.feed(-WheelSteps::SMOOTH_STEP, ScrollSource::Finger, false, 5010),
            -1
        );
        // A sideways or empty scroll is nothing.
        assert_eq!(wheel.feed(0.0, ScrollSource::Wheel, false, 6000), 0);
    }

    #[test]
    fn switching_the_layout_rearranges_an_open_overview_at_once() {
        let mut motion = OverviewMotion::default();
        motion.snap(true);
        let cues = OverviewCues {
            open: true,
            app_grid: false,
            search: false,
            motion: MotionPolicy::default(),
        };
        let away = Point::from((0.0, 0.0));
        let mut drawn = |mode| {
            let base = motion.resting(1, false, |_, _| arranged(mode, false));
            motion.step_scene(16.0, &base, cues, None, away);
            motion.scene(&base, None, away, output(), 32, &[])
        };
        for mode in [SessionMode::Scroll, SessionMode::Gnome, SessionMode::Scroll] {
            // The first frame in the new layout is already at rest there.
            assert_eq!(drawn(mode), arranged(mode, false), "{mode:?}");
        }
    }

    #[test]
    fn right_to_left_moves_a_columns_thumbnails_but_not_its_order() {
        let ltr = arranged(SessionMode::Scroll, false);
        let rtl = arranged(SessionMode::Scroll, true);
        assert_eq!(ltr.cards, rtl.cards);
        assert_eq!(order(&rtl.thumbnails, |c| c.rect.loc.y), [0, 1, 2, 3]);
        for (l, r) in ltr.thumbnails.iter().zip(&rtl.thumbnails) {
            assert_eq!(l.rect.loc.y, r.rect.loc.y);
            assert_eq!(r.rect.loc.x, 1280 - l.rect.loc.x - l.rect.size.w);
        }
    }

    #[test]
    fn column_drops_hit_thumbnails_cards_and_the_gaps_between() {
        let l = arranged(SessionMode::Scroll, false);
        for t in &l.thumbnails {
            assert_eq!(drop_target(&l, center(t.rect)), Some(t.workspace));
            assert_eq!(hit(&l, center(t.rect)), OverviewHit::Workspace(t.workspace));
        }
        assert_eq!(drop_target(&l, (640.0, 40.0).into()), Some(0));
        assert_eq!(drop_target(&l, (640.0, 730.0).into()), Some(2));
        for pair in l.thumbnails.windows(2) {
            let (above, below) = (pair[0].rect, pair[1].rect);
            let bottom = f64::from(above.loc.y + above.size.h);
            let gap = Point::from((center(above).x, bottom + 3.0));
            assert_eq!(insertion_target(&l, gap), Some(pair[1].workspace));
            // Beside the column, or on a thumbnail, there is no gap.
            let beside = Point::from((f64::from(above.loc.x) - 20.0, gap.y));
            assert_eq!(insertion_target(&l, beside), None);
            assert_eq!(insertion_target(&l, center(below)), None);
        }
        let last = l.thumbnails[3].rect;
        let after = Point::from((center(last).x, f64::from(last.loc.y + last.size.h) + 3.0));
        assert_eq!(insertion_target(&l, after), Some(3));
    }

    #[test]
    fn a_columns_placeholder_pushes_later_thumbnails_down() {
        // Window 3 is a strip column scrolled off to the left: its
        // miniature starts outside its thumbnail and must still follow.
        let windows = [
            win(1, 0, 100, 100, 600, 400),
            win(3, 1, -900, 100, 600, 400),
        ];
        let column = Arrangement::of(SessionMode::Scroll, false);
        let mut l = layout_directed(output(), 32, &[0, 1], 0, &windows, true, column);
        let before = l.clone();
        show_placeholder(&mut l, 1);
        let step = 18 + THUMBNAILS_PAD;
        let (at, slot) = l.placeholder.unwrap();
        assert_eq!(at, 1);
        assert_eq!(slot.loc, before.thumbnails[1].rect.loc);
        assert_eq!(
            (slot.size.w, slot.size.h),
            (before.thumbnails[0].rect.size.w, 18)
        );
        for (old, new) in before.thumbnails.iter().zip(&l.thumbnails) {
            let pushed = if old.workspace >= 1 { step } else { 0 };
            assert_eq!(new.rect.loc, old.rect.loc + Point::from((0, pushed)));
            assert!(!new.rect.overlaps(slot));
        }
        for (old, new) in before.previews.iter().zip(&l.previews) {
            let pushed = if old.clip == Some(before.thumbnails[1].rect) {
                step
            } else {
                0
            };
            assert_eq!(new.rect.loc, old.rect.loc + Point::from((0, pushed)));
            assert_eq!(
                new.clip.map(|c| c.loc.y),
                old.clip.map(|c| c.loc.y + pushed)
            );
        }
        // The marker's line runs along the slot, across the column.
        let decor = thumbnail_decor(&l, BLUE);
        let marked = |x: i32, y: i32| {
            decor
                .iter()
                .flat_map(|(_, rects)| rects)
                .any(|r| r.size == (1, 1).into() && r.loc == (x, y).into())
        };
        let middle = slot.loc.y + 9;
        assert!(marked(slot.loc.x + 3, middle));
        assert!(marked(slot.loc.x + slot.size.w - 4, middle));
        assert!(!marked(slot.loc.x + slot.size.w / 2, slot.loc.y));
    }

    #[test]
    fn a_column_opens_from_above_below_and_the_side() {
        let l = arranged(SessionMode::Scroll, false);
        let opening = transition(&l, 0.5, output(), 32, &[]);
        assert_eq!(opening.axis, WorkspaceAxis::Column);
        let rect =
            |cards: &[WorkspaceCard], w| cards.iter().find(|c| c.workspace == w).unwrap().rect;
        for w in [0, 2] {
            // Centered on the column while it shrinks into place.
            let (now, settled) = (rect(&opening.cards, w), rect(&l.cards, w));
            assert!((center(now).x - center(settled).x).abs() <= 1.0);
            assert!(now.size.w > settled.size.w);
        }
        assert!(rect(&opening.cards, 0).loc.y < rect(&l.cards, 0).loc.y);
        assert!(rect(&opening.cards, 2).loc.y > rect(&l.cards, 2).loc.y);
        for (now, settled) in opening.thumbnails.iter().zip(&l.thumbnails) {
            assert_eq!(now.rect.loc.y, settled.rect.loc.y);
            assert!(now.rect.loc.x > settled.rect.loc.x);
        }
        // A thumbnail that joins the column grows down, not sideways.
        let mut fewer = l.clone();
        fewer.thumbnails.pop();
        let joining = blend(&fewer, &l, 0.5);
        assert_eq!(joining.axis, WorkspaceAxis::Column);
        let (new, full) = (joining.thumbnails[3].rect, l.thumbnails[3].rect);
        assert_eq!((new.size.w, new.size.h), (full.size.w, full.size.h / 2));
    }

    #[test]
    fn thumbnail_decor_rounds_and_rings() {
        let l = layout(output(), 32, &[0, 1], 0, &[win(2, 1, 0, 32, 640, 400)]);
        let decor = thumbnail_decor(&l, BLUE);
        let (_, fills) = &decor[0];
        // Rounded: the top row of the first thumbnail is inset.
        let top = fills
            .iter()
            .find(|r| r.loc.y == 102 && r.loc.x < 600)
            .unwrap();
        assert!(top.loc.x > 570 && top.size.w < 43);
        // The ring spans the indicator (thumbnail grown 3px a side) and
        // leaves the thumbnail itself uncovered.
        let (_, ring) = &decor[1];
        let min_x = ring.iter().map(|r| r.loc.x).min().unwrap();
        let max_x = ring.iter().map(|r| r.loc.x + r.size.w).max().unwrap();
        assert_eq!((min_x, max_x), (567, 616));
        assert!(!ring
            .iter()
            .any(|r| r.loc.y == 115 && r.loc.x < 600 && r.loc.x + r.size.w > 580));
    }

    #[test]
    fn thumbnail_corners_antialias_as_gnome_51() {
        // GNOME Shell 51's frame (16b-workspace-insertion-placeholder),
        // blue channel around the active thumbnail's top-left corner
        // (570,102) under the #3584e4 indicator, and an inactive
        // thumbnail's corner (619,102): St's cairo corner textures.
        let l = layout(output(), 32, &[0, 1], 0, &[win(2, 1, 0, 32, 640, 400)]);
        assert_eq!(l.thumbnails[1].rect.loc, (619, 102).into());
        let accent = [53.0 / 255.0, 132.0 / 255.0, 228.0 / 255.0];
        let decor = thumbnail_decor(&l, accent);
        let blue = |x: i32, y: i32| {
            let painted = decor
                .iter()
                .rev()
                .find(|(_, rects)| rects.iter().any(|r| r.contains((x, y))));
            painted.map_or(38, |(c, _)| (c[2] * 255.0).round() as i32)
        };
        let gnome: [(i32, i32, &[i32]); 6] = [
            (99, 567, &[38, 38, 38, 38, 71, 146, 196, 220, 228]),
            (100, 567, &[38, 38, 43, 150, 226, 228, 228, 228]),
            (102, 567, &[38, 150, 228, 228, 228, 177, 112, 85, 78]),
            (103, 567, &[71, 226, 228, 228, 147, 78, 78, 78]),
            (102, 619, &[38, 45, 66, 75, 78]),
            (103, 619, &[47, 77, 78, 78, 78]),
        ];
        for (y, x0, row) in gnome {
            let ours: Vec<i32> = (0..row.len() as i32).map(|i| blue(x0 + i, y)).collect();
            for (o, g) in ours.iter().zip(row) {
                assert!(
                    (o - g).abs() <= 2,
                    "row {y} from {x0}: {ours:?} vs GNOME {row:?}"
                );
            }
        }
    }

    #[test]
    fn window_spread_matches_gnome_51() {
        // GNOME Shell 51 at 1280x800 with three 640x420 windows: previews
        // at 208,96 / 656,96 / 432,400, about 415x273 each.
        let ws: Vec<OverviewWindow> = (1..=3).map(|i| win(i, 0, 100, 200, 640, 420)).collect();
        let l = layout(output(), 32, &[0], 0, &ws);
        let got: Vec<_> = l
            .previews
            .iter()
            .filter(|p| p.active)
            .map(|p| p.rect)
            .collect();
        let want = [(208, 96), (656, 96), (432, 400)];
        assert_eq!(got.len(), 3);
        for (r, (x, y)) in got.iter().zip(want) {
            assert!(
                (r.loc.x - x).abs() <= 2 && (r.loc.y - y).abs() <= 1,
                "{got:?}"
            );
            assert!(
                (r.size.w - 415).abs() <= 3 && (r.size.h - 273).abs() <= 2,
                "{got:?}"
            );
        }
    }

    #[test]
    fn app_grid_thumbnails_match_gnome_51() {
        // GNOME Shell 51's app grid at 1280x800 with one occupied
        // workspace: 192x115 at 436,102 and the empty one 180x108 at
        // 658,105.
        let l = app_grid_layout(output(), 32, &[0], 0, &[win(1, 0, 100, 100, 640, 420)]);
        assert_eq!(l.cards.len(), 2);
        assert_eq!(
            l.cards[0].rect,
            Rectangle::new((436, 102).into(), (192, 115).into())
        );
        assert_eq!(
            l.cards[1].rect,
            Rectangle::new((658, 105).into(), (180, 108).into())
        );
        assert!(
            l.previews.iter().all(|p| !p.active),
            "thumbnails are not window pickers"
        );
    }

    #[test]
    fn app_grid_strip_stays_above_the_shells_icon_grid() {
        // himachal (1920x1200 at scale 1) drew 288x175 cards at y 153..328
        // while the shell's grid started at 32 + 200: the first icon row
        // sat under the strip. GNOME keeps the strip a fixed band below the
        // bar and the grid below the strip, at every height.
        for (w, h, top, card_h) in [
            (1920, 1200, 102, 175),
            (1366, 768, 102, 110),
            (1280, 720, 102, 103),
            (1280, 800, 102, 115),
        ] {
            let out = Rectangle::new((0, 0).into(), (w, h).into());
            let l = app_grid_layout(out, 32, &[0], 0, &[win(1, 0, 100, 100, 640, 420)]);
            let active = l.cards[0];
            assert!(active.active);
            assert_eq!(
                (active.rect.loc.y, active.rect.size.h),
                (top, card_h),
                "{w}x{h}"
            );
            let grid = 32 + tuna_shell_control::app_grid::grid_top(h - 32);
            for card in &l.cards {
                assert!(
                    card.rect.loc.y + card.rect.size.h <= grid,
                    "{w}x{h}: card {:?} reaches the grid at {grid}",
                    card.rect
                );
            }
        }
    }

    #[test]
    fn hovered_preview_grows_its_longer_side_five_pixels() {
        let mut l = layout(output(), 32, &[0], 0, &[win(1, 0, 100, 100, 640, 420)]);
        let before = l.previews[0].rect;
        let inside = Point::from((f64::from(before.loc.x + 10), f64::from(before.loc.y + 10)));
        grow_hovered(&mut l, inside);
        assert_eq!(l.hovered, Some(1));
        let after = l.previews[0].rect;
        // A 640x420 window: 5 px across, its share (3) up and down.
        assert_eq!(
            (after.loc.x, after.loc.y),
            (before.loc.x - 5, before.loc.y - 3)
        );
        assert_eq!(
            (after.size.w, after.size.h),
            (before.size.w + 10, before.size.h + 6)
        );
    }

    /// windowPreview.js scales the hovered window so its longer side
    /// gains 5 px a side; the other side grows in proportion. The capture
    /// only sampled a landscape preview, so portrait and square rest on
    /// that formula.
    #[test]
    fn hover_grows_the_longer_side_by_five_pixels() {
        for (w, h) in [(456, 608), (500, 500), (608, 456)] {
            let mut l = layout(output(), 32, &[0], 0, &[win(1, 0, 100, 100, w, h)]);
            l.previews[0].rect = Rectangle::new((300, 100).into(), (w, h).into());
            l.previews[0].exact =
                Rectangle::new((300.0, 100.0).into(), (w.into(), h.into()).into());
            let rest = l.previews[0];
            // The close button settles on the resting top-right corner,
            // moved by the chrome's travel, where the shell draws it.
            let (dw, dh) = tuna_shell_control::preview_hover_travel(w, h, 1.0);
            assert_eq!(
                close_button_of(&l, 1),
                Some(Rectangle::new(
                    (300 + w + dw - 16, 100 - dh - 16).into(),
                    (32, 32).into()
                )),
                "{w}x{h}"
            );
            grow_preview(&mut l, 1, 1.0);
            let p = l.previews[0];
            let longer = f64::from(w.max(h));
            let k = (longer + 10.0) / longer;
            assert!((p.scale / rest.scale - k).abs() < 1e-9, "{w}x{h}");
            assert!((p.exact.size.w - f64::from(w) * k).abs() < 1e-9, "{w}x{h}");
            assert!((p.exact.size.h - f64::from(h) * k).abs() < 1e-9, "{w}x{h}");
            let (gx, gy) = (
                rest.rect.loc.x - p.rect.loc.x,
                rest.rect.loc.y - p.rect.loc.y,
            );
            assert_eq!((p.rect.size.w, p.rect.size.h), (w + 2 * gx, h + 2 * gy));
            assert_eq!(if w >= h { gx } else { gy }, 5, "{w}x{h}");
            // The shell recovers the resting size from the published one.
            assert_eq!(
                tuna_shell_control::preview_hover_growth_of_grown(p.rect.size.w, p.rect.size.h),
                (gx, gy),
                "{w}x{h}"
            );
            // Within a pixel of the chrome's travel, which floors.
            let (dw, dh) = tuna_shell_control::preview_hover_travel(w, h, 1.0);
            assert!((0..=1).contains(&(gx - dw)), "{w}x{h}: {gx} {dw}");
            assert!((0..=1).contains(&(gy - dh)), "{w}x{h}: {gy} {dh}");
        }
    }

    /// #1530: the close button sits on the grown preview's top-right
    /// corner, three quarters of it outside the preview. The pointer on
    /// it, centre included, keeps that preview hovered, so the shell keeps
    /// the button and its input region, and the click reaches it.
    #[test]
    fn the_hovered_previews_close_button_keeps_it_hovered() {
        let mut l = layout(output(), 32, &[0], 0, &[win(1, 0, 100, 100, 640, 420)]);
        let base = l.clone();
        let rect = base.previews[0].rect;
        let inside = Point::from((f64::from(rect.loc.x + 10), f64::from(rect.loc.y + 10)));
        grow_hovered_holding(&mut l, inside, None);
        assert_eq!(l.hovered, Some(1));
        // The button the shell draws over the published (grown) preview.
        let grown = l.previews[0].rect;
        let published = tuna_shell_control::PreviewInfo {
            window: 1,
            x: grown.loc.x,
            y: grown.loc.y,
            width: grown.size.w,
            height: grown.size.h,
        };
        let (bx, by, bw, bh) = published.close_button();
        assert_eq!(
            close_button_of(&base, 1),
            Some(Rectangle::new((bx, by).into(), (bw, bh).into()))
        );
        let centre = Point::from((f64::from(bx + bw / 2), f64::from(by + bh / 2)));
        let outer = Point::from((f64::from(bx + bw - 1), f64::from(by + 1)));
        for on_button in [centre, outer] {
            // Outside the preview: no hover of its own.
            assert_eq!(hovered_at(&base, on_button), None);
            // Held while it was hovered.
            assert_eq!(hovered_holding(&base, on_button, Some(1)), Some(1));
            let mut held = base.clone();
            grow_hovered_holding(&mut held, on_button, Some(1));
            assert_eq!(held.previews[0].rect, grown, "the preview stays grown");
        }
        // Coming from elsewhere, the button's place hovers nothing: the
        // button only shows on a hovered preview.
        assert_eq!(hovered_holding(&base, centre, None), None);
        assert_eq!(hovered_holding(&base, centre, Some(2)), None);
        // Past the button the hover goes.
        let beyond = Point::from((f64::from(bx + bw + 1), f64::from(by - 1)));
        assert_eq!(hovered_holding(&base, beyond, Some(1)), None);
    }

    #[test]
    fn hits_resolve_window_then_workspace_then_dismiss() {
        let l = layout(output(), 32, &[0, 1], 0, &[win(3, 0, 100, 100, 600, 400)]);
        let p = l.previews.iter().find(|p| p.active).unwrap().rect;
        let inside = Point::from(((p.loc.x + 5) as f64, (p.loc.y + 5) as f64));
        assert_eq!(hit(&l, inside), OverviewHit::Window(3));
        let right = l.cards.iter().find(|c| !c.active).unwrap().rect;
        let on_right = Point::from(((right.loc.x + 10) as f64, (right.loc.y + 10) as f64));
        assert_eq!(hit(&l, on_right), OverviewHit::Workspace(1));
        assert_eq!(hit(&l, Point::from((5.0, 790.0))), OverviewHit::Dismiss);
    }
    #[test]
    fn insertion_shifts_edge_miniatures_once() {
        let mut l = layout(output(), 32, &[0, 1, 2], 0, &[]);
        let first_later = l.thumbnails[1].rect;
        let second_later = l.thumbnails[2].rect;
        let original = Point::from((
            first_later.loc.x + first_later.size.w - 1,
            first_later.loc.y + 1,
        ));
        let step = 18 + THUMBNAILS_PAD;
        assert!(second_later.contains(Point::from((original.x + step, original.y))));
        l.previews.push(Preview {
            id: 99,
            rect: Rectangle::new(original, (1, 1).into()),
            exact: Rectangle::new(original.to_f64(), (1.0, 1.0).into()),
            scale: 1.0,
            active: false,
            alpha: 1.0,
            clip: None,
        });

        show_placeholder(&mut l, 1);

        assert_eq!(l.previews[0].rect.loc.x, original.x + step);
        assert_eq!(l.thumbnails[1].rect.loc.x, first_later.loc.x + step);
        assert_eq!(l.thumbnails[2].rect.loc.x, second_later.loc.x + step);
    }

    #[test]
    fn window_drag_insertion_gaps_spread_thumbnails() {
        let mut l = layout(
            output(),
            32,
            &[0, 1],
            0,
            &[win(3, 0, 100, 100, 600, 400), win(4, 1, 200, 200, 600, 400)],
        );
        let first = l.thumbnails[0].rect;
        let second = l.thumbnails[1].rect;
        let gap = Point::from((
            f64::from(first.loc.x + first.size.w + 3),
            f64::from(first.loc.y + 10),
        ));
        assert_eq!(insertion_target(&l, gap), Some(1));
        let last = l.thumbnails.last().unwrap();
        let after = (
            f64::from(last.rect.loc.x + last.rect.size.w + 3),
            f64::from(last.rect.loc.y + 10),
        )
            .into();
        assert_eq!(insertion_target(&l, after), Some(last.workspace));
        assert_eq!(
            insertion_target(
                &l,
                (
                    f64::from(first.loc.x + first.size.w / 2),
                    f64::from(first.loc.y + 10)
                )
                    .into()
            ),
            None
        );
        show_placeholder(&mut l, 1);
        assert_eq!(l.placeholder.unwrap().0, 1);
        assert_eq!(l.placeholder.unwrap().1.size.w, 18);
        assert_eq!(l.thumbnails[0].rect.loc.x, first.loc.x);
        assert!(l.thumbnails[1].rect.loc.x > second.loc.x);
        assert!(thumbnail_decor(&l, [0.2, 0.5, 0.8]).len() > 2);
    }

    #[test]
    fn gnome_curves_match_clutter_modes() {
        assert!((ease_out_sine(0.5) - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-9);
        assert!((ease_out_cubic(0.5) - 0.875).abs() < 1e-9);
        for curve in [Curve::EaseOutQuad, Curve::EaseOutSine, Curve::EaseOutCubic] {
            assert_eq!(curve.apply(0.0), 0.0);
            assert!((curve.apply(1.0) - 1.0).abs() < 1e-12);
            assert!((curve.apply(7.0) - 1.0).abs() < 1e-12);
        }
    }

    fn opened(motion: &mut OverviewMotion) {
        motion.step_progress(0.0, true, FULL);
        motion.step_progress(TRANSITION_MS, true, FULL);
        assert_eq!(motion.progress(), 1.0);
    }

    #[test]
    fn opening_eases_out_sine_and_closing_eases_out_quad() {
        let mut motion = OverviewMotion::default();
        motion.step_progress(0.0, true, FULL);
        motion.step_progress(125.0, true, FULL);
        // GNOME's animateToOverview: EASE_OUT_SINE over 250 ms.
        assert!((motion.progress() - ease_out_sine(0.5)).abs() < 1e-9);
        motion.step_progress(125.0, true, FULL);
        assert_eq!(motion.progress(), 1.0);
        motion.step_progress(0.0, false, FULL);
        motion.step_progress(125.0, false, FULL);
        // animateFromOverview: EASE_OUT_QUAD toward hidden, so half the
        // time leaves a quarter of the overview (not ease-in's 0.75).
        assert!((motion.progress() - 0.25).abs() < 1e-9);
        motion.step_progress(125.0, false, FULL);
        assert_eq!(motion.progress(), 0.0);
        let d = motion.diagnostics();
        assert_eq!(d["open"]["curve"], "ease-out-sine");
        assert_eq!(d["close"]["curve"], "ease-out-quad");
        assert_eq!(d["close"]["duration_ms"], 250.0);
        let samples = d["close"]["samples"].as_array().unwrap();
        assert!(samples.iter().any(|s| s[0] == 125.0 && s[1] == 0.25));
    }

    #[test]
    fn settled_idle_time_does_not_consume_new_open_or_close_transition() {
        let mut motion = OverviewMotion::default();
        // The idle scheduler can leave the preceding render far in the past.
        motion.step_progress(10_000.0, true, FULL);
        assert_eq!(motion.progress(), 0.0);
        assert_eq!(
            motion.diagnostics()["open"]["samples"][0],
            serde_json::json!([0.0, 0.0])
        );
        motion.step_progress(125.0, true, FULL);
        assert!((motion.progress() - ease_out_sine(0.5)).abs() < 1e-9);
        motion.step_progress(125.0, true, FULL);
        assert_eq!(motion.progress(), 1.0);
        motion.step_progress(10_000.0, false, FULL);
        assert_eq!(motion.progress(), 1.0);
        let diagnostics = motion.diagnostics();
        assert_eq!(diagnostics["close"]["duration_ms"], 250.0);
        assert_eq!(
            diagnostics["close"]["samples"][0],
            serde_json::json!([0.0, 1.0])
        );
        motion.step_progress(125.0, false, FULL);
        assert!((motion.progress() - 0.25).abs() < 1e-9);
        motion.step_progress(125.0, false, FULL);
        assert_eq!(motion.progress(), 0.0);
    }

    #[test]
    fn repeated_settled_target_does_not_restart_transition_or_trace() {
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        let before = motion.diagnostics()["open"].clone();
        motion.step_progress(10_000.0, true, FULL);
        assert_eq!(motion.progress(), 1.0);
        assert_eq!(motion.diagnostics()["open"], before);
        motion.step_progress(10_000.0, false, FULL);
        motion.step_progress(250.0, false, FULL);
        let before = motion.diagnostics()["close"].clone();
        motion.step_progress(10_000.0, false, FULL);
        assert_eq!(motion.progress(), 0.0);
        assert_eq!(motion.diagnostics()["close"], before);
    }

    #[test]
    fn idle_elapsed_before_midflight_reversal_does_not_consume_replacement() {
        let mut motion = OverviewMotion::default();
        motion.step_progress(0.0, true, FULL);
        motion.step_progress(100.0, true, FULL);
        let drawn = motion.progress();
        motion.step_progress(10_000.0, false, FULL);
        assert_eq!(motion.progress(), drawn);
        motion.step_progress(125.0, false, FULL);
        assert!((motion.progress() - drawn * 0.25).abs() < 1e-9);
        let drawn = motion.progress();
        motion.step_progress(10_000.0, true, FULL);
        assert_eq!(motion.progress(), drawn);
        motion.step_progress(125.0, true, FULL);
        assert!((motion.progress() - (drawn + (1.0 - drawn) * ease_out_sine(0.5))).abs() < 1e-9);
    }

    #[test]
    fn idle_boundary_preserves_reduced_off_and_slowdown_policy() {
        let reduced = MotionPolicy::new(tuna_shell_control::motion::MotionLevel::FadeOnly, 1.0);
        for policy in [OFF, reduced] {
            let mut motion = OverviewMotion::default();
            motion.step_progress(10_000.0, true, policy);
            assert_eq!(motion.progress(), 1.0);
            motion.step_progress(10_000.0, false, policy);
            assert_eq!(motion.progress(), 0.0);
            assert!(motion.diagnostics()["open"].is_null());
            assert!(motion.diagnostics()["close"].is_null());
        }
        let mut motion = OverviewMotion::default();
        let slow = MotionPolicy::new(tuna_shell_control::motion::MotionLevel::Full, 2.0);
        motion.step_progress(10_000.0, true, slow);
        assert_eq!(motion.progress(), 0.0);
        assert_eq!(motion.diagnostics()["open"]["duration_ms"], 500.0);
        motion.step_progress(250.0, true, slow);
        assert!((motion.progress() - ease_out_sine(0.5)).abs() < 1e-9);
        motion.step_progress(10_000.0, false, OFF);
        assert_eq!(motion.progress(), 0.0);
    }

    #[test]
    fn reversing_mid_transition_continues_from_the_drawn_value() {
        let mut motion = OverviewMotion::default();
        motion.step_progress(0.0, true, FULL);
        motion.step_progress(100.0, true, FULL);
        let at = motion.progress();
        motion.step_progress(0.0, false, FULL);
        assert!(
            (motion.progress() - at).abs() < 1e-12,
            "no jump on reversal"
        );
        motion.step_progress(TRANSITION_MS, false, FULL);
        assert_eq!(motion.progress(), 0.0);
    }

    #[test]
    fn disabled_motion_jumps_to_the_end_state() {
        let mut motion = OverviewMotion::default();
        motion.step_progress(1.0, true, OFF);
        assert_eq!(motion.progress(), 1.0);
        motion.step_progress(1.0, false, OFF);
        assert_eq!(motion.progress(), 0.0);
        motion.step_progress(0.0, true, FULL);
        motion.step_progress(50.0, true, FULL);
        motion.snap(true);
        assert_eq!(motion.progress(), 1.0);
    }

    #[test]
    fn swipe_release_projects_velocity_like_gnome() {
        // Slow release just past half: nearest end, at GNOME's base
        // velocity, capped at 400 ms.
        assert_eq!(swipe_release(0.5, 0.0, 0.0, 300.0), (1.0, 400.0));
        assert_eq!(swipe_release(0.3, 0.0, 0.2, 300.0).0, 0.0);
        // A flick upward from closed opens even from a fifth of the way,
        // and the fingers' speed sets the duration: 0.8 / (3 / 300) * 3.
        let (target, duration) = swipe_release(0.2, 0.0, 3.0, 300.0);
        assert_eq!(target, 1.0);
        assert!((duration - 240.0).abs() < 1e-9, "{duration}");
        // Faster is shorter, never under 100 ms.
        assert!(swipe_release(0.2, 0.0, 6.0, 300.0).1 < duration);
        assert_eq!(swipe_release(0.9, 0.0, 30.0, 300.0).1, 100.0);
        // A downward flick from open closes from most of the way open.
        assert_eq!(swipe_release(0.8, 1.0, -3.0, 300.0).0, 0.0);
        // Cancelled: back to the start, whatever the fingers did.
        assert_eq!(
            crate::workspace_slide::swipe_release_over(0.8, 0.0, 2, 3.0, true, 300.0).0,
            0.0
        );
    }

    #[test]
    fn a_released_swipe_keeps_its_momentum() {
        let mut motion = OverviewMotion::default();
        for (i, travel) in [15.0, 45.0, 75.0].into_iter().enumerate() {
            motion.swipe_update(1000 + 10 * i as u32, travel, 300.0);
        }
        assert!((motion.progress() - 0.25).abs() < 1e-9);
        assert_eq!(
            motion
                .swipe_end(1030, false, 300.0, FULL)
                .map(|(state, _)| state),
            Some(1.0)
        );
        let d = motion.diagnostics();
        assert_eq!(d["release"]["curve"], "ease-out-cubic");
        // The history starts still at the first event, so all 75 units
        // count over its 20 ms (swipeTracker.js:72-86, 509-513).
        assert!((d["release"]["velocity"].as_f64().unwrap() - 3.75).abs() < 1e-9);
        // 0.75 left at 3.75 units/ms over 300: 180 ms, eased out-cubic.
        let duration = d["release"]["duration_ms"].as_f64().unwrap();
        assert!((duration - 180.0).abs() < 1e-6, "{duration}");
        motion.step_progress(duration / 2.0, true, FULL);
        assert!((motion.progress() - (0.25 + 0.75 * ease_out_cubic(0.5))).abs() < 1e-9);
        motion.step_progress(duration, true, FULL);
        assert_eq!(motion.progress(), 1.0);
        // Cancelled: back where it began.
        motion.swipe_update(2000, -100.0, 300.0);
        assert_eq!(
            motion
                .swipe_end(2010, true, 300.0, FULL)
                .map(|(state, _)| state),
            Some(1.0)
        );
        assert_eq!(motion.swipe_end(2020, false, 300.0, FULL), None);
    }

    #[test]
    fn a_held_swipe_follows_the_fingers_under_every_motion_policy() {
        for policy in [FULL, FADE_ONLY, OFF] {
            let mut motion = OverviewMotion::default();
            motion.swipe_update(0, 90.0, 300.0);
            assert!((motion.progress() - 0.3).abs() < 1e-9, "{policy:?}");
            motion.swipe_update(400, 180.0, 300.0);
            assert!((motion.progress() - 0.6).abs() < 1e-9, "{policy:?}");
            // A slow release past half way opens: eased (reduced motion
            // leaves GNOME's ease alone), instant with animations off.
            assert_eq!(
                motion
                    .swipe_end(900, false, 300.0, policy)
                    .map(|(state, _)| state),
                Some(1.0)
            );
            let duration = motion.diagnostics()["release"]["duration_ms"]
                .as_f64()
                .unwrap();
            if policy == OFF {
                assert_eq!(duration, 0.0);
                assert_eq!(motion.progress(), 1.0);
            } else {
                assert_eq!(duration, 400.0, "{policy:?}");
                assert!((motion.progress() - 0.6).abs() < 1e-9, "{policy:?}");
                motion.step_progress(duration, true, policy);
                assert_eq!(motion.progress(), 1.0, "{policy:?}");
            }
        }
    }

    #[test]
    fn the_swipe_runs_from_the_desktop_through_the_window_picker_to_the_app_grid() {
        // From the desktop the tracker's bounds stop at the window picker
        // (swipeTracker.js:547-565, no long swipes): 450 units of 300
        // per state hold it there.
        let mut motion = OverviewMotion::default();
        motion.swipe_begin(0, false);
        motion.swipe_update(10, 450.0, 300.0);
        assert_eq!(motion.controls_state(false), CONTROLS_WINDOW_PICKER);
        assert_eq!(motion.progress(), 1.0);
        assert_eq!(motion.app_grid_progress(), Some(0.0));
        // From the window picker it spans the desktop and the app grid.
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.swipe_begin(0, false);
        motion.swipe_update(10, 150.0, 300.0);
        assert!((motion.controls_state(false) - 1.5).abs() < 1e-9);
        assert_eq!(motion.progress(), 1.0);
        assert_eq!(motion.app_grid_progress(), Some(0.5));
        // Past the app grid it stays there, and coming back moves at once:
        // each step is clamped, not the total (`_updateGesture`).
        motion.swipe_update(20, 360.0, 300.0);
        assert_eq!(motion.controls_state(false), CONTROLS_APP_GRID);
        motion.swipe_update(30, 300.0, 300.0);
        assert!((motion.controls_state(false) - 1.8).abs() < 1e-9);
        // Down through the window picker toward the desktop: 300 units
        // back is one whole state.
        motion.swipe_update(40, 0.0, 300.0);
        assert!((motion.controls_state(false) - 0.8).abs() < 1e-9);
        assert!((motion.progress() - 0.8).abs() < 1e-9);
        assert_eq!(motion.app_grid_progress(), Some(0.0));
        // From the app grid it can only come back to the window picker.
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.swipe_begin(0, true);
        assert_eq!(motion.controls_state(false), CONTROLS_APP_GRID);
        motion.swipe_update(10, -150.0, 300.0);
        assert!((motion.controls_state(true) - 1.5).abs() < 1e-9);
        motion.swipe_update(20, -600.0, 300.0);
        assert_eq!(motion.controls_state(true), CONTROLS_WINDOW_PICKER);
        assert_eq!(motion.progress(), 1.0);
    }

    #[test]
    fn a_swipe_up_from_the_window_picker_snaps_to_the_app_grid() {
        // 60 units up in 20 ms after the still begin sample: 3 units/ms
        // projects past the app grid's half way, so it lands there,
        // 0.8 states at 3/300 per ms times 3: 240 ms out-cubic.
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.swipe_begin(1000, false);
        motion.swipe_update(1010, 30.0, 300.0);
        motion.swipe_update(1020, 60.0, 300.0);
        let (state, duration) = motion.swipe_end(1020, false, 300.0, FULL).unwrap();
        assert_eq!(state, CONTROLS_APP_GRID);
        assert!((duration - 240.0).abs() < 1e-9, "{duration}");
        motion.step_progress(120.0, true, FULL);
        let expect = 1.2 + 0.8 * ease_out_cubic(0.5);
        assert!((motion.controls_state(false) - expect).abs() < 1e-9);
        assert_eq!(motion.progress(), 1.0, "the overview stays open");
        motion.step_progress(120.0, true, FULL);
        assert_eq!(motion.app_grid_progress(), Some(1.0));
        // A slow release short of half way goes back to the picker.
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.swipe_begin(0, false);
        motion.swipe_update(10, 90.0, 300.0);
        let (state, _) = motion.swipe_end(500, false, 300.0, FULL).unwrap();
        assert_eq!(state, CONTROLS_WINDOW_PICKER);
        // A fast swipe down from the app grid lands on the window picker
        // (its bound), never the desktop; animations off land at once.
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.swipe_begin(0, true);
        motion.swipe_update(10, -60.0, 300.0);
        assert_eq!(
            motion.swipe_end(10, false, 300.0, OFF),
            Some((CONTROLS_WINDOW_PICKER, 0.0))
        );
        assert_eq!(motion.controls_state(false), CONTROLS_WINDOW_PICKER);
        assert_eq!(motion.progress(), 1.0);
    }

    #[test]
    fn a_held_app_grid_swipe_draws_between_the_picker_and_the_grid() {
        let windows = [win(1, 0, 320, 182, 640, 420)];
        let picker = layout(output(), 32, &[0], 0, &windows);
        let grid = app_grid_layout(output(), 32, &[0], 0, &windows);
        let resting = |motion: &OverviewMotion, app_grid| {
            motion.resting(0, app_grid, |workspace, grid| {
                if grid {
                    app_grid_layout(output(), 32, &[0], workspace, &windows)
                } else {
                    layout(output(), 32, &[0], workspace, &windows)
                }
            })
        };
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &picker, cues(false, false), None, AWAY);
        assert_eq!(resting(&motion, false), picker);
        motion.swipe_begin(0, false);
        motion.swipe_update(10, 75.0, 300.0);
        let held = resting(&motion, false);
        let mut expect = blend(&picker, &grid, 0.25);
        shape_app_grid(&mut expect, &picker, &grid, 0.25);
        assert_eq!(held, expect);
        motion.step_scene(16.0, &held, cues(false, false), None, AWAY);
        // The release sets the app grid at once; the swipe draws the way
        // there, so no 250 ms picker/grid morph runs on top.
        motion.swipe_end(20, false, 300.0, FULL).unwrap();
        motion.step_progress(16.0, true, FULL);
        let easing = resting(&motion, true);
        motion.step_scene(16.0, &easing, cues(true, false), None, AWAY);
        assert!(motion.diagnostics()["morph"].is_null());
        motion.step_progress(1000.0, true, FULL);
        motion.step_scene(0.0, &grid, cues(true, false), None, AWAY);
        motion.step_scene(0.0, &grid, cues(true, false), None, AWAY);
        assert_eq!(motion.app_grid_progress(), None);
        assert_eq!(resting(&motion, true), grid);
        assert!(motion.diagnostics()["morph"].is_null());
    }

    #[test]
    fn an_overview_workspace_swipe_follows_and_settles_across_workspaces() {
        let windows = [win(1, 0, 320, 182, 640, 420), win(2, 1, 320, 182, 640, 420)];
        let strip = vec![0, 1, 2, 3];
        let at = |workspace| layout(output(), 32, &strip, workspace, &windows);
        let resting = |motion: &OverviewMotion| motion.resting(0, false, |w, _| at(w));
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &at(0), cues(false, false), None, AWAY);
        motion.scroll_begin(0, strip.clone(), 0, TOUCHPAD_BASE_WIDTH);
        // The strip follows the fingers, 400 units a workspace.
        motion.scroll_update(10, 200.0);
        assert_eq!(motion.workspace_scroll(), Some((&strip[..], 0.5)));
        assert_eq!(resting(&motion), blend(&at(0), &at(1), 0.5));
        // Long swipes: on past the next workspace, up to the last only.
        motion.scroll_update(20, 600.0);
        assert_eq!(motion.workspace_scroll().unwrap().1, 2.0);
        assert_eq!(resting(&motion), at(2));
        motion.scroll_update(30, 800.0);
        assert_eq!(motion.workspace_scroll().unwrap().1, 3.0);
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &at(0), cues(false, false), None, AWAY);
        // 180 units over 60 ms: 3 units/ms projects from 0.45 past 1.5,
        // so the release crosses two workspaces in one ease
        // (1.55 / (3 / 400) * 3 = 620 ms, under 400 * log2(3)).
        motion.scroll_begin(1000, strip.clone(), 0, TOUCHPAD_BASE_WIDTH);
        for i in 1..=6 {
            motion.scroll_update(1000 + 10 * i, 30.0);
        }
        assert_eq!(motion.scroll_end(1060, false, FULL), Some(2));
        let release = &motion.diagnostics()["scroll_release"];
        assert_eq!(release["target"], 2.0);
        let duration = release["duration_ms"].as_f64().unwrap();
        assert!((duration - 620.0).abs() < 1e-6, "{duration}");
        // It eases out-cubic; the switch it makes draws no 250 ms scroll
        // morph on top.
        motion.step_scene(
            duration / 2.0,
            &resting(&motion),
            cues(false, false),
            None,
            AWAY,
        );
        let mid = 0.45 + 1.55 * ease_out_cubic(0.5);
        assert!((motion.workspace_scroll().unwrap().1 - mid).abs() < 1e-9);
        motion.step_scene(0.0, &resting(&motion), cues(false, false), None, AWAY);
        assert!(motion.diagnostics()["morph"].is_null());
        // Fingers back down mid-ease catch the strip where it is drawn.
        motion.scroll_begin(2000, strip.clone(), 2, TOUCHPAD_BASE_WIDTH);
        assert!((motion.workspace_scroll().unwrap().1 - mid).abs() < 1e-9);
        motion.scroll_update(2010, 0.0);
        assert_eq!(motion.scroll_end(2400, false, FULL), Some(2));
        motion.step_scene(1000.0, &at(2), cues(false, false), None, AWAY);
        motion.step_scene(0.0, &at(2), cues(false, false), None, AWAY);
        assert_eq!(motion.workspace_scroll(), None);
        assert!(motion.diagnostics()["morph"].is_null());
        // Animations off: the release lands at once.
        motion.scroll_begin(3000, strip.clone(), 2, TOUCHPAD_BASE_WIDTH);
        motion.scroll_update(3010, -400.0);
        assert_eq!(motion.scroll_end(3500, false, OFF), Some(1));
        assert_eq!(motion.workspace_scroll().unwrap().1, 1.0);
    }

    #[test]
    fn a_vertical_overview_swipe_takes_300_units_a_workspace() {
        use crate::touchpad_swipe::TOUCHPAD_BASE_HEIGHT;
        let windows = [win(1, 0, 320, 182, 640, 420), win(2, 1, 320, 182, 640, 420)];
        let strip = vec![0, 1, 2, 3];
        let at = |workspace| {
            layout_directed(
                output(),
                32,
                &strip,
                workspace,
                &windows,
                false,
                Arrangement::of(SessionMode::Scroll, false),
            )
        };
        // 150 units hold the column half way, where sideways needs 200.
        for (distance, travel) in [(TOUCHPAD_BASE_HEIGHT, 150.0), (TOUCHPAD_BASE_WIDTH, 200.0)] {
            let mut motion = OverviewMotion::default();
            opened(&mut motion);
            motion.step_scene(0.0, &at(0), cues(false, false), None, AWAY);
            motion.scroll_begin(0, strip.clone(), 0, distance);
            motion.scroll_update(10, travel);
            assert_eq!(motion.workspace_scroll(), Some((&strip[..], 0.5)));
            let held = motion.resting(0, false, |w, _| at(w));
            assert_eq!(held, blend(&at(0), &at(1), 0.5));
            let rect = |l: &OverviewLayout| {
                let card = l.cards.iter().find(|c| c.workspace == 0);
                card.unwrap().rect
            };
            assert!(rect(&held).loc.y < rect(&at(0)).loc.y);
        }
        // The sideways test's flick (180 units over 60 ms) starts from 0.6
        // here, not 0.45, and its release keeps the fingers' speed at the
        // same 300 units: 1.4 / (3 / 300) * 3 = 420 ms.
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.scroll_begin(1000, strip.clone(), 0, TOUCHPAD_BASE_HEIGHT);
        for i in 1..=6 {
            motion.scroll_update(1000 + 10 * i, 30.0);
        }
        assert!((motion.workspace_scroll().unwrap().1 - 0.6).abs() < 1e-9);
        assert_eq!(motion.scroll_end(1060, false, FULL), Some(2));
        let release = &motion.diagnostics()["scroll_release"];
        let duration = release["duration_ms"].as_f64().unwrap();
        assert!((duration - 420.0).abs() < 1e-6, "{duration}");
    }

    #[test]
    fn a_held_overview_swipe_scrolls_the_cards_the_other_way_right_to_left() {
        let strip = vec![0, 1, 2, 3];
        let held = |rtl, travel| {
            let at = |workspace| {
                layout_directed(
                    output(),
                    32,
                    &strip,
                    workspace,
                    &[],
                    false,
                    Arrangement::of(SessionMode::Gnome, rtl),
                )
            };
            let mut motion = OverviewMotion::default();
            opened(&mut motion);
            motion.step_scene(0.0, &at(0), cues(false, false), None, AWAY);
            motion.scroll_begin(0, strip.clone(), 0, TOUCHPAD_BASE_WIDTH);
            motion.scroll_update(10, travel);
            motion.resting(0, false, |w, _| at(w))
        };
        let x_of = |l: &OverviewLayout, w| {
            l.cards
                .iter()
                .find(|c| c.workspace == w)
                .unwrap()
                .rect
                .loc
                .x
        };
        // Towards the next workspace the row moves left, or right in RTL,
        // where the next workspace comes in from the left.
        assert!(x_of(&held(false, 160.0), 0) < x_of(&held(false, 0.0), 0));
        let (rest, swiped) = (held(true, 0.0), held(true, 160.0));
        assert!(x_of(&swiped, 0) > x_of(&rest, 0));
        assert!(x_of(&swiped, 1) > x_of(&rest, 1));
        assert!(x_of(&swiped, 1) < x_of(&swiped, 0));
        for pair in swiped.thumbnails.windows(2) {
            assert!(pair[0].rect.loc.x > pair[1].rect.loc.x);
        }
    }

    fn cues(app_grid: bool, search: bool) -> OverviewCues {
        OverviewCues {
            open: true,
            app_grid,
            search,
            motion: FULL,
        }
    }

    const AWAY: Point<f64, Logical> = Point::new(-10.0, -10.0);

    #[test]
    fn the_app_grid_swap_morphs_out_sine_over_250_ms() {
        let windows = [win(1, 0, 320, 182, 640, 420)];
        let picker = layout(output(), 32, &[0], 0, &windows);
        let grid = app_grid_layout(output(), 32, &[0], 0, &windows);
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &picker, cues(false, false), None, AWAY);
        motion.step_scene(0.0, &grid, cues(true, false), None, AWAY);
        assert_eq!(motion.diagnostics()["morph"]["cause"], "app-grid");
        assert_eq!(motion.diagnostics()["morph"]["curve"], "ease-out-sine");
        motion.step_scene(125.0, &grid, cues(true, false), None, AWAY);
        let mid = motion.scene(&grid, None, AWAY, output(), 32, &windows);
        let p = ease_out_sine(0.5);
        let mut expect = blend(&picker, &grid, p);
        shape_app_grid(&mut expect, &picker, &grid, p);
        assert_eq!(mid.cards[0].rect, expect.cards[0].rect);
        // The previews are not a straight blend of the rests: GNOME's
        // values are held by
        // `the_app_grid_swap_previews_match_the_gnome_51_capture`.
        assert_eq!(mid.previews, expect.previews);
        motion.step_scene(125.0, &grid, cues(true, false), None, AWAY);
        assert_eq!(
            motion.scene(&grid, None, AWAY, output(), 32, &windows),
            grid
        );
    }

    #[test]
    fn a_workspace_switch_scrolls_out_cubic_and_new_windows_scale_in() {
        let windows = [win(1, 0, 320, 182, 640, 420), win(2, 1, 320, 182, 640, 420)];
        let first = layout(output(), 32, &[0, 1], 0, &windows);
        let second = layout(output(), 32, &[0, 1], 1, &windows);
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &first, cues(false, false), None, AWAY);
        motion.step_scene(0.0, &second, cues(false, false), None, AWAY);
        let d = motion.diagnostics();
        assert_eq!(d["morph"]["cause"], "workspace");
        assert_eq!(d["morph"]["curve"], "ease-out-cubic");
        motion.step_scene(125.0, &second, cues(false, false), None, AWAY);
        let mid = motion.scene(&second, None, AWAY, output(), 32, &windows);
        let active = mid.cards.iter().find(|c| c.workspace == 1).unwrap().rect;
        let was = first.cards.iter().find(|c| c.workspace == 1).unwrap().rect;
        assert_eq!(
            active,
            lerp_rect(was, second.cards[0].rect, ease_out_cubic(0.5))
        );

        // A window mapped while the overview is open scales in about
        // its slot's center over 250 ms.
        let more = [windows[0], windows[1], win(3, 1, 0, 32, 640, 420)];
        let grown = layout(output(), 32, &[0, 1], 1, &more);
        motion.step_scene(250.0, &second, cues(false, false), None, AWAY);
        motion.step_scene(0.0, &grown, cues(false, false), None, AWAY);
        assert_eq!(motion.diagnostics()["morph"]["cause"], "windows");
        motion.step_scene(NEW_PREVIEW_MS / 2.0, &grown, cues(false, false), None, AWAY);
        let mid = motion.scene(&grown, None, AWAY, output(), 32, &more);
        let target = grown
            .previews
            .iter()
            .find(|p| p.id == 3 && p.active)
            .unwrap();
        let shown = mid.previews.iter().find(|p| p.id == 3 && p.active).unwrap();
        let k = ease_out_cubic(0.5);
        assert!((shown.scale - target.scale * k).abs() < 1e-9);
        let center = |r: Rectangle<i32, Logical>| (r.loc.x + r.size.w / 2, r.loc.y + r.size.h / 2);
        let (a, b) = (center(shown.rect), center(target.rect));
        assert!((a.0 - b.0).abs() <= 1 && (a.1 - b.1).abs() <= 1);
    }

    /// `dash-add` of the GNOME 51.2 dash capture (run 51888072513): the
    /// started app's `WindowPreview` scales in.
    #[test]
    fn a_new_preview_scales_in_as_in_the_gnome_51_capture() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/gnome-reference/overview-dash-reference.json"
        ))
        .unwrap();
        let add = &reference["directions"][0];
        assert_eq!(add["name"], "dash-add");
        let scales: Vec<_> = (add["transitions"].as_array().unwrap().iter())
            .filter(|t| t["target"] == "Gjs_ui_windowPreview_WindowPreview")
            .collect();
        assert_eq!(scales.len(), 2);
        for t in &scales {
            assert_eq!(t["mode"], "EASE_OUT_CUBIC");
            assert_eq!(t["duration_ms"], NEW_PREVIEW_MS);
            assert_eq!(t["delay_ms"], 0);
        }

        let windows = [win(1, 0, 320, 182, 640, 420), win(2, 0, 0, 32, 640, 420)];
        let before = layout(output(), 32, &[0, 1], 0, &windows[..1]);
        let after = layout(output(), 32, &[0, 1], 0, &windows);
        let target = *after
            .previews
            .iter()
            .find(|p| p.id == 2 && p.active)
            .unwrap();
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &before, cues(false, false), None, AWAY);
        motion.step_scene(0.0, &after, cues(false, false), None, AWAY);
        assert_eq!(motion.diagnostics()["morph"]["cause"], "windows");
        let mut at = 0.0;
        for ms in [0.0, 50.0, 125.0, 200.0, 249.0, NEW_PREVIEW_MS] {
            motion.step_scene(ms - at, &after, cues(false, false), None, AWAY);
            at = ms;
            let scene = motion.scene(&after, None, AWAY, output(), 32, &windows);
            let shown = scene.previews.iter().find(|p| p.id == 2 && p.active);
            let shown = shown.unwrap();
            let k = ease_out_cubic(ms / NEW_PREVIEW_MS);
            assert!((shown.scale - target.scale * k).abs() < 1e-9, "{ms} ms");
            assert_eq!(shown.rect, scale_about_center(target.rect, k), "{ms} ms");
            let exact = scale_exact_about_center(target.exact, k);
            assert_eq!(shown.exact, exact, "{ms} ms");
        }
        assert!(!motion.animating());
    }

    /// The `dash-add` curve of the GNOME 51.2 capture, beside a strip that
    /// gains a thumbnail at once: GNOME's `_doAddWindow` eases the new
    /// clone whatever the thumbnails do.
    #[test]
    fn a_new_preview_scales_in_beside_a_changing_strip() {
        let w = |id, ws| win(id, ws, 320, 182, 640, 420);
        let windows = [w(1, 0), w(3, 1), w(4, 2), w(2, 0)];
        let before = layout(output(), 32, &[0, 1], 0, &windows[..2]);
        let after = layout(output(), 32, &[0, 1, 2], 0, &windows);
        assert!(!before.thumbnails.is_empty());
        assert!(after.thumbnails.len() > before.thumbnails.len());
        let target = *after
            .previews
            .iter()
            .find(|p| p.id == 2 && p.active)
            .unwrap();
        for slow in [1.0, 2.0] {
            let cues = OverviewCues {
                motion: MotionPolicy::new(tuna_shell_control::motion::MotionLevel::Full, slow),
                ..cues(false, false)
            };
            let mut motion = OverviewMotion::default();
            opened(&mut motion);
            motion.step_scene(0.0, &before, cues, None, AWAY);
            motion.step_scene(0.0, &after, cues, None, AWAY);
            let d = motion.diagnostics();
            assert_eq!(d["morph"]["cause"], "thumbnails");
            assert_eq!(d["morph"]["duration_ms"], 2.0 * THUMBNAIL_MS * slow);
            let mut at = 0.0;
            for ms in [0.0, 50.0, 125.0, 200.0, 249.0, NEW_PREVIEW_MS, 400.0] {
                motion.step_scene((ms - at) * slow, &after, cues, None, AWAY);
                at = ms;
                let scene = motion.scene(&after, None, AWAY, output(), 32, &windows);
                let shown = scene.previews.iter().find(|p| p.id == 2 && p.active);
                let shown = shown.unwrap();
                let k = ease_out_cubic(ms / NEW_PREVIEW_MS);
                let at = format!("{ms} ms, slow-down {slow}");
                assert!((shown.scale - target.scale * k).abs() < 1e-9, "{at}");
                assert_eq!(shown.rect, scale_about_center(target.rect, k), "{at}");
                let exact = scale_exact_about_center(target.exact, k);
                assert_eq!(shown.exact, exact, "{at}");
            }
            assert!(!motion.animating());
        }

        // Replaced while the preview is still arriving: it carries on from
        // where it is drawn.
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &before, cues(false, false), None, AWAY);
        motion.step_scene(0.0, &after, cues(false, false), None, AWAY);
        motion.step_scene(125.0, &after, cues(false, false), None, AWAY);
        let shown = |motion: &OverviewMotion, base: &OverviewLayout| {
            let scene = motion.scene(base, None, AWAY, output(), 32, &windows);
            *scene
                .previews
                .iter()
                .find(|p| p.id == 2 && p.active)
                .unwrap()
        };
        let drawn = shown(&motion, &after);
        let back = layout(output(), 32, &[0, 1], 0, &[w(1, 0), w(3, 1), w(2, 0)]);
        motion.step_scene(0.0, &back, cues(false, false), None, AWAY);
        assert_eq!(shown(&motion, &back).rect, drawn.rect);
        for _ in 0..8 {
            motion.step_scene(50.0, &back, cues(false, false), None, AWAY);
            let size = shown(&motion, &back).rect.size;
            assert!(size.w >= drawn.rect.size.w && size.h >= drawn.rect.size.h);
        }
    }

    /// The `dash-add` curve again, for an empty active workspace whose first
    /// window brings the thumbnails strip with it (not captured: GNOME's
    /// `_doAddWindow` eases every new clone, whatever the thumbnails do).
    #[test]
    fn a_new_preview_scales_in_as_the_strip_first_appears() {
        let windows = [win(1, 0, 320, 182, 640, 420), win(2, 1, 320, 182, 640, 420)];
        let before = layout(output(), 32, &[0, 1], 1, &windows[..1]);
        let after = layout(output(), 32, &[0, 1], 1, &windows);
        assert!(before.thumbnails.is_empty() && !after.thumbnails.is_empty());
        assert!(!before.previews.iter().any(|p| p.active));
        let target = *after
            .previews
            .iter()
            .find(|p| p.id == 2 && p.active)
            .unwrap();
        for slow in [1.0, 2.0] {
            let cues = OverviewCues {
                motion: MotionPolicy::new(tuna_shell_control::motion::MotionLevel::Full, slow),
                ..cues(false, false)
            };
            let mut motion = OverviewMotion::default();
            opened(&mut motion);
            motion.step_scene(0.0, &before, cues, None, AWAY);
            motion.step_scene(0.0, &after, cues, None, AWAY);
            assert_eq!(motion.diagnostics()["morph"]["cause"], "thumbnails");
            let mut at = 0.0;
            for ms in [0.0, 50.0, 125.0, 200.0, 249.0, NEW_PREVIEW_MS] {
                motion.step_scene((ms - at) * slow, &after, cues, None, AWAY);
                at = ms;
                let scene = motion.scene(&after, None, AWAY, output(), 32, &windows);
                let shown = scene.previews.iter().find(|p| p.id == 2 && p.active);
                let shown = shown.unwrap();
                let k = ease_out_cubic(ms / NEW_PREVIEW_MS);
                let at = format!("{ms} ms, slow-down {slow}");
                // It scales about its slot in the card as it is, which
                // is larger until the strip has taken its room.
                let card = scene.cards.iter().find(|c| c.active).unwrap().rect;
                let slot = |card: Rectangle<i32, Logical>| {
                    let pad = Point::from((PICKER_PAD_X, PICKER_PAD_Y));
                    let picker = Rectangle::new(card.loc - pad, card.size + (pad + pad).to_size());
                    let sizes = [(2, windows[1].geometry)];
                    let (_, work) = after.area.unwrap();
                    window_slots_along(work, 800, picker, &sizes, PREVIEW_SPACING, after.axis)[0]
                };
                let ((_, now, scale), (_, rest_rect, rest_scale)) =
                    (slot(card), slot(after.cards[0].rect));
                let grown = scale / rest_scale;
                assert!(
                    (shown.scale - target.scale * grown * k).abs() < 1e-9,
                    "{at}"
                );
                let center = |r: Rectangle<f64, Logical>| r.loc + r.size.downscale(2.0).to_point();
                let size = target.exact.size.upscale(grown);
                let moved = center(now.to_f64()) - center(rest_rect.to_f64());
                let slotted = Rectangle::new(
                    center(target.exact) + moved - size.downscale(2.0).to_point(),
                    size,
                );
                let exact = scale_exact_about_center(slotted, k);
                assert_eq!(shown.exact, exact, "{at}");
                assert_eq!(shown.rect, exact.to_i32_round(), "{at}");
                // The strip and the cards ease over the same 250 ms.
                let e = ease_out_quad(ms / STRIP_SHOW_MS);
                let h = (f64::from(after.thumbnails[0].rect.size.h) * e).round();
                assert_eq!(f64::from(scene.thumbnails[0].rect.size.h), h, "{at}");
                let rest = blend(&before, &after, strip_room(e, 800 - 32));
                assert_eq!(scene.cards, rest.cards, "{at}");
            }
            assert!(!motion.animating());
        }

        // The strip goes again while the preview is still arriving: it
        // carries on from where it is drawn.
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &before, cues(false, false), None, AWAY);
        motion.step_scene(0.0, &after, cues(false, false), None, AWAY);
        motion.step_scene(125.0, &after, cues(false, false), None, AWAY);
        let shown = |motion: &OverviewMotion, base: &OverviewLayout| {
            let scene = motion.scene(base, None, AWAY, output(), 32, &windows);
            *scene
                .previews
                .iter()
                .find(|p| p.id == 2 && p.active)
                .unwrap()
        };
        let drawn = shown(&motion, &after);
        let alone = layout(output(), 32, &[1], 1, &windows[1..]);
        assert!(alone.thumbnails.is_empty());
        motion.step_scene(0.0, &alone, cues(false, false), None, AWAY);
        assert_eq!(shown(&motion, &alone).rect, drawn.rect);
        let end = *alone
            .previews
            .iter()
            .find(|p| p.id == 2 && p.active)
            .unwrap();
        let between = |v: i32, a: i32, b: i32| v >= a.min(b) && v <= a.max(b);
        for _ in 0..6 {
            motion.step_scene(50.0, &alone, cues(false, false), None, AWAY);
            let size = shown(&motion, &alone).rect.size;
            assert!(between(size.w, drawn.rect.size.w, end.rect.size.w));
            assert!(between(size.h, drawn.rect.size.h, end.rect.size.h));
        }
        assert!(!motion.animating());
    }

    #[test]
    fn the_thumbnail_strip_turns_back_from_where_it_is() {
        use tuna_shell_control::motion::MotionLevel;
        let one = [win(1, 0, 320, 182, 640, 420)];
        let two = [one[0], win(2, 1, 320, 182, 640, 420)];
        let before = layout(output(), 32, &[0, 1], 0, &one);
        let after = layout(output(), 32, &[0, 1], 0, &two);
        assert!(before.thumbnails.is_empty() && after.thumbnails.len() == 3);
        let slowed = OverviewCues {
            motion: MotionPolicy::new(MotionLevel::Full, 2.0),
            ..cues(false, false)
        };
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &before, slowed, None, AWAY);
        motion.step_scene(0.0, &after, slowed, None, AWAY);
        assert_eq!(motion.diagnostics()["morph"]["duration_ms"], 500.0);
        motion.step_scene(100.0, &after, slowed, None, AWAY);
        let mid = drawn(&motion, &after);
        let h = mid.thumbnails[0].rect.size.h;
        assert!(h > 0 && h < after.thumbnails[0].rect.size.h, "{h}");
        motion.step_scene(0.0, &before, slowed, None, AWAY);
        let turned = drawn(&motion, &before);
        assert_eq!(places(&turned), places(&mid));
        assert_eq!(turned.cards[0].rect, mid.cards[0].rect);
        motion.step_scene(500.0, &before, slowed, None, AWAY);
        assert_eq!(drawn(&motion, &before), before);

        for level in [MotionLevel::FadeOnly, MotionLevel::Off] {
            let cues = OverviewCues {
                motion: MotionPolicy::new(level, 1.0),
                ..cues(false, false)
            };
            let mut motion = OverviewMotion::default();
            opened(&mut motion);
            motion.step_scene(0.0, &before, cues, None, AWAY);
            motion.step_scene(0.0, &after, cues, None, AWAY);
            assert_eq!(drawn(&motion, &after), after, "{level:?}");
        }
    }

    /// A thumbnail as GNOME 51.2 drew it: the actor's left edge and opacity
    /// (0 to 255). Its top and size follow from the edge's fraction: 43x26
    /// at y 102, or `slide-position` 1, three quarters of that about the
    /// same center.
    type Sampled = (f64, f64, f64, f64, f64);

    const fn at_rest(x: f64) -> Option<Sampled> {
        Some((x, 102.0, 43.0, 26.0, 255.0))
    }

    const fn slid_out(x: f64, opacity: f64) -> Option<Sampled> {
        Some((x, 105.25, 32.25, 19.5, opacity))
    }

    /// GNOME 51.2's thumbnails at 0, 50, ... 450 ms (capture run
    /// 51787792910, 1280x800, image `068dd500ee19`,
    /// `overview-thumbnails.js`). Adding: `collapse-fraction` 1 to 0 over
    /// 200 ms, then `slide-position` 1 to 0 over 200 ms. Removing:
    /// `slide-position` 0 to 1, then `collapse-fraction` 0 to 1. All
    /// `EASE_OUT_QUAD`, the second starting as the first ends.
    fn gnome_thumbnail_add() -> [Vec<Option<Sampled>>; 10] {
        let others = |x: f64| [at_rest(x), at_rest(x + 49.0), at_rest(x + 98.0)];
        let row = |x: f64, new: Option<Sampled>| {
            let mut row = others(x).to_vec();
            row.push(new);
            row
        };
        [
            row(578.0, slid_out(724.375, 0.0)),
            row(563.0, slid_out(712.375, 0.0)),
            row(553.0, slid_out(703.375, 0.0)),
            row(547.0, slid_out(699.375, 0.0)),
            row(545.0, slid_out(697.375, 0.0)),
            row(545.0, Some((695.0234, 103.8281, 36.9531, 22.3438, 111.0))),
            row(545.0, Some((693.3438, 102.8125, 40.3125, 24.375, 191.0))),
            row(545.0, Some((692.3359, 102.2031, 42.3281, 25.5938, 239.0))),
            row(545.0, at_rest(692.0)),
            row(545.0, at_rest(692.0)),
        ]
    }

    fn gnome_thumbnail_collapse() -> [Vec<Option<Sampled>>; 10] {
        let row = |a: f64, gone: Option<Sampled>, c: f64, d: f64| {
            let mut row = vec![at_rest(a)];
            row.extend(gone.map(Some));
            row.extend([at_rest(c), at_rest(d)]);
            row
        };
        let leaving = |x, y, w, h, opacity| -> Option<Sampled> { Some((x, y, w, h, opacity)) };
        [
            row(545.0, at_rest(594.0), 643.0, 692.0),
            row(
                545.0,
                leaving(596.3516, 103.4219, 38.2969, 23.1562, 143.0),
                643.0,
                692.0,
            ),
            row(
                545.0,
                leaving(598.0312, 104.4375, 34.9375, 21.125, 63.0),
                643.0,
                692.0,
            ),
            row(
                545.0,
                leaving(599.0391, 105.0469, 32.9219, 19.9062, 15.0),
                643.0,
                692.0,
            ),
            row(545.0, slid_out(599.375, 0.0), 643.0, 692.0),
            row(560.0, slid_out(611.375, 0.0), 636.0, 685.0),
            row(571.0, slid_out(620.375, 0.0), 632.0, 681.0),
            row(577.0, slid_out(625.375, 0.0), 629.0, 678.0),
            row(570.0, None, 619.0, 668.0),
            row(570.0, None, 619.0, 668.0),
        ]
    }

    /// Three thumbnails, then four (a window moved to the empty workspace),
    /// then three again (the second workspace emptied, later ones
    /// renumbered), as the capture's fixture.
    fn thumbnail_fixture() -> [(Vec<u32>, [OverviewWindow; 3]); 3] {
        let w = |id, ws| win(id, ws, 320, 182, 640, 420);
        [
            (vec![0, 1], [w(1, 0), w(2, 0), w(3, 1)]),
            (vec![0, 1, 2], [w(1, 2), w(2, 0), w(3, 1)]),
            (vec![0, 1], [w(1, 1), w(2, 0), w(3, 0)]),
        ]
    }

    fn thumbnail_scene(at: usize, arrangement: Arrangement) -> OverviewLayout {
        let (workspaces, windows) = &thumbnail_fixture()[at];
        layout_directed(output(), 32, workspaces, 0, windows, true, arrangement)
    }

    fn drawn(motion: &OverviewMotion, base: &OverviewLayout) -> OverviewLayout {
        motion.scene(base, None, AWAY, output(), 32, &[])
    }

    #[test]
    fn thumbnail_add_and_collapse_match_the_gnome_51_capture() {
        let row = Arrangement::default();
        let scenes = [0, 1, 2].map(|i| thumbnail_scene(i, row));
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &scenes[0], cues(false, false), None, AWAY);
        for (name, to, gnome) in [
            ("thumbnail-add", &scenes[1], gnome_thumbnail_add()),
            ("thumbnail-collapse", &scenes[2], gnome_thumbnail_collapse()),
        ] {
            motion.step_scene(0.0, to, cues(false, false), None, AWAY);
            let d = motion.diagnostics();
            assert_eq!(d["morph"]["cause"], "thumbnails");
            assert_eq!(d["morph"]["duration_ms"], 2.0 * THUMBNAIL_MS);
            for (i, sampled) in gnome.into_iter().enumerate() {
                if i > 0 {
                    motion.step_scene(50.0, to, cues(false, false), None, AWAY);
                }
                let scene = drawn(&motion, to);
                let ms = 50 * i;
                assert_eq!(scene.thumbnails.len(), sampled.len(), "{name} {ms}");
                for (card, theirs) in scene.thumbnails.iter().zip(sampled) {
                    let (x, y, w, h, opacity) = theirs.unwrap();
                    let r = card.rect.to_f64();
                    for (ours, theirs) in [(r.loc.x, x), (r.loc.y, y), (r.size.w, w), (r.size.h, h)]
                    {
                        assert!((ours - theirs).abs() <= 1.0, "{name} {ms}: {card:?}");
                    }
                    assert!(
                        (f64::from(card.alpha) * 255.0 - opacity).abs() <= 1.0,
                        "{name} {ms}: {card:?}"
                    );
                }
                // The miniature windows go with their thumbnails.
                let on: Vec<_> = scene
                    .previews
                    .iter()
                    .filter(|p| on_strip(&scene, p))
                    .collect();
                assert!(on.len() >= 2, "{name} {ms}: {on:?}");
                for p in on {
                    assert!(p.clip.unwrap().contains(p.rect.loc), "{name} {ms}: {p:?}");
                }
            }
            assert_eq!(drawn(&motion, to), *to, "{name} settled");
        }
    }

    /// GNOME 51.2's thumbnails strip appearing and going with the window
    /// picker open (`overview-thumbnails.js` `strip-appear` and
    /// `strip-disappear`, capture run 53140392834, 1280x800, image
    /// `bca46e960046`): at 0, 50, ... 600 ms the active workspace's card,
    /// its windows' previews and, while the strip shows, its three
    /// thumbnails (43 px wide, 49 px apart, paint opacity 255).
    #[test]
    fn the_thumbnail_strip_appears_and_goes_as_in_the_gnome_51_capture() {
        const APPEAR_CARD: [[f64; 4]; 13] = [
            [179.0078, 108.0, 921.9844, 553.0],
            [195.0156, 128.1602, 888.9688, 533.0],
            [209.0078, 143.8398, 861.9844, 517.0],
            [215.0, 151.4414, 850.0, 510.0],
            [215.0156, 152.1602, 848.9688, 509.0],
            [215.0156, 152.3984, 848.9688, 509.0],
            [215.0156, 152.3984, 848.9688, 509.0],
            [215.0156, 152.3984, 848.9688, 509.0],
            [215.0156, 152.3984, 848.9688, 509.0],
            [215.0156, 152.3984, 848.9688, 509.0],
            [215.0156, 152.3984, 848.9688, 509.0],
            [215.0156, 152.3984, 848.9688, 509.0],
            [215.0156, 152.3984, 848.9688, 509.0],
        ];
        const APPEAR_PREVIEW_2: [[f64; 4]; 13] = [
            [656.0, 96.0, 389.0, 273.0],
            [454.5625, 169.0977, 415.0, 291.0],
            [313.25, 220.3398, 424.0, 297.0],
            [226.0625, 248.1914, 427.0, 299.0],
            [195.0, 256.1602, 429.0, 300.0],
            [195.0, 256.3984, 429.0, 300.0],
            [195.0, 256.3984, 429.0, 300.0],
            [195.0, 256.3984, 429.0, 300.0],
            [195.0, 256.3984, 429.0, 300.0],
            [195.0, 256.3984, 429.0, 300.0],
            [195.0, 256.3984, 429.0, 300.0],
            [195.0, 256.3984, 429.0, 300.0],
            [195.0, 256.3984, 429.0, 300.0],
        ];
        const APPEAR_PREVIEW_3: [[f64; 4]; 13] = [
            [445.0, 400.0, 389.0, 273.0],
            [545.875, 340.0977, 415.0, 291.0],
            [610.0, 296.3398, 424.0, 297.0],
            [644.125, 267.1914, 427.0, 299.0],
            [655.0, 256.1602, 429.0, 300.0],
            [655.0, 256.3984, 429.0, 300.0],
            [655.0, 256.3984, 429.0, 300.0],
            [655.0, 256.3984, 429.0, 300.0],
            [655.0, 256.3984, 429.0, 300.0],
            [655.0, 256.3984, 429.0, 300.0],
            [655.0, 256.3984, 429.0, 300.0],
            [655.0, 256.3984, 429.0, 300.0],
            [655.0, 256.3984, 429.0, 300.0],
        ];
        const APPEAR_THUMBNAIL: [[f64; 4]; 13] = [
            [570.0, 102.0, 43.0, 0.0],
            [570.0, 102.0, 43.0, 9.3594],
            [570.0, 102.0, 43.0, 16.6406],
            [570.0, 102.0, 43.0, 21.8398],
            [570.0, 102.0, 43.0, 24.9609],
            [570.0, 102.0, 43.0, 26.0],
            [570.0, 102.0, 43.0, 26.0],
            [570.0, 102.0, 43.0, 26.0],
            [570.0, 102.0, 43.0, 26.0],
            [570.0, 102.0, 43.0, 26.0],
            [570.0, 102.0, 43.0, 26.0],
            [570.0, 102.0, 43.0, 26.0],
            [570.0, 102.0, 43.0, 26.0],
        ];
        const GO_CARD: [[f64; 4]; 13] = [
            [215.0156, 152.3984, 848.9688, 509.0],
            [209.0078, 143.8398, 861.9844, 517.0],
            [195.0156, 128.1602, 888.9688, 533.0],
            [186.0078, 116.9609, 906.9844, 544.0],
            [180.0156, 110.2383, 918.9688, 551.0],
            [179.0078, 108.0, 921.9844, 553.0],
            [179.0078, 108.0, 921.9844, 553.0],
            [179.0078, 108.0, 921.9844, 553.0],
            [179.0078, 108.0, 921.9844, 553.0],
            [179.0078, 108.0, 921.9844, 553.0],
            [179.0078, 108.0, 921.9844, 553.0],
            [179.0078, 108.0, 921.9844, 553.0],
            [179.0078, 108.0, 921.9844, 553.0],
        ];
        const GO_PREVIEW_1: [[f64; 4]; 13] = [
            [443.9297, 265.6484, 0.0, 0.0],
            [353.0742, 196.9922, 177.6328, 124.4414],
            [288.5, 144.5117, 294.0, 206.1914],
            [252.25, 113.5352, 358.4883, 250.8477],
            [236.5508, 99.3242, 384.8984, 269.8242],
            [234.0, 96.0, 389.0, 273.0],
            [234.0, 96.0, 389.0, 273.0],
            [234.0, 96.0, 389.0, 273.0],
            [234.0, 96.0, 389.0, 273.0],
            [234.0, 96.0, 389.0, 273.0],
            [234.0, 96.0, 389.0, 273.0],
            [234.0, 96.0, 389.0, 273.0],
            [234.0, 96.0, 389.0, 273.0],
        ];
        const GO_PREVIEW_2: [[f64; 4]; 13] = [
            [195.0, 256.3984, 429.0, 300.0],
            [393.3125, 197.0898, 400.0, 280.0],
            [535.0, 145.1602, 388.0, 272.0],
            [624.4375, 112.2109, 386.0, 270.0],
            [655.0, 98.2383, 388.0, 272.0],
            [656.0, 96.0, 389.0, 273.0],
            [656.0, 96.0, 389.0, 273.0],
            [656.0, 96.0, 389.0, 273.0],
            [656.0, 96.0, 389.0, 273.0],
            [656.0, 96.0, 389.0, 273.0],
            [656.0, 96.0, 389.0, 273.0],
            [656.0, 96.0, 389.0, 273.0],
            [656.0, 96.0, 389.0, 273.0],
        ];
        const GO_PREVIEW_3: [[f64; 4]; 13] = [
            [655.0, 256.3984, 429.0, 300.0],
            [565.4375, 322.2148, 400.0, 280.0],
            [497.75, 365.6602, 388.0, 272.0],
            [459.125, 393.4609, 386.0, 270.0],
            [445.0, 401.2383, 388.0, 272.0],
            [445.0, 400.0, 389.0, 273.0],
            [445.0, 400.0, 389.0, 273.0],
            [445.0, 400.0, 389.0, 273.0],
            [445.0, 400.0, 389.0, 273.0],
            [445.0, 400.0, 389.0, 273.0],
            [445.0, 400.0, 389.0, 273.0],
            [445.0, 400.0, 389.0, 273.0],
            [445.0, 400.0, 389.0, 273.0],
        ];
        const GO_THUMBNAIL: [[f64; 4]; 5] = [
            [570.0, 102.0, 43.0, 26.0],
            [570.0, 102.0, 43.0, 16.6406],
            [570.0, 102.0, 43.0, 9.3594],
            [570.0, 102.0, 43.0, 4.1602],
            [570.0, 102.0, 43.0, 1.0391],
        ];

        let w = |id, ws, x, y| win(id, ws, x, y, 500, 350);
        let scene = |moved| {
            let windows = [w(1, moved, 100, 50), w(2, 0, 300, 50), w(3, 0, 400, 400)];
            layout(output(), 32, &[0, 1], 0, &windows)
        };
        let (bare, full) = (scene(0), scene(1));
        assert!(bare.thumbnails.is_empty() && full.thumbnails.len() == 3);
        let close = |ours: Rectangle<f64, Logical>, [x, y, w, h]: [f64; 4], what: &str| {
            let ours = [ours.loc.x, ours.loc.y, ours.size.w, ours.size.h];
            let off = ours
                .iter()
                .zip([x, y, w, h])
                .any(|(a, b)| (a - b).abs() > 1.5);
            assert!(!off, "{what}: {ours:?}, GNOME {:?}", [x, y, w, h]);
        };
        // The moved window on the other workspace, appearing only.
        const MOVED: [[f64; 4]; 13] = [
            [1624.5313, 384.2656, 0.0, 0.0],
            [1482.6133, 318.1641, 217.8945, 152.7539],
            [1389.5039, 279.5859, 350.0547, 245.4063],
            [1344.5664, 259.4609, 417.9258, 292.9883],
            [1330.0977, 251.3984, 442.9258, 310.5195],
            [1328.3086, 250.3906, 446.5, 313.0195],
            [1328.3086, 250.3906, 446.5, 313.0195],
            [1328.3086, 250.3906, 446.5, 313.0195],
            [1328.3086, 250.3906, 446.5, 313.0195],
            [1328.3086, 250.3906, 446.5, 313.0195],
            [1328.3086, 250.3906, 446.5, 313.0195],
            [1328.3086, 250.3906, 446.5, 313.0195],
            [1328.3086, 250.3906, 446.5, 313.0195],
        ];
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &bare, cues(false, false), None, AWAY);
        for (name, to, card, previews, thumbnails) in [
            (
                "strip-appear",
                &full,
                APPEAR_CARD,
                vec![(2, APPEAR_PREVIEW_2), (3, APPEAR_PREVIEW_3)],
                &APPEAR_THUMBNAIL[..],
            ),
            (
                "strip-disappear",
                &bare,
                GO_CARD,
                vec![(1, GO_PREVIEW_1), (2, GO_PREVIEW_2), (3, GO_PREVIEW_3)],
                &GO_THUMBNAIL[..],
            ),
        ] {
            motion.step_scene(0.0, to, cues(false, false), None, AWAY);
            assert_eq!(motion.diagnostics()["morph"]["cause"], "thumbnails");
            for i in 0..13 {
                if i > 0 {
                    motion.step_scene(50.0, to, cues(false, false), None, AWAY);
                }
                let scene = drawn(&motion, to);
                let at = format!("{name} {} ms", 50 * i);
                let active = scene.cards.iter().find(|c| c.active).unwrap();
                close(active.rect.to_f64(), card[i], &format!("{at} card"));
                assert_eq!(active.alpha, 1.0, "{at} card");
                // Window 1 is not in flight between workspaces.
                let moved = |p: &&Preview| p.id == 1 && !on_strip(&scene, p);
                let copies: Vec<_> = scene.previews.iter().filter(moved).collect();
                assert!(copies.len() <= 1, "{at}: {copies:?}");
                if name == "strip-appear" {
                    let beside = scene.cards.iter().find(|c| !c.active).unwrap();
                    let p = copies[0];
                    assert_eq!(p.clip, Some(beside.rect), "{at}");
                    close(p.exact, MOVED[i], &format!("{at} moved window"));
                    assert!(p.alpha == 1.0 || MOVED[i][2] == 0.0, "{at}: {p:?}");
                }
                let shown: Vec<_> = scene.previews.iter().filter(|p| p.clip.is_none()).collect();
                assert_eq!(shown.len(), previews.len(), "{at}: {shown:?}");
                for (id, gnome) in &previews {
                    let p = shown.iter().find(|p| p.id == *id).unwrap();
                    close(p.exact, gnome[i], &format!("{at} preview {id}"));
                    // A preview with no size yet paints nothing.
                    assert!(p.alpha == 1.0 || gnome[i][2] == 0.0, "{at}: {p:?}");
                }
                let Some([x, y, w, h]) = thumbnails.get(i).copied() else {
                    assert!(
                        to.thumbnails.len() == 3
                            || scene.thumbnails.iter().all(|t| t.rect.size.h == 0),
                        "{at}: {:?}",
                        scene.thumbnails
                    );
                    if to.thumbnails.is_empty() {
                        continue;
                    }
                    let last = thumbnails[thumbnails.len() - 1];
                    assert_eq!(scene.thumbnails.len(), 3, "{at}");
                    close(scene.thumbnails[0].rect.to_f64(), last, &at);
                    continue;
                };
                assert_eq!(scene.thumbnails.len(), 3, "{at}");
                for (n, t) in scene.thumbnails.iter().enumerate() {
                    let gnome = [x + 49.0 * n as f64, y, w, h];
                    close(t.rect.to_f64(), gnome, &format!("{at} thumbnail {n}"));
                    assert_eq!(t.alpha, 1.0, "{at} thumbnail {n}");
                }
            }
            assert_eq!(drawn(&motion, to), *to, "{name} settled");
        }
    }

    /// In scroll mode a workspace's previews stay in one horizontal row,
    /// left to right in the strip's column order, however many windows the
    /// card holds (#4159). GNOME's spread wraps the same windows.
    #[test]
    fn scroll_mode_lays_every_workspace_in_one_row_in_strip_order() {
        let column = Arrangement {
            axis: WorkspaceAxis::Column,
            rtl: false,
        };
        // Ids run against the strip: the leftmost column has the highest
        // id. Heights differ, as columns' do.
        let windows: Vec<_> = (0..9)
            .map(|n| {
                let h = 300 + 40 * (n % 3);
                win(9 - u64::from(n as u32), 0, 20 + 150 * n, 180, 140, h)
            })
            .chain((0..6).map(|n| win(20 + n, 1, 20 + 150 * n as i32, 180, 140, 400)))
            .collect();
        let order = |ws: u32| -> Vec<u64> {
            let mut strip: Vec<_> = windows.iter().filter(|w| w.workspace == ws).collect();
            strip.sort_by_key(|w| w.geometry.loc.x);
            strip.iter().map(|w| w.id).collect()
        };
        let rows = |previews: &[&Preview]| {
            // One row centres its previews on a line; wrapped rows do not.
            let mut rows: Vec<i32> = previews
                .iter()
                .map(|p| 2 * p.rect.loc.y + p.rect.size.h)
                .collect();
            rows.sort_unstable();
            rows.dedup_by(|a, b| (*a - *b).abs() <= 2);
            rows.len()
        };
        // The active card spreads its windows; the others show the strip
        // as it is, in miniature.
        for active in [0, 1] {
            let mut scene = layout_directed(output(), 32, &[0, 1], active, &windows, true, column);
            pan_row(&mut scene, None);
            let mut previews: Vec<&Preview> = scene.previews.iter().filter(|p| p.active).collect();
            assert_eq!(previews.len(), order(active).len());
            previews.sort_by_key(|p| p.rect.loc.x);
            assert_eq!(rows(&previews), 1, "workspace {active} wrapped");
            assert_eq!(
                previews.iter().map(|p| p.id).collect::<Vec<_>>(),
                order(active),
                "workspace {active} left the strip's order"
            );
            let card = scene.cards.iter().find(|c| c.active).unwrap().rect;
            // A row wider than the card pans, and is clipped to it.
            for p in previews.iter().filter(|_| scene.row.is_some()) {
                assert_eq!(p.clip, Some(card));
            }
            for p in previews.iter().filter(|_| scene.row.is_none()) {
                assert!(
                    p.rect.loc.x >= card.loc.x - PICKER_PAD_X,
                    "{p:?} in {card:?}"
                );
                assert!(p.rect.loc.x + p.rect.size.w <= card.loc.x + card.size.w + PICKER_PAD_X);
            }
        }
        // GNOME's layout is unchanged: the same nine windows wrap.
        let gnome = layout_directed(
            output(),
            32,
            &[0, 1],
            0,
            &windows,
            true,
            Arrangement::default(),
        );
        let first: Vec<&Preview> = gnome.previews.iter().filter(|p| p.active).collect();
        assert!(rows(&first) >= 2);
    }

    /// Nine windows are too many for one card at the least preview width:
    /// the row runs past the card, pans from end to end with its ends
    /// clamped, and steps the selection one column at a time, the
    /// selected preview in the middle of the card and all of them
    /// clipped to it (#4159).
    #[test]
    fn a_row_wider_than_its_card_pans_and_is_clamped_at_both_ends() {
        let column = Arrangement {
            axis: WorkspaceAxis::Column,
            rtl: false,
        };
        let windows: Vec<_> = (0..9)
            .map(|n| win(1 + n as u64, 0, 20 + 450 * n, 180, 400, 300))
            .collect();
        let base = layout_directed(output(), 32, &[0], 0, &windows, true, column);
        let card = base.cards[0].rect;
        let row_at = |selected: Option<u64>| {
            let mut scene = base.clone();
            pan_row(&mut scene, selected);
            scene
        };
        let unpanned = row_at(None);
        let row = unpanned.row.clone().expect("a row wider than the card");
        assert_eq!(row.ids, (1..=9).collect::<Vec<u64>>());
        assert!(row.max > 0);
        let shown = |scene: &OverviewLayout| -> Vec<Preview> {
            scene
                .previews
                .iter()
                .filter(|p| p.active)
                .copied()
                .collect()
        };
        for p in shown(&unpanned) {
            assert_eq!(p.clip, Some(card));
            assert!(
                p.rect.size.w as f64 >= 0.2 * f64::from(card.size.w),
                "{p:?} shrank past the least width"
            );
        }
        // The first preview starts at the card's left edge, and the
        // last one's right end is inside the card at the far end.
        let first = row_at(Some(1));
        assert_eq!(first.row.as_ref().unwrap().offset, 0);
        let left = shown(&first).iter().map(|p| p.rect.loc.x).min().unwrap();
        assert!(left >= card.loc.x && left < card.loc.x + 2 * PREVIEW_SPACING as i32);
        let last = row_at(Some(9));
        let pan = last.row.as_ref().unwrap();
        assert_eq!(pan.offset, pan.max);
        let right = shown(&last)
            .iter()
            .map(|p| p.rect.loc.x + p.rect.size.w)
            .max()
            .unwrap();
        assert!(right <= card.loc.x + card.size.w, "{right} past {card:?}");
        assert!(right > card.loc.x + card.size.w - 2 * PREVIEW_SPACING as i32);
        // The offsets only grow along the row, and the row stays in order.
        assert!(row.stops.windows(2).all(|w| w[0] <= w[1]));
        let order = |scene: &OverviewLayout| {
            let mut previews = shown(scene);
            previews.sort_by_key(|p| p.rect.loc.x);
            previews.iter().map(|p| p.id).collect::<Vec<_>>()
        };
        assert_eq!(order(&last), row.ids);
        // Hovering goes by the card: a preview off it is not under the
        // pointer there.
        let off = shown(&last).into_iter().find(|p| p.id == 1).unwrap();
        let outside = Point::from((
            f64::from(off.rect.loc.x + off.rect.size.w / 2),
            f64::from(off.rect.loc.y + off.rect.size.h / 2),
        ));
        assert!(!card.to_f64().contains(outside));
        assert_eq!(hovered_at(&last, outside), None);
    }

    /// A pan step moves the selection a column, stops at the row's ends,
    /// and the preview it selects is the one in the middle of the card.
    #[test]
    fn a_pan_step_moves_the_selection_and_keeps_it_on_the_card() {
        let column = Arrangement {
            axis: WorkspaceAxis::Column,
            rtl: false,
        };
        let windows: Vec<_> = (0..9)
            .map(|n| win(1 + n as u64, 0, 20 + 450 * n, 180, 400, 300))
            .collect();
        let base = layout_directed(output(), 32, &[0], 0, &windows, true, column);
        let card = base.cards[0].rect;
        let mut motion = OverviewMotion::default();
        let mut selected = Vec::new();
        for steps in [1, 1, 1, -1, 4, 40, -40] {
            let mut scene = base.clone();
            motion.pan_row(&mut scene, 0);
            let to = scene.row.as_ref().unwrap().step(steps);
            motion.select_in_row(0, to);
            let mut scene = base.clone();
            motion.pan_row(&mut scene, 0);
            let row = scene.row.as_ref().unwrap();
            assert_eq!(row.selected, to);
            let chosen = scene.previews.iter().find(|p| p.id == to).unwrap();
            let (left, right) = (chosen.rect.loc.x, chosen.rect.loc.x + chosen.rect.size.w);
            assert!(left >= card.loc.x && right <= card.loc.x + card.size.w);
            selected.push(to);
        }
        // Three to the right of the nearest to the middle, one back, four
        // on, and the ends (no column goes past them).
        assert_eq!(selected[3] + 1, selected[2]);
        assert_eq!(selected[5], 9);
        assert_eq!(selected[6], 1);
        // A selection that left the workspace is forgotten.
        let mut elsewhere = base.clone();
        motion.pan_row(&mut elsewhere, 7);
        assert_eq!(elsewhere.row.unwrap().offset, 0);
        // GNOME's row never pans.
        let gnome = layout_directed(
            output(),
            32,
            &[0],
            0,
            &windows,
            true,
            Arrangement::default(),
        );
        let mut scene = gnome.clone();
        pan_row(&mut scene, Some(3));
        assert_eq!(scene, gnome);
    }

    /// The preview the wheel panned to is the active one the shell gets as
    /// hovered, with the pointer on no preview, until the pointer is on
    /// another (#4159).
    #[test]
    fn the_preview_a_pan_selects_is_the_hovered_one() {
        let column = Arrangement {
            axis: WorkspaceAxis::Column,
            rtl: false,
        };
        let windows: Vec<_> = (0..9)
            .map(|n| win(1 + n as u64, 0, 20 + 450 * n, 180, 400, 300))
            .collect();
        let laid = layout_directed(output(), 32, &[0], 0, &windows, true, column);
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        let scene = |motion: &OverviewMotion| {
            let mut base = laid.clone();
            motion.pan_row(&mut base, 0);
            base
        };
        let start = scene(&motion);
        away(&mut motion, &start, 0.0);
        away(&mut motion, &start, HOVER_MS);
        assert_eq!(motion.hovered(), None, "nothing is selected yet");
        let to = scene(&motion).row.unwrap().step(3);
        motion.select_in_row(0, to);
        let base = scene(&motion);
        // Long after the leave delay: a selection is not a hover that ends.
        for _ in 0..3 {
            away(&mut motion, &base, 1000.0);
        }
        assert_eq!(motion.hovered(), Some(to));
        let mut published = base.clone();
        motion.grow_published(&mut published, AWAY);
        assert_eq!(published.hovered, Some(to));
        // The pointer on another preview hovers that one.
        // The neighbour, which the card shows.
        let other = to - 1;
        let on_other = center_of(&base, other);
        motion.step_scene(0.0, &base, cues(false, false), None, on_other);
        assert_eq!(motion.hovered(), Some(other));
        // A closed overview forgets the selection.
        motion.reset_scene();
        assert_eq!(motion.hovered(), None);
    }

    /// The selection a pan made is the hovered preview only while the
    /// window picker shows that row: on the workspace it was made on, open,
    /// not the app grid or a search, and with a row to pan (#4159).
    #[test]
    fn a_pan_selection_is_hovered_only_where_the_row_shows_it() {
        let column = Arrangement {
            axis: WorkspaceAxis::Column,
            rtl: false,
        };
        let wide = |workspace_of_last: u32, count: u64| -> Vec<OverviewWindow> {
            (0..count)
                .map(|n| {
                    let ws = if n == count - 1 { workspace_of_last } else { 0 };
                    win(1 + n, ws, 20 + 450 * n as i32, 180, 400, 300)
                })
                .collect()
        };
        let base_for = |windows: &[OverviewWindow], active: u32, selected: (u32, u64)| {
            let mut base = layout_directed(output(), 32, &[0, 1], active, windows, true, column);
            let mut motion = OverviewMotion::default();
            motion.select_in_row(selected.0, selected.1);
            motion.pan_row(&mut base, active);
            (motion, base)
        };
        // Whether the selection is the hovered preview once the frames ran.
        let hovered_with = |motion: &mut OverviewMotion,
                            base: &OverviewLayout,
                            cues: OverviewCues|
         -> Option<u64> {
            opened(motion);
            for _ in 0..3 {
                motion.step_scene(1000.0, base, cues, None, AWAY);
            }
            motion.hovered()
        };
        let nine = wide(0, 9);
        let (mut motion, base) = base_for(&nine, 0, (0, 4));
        assert_eq!(base.row.as_ref().map(|r| r.selected), Some(4));
        assert_eq!(
            hovered_with(&mut motion, &base, cues(false, false)),
            Some(4)
        );
        // The overview is closing.
        let (mut motion, base) = base_for(&nine, 0, (0, 4));
        let closing = OverviewCues {
            open: false,
            ..cues(false, false)
        };
        assert_eq!(hovered_with(&mut motion, &base, closing), None);
        // The app grid and a search have no row to select in.
        for (app_grid, search) in [(true, false), (false, true)] {
            let (mut motion, base) = base_for(&nine, 0, (0, 4));
            assert_eq!(
                hovered_with(&mut motion, &base, cues(app_grid, search)),
                None,
                "app grid {app_grid}, search {search}"
            );
        }
        // The selected window moved to workspace 1, which is now active:
        // the selection was made on workspace 0, so the row is not panned
        // to it and it is not the hovered one.
        let moved = wide(1, 9);
        let (mut motion, base) = base_for(&moved, 1, (0, 9));
        assert_ne!(base.row.as_ref().map(|r| r.selected), Some(9));
        assert_eq!(hovered_with(&mut motion, &base, cues(false, false)), None);
        // Windows closed until the row fits its card: nothing to pan.
        let (mut motion, base) = base_for(&nine[..1], 0, (0, 1));
        assert!(base.row.is_none());
        assert_eq!(hovered_with(&mut motion, &base, cues(false, false)), None);
    }

    /// A window more than half off its workspace has its miniature's
    /// centre outside the thumbnail: it is still the strip's.
    #[test]
    fn an_off_edge_window_keeps_one_preview_as_the_strip_comes_and_goes() {
        let column = Arrangement {
            axis: WorkspaceAxis::Column,
            rtl: false,
        };
        let windows = [
            win(1, 0, 320, 182, 640, 420),
            win(2, 0, 1200, 182, 400, 420),
            win(3, 1, 320, 182, 640, 420),
        ];
        for arrangement in [Arrangement::default(), column] {
            let scene = |n| {
                let shown = &windows[..n];
                layout_directed(output(), 32, &[0, 1], 0, shown, true, arrangement)
            };
            let (bare, full) = (scene(2), scene(3));
            assert!(bare.thumbnails.is_empty() && full.thumbnails.len() == 3);
            let mut motion = OverviewMotion::default();
            opened(&mut motion);
            motion.step_scene(0.0, &bare, cues(false, false), None, AWAY);
            // Both ways, then turned back part way.
            for (to, frames) in [(&full, 30), (&bare, 30), (&full, 5), (&bare, 30)] {
                motion.step_scene(0.0, to, cues(false, false), None, AWAY);
                for frame in 0..frames {
                    if frame > 0 {
                        motion.step_scene(10.0, to, cues(false, false), None, AWAY);
                    }
                    let scene = drawn(&motion, to);
                    let at = format!(
                        "{:?}, {} thumbnails, frame {frame}",
                        arrangement.axis,
                        to.thumbnails.len()
                    );
                    let of_two = || scene.previews.iter().filter(|p| p.id == 2);
                    let active: Vec<_> = of_two().filter(|p| p.active).collect();
                    assert_eq!(active.len(), 1, "{at}: {active:?}");
                    assert_eq!(active[0].clip, None, "{at}");
                    // Its only other copy is on the first thumbnail.
                    let small: Vec<_> = of_two().filter(|p| !p.active).collect();
                    assert!(small.len() <= 1, "{at}: {small:?}");
                    for p in small {
                        assert_eq!(p.clip, Some(scene.thumbnails[0].rect), "{at}");
                    }
                }
            }
        }
    }

    /// The strip's change when the windows of `before` end up as `after`,
    /// keyed as the window manager keys them across the renumbering
    /// `remap`.
    fn renumbering(
        before: &[(u64, u32)],
        after: &[(u64, u32)],
        remap: &[(u32, u32)],
    ) -> (OverviewLayout, OverviewLayout, Vec<StripSlot>) {
        let mut keys = crate::layout_events::WorkspaceKeys::default();
        let mut scene = |windows: &[(u64, u32)]| {
            let workspaces: Vec<u32> = (0..=windows.iter().map(|w| w.1).max().unwrap()).collect();
            let windows: Vec<_> = windows
                .iter()
                .map(|&(id, ws)| win(id, ws, 320, 182, 640, 420))
                .collect();
            let row = Arrangement::default();
            let active = *workspaces.last().unwrap();
            let mut layout =
                layout_directed(output(), 32, &workspaces, active, &windows, true, row);
            for card in &mut layout.thumbnails {
                card.key = Some(keys.key(card.workspace));
            }
            keys.remap(remap);
            layout
        };
        let (from, to) = (scene(before), scene(after));
        let slots = strip_slots(&from, &to, &[]);
        (from, to, slots)
    }

    #[test]
    fn a_window_moved_off_a_removed_workspace_is_drawn_once() {
        let (_, to, slots) = renumbering(
            &[(1, 0), (2, 1), (3, 1), (4, 2)],
            &[(1, 0), (2, 0), (3, 0), (4, 1)],
            &[(1, 0), (2, 1)],
        );
        assert_eq!(slots.iter().filter(|s| s.leaving).count(), 1);
        let mut scene = OverviewLayout::default();
        draw_strip(&mut scene, &to, &slots, 0.0);
        let mut drawn: Vec<_> = miniatures(&scene).iter().map(|m| m.0).collect();
        drawn.sort_unstable();
        assert_eq!(drawn, [1, 2, 3, 4]);
    }

    #[test]
    fn the_emptied_workspaces_thumbnail_leaves_on_a_shared_window_tie() {
        // Window 1 moves to the second workspace and the first goes, or
        // window 2 moves to the first and the second goes: the same
        // windows end up on the same number either way.
        for (remap, emptied) in [([(1, 0), (2, 1)], 0), ([(0, 0), (2, 1)], 1)] {
            let (from, _, slots) =
                renumbering(&[(1, 0), (2, 1), (3, 2)], &[(1, 0), (2, 0), (3, 1)], &remap);
            let leaving: Vec<_> = slots
                .iter()
                .filter(|s| s.leaving)
                .map(|s| s.card.key)
                .collect();
            assert_eq!(leaving, [from.thumbnails[emptied].key], "{remap:?}");
        }
    }

    #[test]
    fn a_key_match_outranks_more_shared_windows() {
        // Windows 2 and 3 join window 1 and their workspace goes: more of
        // them than were there before.
        let (from, _, slots) = renumbering(
            &[(1, 0), (2, 1), (3, 1), (4, 2)],
            &[(1, 0), (2, 0), (3, 0), (4, 1)],
            &[(0, 0), (2, 1)],
        );
        let leaving: Vec<_> = slots
            .iter()
            .filter(|s| s.leaving)
            .map(|s| s.card.key)
            .collect();
        assert_eq!(leaving, [from.thumbnails[1].key]);
    }

    #[test]
    fn an_inserted_workspaces_thumbnail_grows_in() {
        // The active workspace's only window is dropped on the placeholder
        // before the third workspace; the emptied one stays.
        let (_, _, slots) = renumbering(
            &[(1, 0), (2, 1), (3, 2)],
            &[(2, 1), (1, 2), (3, 3)],
            &[(0, 0), (1, 1), (2, 3)],
        );
        let new: Vec<_> = slots
            .iter()
            .filter(|s| s.collapse == 1.0)
            .map(|s| s.card.workspace)
            .collect();
        assert_eq!(new, [2]);
        assert!(slots.iter().all(|s| !s.leaving));
    }

    #[test]
    fn a_thumbnail_does_not_follow_its_window_to_another_workspace() {
        // The second workspace's only window is dropped on the placeholder
        // before the first: that workspace goes and a new one comes.
        let (from, _, slots) = renumbering(
            &[(1, 0), (2, 1), (3, 2)],
            &[(2, 0), (1, 1), (3, 2)],
            &[(0, 1), (2, 2)],
        );
        let leaving: Vec<_> = slots
            .iter()
            .filter(|s| s.leaving)
            .map(|s| s.card.key)
            .collect();
        assert_eq!(leaving, [from.thumbnails[1].key]);
        let new: Vec<_> = slots
            .iter()
            .filter(|s| !s.leaving && s.collapse == 1.0)
            .map(|s| s.card.workspace)
            .collect();
        assert_eq!(new, [0]);
    }

    #[test]
    fn a_window_back_during_a_removal_is_drawn_once() {
        // Window 2 goes (minimized) with its workspace, then is back on the
        // first one while that thumbnail is still leaving.
        let remap = [(0, 0), (2, 1)];
        let (_, _, slots) = renumbering(&[(1, 0), (2, 1), (3, 2)], &[(1, 0), (3, 1)], &remap);
        let (back, ..) = renumbering(&[(1, 0), (2, 0), (3, 1)], &[(1, 0)], &[]);
        let mut scene = OverviewLayout::default();
        draw_strip(&mut scene, &back, &slots, 0.0);
        let copies = miniatures(&scene).iter().filter(|m| m.0 == 2).count();
        assert_eq!(copies, 1);
    }

    #[test]
    fn a_faded_out_thumbnail_takes_no_drop() {
        let mut scene = thumbnail_scene(1, Arrangement::default());
        let at = scene.thumbnails[1].rect.loc.to_f64() + Point::from((1.0, 1.0));
        assert_eq!(drop_target(&scene, at), Some(1));
        scene.thumbnails[1].alpha = 0.0;
        assert_eq!(drop_target(&scene, at), None);
    }

    #[test]
    fn a_reversed_thumbnail_add_starts_from_the_drawn_strip() {
        let row = Arrangement::default();
        let scenes = [0, 1].map(|i| thumbnail_scene(i, row));
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &scenes[0], cues(false, false), None, AWAY);
        motion.step_scene(0.0, &scenes[1], cues(false, false), None, AWAY);
        for ms in [100.0, 200.0] {
            motion.step_scene(ms, &scenes[1], cues(false, false), None, AWAY);
            let before = drawn(&motion, &scenes[1]).thumbnails;
            let mut back = motion.clone();
            back.step_scene(0.0, &scenes[0], cues(false, false), None, AWAY);
            let after = drawn(&back, &scenes[0]).thumbnails;
            assert_eq!(after.len(), before.len());
            for (a, b) in after.iter().zip(&before) {
                assert_eq!((a.rect, a.alpha), (b.rect, b.alpha));
            }
            back.step_scene(400.0, &scenes[0], cues(false, false), None, AWAY);
            assert_eq!(drawn(&back, &scenes[0]), scenes[0]);
        }
    }

    /// Card geometry and opacity, ignoring which one is active.
    fn places(layout: &OverviewLayout) -> Vec<(Rectangle<i32, Logical>, f32)> {
        layout
            .thumbnails
            .iter()
            .map(|t| (t.rect, t.alpha))
            .collect()
    }

    /// The strip's miniatures: window, place and opacity.
    fn miniatures(layout: &OverviewLayout) -> Vec<(u64, Rectangle<i32, Logical>, f32)> {
        layout
            .previews
            .iter()
            .filter(|p| on_strip(layout, p))
            .map(|p| (p.id, p.rect, p.alpha))
            .collect()
    }

    /// The fixture's thumbnail removal, `ms` in.
    fn removing(ms: f64) -> (OverviewMotion, OverviewLayout) {
        let scenes = [1, 2].map(|i| thumbnail_scene(i, Arrangement::default()));
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &scenes[0], cues(false, false), None, AWAY);
        motion.step_scene(0.0, &scenes[1], cues(false, false), None, AWAY);
        motion.step_scene(ms, &scenes[1], cues(false, false), None, AWAY);
        let [_, to] = scenes;
        (motion, to)
    }

    #[test]
    fn another_morph_leaves_the_thumbnail_change_running() {
        let (workspaces, windows) = thumbnail_fixture()[2].clone();
        let mut opened_window = windows.to_vec();
        opened_window.push(win(4, 0, 100, 100, 400, 300));
        let row = Arrangement::default();
        let scene = |active, windows: &[_]| {
            layout_directed(output(), 32, &workspaces, active, windows, true, row)
        };
        for (cause, next) in [
            ("windows", scene(0, &opened_window)),
            ("workspace", scene(1, &windows)),
        ] {
            let (mut plain, to) = removing(50.0);
            let mut other = plain.clone();
            // The interrupting morph outlasts the strip's 400 ms.
            for (i, dt) in [0.0, 50.0, 100.0, 100.0, 50.0, 100.0]
                .into_iter()
                .enumerate()
            {
                if i == 4 {
                    // Late enough that it is still running at the end.
                    other.pending = Some(MorphCause::Windows);
                }
                plain.step_scene(dt, &to, cues(false, false), None, AWAY);
                other.step_scene(dt, &next, cues(false, false), None, AWAY);
                if i == 0 {
                    assert_eq!(other.diagnostics()["morph"]["cause"], cause);
                }
                let (a, b) = (drawn(&plain, &to), drawn(&other, &next));
                assert_eq!(places(&a), places(&b), "{cause} step {i}");
            }
            other.step_scene(1000.0, &next, cues(false, false), None, AWAY);
            assert_eq!(drawn(&other, &next), next, "{cause}");
        }
    }

    #[test]
    fn only_a_strip_that_stays_gets_the_thumbnail_change() {
        let full = thumbnail_scene(0, Arrangement::default());
        let mut bare = full.clone();
        bare.thumbnails.clear();
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &full, cues(false, false), None, AWAY);
        // Back while still going: it widens in again, as a strip.
        motion.step_scene(0.0, &bare, cues(false, false), None, AWAY);
        motion.step_scene(50.0, &bare, cues(false, false), None, AWAY);
        motion.step_scene(0.0, &full, cues(false, false), None, AWAY);
        assert!(motion.strip.is_none());
        // A swipe taking the strip away leaves another morph running.
        motion.step_scene(400.0, &full, cues(false, false), None, AWAY);
        motion.pending = Some(MorphCause::Windows);
        motion.step_scene(0.0, &full, cues(false, false), None, AWAY);
        motion.drive = Some(Tween::new(1.0, 2.0, 250.0, Curve::EaseOutCubic));
        motion.step_scene(50.0, &bare, cues(false, false), None, AWAY);
        assert_eq!(motion.diagnostics()["morph"]["cause"], "windows");
    }

    #[test]
    fn a_second_strip_change_keeps_the_leaving_windows_opacity() {
        // The second workspace goes with its window closed: one that moved
        // is drawn on its new thumbnail only.
        let row = Arrangement::default();
        let from = thumbnail_scene(1, row);
        let windows = thumbnail_fixture()[2].1;
        let to = layout_directed(output(), 32, &[0, 1], 0, &windows[..2], true, row);
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &from, cues(false, false), None, AWAY);
        motion.step_scene(0.0, &to, cues(false, false), None, AWAY);
        motion.step_scene(50.0, &to, cues(false, false), None, AWAY);
        let before = miniatures(&drawn(&motion, &to));
        assert!(before.iter().any(|m| m.2 < 1.0), "{before:?}");
        let new = win(4, 2, 320, 182, 640, 420);
        let windows = [windows[0], windows[1], new];
        let next = layout_directed(output(), 32, &[0, 1, 2], 0, &windows, true, row);
        motion.step_scene(0.0, &next, cues(false, false), None, AWAY);
        let after = miniatures(&drawn(&motion, &next));
        // The row itself moves, as GNOME's does when its count changes.
        for (id, rect, alpha) in before.iter().filter(|m| m.2 < 1.0) {
            assert!(
                after
                    .iter()
                    .any(|m| m.0 == *id && m.1.size == rect.size && (m.2 - alpha).abs() < 1e-6),
                "{before:?} {after:?}"
            );
        }
    }

    #[test]
    fn leaving_and_faded_thumbnails_are_no_targets() {
        // Leaving and still visible, then faded out.
        for ms in [50.0, 250.0] {
            let (motion, to) = removing(ms);
            let scene = drawn(&motion, &to);
            let gone = scene.thumbnails[1];
            assert_eq!(gone.alpha > 0.0, ms < 200.0, "{gone:?}");
            // A point on it alone.
            let at = Point::<f64, Logical>::from((
                f64::from(gone.rect.loc.x + gone.rect.size.w / 2),
                f64::from(gone.rect.loc.y + gone.rect.size.h / 2),
            ));
            let mut without = scene.clone();
            without.thumbnails.remove(1);
            assert!(!without
                .thumbnails
                .iter()
                .any(|t| t.rect.to_f64().contains(at)));
            assert_eq!(hit(&scene, at), OverviewHit::Dismiss, "{ms}");
            assert_eq!(drop_target(&scene, at), None, "{ms}");
            assert_eq!(
                crate::dnd_overview::Hover::in_overview(&scene, at, false).thumbnail,
                None,
                "{ms}"
            );
            for x in 500..800 {
                let at = (f64::from(x), 115.0).into();
                assert_eq!(
                    insertion_target(&scene, at),
                    insertion_target(&without, at),
                    "{ms} at {x}"
                );
            }
        }
    }

    #[test]
    fn an_arriving_trailing_thumbnail_keeps_the_end_drop_at_its_number() {
        let mut scene = thumbnail_scene(1, Arrangement::default());
        scene.thumbnails[3].alpha = 0.0;
        let arriving = scene.thumbnails[3].rect;
        let on_it = (f64::from(arriving.loc.x + arriving.size.w / 2), 115.0).into();
        assert_eq!(insertion_target(&scene, on_it), Some(3));
    }

    #[test]
    fn a_drag_spreads_thumbnails_that_are_changing() {
        let scenes = [0, 1].map(|i| thumbnail_scene(i, Arrangement::default()));
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &scenes[0], cues(false, false), None, AWAY);
        motion.step_scene(0.0, &scenes[1], cues(false, false), None, AWAY);
        motion.step_scene(350.0, &scenes[1], cues(false, false), None, AWAY);
        let still = drawn(&motion, &scenes[1]);
        let third = still.thumbnails[2].rect;
        let pointer = Point::from((f64::from(third.loc.x - 3), 115.0));
        let id = scenes[1].previews.iter().find(|p| p.active).unwrap().id;
        let grabbed = scenes[1].previews.iter().find(|p| p.id == id && p.active);
        let start = grabbed.unwrap().rect.loc.to_f64() + Point::from((5.0, 5.0));
        let drag = Some((id, start));
        motion.step_scene(0.0, &scenes[1], cues(false, false), drag, pointer);
        let scene = motion.scene(&scenes[1], drag, pointer, output(), 32, &[]);
        let moved = pointer - start;
        let dragged = scene.previews.iter().rfind(|p| p.id == id && !p.active);
        let (at, rest) = (dragged.unwrap().rect.loc, grabbed.unwrap().rect.loc);
        assert_eq!(at, (rest.to_f64() + moved).to_i32_round::<i32>());
        let (_, slot) = scene.placeholder.expect("a placeholder");
        assert!(
            scene.thumbnails.iter().all(|t| !t.rect.overlaps(slot)),
            "{slot:?} {:?}",
            scene.thumbnails
        );
        assert!(scene.thumbnails[2].rect.loc.x > third.loc.x);
        let dragged = scene.previews.iter().rfind(|p| p.id == id && !p.active);
        assert!(
            dragged.unwrap().rect.to_f64().contains(pointer),
            "{dragged:?}"
        );
    }

    #[test]
    fn an_invisible_active_thumbnail_has_no_ring_and_the_placeholder_stays() {
        let mut scene = thumbnail_scene(1, Arrangement::default());
        show_placeholder(&mut scene, 1);
        scene.thumbnails[0].alpha = 0.0;
        let decor = thumbnail_decor(&scene, BLUE);
        let slot = scene.placeholder.unwrap().1;
        let center = (slot.loc.x + slot.size.w / 2, slot.loc.y + slot.size.h / 2);
        let color = decor
            .iter()
            .rfind(|(_, rects)| rects.iter().any(|r| r.contains(center)))
            .expect("a placeholder")
            .0;
        assert!(color[0] > 0.9, "{color:?}");
        let ring = scene.thumbnails[0].rect;
        let beside = (ring.loc.x - 1, ring.loc.y + ring.size.h / 2);
        assert!(!decor
            .iter()
            .any(|(_, rects)| rects.iter().any(|r| r.contains(beside))));
    }

    #[test]
    fn thumbnail_changes_keep_rtl_columns_and_the_motion_policy() {
        let rtl = Arrangement {
            rtl: true,
            ..Arrangement::default()
        };
        let column = Arrangement {
            axis: WorkspaceAxis::Column,
            rtl: false,
        };
        for arrangement in [rtl, column] {
            let scenes = [0, 1, 2].map(|i| thumbnail_scene(i, arrangement));
            let mut motion = OverviewMotion::default();
            opened(&mut motion);
            motion.step_scene(0.0, &scenes[0], cues(false, false), None, AWAY);
            for to in [&scenes[1], &scenes[2]] {
                motion.step_scene(0.0, to, cues(false, false), None, AWAY);
                motion.step_scene(100.0, to, cues(false, false), None, AWAY);
                let mid = drawn(&motion, to).thumbnails;
                // Neighbours never overlap while the room opens or closes.
                for pair in mid.windows(2).filter(|p| p.iter().all(|t| t.alpha == 1.0)) {
                    assert!(!pair[0].rect.overlaps(pair[1].rect), "{mid:?}");
                }
                if arrangement.rtl {
                    assert!(mid[0].rect.loc.x > mid[1].rect.loc.x, "{mid:?}");
                } else {
                    assert!(mid[0].rect.loc.y < mid[1].rect.loc.y, "{mid:?}");
                    assert!(mid.iter().all(|t| t.rect.size.h <= 26));
                }
                motion.step_scene(300.0, to, cues(false, false), None, AWAY);
                assert_eq!(drawn(&motion, to), *to);
            }
        }
        let scenes = [0, 1].map(|i| thumbnail_scene(i, Arrangement::default()));
        for (motion_policy, duration) in [
            (OFF, None),
            (FADE_ONLY, None),
            (
                MotionPolicy {
                    slowdown_milli: 2000,
                    ..FULL
                },
                Some(800.0),
            ),
        ] {
            let cues = OverviewCues {
                motion: motion_policy,
                ..cues(false, false)
            };
            let mut motion = OverviewMotion::default();
            opened(&mut motion);
            motion.step_scene(0.0, &scenes[0], cues, None, AWAY);
            motion.step_scene(0.0, &scenes[1], cues, None, AWAY);
            assert_eq!(
                motion.diagnostics()["morph"]["duration_ms"].as_f64(),
                duration
            );
            if duration.is_none() {
                assert_eq!(drawn(&motion, &scenes[1]), scenes[1]);
            }
        }
    }

    #[test]
    fn each_thumbnail_is_painted_at_its_own_opacity() {
        let mut scene = thumbnail_scene(1, Arrangement::default());
        scene.thumbnails[3].alpha = 0.5;
        let decor = thumbnail_decor(&scene, BLUE);
        let color_at = |t: &WorkspaceCard| {
            let at = (t.rect.loc.x + t.rect.size.w / 2, t.rect.loc.y + 2);
            decor
                .iter()
                .rfind(|(_, rects)| rects.iter().any(|r| r.contains(at)))
                .unwrap()
                .0
        };
        assert_eq!(color_at(&scene.thumbnails[1])[0], 70.0 / 255.0);
        assert!((color_at(&scene.thumbnails[3])[0] - 52.0 / 255.0).abs() < 1e-6);
    }

    /// GNOME 51.2's preview growth, pointer onto a preview and off it:
    /// the window actor's rectangle and scale at 0, 50, 100, 150, 200 and
    /// 250 ms (every transition 200 ms `EASE_OUT_QUAD`, no delay;
    /// `overview-hover-panel.js`). The landscape 608x456 preview is run
    /// 51723243515, the portrait 342x532 one run 51956783548 and the
    /// square 456x456 one run 51979835509 (all `input` pointer). The
    /// preview under test takes GNOME's resting
    /// rectangle, so only the growth is compared. The overlay's fade is the
    /// GTK shell's (`preview_chrome.rs`).
    #[test]
    fn hover_matches_the_gnome_51_capture() {
        type Frames = [([f64; 4], f64); 6];
        const LANDSCAPE_REST: [f64; 4] = [336.0, 156.0, 608.0, 456.0];
        const LANDSCAPE_ENTER: Frames = [
            (LANDSCAPE_REST, 1.0),
            ([333.8125, 154.3594, 612.375, 459.2812], 1.0072),
            ([332.25, 153.1875, 615.5, 461.625], 1.0123),
            ([331.3125, 152.4844, 617.375, 463.0312], 1.0154),
            ([331.0, 152.25, 618.0, 463.5], 1.0164),
            ([331.0, 152.25, 618.0, 463.5], 1.0164),
        ];
        const LANDSCAPE_LEAVE: Frames = [
            ([331.0, 152.25, 618.0, 463.5], 1.0164),
            ([333.1875, 153.8906, 613.625, 460.2188], 1.0093),
            ([334.75, 155.0625, 610.5, 457.875], 1.0041),
            ([335.6875, 155.7656, 608.625, 456.4688], 1.001),
            (LANDSCAPE_REST, 1.0),
            (LANDSCAPE_REST, 1.0),
        ];
        const PORTRAIT_REST: [f64; 4] = [469.0, 118.0, 342.0, 532.0];
        const PORTRAIT_ENTER: Frames = [
            (PORTRAIT_REST, 1.0),
            ([467.5938, 115.8125, 344.8125, 536.375], 1.0082),
            ([466.5898, 114.25, 346.8203, 539.5], 1.0141),
            ([465.9883, 113.3125, 348.0234, 541.375], 1.0176),
            ([465.7852, 113.0, 348.4297, 542.0], 1.0188),
            ([465.7852, 113.0, 348.4297, 542.0], 1.0188),
        ];
        const PORTRAIT_LEAVE: Frames = [
            ([465.7852, 113.0, 348.4297, 542.0], 1.0188),
            ([467.1914, 115.1875, 345.6172, 537.625], 1.0106),
            ([468.1953, 116.75, 343.6094, 534.5], 1.0047),
            ([468.8008, 117.6875, 342.3984, 532.625], 1.0012),
            (PORTRAIT_REST, 1.0),
            (PORTRAIT_REST, 1.0),
        ];
        const SQUARE_REST: [f64; 4] = [412.0, 156.0, 456.0, 456.0];
        const SQUARE_ENTER: Frames = [
            (SQUARE_REST, 1.0),
            ([409.8125, 153.8125, 460.375, 460.375], 1.0096),
            ([408.25, 152.25, 463.5, 463.5], 1.0164),
            ([407.3125, 151.3125, 465.375, 465.375], 1.0206),
            ([407.0, 151.0, 466.0, 466.0], 1.0219),
            ([407.0, 151.0, 466.0, 466.0], 1.0219),
        ];
        const SQUARE_LEAVE: Frames = [
            ([407.0, 151.0, 466.0, 466.0], 1.0219),
            ([409.1875, 153.1875, 461.625, 461.625], 1.0123),
            ([410.75, 154.75, 458.5, 458.5], 1.0055),
            ([411.6875, 155.6875, 456.625, 456.625], 1.0014),
            (SQUARE_REST, 1.0),
            (SQUARE_REST, 1.0),
        ];
        assert_eq!(HOVER_MS, 200.0);
        let windows = [win(1, 0, 320, 182, 640, 480)];
        // The rectangles' tolerance. The landscape samples are rounded to 4
        // decimals and nothing more. Every portrait sample lies on a
        // 256th-of-a-pixel grid GNOME snaps actor rectangles to, which the
        // landscape's dyadic fractions (a whole 128th at each sample) never
        // show: Tuna's unsnapped rectangle is off by at most 0.0034 px
        // (width 348.0268 against 348.0234 at 150 ms), under one grid step.
        // The scale, which GNOME does not snap, is held to 1e-4 in both.
        const GRID: f64 = 1.0 / 256.0;
        for (shape, rest, enter, leave, tolerance) in [
            (
                "landscape",
                LANDSCAPE_REST,
                LANDSCAPE_ENTER,
                LANDSCAPE_LEAVE,
                1e-3,
            ),
            (
                "portrait",
                PORTRAIT_REST,
                PORTRAIT_ENTER,
                PORTRAIT_LEAVE,
                GRID + 1e-4,
            ),
            ("square", SQUARE_REST, SQUARE_ENTER, SQUARE_LEAVE, 1e-3),
        ] {
            let mut base = layout(output(), 32, &[0], 0, &windows);
            let [x, y, w, h] = rest;
            base.previews[0].rect =
                Rectangle::new((x as i32, y as i32).into(), (w as i32, h as i32).into());
            base.previews[0].exact = Rectangle::new((x, y).into(), (w, h).into());
            let rest_scale = base.previews[0].scale;
            let center = Point::from((x + w / 2.0, y + h / 2.0));
            let mut motion = OverviewMotion::default();
            opened(&mut motion);
            motion.step_scene(0.0, &base, cues(false, false), None, AWAY);
            for (name, pointer, gnome) in [("enter", center, enter), ("leave", AWAY, leave)] {
                motion.step_scene(0.0, &base, cues(false, false), None, pointer);
                if name == "leave" {
                    // GNOME's samples start after the idle timeout.
                    motion.step_scene(
                        HOVER_LEAVE_DELAY_MS,
                        &base,
                        cues(false, false),
                        None,
                        pointer,
                    );
                }
                for (i, (rect, scale)) in gnome.into_iter().enumerate() {
                    let dt = if i == 0 { 0.0 } else { 50.0 };
                    motion.step_scene(dt, &base, cues(false, false), None, pointer);
                    let scene = motion.scene(&base, None, pointer, output(), 32, &windows);
                    let p = scene.previews[0];
                    let drawn = [p.exact.loc.x, p.exact.loc.y, p.exact.size.w, p.exact.size.h];
                    for (ours, theirs) in drawn.into_iter().zip(rect) {
                        assert!(
                            (ours - theirs).abs() <= tolerance,
                            "{shape} {name} {i}: {drawn:?}, GNOME {rect:?}"
                        );
                    }
                    assert!(
                        (p.scale / rest_scale - scale).abs() <= 1e-4,
                        "{shape} {name} {i}"
                    );
                    // The published rectangle is in whole pixels.
                    let published = [p.rect.loc.x, p.rect.loc.y, p.rect.size.w, p.rect.size.h];
                    for (ours, theirs) in published.into_iter().zip(rect) {
                        assert!(
                            (f64::from(ours) - theirs).abs() <= 1.0,
                            "{shape} {name} {i}: {published:?}, GNOME {rect:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn hover_grows_over_200_ms_out_quad() {
        let windows = [win(1, 0, 320, 182, 640, 420)];
        let base = layout(output(), 32, &[0], 0, &windows);
        let rest = base.previews[0];
        let center = Point::from((
            f64::from(rest.rect.loc.x + rest.rect.size.w / 2),
            f64::from(rest.rect.loc.y + rest.rect.size.h / 2),
        ));
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &base, cues(false, false), None, center);
        motion.step_scene(100.0, &base, cues(false, false), None, center);
        let mid = motion.scene(&base, None, center, output(), 32, &windows);
        assert_eq!(mid.hovered, Some(1));
        let g = (f64::from(HOVER_GROWTH) * ease_out_quad(0.5)).round() as i32;
        assert_eq!(mid.previews[0].rect.loc.x, rest.rect.loc.x - g);
        motion.step_scene(100.0, &base, cues(false, false), None, center);
        let mut full = base.clone();
        grow_hovered(&mut full, center);
        assert_eq!(
            motion.scene(&base, None, center, output(), 32, &windows),
            full
        );
        // Leaving shrinks it back over the same time, after the delay.
        motion.step_scene(0.0, &base, cues(false, false), None, AWAY);
        motion.step_scene(HOVER_LEAVE_DELAY_MS, &base, cues(false, false), None, AWAY);
        motion.step_scene(100.0, &base, cues(false, false), None, AWAY);
        let leaving = motion.scene(&base, None, AWAY, output(), 32, &windows);
        assert_eq!(leaving.hovered, None);
        assert!(leaving.previews[0].rect.size.w > rest.rect.size.w);
        motion.step_scene(100.0, &base, cues(false, false), None, AWAY);
        assert_eq!(
            motion.scene(&base, None, AWAY, output(), 32, &windows),
            base
        );
    }

    /// Two previews, the first one hovered and fully grown.
    fn hovering() -> (OverviewMotion, OverviewLayout, Point<f64, Logical>) {
        let windows = [win(1, 0, 40, 100, 560, 420), win(2, 0, 660, 100, 560, 420)];
        let base = layout(output(), 32, &[0], 0, &windows);
        let center = center_of(&base, 1);
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &base, cues(false, false), None, center);
        motion.step_scene(HOVER_MS, &base, cues(false, false), None, center);
        assert_eq!(motion.hovered(), Some(1));
        (motion, base, center)
    }

    fn center_of(layout: &OverviewLayout, id: u64) -> Point<f64, Logical> {
        let r = layout.previews.iter().find(|p| p.id == id).unwrap().rect;
        Point::from((
            f64::from(r.loc.x + r.size.w / 2),
            f64::from(r.loc.y + r.size.h / 2),
        ))
    }

    fn growth_of(motion: &OverviewMotion, id: u64) -> f64 {
        motion
            .hover
            .iter()
            .find(|(h, _)| *h == id)
            .map_or(0.0, |(_, t)| t.value())
    }

    /// Step with the pointer away from every preview.
    fn away(motion: &mut OverviewMotion, base: &OverviewLayout, dt: f64) {
        motion.step_scene(dt, base, cues(false, false), None, AWAY);
    }

    #[test]
    fn leaving_a_preview_keeps_it_hovered_for_750_ms() {
        let (mut motion, base, _) = hovering();
        // The frame that sees the pointer leave counts none of the time
        // before it.
        away(&mut motion, &base, 5000.0);
        away(&mut motion, &base, 749.0);
        assert_eq!(motion.hovered(), Some(1));
        assert_eq!(growth_of(&motion, 1), 1.0);
        assert!(motion.animating(), "frames keep coming for the timeout");
        let mut published = base.clone();
        motion.grow_published(&mut published, AWAY);
        assert_eq!(published.hovered, Some(1));
        // Then the 200 ms shrink starts from full size.
        away(&mut motion, &base, 1.0);
        assert_eq!(motion.hovered(), None);
        assert_eq!(growth_of(&motion, 1), 1.0);
        let mut published = base.clone();
        motion.grow_published(&mut published, AWAY);
        assert_eq!(published, base);
        away(&mut motion, &base, 100.0);
        assert!((growth_of(&motion, 1) - (1.0 - ease_out_quad(0.5))).abs() < 1e-9);
        away(&mut motion, &base, 100.0);
        assert_eq!(growth_of(&motion, 1), 0.0);
        away(&mut motion, &base, 16.0);
        assert!(!motion.animating());
    }

    #[test]
    fn entering_another_preview_ends_the_hover_leave_delay_at_once() {
        let (mut motion, base, _) = hovering();
        away(&mut motion, &base, 0.0);
        away(&mut motion, &base, 100.0);
        let other = center_of(&base, 2);
        motion.step_scene(0.0, &base, cues(false, false), None, other);
        assert_eq!(motion.hovered(), Some(2));
        motion.step_scene(100.0, &base, cues(false, false), None, other);
        assert!(growth_of(&motion, 1) < 1.0);
    }

    #[test]
    fn returning_to_a_preview_cancels_the_hover_leave_delay() {
        let (mut motion, base, center) = hovering();
        away(&mut motion, &base, 0.0);
        away(&mut motion, &base, 700.0);
        motion.step_scene(16.0, &base, cues(false, false), None, center);
        assert_eq!((motion.hovered(), growth_of(&motion, 1)), (Some(1), 1.0));
        // Leaving again waits the whole delay again.
        away(&mut motion, &base, 0.0);
        away(&mut motion, &base, 700.0);
        assert_eq!(motion.hovered(), Some(1));
    }

    #[test]
    fn a_drag_closing_or_a_lost_window_cancels_the_hover_leave_delay() {
        let delayed = || {
            let (mut motion, base, center) = hovering();
            away(&mut motion, &base, 0.0);
            assert_eq!(motion.hovered(), Some(1));
            (motion, base, center)
        };
        let (mut motion, base, center) = delayed();
        motion.step_scene(16.0, &base, cues(false, false), Some((2, center)), AWAY);
        assert_eq!(motion.hovered(), None);

        // Closing: the first frame still draws the overview settled.
        let (mut motion, base, _) = delayed();
        let closing = OverviewCues {
            open: false,
            ..cues(false, false)
        };
        motion.step_scene(16.0, &base, closing, None, AWAY);
        assert_eq!(motion.hovered(), None);

        let (mut motion, base, _) = delayed();
        motion.step_progress(0.0, false, FULL);
        motion.step_progress(16.0, false, FULL);
        away(&mut motion, &base, 16.0);
        assert_eq!(motion.hovered(), None);

        // The window goes, or the layout no longer holds its preview.
        let (mut motion, base, _) = delayed();
        let mut gone = base.clone();
        gone.previews.retain(|p| p.id != 1);
        let mut published = gone.clone();
        motion.grow_published(&mut published, AWAY);
        assert_eq!(published.hovered, None);
        away(&mut motion, &gone, 16.0);
        assert_eq!(motion.hovered(), None);
    }

    /// The delay is GNOME's idle timeout, not an animation.
    #[test]
    fn the_hover_leave_delay_ignores_the_motion_policy() {
        let slow = MotionPolicy {
            slowdown_milli: 4000,
            ..FULL
        };
        for motion_policy in [FADE_ONLY, OFF, slow] {
            let (mut motion, base, _) = hovering();
            let cues = OverviewCues {
                motion: motion_policy,
                ..cues(false, false)
            };
            motion.step_scene(0.0, &base, cues, None, AWAY);
            motion.step_scene(749.0, &base, cues, None, AWAY);
            assert_eq!(motion.hovered(), Some(1), "{motion_policy:?}");
            assert!(motion.animating());
            motion.step_scene(1.0, &base, cues, None, AWAY);
            assert_eq!(motion.hovered(), None, "{motion_policy:?}");
            // One more frame tells the shell, even with the shrink snapped.
            assert!(motion.animating(), "{motion_policy:?}");
        }
    }

    /// The `drag-cancel` direction of the GNOME 51.2 `overview-drag` capture:
    /// when it was sampled, the preview's slot and where it drew the preview.
    const CANCEL_TIMES: [f64; 8] = [0.0, 50.0, 100.0, 125.0, 150.0, 200.0, 250.0, 300.0];
    const CANCEL_SLOT: [f64; 4] = [195.0, 256.3984, 428.5, 299.9531];
    const CANCEL: [[f64; 4]; 8] = [
        [-108.1484, 610.3867, 256.0, 179.1992],
        [0.9844, 482.9492, 318.1016, 222.6719],
        [85.8672, 383.832, 366.3984, 256.4805],
        [119.2109, 344.8945, 385.375, 269.7617],
        [146.4961, 313.0352, 400.8984, 280.6328],
        [182.875, 270.5586, 421.5977, 295.1211],
        [195.0, 256.3984, 428.5, 299.9492],
        [195.0, 256.3984, 428.5, 299.9492],
    ];

    /// GNOME 51.2's window drag (run 51813661867, artifact
    /// gnome51-overview-drag, `scripts/tuna-gnome-reference
    /// --overview-drag`): the dragged preview's rectangle and opacity at
    /// 0, 50, 100, 125, 150, 200, 250 and 300 ms, shrinking as the drag
    /// begins and gliding home when dropped on nothing. Its transitions
    /// are 250 ms `EASE_OUT_QUAD` with no delay. The preview under test
    /// takes GNOME's resting rectangle, grabbed at its center, and
    /// GNOME's pointer.
    ///
    /// As the drag begins GNOME places the preview from its scale's
    /// `new-frame` handler, so in the capture its position trails its
    /// size by one sample; Tuna places both together. Each GNOME position
    /// is therefore held to where Tuna drew the sample before.
    #[test]
    fn the_window_drag_matches_the_gnome_51_capture() {
        const TIMES: [f64; 8] = CANCEL_TIMES;
        const REST: [f64; 4] = CANCEL_SLOT;
        const BEGIN: [[f64; 4]; 8] = [
            [255.0, 316.3984, 428.5, 299.9531],
            [255.0, 316.3984, 366.3984, 256.4805],
            [286.0859, 338.1367, 318.1016, 222.6719],
            [310.2656, 355.043, 299.125, 209.3906],
            [319.7617, 361.6875, 283.6016, 198.5195],
            [327.5352, 367.1211, 262.8984, 184.0312],
            [337.8984, 374.3672, 256.0, 179.1992],
            [341.3516, 376.7852, 256.0, 179.1992],
        ];
        const CANCEL_OPACITY: [f64; 8] = [100.0, 155.0, 199.0, 216.0, 230.0, 248.0, 255.0, 255.0];
        assert_eq!((DRAG_SCALE_MS, SNAP_BACK_MS), (250.0, 250.0));
        let windows = [win(1, 0, 320, 182, 640, 448)];
        let mut base = layout(output(), 32, &[0], 0, &windows);
        let [x, y, w, h] = REST;
        base.previews[0].rect = Rectangle::new((195, 256).into(), (429, 300).into());
        base.previews[0].exact = Rectangle::new((x, y).into(), (w, h).into());
        let start = Point::from((x + w / 2.0, y + h / 2.0));
        let held = Point::from((start.x + 60.0, start.y + 60.0));
        let away = Point::from((20.0, 700.0));
        let drag = Some((1, start));
        // The capture rounds to 4 decimals, and Clutter computes in floats.
        let near = |ours: f64, gnome: f64, what: &str| {
            assert!(
                (ours - gnome).abs() <= 0.15,
                "{what}: {ours}, GNOME {gnome}"
            );
        };
        let drawn = |scene: &OverviewLayout| {
            let p = *scene.previews.iter().find(|p| p.id == 1).unwrap();
            let r = p.exact;
            (
                [r.loc.x, r.loc.y, r.size.w, r.size.h],
                (f64::from(p.alpha) * 255.0).floor(),
            )
        };

        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &base, cues(false, false), None, start);
        motion.drag_begin(FULL);
        let (mut at, mut before) = (0.0, None);
        for (t, gnome) in TIMES.into_iter().zip(BEGIN) {
            motion.step_scene(t - at, &base, cues(false, false), drag, held);
            at = t;
            let (rect, opacity) = drawn(&motion.scene(&base, drag, held, output(), 32, &windows));
            let placed: [f64; 4] = before.unwrap_or(rect);
            let what = format!("drag-begin {t} ms {rect:?}");
            near(placed[0], gnome[0], &what);
            near(placed[1], gnome[1], &what);
            near(rect[2], gnome[2], &what);
            near(rect[3], gnome[3], &what);
            assert_eq!(opacity, 100.0, "{what}");
            // The app icon on the held preview takes what is drawn.
            let glide = motion.preview_glide(&base).expect("a held preview's icon");
            assert_eq!(
                [glide.x, glide.y, glide.width, glide.height],
                rect,
                "{what}"
            );
            near(glide.scale * w, gnome[2], &what);
            assert_eq!(motion.preview_opacity(), Some((1, 100)), "{what}");
            before = Some(rect);
        }

        motion.step_scene(0.0, &base, cues(false, false), drag, away);
        motion.drag_snap_back(FULL);
        let mut at = 0.0;
        for ((t, gnome), alpha) in TIMES.into_iter().zip(CANCEL).zip(CANCEL_OPACITY) {
            motion.step_scene(t - at, &base, cues(false, false), None, away);
            at = t;
            let (rect, opacity) = drawn(&motion.scene(&base, None, away, output(), 32, &windows));
            let what = format!("drag-cancel {t} ms {rect:?}");
            for (ours, gnome) in rect.into_iter().zip(gnome) {
                near(ours, gnome, &what);
            }
            assert!(
                (opacity - alpha).abs() <= 1.0,
                "{what}: opacity {opacity}, GNOME {alpha}"
            );
        }
    }

    /// GNOME 51.2's accepted drop that changes nothing (run 52192615687,
    /// artifact gnome51-overview-drag, image `b8a58560…`, the
    /// `drag-revert` direction): the dragged preview is back in its slot
    /// at once and its opacity eases from 0 to 255 over 750 ms
    /// `EASE_OUT_QUAD`, sampled at these times. The dash fades back only
    /// when that ends, so the window drag lasts as long as the revert.
    #[test]
    fn the_window_drag_revert_matches_the_gnome_51_capture() {
        const TIMES: [f64; 11] = [
            0.0, 125.0, 250.0, 375.0, 500.0, 625.0, 750.0, 813.0, 875.0, 900.0, 950.0,
        ];
        const OPACITY: [f64; 11] = [
            0.0, 77.0, 141.0, 191.0, 226.0, 247.0, 255.0, 255.0, 255.0, 255.0, 255.0,
        ];
        const REST: [f64; 4] = [195.0, 256.3984, 428.5, 299.9531];
        assert_eq!(REVERT_MS, 750.0);
        let windows = [win(1, 0, 320, 182, 640, 448)];
        let mut base = layout(output(), 32, &[0], 0, &windows);
        let [x, y, w, h] = REST;
        base.previews[0].rect = Rectangle::new((195, 256).into(), (429, 300).into());
        base.previews[0].exact = Rectangle::new((x, y).into(), (w, h).into());
        let start = Point::from((x + w / 2.0, y + h / 2.0));
        let held = Point::from((start.x + 60.0, start.y + 60.0));
        let drag = Some((1, start));
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &base, cues(false, false), None, start);
        motion.drag_begin(FULL);
        motion.step_scene(DRAG_SCALE_MS, &base, cues(false, false), drag, held);
        assert!(!motion.reverting());
        // The capture's pointer is off the preview, so it takes no hover.
        motion.drag_revert(1, FULL);
        let mut at = 0.0;
        for (t, alpha) in TIMES.into_iter().zip(OPACITY) {
            motion.step_scene(t - at, &base, cues(false, false), None, AWAY);
            at = t;
            let scene = motion.scene(&base, None, AWAY, output(), 32, &windows);
            let p = *scene.previews.iter().find(|p| p.id == 1).unwrap();
            let what = format!("drag-revert {t} ms {:?}", p.exact);
            // GNOME sets the actor back at once: the slot, from the start.
            for (ours, gnome) in [
                (p.exact.loc.x, x),
                (p.exact.loc.y, y),
                (p.exact.size.w, w),
                (p.exact.size.h, h),
            ] {
                assert!(
                    (ours - gnome).abs() <= 0.15,
                    "{what}: {ours}, GNOME {gnome}"
                );
            }
            let opacity = (f64::from(p.alpha) * 255.0).floor();
            assert!(
                (opacity - alpha).abs() <= 1.0,
                "{what}: opacity {opacity}, GNOME {alpha}"
            );
            // The window drag, and so the dimmed dash, ends with the fade.
            assert_eq!(motion.reverting(), t < REVERT_MS, "{what}");
        }
    }

    /// GNOME 51.2's `drag-revert` capture (run 52192615687, artifact
    /// `gnome51-overview-drag`, `overview-drag-reference.json`): while the
    /// 750 ms revert runs, preview hover is suppressed so the preview under
    /// the pointer stays unscaled with no label or close button. At 750 ms
    /// (`since_ms: 750`, when `window-drag-end` fires), its `ClutterActor`
    /// scale and `StLabel`/`StButton` overlay start their 200 ms
    /// `EASE_OUT_QUAD` return and finish at 950 ms.
    #[test]
    fn the_window_drag_revert_hover_matches_the_gnome_51_capture() {
        const TIMES: [f64; 12] = [
            0.0, 125.0, 250.0, 375.0, 500.0, 625.0, 749.0, 750.0, 813.0, 875.0, 900.0, 950.0,
        ];
        let windows = [win(1, 0, 40, 100, 560, 420), win(2, 0, 660, 100, 560, 420)];
        let base = layout(output(), 32, &[0], 0, &windows);
        let start = center_of(&base, 1);
        let over_two = center_of(&base, 2);
        let drag = Some((1, start));
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &base, cues(false, false), None, start);
        motion.drag_begin(FULL);
        motion.step_scene(DRAG_SCALE_MS, &base, cues(false, false), drag, over_two);
        assert_eq!(motion.hovered(), None);

        motion.drag_revert(1, FULL);
        let mut at = 0.0;
        for t in TIMES {
            motion.step_scene(t - at, &base, cues(false, false), None, over_two);
            at = t;
            let scene = motion.scene(&base, None, over_two, output(), 32, &windows);
            let mut published = base.clone();
            motion.grow_published(&mut published, over_two);
            if t < REVERT_MS {
                assert!(motion.reverting(), "{t} ms");
                assert_eq!(motion.hovered(), None, "{t} ms");
                assert_eq!(scene.hovered, None, "{t} ms");
                assert_eq!(published.hovered, None, "{t} ms");
                assert_eq!(published.previews[1], base.previews[1], "{t} ms");
                assert_eq!(scene.previews[1], base.previews[1], "{t} ms");
                assert_eq!(growth_of(&motion, 2), 0.0, "{t} ms");
            } else {
                assert!(!motion.reverting(), "{t} ms");
                assert_eq!(motion.hovered(), Some(2), "{t} ms");
                assert_eq!(scene.hovered, Some(2), "{t} ms");
                assert_eq!(published.hovered, Some(2), "{t} ms");
                let expected = ease_out_quad(((t - REVERT_MS) / HOVER_MS).clamp(0.0, 1.0));
                assert!(
                    (growth_of(&motion, 2) - expected).abs() < 1e-9,
                    "{t} ms: {} vs {expected}",
                    growth_of(&motion, 2)
                );
                let mut grown = base.clone();
                grow_preview(&mut grown, 2, expected);
                assert_eq!(scene.previews[1].rect, grown.previews[1].rect, "{t} ms");
            }
        }

        // A frame crossing 750 ms counts only the overshoot past the revert.
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &base, cues(false, false), None, start);
        motion.drag_begin(FULL);
        motion.step_scene(DRAG_SCALE_MS, &base, cues(false, false), drag, over_two);
        motion.drag_revert(1, FULL);
        motion.step_scene(0.0, &base, cues(false, false), None, over_two);
        motion.step_scene(740.0, &base, cues(false, false), None, over_two);
        assert_eq!(motion.hovered(), None);
        motion.step_scene(16.0, &base, cues(false, false), None, over_two);
        assert_eq!(motion.hovered(), Some(2));
        let expected_6ms = ease_out_quad(6.0 / HOVER_MS);
        assert!(
            (growth_of(&motion, 2) - expected_6ms).abs() < 1e-9,
            "{} vs {expected_6ms}",
            growth_of(&motion, 2)
        );

        // Moving away before 750 ms ends leaves nothing hovered at 750 ms.
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &base, cues(false, false), None, start);
        motion.drag_begin(FULL);
        motion.step_scene(DRAG_SCALE_MS, &base, cues(false, false), drag, over_two);
        motion.drag_revert(1, FULL);
        motion.step_scene(0.0, &base, cues(false, false), None, over_two);
        motion.step_scene(500.0, &base, cues(false, false), None, AWAY);
        motion.step_scene(250.0, &base, cues(false, false), None, AWAY);
        assert_eq!(motion.hovered(), None);

        // Reduced Motion still suppresses hover during the 750 ms fade revert.
        let fade_cues = OverviewCues {
            motion: FADE_ONLY,
            ..cues(false, false)
        };
        let mut motion = OverviewMotion::default();
        motion.step_progress(0.0, true, FADE_ONLY);
        motion.step_scene(0.0, &base, fade_cues, None, start);
        motion.drag_begin(FADE_ONLY);
        motion.step_scene(1.0, &base, fade_cues, drag, over_two);
        motion.drag_revert(1, FADE_ONLY);
        motion.step_scene(0.0, &base, fade_cues, None, over_two);
        assert_eq!(motion.hovered(), None);
        let mut published = base.clone();
        motion.grow_published(&mut published, over_two);
        assert_eq!(published.hovered, None);
        motion.step_scene(REVERT_MS - 1.0, &base, fade_cues, None, over_two);
        assert!(motion.reverting());
        assert_eq!(motion.hovered(), None);
        let mut published = base.clone();
        motion.grow_published(&mut published, over_two);
        assert_eq!(published.hovered, None);
        motion.step_scene(1.0, &base, fade_cues, None, over_two);
        assert!(!motion.reverting());
        assert_eq!(motion.hovered(), Some(2));
        let mut published = base.clone();
        motion.grow_published(&mut published, over_two);
        assert_eq!(published.hovered, Some(2));

        // Animations off runs no revert fade, so hover returns at once.
        let off_cues = OverviewCues {
            motion: OFF,
            ..cues(false, false)
        };
        let mut motion = OverviewMotion::default();
        motion.step_progress(0.0, true, OFF);
        motion.step_scene(0.0, &base, off_cues, None, start);
        motion.drag_begin(OFF);
        motion.step_scene(0.0, &base, off_cues, drag, over_two);
        motion.drag_revert(1, OFF);
        motion.step_scene(0.0, &base, off_cues, None, over_two);
        assert_eq!(motion.hovered(), Some(2));
    }

    /// The window drag the shell dims the dash for (`_onWindowDragBegin`
    /// to `_onWindowDragEnd`): on while a preview is held, and for a drop
    /// that changes nothing until its 750 ms revert completes. A drop
    /// that does anything else ends it at once, also during an earlier
    /// drop's revert.
    #[test]
    fn the_window_drag_lasts_through_a_revert_and_every_other_drop_ends_it() {
        let windows = [win(1, 0, 320, 182, 640, 420)];
        let base = layout(output(), 32, &[0], 0, &windows);
        let rest = base.previews[0];
        let start = Point::from((
            f64::from(rest.rect.loc.x + 10),
            f64::from(rest.rect.loc.y + 10),
        ));
        let held = Some((1, start));
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &base, cues(false, false), None, AWAY);
        assert!(!motion.window_drag(false));
        // A held preview is a window drag.
        motion.drag_begin(FULL);
        motion.step_scene(1.0, &base, cues(false, false), held, AWAY);
        assert!(motion.window_drag(true));
        // The revert keeps it on to the end of its 750 ms, and not past.
        motion.drag_revert(1, FULL);
        for (ms, on) in [(0.0, true), (749.0, true), (1.0, false)] {
            motion.step_scene(ms, &base, cues(false, false), None, AWAY);
            assert_eq!(motion.window_drag(false), on, "revert, +{ms} ms");
        }
        // A new drag during a revert, dropped on nothing or on another
        // workspace, ends the window drag at once: the old fade must not
        // hold the dash.
        for release in [0, 1] {
            motion.drag_revert(1, FULL);
            motion.step_scene(100.0, &base, cues(false, false), None, AWAY);
            assert!(motion.window_drag(false));
            motion.drag_begin(FULL);
            assert!(!motion.reverting(), "a new drag drops the old revert");
            motion.step_scene(1.0, &base, cues(false, false), held, AWAY);
            assert!(motion.window_drag(true));
            if release == 0 {
                motion.drag_snap_back(FULL);
            } else {
                motion.drag_released();
            }
            assert!(!motion.window_drag(false), "release {release}");
            motion.step_scene(1.0, &base, cues(false, false), None, AWAY);
            assert!(!motion.window_drag(false), "release {release} later");
        }
        // A revert with no fade to run (animations off) is no window drag.
        motion.drag_revert(1, FULL);
        motion.step_scene(100.0, &base, cues(false, false), None, AWAY);
        motion.drag_revert(1, OFF);
        assert!(!motion.window_drag(false));
        // Closing the overview ends it too.
        motion.drag_revert(1, FULL);
        motion.reset_scene();
        assert!(!motion.window_drag(false));
    }

    /// The app icon is a child of GNOME's preview, so on a drop onto
    /// nothing it takes the preview's opacity through the snap-back
    /// (`overview-drag`, the values of `the_window_drag_matches_the_gnome_51_capture`).
    #[test]
    fn the_snap_back_icon_opacity_matches_the_gnome_51_capture() {
        const TIMES: [f64; 8] = [0.0, 50.0, 100.0, 125.0, 150.0, 200.0, 250.0, 300.0];
        const OPACITY: [u8; 8] = [100, 155, 199, 216, 230, 248, 255, 255];
        let windows = [win(1, 0, 320, 182, 640, 420)];
        let base = layout(output(), 32, &[0], 0, &windows);
        let start = center_of(&base, 1);
        let away = Point::from((20.0, 700.0));
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &base, cues(false, false), None, start);
        motion.drag_begin(FULL);
        motion.step_scene(
            DRAG_SCALE_MS,
            &base,
            cues(false, false),
            Some((1, start)),
            away,
        );
        assert_eq!(motion.snap_back_opacity(), None, "a held preview");
        motion.drag_snap_back(FULL);
        // Published by the tick before the first frame of the glide.
        assert_eq!(motion.snap_back_opacity(), Some((1, 100)));
        let mut at = 0.0;
        for (t, gnome) in TIMES.into_iter().zip(OPACITY) {
            motion.step_scene(t - at, &base, cues(false, false), None, away);
            at = t;
            let ours = motion.snap_back_opacity();
            if t < SNAP_BACK_MS {
                let (id, alpha) = ours.unwrap_or_else(|| panic!("{t} ms: none"));
                assert_eq!(id, 1, "{t} ms");
                assert!(alpha.abs_diff(gnome) <= 1, "{t} ms: {alpha}, GNOME {gnome}");
                let scene = motion.scene(&base, None, away, output(), 32, &windows);
                let drawn = scene.previews.iter().find(|p| p.id == 1).unwrap().alpha;
                assert_eq!(alpha, (f64::from(drawn) * 255.0).floor() as u8, "{t} ms");
            } else {
                assert_eq!(ours, None, "{t} ms");
            }
        }
    }

    /// Whether `rect`'s center lies on a workspace thumbnail.
    fn over_strip(layout: &OverviewLayout, rect: Rectangle<i32, Logical>) -> bool {
        let center = rect.loc + Point::from((rect.size.w / 2, rect.size.h / 2));
        layout.thumbnails.iter().any(|t| t.rect.contains(center))
    }

    /// Three workspaces, window 1 held by the point `down` its slot's
    /// height, carried to `away`; with the held preview's rectangle.
    fn held_over_strip(
        base: &OverviewLayout,
        windows: &[OverviewWindow],
        down: f64,
        away: Point<f64, Logical>,
    ) -> (OverviewMotion, Rectangle<i32, Logical>) {
        let slot = base.previews.iter().find(|p| p.active).unwrap().rect;
        let grab = Point::from((
            f64::from(slot.loc.x + slot.size.w / 2),
            f64::from(slot.loc.y) + down * f64::from(slot.size.h),
        ));
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, base, cues(false, false), None, grab);
        motion.drag_begin(FULL);
        let drag = Some((1, grab));
        motion.step_scene(DRAG_SCALE_MS, base, cues(false, false), drag, away);
        let held = motion.scene(base, drag, away, output(), 32, windows);
        let held = held.previews.iter().rfind(|p| p.id == 1).unwrap().rect;
        (motion, held)
    }

    /// A preview gliding home over the workspace strip is still the
    /// snapping-back one, not a miniature: it glides from the drop and it
    /// and its icon fade in along GNOME's curve.
    #[test]
    fn the_snap_back_icon_stays_faded_over_the_workspace_strip() {
        const TIMES: [f64; 7] = [0.0, 50.0, 100.0, 125.0, 150.0, 200.0, 250.0];
        const OPACITY: [u8; 7] = [100, 155, 199, 216, 230, 248, 255];
        let windows = [win(1, 0, 320, 182, 640, 420)];
        let base = layout(output(), 32, &[0, 1, 2], 0, &windows);
        // Above the strip; and held low, the pointer just below the strip
        // and the preview's center on a thumbnail.
        let drops = [
            (0.5, (560.0, 10.0), false),
            (0.5, (640.0, 10.0), false),
            (0.5, (700.0, 10.0), false),
            (0.7, (640.0, 138.0), true),
        ];
        for (down, to, lands_on_strip) in drops {
            let away = Point::from(to);
            assert_eq!(drop_target(&base, away), None, "{away:?}");
            assert_eq!(insertion_target(&base, away), None, "{away:?}");
            let (mut motion, held) = held_over_strip(&base, &windows, down, away);
            if lands_on_strip {
                assert!(over_strip(&base, held), "{away:?}: {held:?}");
            }
            motion.drag_snap_back(FULL);
            assert_eq!(motion.snap_back_opacity(), Some((1, 100)), "{away:?}");
            let mut at = 0.0;
            for (t, gnome) in TIMES.into_iter().zip(OPACITY) {
                motion.step_scene(t - at, &base, cues(false, false), None, away);
                at = t;
                let scene = motion.scene(&base, None, away, output(), 32, &windows);
                let drawn = scene.previews.iter().find(|p| p.id == 1 && p.active);
                let drawn = drawn.unwrap();
                if t == 0.0 {
                    assert_eq!(drawn.rect, held, "{away:?}: glides from the drop");
                }
                let alpha = (f64::from(drawn.alpha) * 255.0).floor() as u8;
                assert!(
                    alpha.abs_diff(gnome) <= 1,
                    "{away:?} at {t} ms: {alpha}, GNOME {gnome}"
                );
                assert_eq!(
                    motion.snap_back_opacity(),
                    (t < SNAP_BACK_MS).then_some((1, alpha)),
                    "{away:?} at {t} ms"
                );
            }
        }
    }

    /// Wherever on or around the strip a preview is let go, and however
    /// it was held, it glides from there at the drag's opacity.
    #[test]
    fn a_snap_back_starts_where_it_was_dropped_all_over_the_strip() {
        let windows = [win(1, 0, 320, 182, 640, 420)];
        let base = layout(output(), 32, &[0, 1, 2], 0, &windows);
        let mut on_strip = 0;
        for down in [0.05, 0.3, 0.5, 0.7, 0.95] {
            for x in (400..=880).step_by(40) {
                for y in (40..=220).step_by(7) {
                    let away = Point::from((f64::from(x), f64::from(y)));
                    if drop_target(&base, away).is_some() || insertion_target(&base, away).is_some()
                    {
                        continue;
                    }
                    let (mut motion, held) = held_over_strip(&base, &windows, down, away);
                    on_strip += usize::from(over_strip(&base, held));
                    motion.drag_snap_back(FULL);
                    motion.step_scene(0.0, &base, cues(false, false), None, away);
                    let scene = motion.scene(&base, None, away, output(), 32, &windows);
                    let drawn = scene.previews.iter().find(|p| p.id == 1 && p.active);
                    assert_eq!(drawn.unwrap().rect, held, "{down} {away:?}");
                    let icon = motion.snap_back_opacity();
                    assert_eq!(icon, Some((1, 100)), "{down} {away:?}");
                }
            }
        }
        assert!(on_strip > 0, "no drop landed on the strip");
    }

    /// Whatever reads the gliding preview while it is over the strip takes
    /// it for the window, not a miniature: a morph that starts then, the
    /// search fade and a client drag's hover.
    #[test]
    fn a_preview_gliding_over_the_strip_is_not_a_miniature() {
        let windows = [win(1, 0, 320, 182, 640, 420)];
        let base = layout(output(), 32, &[0, 1, 2], 0, &windows);
        let away = Point::from((640.0, 138.0));
        let (mut motion, held) = held_over_strip(&base, &windows, 0.7, away);
        motion.drag_snap_back(FULL);
        motion.step_scene(0.0, &base, cues(false, false), None, away);
        let gliding = |motion: &OverviewMotion| {
            let scene = motion.scene(&base, None, away, output(), 32, &windows);
            let preview = scene.previews.iter().find(|p| p.id == 1 && p.active);
            (*preview.unwrap(), scene)
        };
        let (before, scene) = gliding(&motion);
        assert!(over_strip(&base, before.rect), "{held:?}");

        let at = before.exact.loc + Point::from((2.0, before.exact.size.h - 2.0));
        let hover = crate::dnd_overview::Hover::in_overview(&scene, at, false);
        assert_eq!(hover.window, Some(1), "a client drag's hover");

        motion.pending = Some(MorphCause::Windows);
        motion.step_scene(0.0, &base, cues(false, false), None, away);
        let (after, _) = gliding(&motion);
        assert_eq!(
            (after.rect, after.alpha),
            (before.rect, before.alpha),
            "morph"
        );

        motion.search = Tween::settled(0.5);
        let (searching, _) = gliding(&motion);
        assert_eq!(searching.alpha, after.alpha * 0.25, "search fades it twice");
    }

    /// The app icon travels with the gliding preview: at each sample the
    /// published place is where GNOME drew the preview, and its scale the
    /// preview's over its slot's, from the drop until the glide ends.
    #[test]
    fn the_snap_back_glide_matches_the_gnome_51_capture() {
        let windows = [win(1, 0, 320, 182, 640, 448)];
        let mut base = layout(output(), 32, &[0], 0, &windows);
        let [x, y, w, h] = CANCEL_SLOT;
        base.previews[0].rect = Rectangle::new((195, 256).into(), (429, 300).into());
        base.previews[0].exact = Rectangle::new((x, y).into(), (w, h).into());
        let start = Point::from((x + w / 2.0, y + h / 2.0));
        let away = Point::from((20.0, 700.0));
        let drag = Some((1, start));
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &base, cues(false, false), None, start);
        motion.drag_begin(FULL);
        motion.step_scene(DRAG_SCALE_MS, &base, cues(false, false), drag, away);
        assert_eq!(motion.snap_back_glide(&base), None, "a held preview");
        motion.drag_snap_back(FULL);
        let near = |glide: Option<PreviewGlide>, gnome: [f64; 4], what: &str| {
            let glide = glide.unwrap_or_else(|| panic!("{what}: none"));
            assert_eq!(glide.window, 1, "{what}");
            let ours = [glide.x, glide.y, glide.width, glide.height];
            for (ours, gnome) in ours.into_iter().zip(gnome) {
                assert!((ours - gnome).abs() <= 0.15, "{what}: {glide:?}");
            }
            assert!((glide.scale - gnome[2] / w).abs() <= 0.001, "{what}");
        };
        // Published by the tick before the first frame of the glide.
        near(motion.snap_back_glide(&base), CANCEL[0], "the drop");
        let mut at = 0.0;
        for (t, gnome) in CANCEL_TIMES.into_iter().zip(CANCEL) {
            motion.step_scene(t - at, &base, cues(false, false), None, away);
            at = t;
            let glide = motion.snap_back_glide(&base);
            if t < SNAP_BACK_MS {
                near(glide, gnome, &format!("{t} ms"));
            } else {
                assert_eq!(glide, None, "{t} ms");
            }
        }
    }

    /// Dropped with the pointer over its slot, the preview glides into its
    /// hover growth, which GNOME's icon follows but does not scale with.
    #[test]
    fn a_snap_back_glide_ends_whole_under_the_pointer() {
        let windows = [win(1, 0, 320, 182, 640, 420)];
        let base = layout(output(), 32, &[0], 0, &windows);
        let start = center_of(&base, 1);
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &base, cues(false, false), None, start);
        motion.drag_begin(FULL);
        let drag = Some((1, start));
        motion.step_scene(DRAG_SCALE_MS, &base, cues(false, false), drag, start);
        motion.drag_snap_back(FULL);
        motion.step_scene(0.0, &base, cues(false, false), None, start);
        motion.step_scene(240.0, &base, cues(false, false), None, start);
        assert_eq!(motion.hovered(), Some(1));
        let glide = motion.snap_back_glide(&base).unwrap();
        assert!(glide.width > base.previews[0].exact.size.w, "{glide:?}");
        assert!(glide.scale > 0.99 && glide.scale < 1.0, "{glide:?}");
    }

    /// Everything that ends the snap-back, or runs none, leaves no icon
    /// faded.
    #[test]
    fn the_snap_back_icon_opacity_is_cleared() {
        let windows = [win(1, 0, 320, 182, 640, 420)];
        let base = layout(output(), 32, &[0], 0, &windows);
        let start = center_of(&base, 1);
        let held = Some((1, start));
        let away = Point::from((20.0, 700.0));
        let dropped = |policy: MotionPolicy| {
            let mut motion = OverviewMotion::default();
            opened(&mut motion);
            motion.step_scene(0.0, &base, cues(false, false), None, start);
            motion.drag_begin(policy);
            motion.step_scene(DRAG_SCALE_MS, &base, cues(false, false), held, away);
            motion.drag_snap_back(policy);
            motion
        };
        // Its opacity and its travel come and go together.
        let icon = |motion: &OverviewMotion| {
            let opacity = motion.snap_back_opacity();
            let glide = motion.snap_back_glide(&base);
            assert_eq!(glide.map(|g| g.window), opacity.map(|(id, _)| id));
            opacity
        };
        let gliding = || {
            let mut motion = dropped(FULL);
            motion.step_scene(0.0, &base, cues(false, false), None, away);
            motion.step_scene(100.0, &base, cues(false, false), None, away);
            assert!(icon(&motion).is_some());
            motion
        };
        let mut motion = gliding();
        motion.drag_begin(FULL);
        assert_eq!(icon(&motion), None, "a new drag");
        let mut motion = gliding();
        motion.drag_released();
        assert_eq!(icon(&motion), None, "another drop");
        let mut motion = gliding();
        motion.drag_revert(1, FULL);
        assert_eq!(icon(&motion), None, "a revert");
        let mut motion = gliding();
        let closing = OverviewCues {
            open: false,
            ..cues(false, false)
        };
        motion.step_scene(1.0, &base, closing, None, away);
        assert_eq!(icon(&motion), None, "the overview closes");
        let mut motion = gliding();
        motion.reset_scene();
        assert_eq!(icon(&motion), None, "the overview closed");
        let mut motion = gliding();
        motion.snap(true);
        assert_eq!(icon(&motion), None, "motion turned off");
        // Neither policy glides the preview, so neither fades the icon.
        for policy in [FADE_ONLY, OFF] {
            assert_eq!(icon(&dropped(policy)), None, "{policy:?}");
        }
    }

    /// GNOME's icon is a child of the drag actor, so it is drawn on the
    /// held preview wherever that is, and stops as the drag does.
    #[test]
    fn a_held_previews_icon_follows_it_and_is_cleared() {
        let windows = [win(1, 0, 320, 182, 640, 420)];
        let base = layout(output(), 32, &[0], 0, &windows);
        let start = center_of(&base, 1);
        let held = Some((1, start));
        let away = Point::from((20.0, 700.0));
        let icon = |motion: &OverviewMotion| {
            let glide = motion.preview_glide(&base);
            assert_eq!(
                glide.map(|g| g.window),
                motion.preview_opacity().map(|(id, _)| id)
            );
            glide
        };
        let dragging = |policy: MotionPolicy| {
            let mut motion = OverviewMotion::default();
            opened(&mut motion);
            motion.step_scene(0.0, &base, cues(false, false), None, start);
            motion.drag_begin(policy);
            motion.step_scene(DRAG_SCALE_MS, &base, cues(false, false), held, away);
            assert!(icon(&motion).is_some(), "{policy:?}");
            motion
        };
        // Every motion policy draws it: the compositor draws the preview.
        for policy in [FADE_ONLY, OFF] {
            dragging(policy);
        }
        let mut motion = dragging(FULL);
        let first = icon(&motion).unwrap();
        let moved = Point::from((300.0, 500.0));
        motion.step_scene(16.0, &base, cues(false, false), held, moved);
        let second = icon(&motion).unwrap();
        assert!((second.x - first.x - (moved.x - away.x)).abs() < 1e-9);
        assert!((second.y - first.y - (moved.y - away.y)).abs() < 1e-9);
        assert_eq!(second.scale, first.scale);
        // A drop onto nothing glides on from where it was held.
        motion.drag_snap_back(FULL);
        assert_eq!(icon(&motion), Some(second), "as the button is let go");
        motion.step_scene(0.0, &base, cues(false, false), None, moved);
        let gliding = icon(&motion).expect("the snap-back's first frame");
        assert!((gliding.x - second.x).abs() < 1e-9 && (gliding.y - second.y).abs() < 1e-9);
        assert!((gliding.scale - second.scale).abs() < 1e-9);

        let mut motion = dragging(FULL);
        motion.drag_released();
        assert_eq!(icon(&motion), None, "a drop that moves the window");
        let mut motion = dragging(FULL);
        motion.drag_revert(1, FULL);
        assert_eq!(motion.preview_glide(&base), None, "a revert");
        let mut motion = dragging(FULL);
        motion.reset_scene();
        assert_eq!(icon(&motion), None, "the overview closed");
        let mut motion = dragging(FULL);
        motion.drag_begin(FULL);
        assert_eq!(icon(&motion), None, "a new drag");
        for policy in [FADE_ONLY, OFF] {
            let mut motion = dragging(policy);
            motion.drag_snap_back(policy);
            assert_eq!(icon(&motion), None, "{policy:?} drop");
        }
    }

    #[test]
    fn drags_shrink_then_snap_back_or_revert_like_gnome() {
        let windows = [win(1, 0, 320, 182, 640, 420)];
        let base = layout(output(), 32, &[0], 0, &windows);
        let rest = base.previews[0];
        let start = Point::from((
            f64::from(rest.rect.loc.x + 10),
            f64::from(rest.rect.loc.y + 10),
        ));
        let pointer = Point::from((100.0, 740.0));
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &base, cues(false, false), None, start);
        motion.drag_begin(FULL);
        motion.step_scene(
            DRAG_SCALE_MS / 2.0,
            &base,
            cues(false, false),
            Some((1, start)),
            pointer,
        );
        let mid = motion.scene(&base, Some((1, start)), pointer, output(), 32, &windows);
        let dragged = *mid.previews.last().unwrap();
        let mut full = base.clone();
        drag_preview(&mut full, 1, start, pointer);
        let shrunk = *full.previews.last().unwrap();
        assert!(dragged.rect.size.w < rest.rect.size.w);
        assert!(dragged.rect.size.w > shrunk.rect.size.w);
        assert_eq!(dragged.alpha, DRAGGING_WINDOW_OPACITY);
        // Dropped on nothing: glide home over 250 ms.
        motion.drag_snap_back(FULL);
        motion.step_scene(0.0, &base, cues(false, false), None, pointer);
        assert_eq!(motion.diagnostics()["morph"]["cause"], "snap-back");
        motion.step_scene(SNAP_BACK_MS / 2.0, &base, cues(false, false), None, pointer);
        let home = motion.scene(&base, None, pointer, output(), 32, &windows);
        let gliding = home.previews.iter().find(|p| p.id == 1).unwrap();
        assert!(gliding.rect.loc.x > dragged.rect.loc.x && gliding.rect.loc.x < rest.rect.loc.x);
        motion.step_scene(SNAP_BACK_MS / 2.0, &base, cues(false, false), None, pointer);
        assert_eq!(
            motion.scene(&base, None, pointer, output(), 32, &windows),
            base
        );
        // Accepted without a change: back in place, fading in for 750 ms.
        motion.drag_revert(1, FULL);
        motion.step_scene(REVERT_MS / 2.0, &base, cues(false, false), None, pointer);
        let fading = motion.scene(&base, None, pointer, output(), 32, &windows);
        assert_eq!(fading.previews[0].rect, rest.rect);
        assert!((fading.previews[0].alpha - 0.75).abs() < 1e-6);
        motion.step_scene(REVERT_MS / 2.0, &base, cues(false, false), None, pointer);
        assert_eq!(
            motion.scene(&base, None, pointer, output(), 32, &windows),
            base
        );
    }

    #[test]
    fn search_fades_the_workspaces_over_250_ms() {
        let windows = [win(1, 0, 320, 182, 640, 420)];
        let base = layout(output(), 32, &[0], 0, &windows);
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &base, cues(false, false), None, AWAY);
        motion.step_scene(125.0, &base, cues(false, true), None, AWAY);
        let mid = motion.scene(&base, None, AWAY, output(), 32, &windows);
        assert!((mid.cards[0].alpha - 0.0625).abs() < 1e-6);
        assert!((mid.previews[0].alpha - 0.0625).abs() < 1e-6);
        assert!(!motion.search_covers());
        motion.step_scene(125.0, &base, cues(false, true), None, AWAY);
        assert!(motion.search_covers());
        // Motion off: no tween anywhere.
        let mut off = OverviewMotion::default();
        off.step_progress(0.0, true, OFF);
        let still = OverviewCues {
            motion: OFF,
            ..cues(false, true)
        };
        off.step_scene(0.0, &base, still, None, AWAY);
        assert!(off.search_covers());
    }

    #[test]
    fn fade_only_keeps_fades_and_slow_down_stretches_every_tween() {
        let windows = [win(1, 0, 320, 182, 640, 420)];
        let base = layout(output(), 32, &[0], 0, &windows);
        let fade_only = MotionPolicy::new(tuna_shell_control::motion::MotionLevel::FadeOnly, 1.0);
        let mut motion = OverviewMotion::default();
        // The transition moves and scales: fade-only snaps it.
        motion.step_progress(0.0, true, fade_only);
        assert_eq!(motion.progress(), 1.0);
        let only_fades = OverviewCues {
            motion: fade_only,
            ..cues(false, false)
        };
        motion.step_scene(0.0, &base, only_fades, None, AWAY);
        // Search is a fade: it still takes its 250 ms.
        let searching = OverviewCues {
            search: true,
            ..only_fades
        };
        motion.step_scene(125.0, &base, searching, None, AWAY);
        assert!((motion.diagnostics()["search"].as_f64().unwrap() - 0.75).abs() < 1e-9);
        // GNOME's slow-down factor scales durations (`adjustAnimationTime`).
        let slow = MotionPolicy::new(tuna_shell_control::motion::MotionLevel::Full, 2.0);
        let mut motion = OverviewMotion::default();
        motion.step_progress(0.0, true, slow);
        motion.step_progress(250.0, true, slow);
        assert!((motion.progress() - ease_out_sine(0.5)).abs() < 1e-9);
        assert_eq!(motion.diagnostics()["open"]["duration_ms"], 500.0);
    }

    #[test]
    fn fading_overview_elements_are_never_drawn_opaque() {
        // Occlusion culling (#503) trusts `opaque_regions`, which smithay
        // empties below alpha 1: every element part-way through a fade
        // must carry that alpha so nothing beneath it is culled.
        let windows = [win(1, 0, 320, 182, 640, 420), win(2, 1, 320, 182, 640, 420)];
        let open = layout(output(), 32, &[0, 1], 0, &windows);
        let mid = transition(&open, 0.4, output(), 32, &windows);
        // Only the thumbnails strip fades; neighbouring cards slide in opaque.
        assert_eq!(mid.thumbnails.len(), 3);
        for card in &mid.thumbnails {
            assert!(card.alpha < 1.0, "{card:?}");
        }
        let strip: Vec<_> = mid
            .previews
            .iter()
            .filter(|p| in_thumbnail(&mid, p))
            .collect();
        assert_eq!(strip.len(), 2);
        assert!(strip.iter().all(|p| p.alpha < 1.0));
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &open, cues(false, false), None, AWAY);
        motion.step_scene(60.0, &open, cues(false, true), None, AWAY);
        let searching = motion.scene(&open, None, AWAY, output(), 32, &windows);
        assert!(searching.cards.iter().all(|c| c.alpha < 1.0));
        assert!(searching.thumbnails.iter().all(|c| c.alpha < 1.0));
        assert!(searching.previews.iter().all(|p| p.alpha < 1.0));
        // Leaving a morph: what goes fades, never opaque on its way out.
        let fewer = layout(output(), 32, &[0], 0, &windows[..1]);
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        motion.step_scene(0.0, &open, cues(false, false), None, AWAY);
        motion.step_scene(0.0, &fewer, cues(false, false), None, AWAY);
        motion.step_scene(50.0, &fewer, cues(false, false), None, AWAY);
        let leaving = motion.scene(&fewer, None, AWAY, output(), 32, &windows);
        // GNOME's strip does not fade as it goes: it loses its height.
        assert!(leaving
            .thumbnails
            .iter()
            .all(|t| t.alpha == 1.0 && t.rect.size.h < t.settled.h));
        assert!(leaving
            .previews
            .iter()
            .filter(|p| !on_strip(&leaving, p))
            .filter(|p| !fewer
                .previews
                .iter()
                .any(|f| f.id == p.id && f.active == p.active))
            .all(|p| p.alpha < 1.0));
    }

    /// The windows of #1104's session, as re-homed onto its 768x576
    /// output just before that was unplugged.
    fn unplugged_windows() -> [OverviewWindow; 3] {
        [
            win(1, 0, 144, 137, 480, 320),
            win(2, 0, 170, 165, 480, 320),
            win(3, 0, 196, 194, 480, 320),
        ]
    }

    /// `State::primary_size` with every output gone, as the runtime
    /// turns it into the overview's output.
    fn no_output() -> Rectangle<i32, Logical> {
        Rectangle::new((0, 0).into(), (0, 0).into())
    }

    /// Whether everything the scene carries can be drawn: no negative
    /// extent (smithay's `Size` asserts on one in debug builds) and no
    /// NaN, infinite or negative scale.
    fn drawable(layout: &OverviewLayout) -> bool {
        let sized = |size: Size<i32, Logical>| size.w >= 0 && size.h >= 0;
        layout
            .cards
            .iter()
            .chain(&layout.thumbnails)
            .all(|c| sized(c.rect.size) && sized(c.settled) && c.alpha.is_finite())
            && layout.previews.iter().all(|p| {
                sized(p.rect.size) && p.scale.is_finite() && p.scale >= 0.0 && p.alpha.is_finite()
            })
            && layout.placeholder.iter().all(|(_, rect)| sized(rect.size))
    }

    #[test]
    fn no_output_lays_out_nothing() {
        // #1104: with every output unplugged the primary size is 0x0. The
        // spread then ran on a 0x1 work area against a monitor height
        // clamped to 1 and built its previews (-7, -5) large.
        let windows = unplugged_windows();
        let nothing = OverviewLayout {
            allow_workspace_insertion: true,
            ..Default::default()
        };
        assert_eq!(layout(no_output(), 32, &[0], 0, &windows), nothing);
        assert_eq!(app_grid_layout(no_output(), 32, &[0], 0, &windows), nothing);
        let fixed = [0, 1, 2, 3];
        assert_eq!(
            layout_with_policy(no_output(), 32, &fixed, 0, &windows, false),
            OverviewLayout::default()
        );
        assert_eq!(
            app_grid_layout_with_policy(no_output(), 32, &fixed, 0, &windows, false),
            OverviewLayout::default()
        );
        // An output no taller than the top bar has no work area either.
        let bar = Rectangle::new((0, 0).into(), (1280, 32).into());
        assert_eq!(layout(bar, 32, &[0], 0, &windows), nothing);
        assert_eq!(app_grid_layout(bar, 32, &[0], 0, &windows), nothing);

        // The spread itself, called as that layout called it, then with
        // only the monitor, the work area or the picker area missing.
        let mine: Vec<_> = windows.iter().map(|w| (w.id, w.geometry)).collect();
        let no_workarea = Rectangle::new((0, 32).into(), (0, 1).into());
        let picker = Rectangle::new((-20, -12).into(), (40, 26).into());
        assert!(window_slots(no_workarea, 0, picker, &mine).is_empty());
        let real = Rectangle::new((0, 32).into(), (1280, 768).into());
        assert_eq!(window_slots(real, 800, real, &mine).len(), 3);
        assert!(window_slots(real, 0, real, &mine).is_empty());
        assert!(window_slots(no_workarea, 800, real, &mine).is_empty());
        let flat = Rectangle::new((0, 32).into(), (1280, 0).into());
        assert!(window_slots(real, 800, flat, &mine).is_empty());
    }

    #[test]
    fn the_close_transition_survives_losing_every_output() {
        // What the runtime computes each tick (`overview_base`, then
        // `overview_layout` for the state snapshot), the outputs going
        // away half-way through the close as in #1104.
        let windows = unplugged_windows();
        let resting = |motion: &OverviewMotion, output: Rectangle<i32, Logical>| {
            motion.resting(0, false, |workspace, app_grid| {
                let layout = if app_grid {
                    app_grid_layout_with_policy
                } else {
                    layout_with_policy
                };
                layout(output, 32, &[0], workspace, &windows, true)
            })
        };
        let screen = Rectangle::new((0, 0).into(), (768, 576).into());
        let closing = OverviewCues {
            open: false,
            ..cues(false, false)
        };
        let mut motion = OverviewMotion::default();
        opened(&mut motion);
        let open = resting(&motion, screen);
        assert_eq!(open.previews.iter().filter(|p| p.active).count(), 3);
        motion.step_scene(0.0, &open, cues(false, false), None, AWAY);
        motion.step_progress(0.0, false, FULL);
        motion.step_progress(125.0, false, FULL);
        motion.step_scene(125.0, &open, closing, None, AWAY);
        assert!(motion.progress() > 0.0 && motion.progress() < 1.0);

        // Unplugged: nothing rests any more, and what is still drawn of
        // the close (the old scene leaving) stays drawable.
        let gone = resting(&motion, no_output());
        assert!(gone.cards.is_empty() && gone.thumbnails.is_empty() && gone.previews.is_empty());
        for _ in 0..4 {
            motion.step_progress(16.0, false, FULL);
            motion.step_scene(16.0, &gone, closing, None, AWAY);
            let drawn = motion.scene(&gone, None, AWAY, no_output(), 0, &windows);
            assert!(drawable(&drawn), "{drawn:?}");
            assert_eq!(hit(&drawn, AWAY), OverviewHit::Dismiss);
            for (_, rects) in thumbnail_decor(&drawn, BLUE) {
                assert!(rects.iter().all(|r| r.size.w >= 0 && r.size.h >= 0));
            }
        }
        motion.step_progress(TRANSITION_MS, false, FULL);
        motion.step_scene(TRANSITION_MS, &gone, closing, None, AWAY);
        assert_eq!(motion.progress(), 0.0);
    }

    /// `count` windows on workspace 1 of three and one on each neighbor.
    /// `extreme` mixes in empty, single-pixel and oversized ones.
    fn sweep_windows(count: i32, extreme: bool) -> Vec<OverviewWindow> {
        const EXTREMES: [(i32, i32); 5] = [(0, 0), (1, 1), (5000, 4000), (3, 900), (900, 3)];
        let mut windows: Vec<OverviewWindow> = (0..count)
            .map(|i| {
                let (w, h) = if extreme {
                    EXTREMES[i as usize % EXTREMES.len()]
                } else {
                    (200 + 97 * i % 700, 150 + 61 * i % 500)
                };
                win(i as u64 + 1, 1, 13 * i % 300, 40 + 17 * i % 200, w, h)
            })
            .collect();
        windows.push(win(100, 0, 10, 40, 300, 200));
        windows.push(win(101, 2, 20, 50, 640, 480));
        windows
    }

    #[test]
    fn tiny_outputs_never_yield_negative_or_nan_sizes() {
        // Outputs from nothing to 40x40, with and without a top bar taller
        // than most of them: far less room than the 30px between two
        // previews, the picker padding or the thumbnails strip take.
        for (extreme, work_top) in [(false, 0), (false, 32), (true, 0), (true, 32)] {
            for (w, h) in (0..=40).flat_map(|w| (0..=40).map(move |h| (w, h))) {
                let output = Rectangle::new((0, 0).into(), (w, h).into());
                let case = |count: i32| {
                    format!("{w}x{h} below {work_top}, {count} windows, extreme {extreme}")
                };
                for count in 1..=12 {
                    let windows = sweep_windows(count, extreme);
                    let picker = layout(output, work_top, &[0, 1, 2], 1, &windows);
                    let grid = app_grid_layout(output, work_top, &[0, 1, 2], 1, &windows);
                    assert!(drawable(&picker), "{}: {picker:?}", case(count));
                    assert!(drawable(&grid), "{}: {grid:?}", case(count));
                    let spread = picker.previews.iter().filter(|p| p.active).count();
                    if w == 0 || h <= work_top {
                        assert!(picker.cards.is_empty(), "{}", case(count));
                        assert!(picker.previews.is_empty(), "{}", case(count));
                        assert!(grid.cards.is_empty(), "{}", case(count));
                    } else {
                        // Every window keeps its preview, however small.
                        assert_eq!(spread, count as usize, "{}", case(count));
                    }
                }
                // What each frame derives from the resting scenes.
                let windows = sweep_windows(12, extreme);
                let picker = layout(output, work_top, &[0, 1, 2], 1, &windows);
                let grid = app_grid_layout(output, work_top, &[0, 1, 2], 1, &windows);
                let mut hovered = picker.clone();
                grow_preview(&mut hovered, 1, 1.0);
                let mut dragged = picker.clone();
                show_placeholder(&mut dragged, 1);
                drag_preview(&mut dragged, 1, AWAY, AWAY);
                for scene in [
                    transition(&picker, 0.5, output, work_top, &windows),
                    transition(&grid, 0.5, output, work_top, &windows),
                    blend(&picker, &grid, 0.5),
                    blend(&grid, &picker, 0.5),
                    hovered,
                    dragged,
                ] {
                    assert!(drawable(&scene), "{}: {scene:?}", case(12));
                    for (_, rects) in thumbnail_decor(&scene, BLUE) {
                        assert!(
                            rects.iter().all(|r| r.size.w >= 0 && r.size.h >= 0),
                            "{}: {rects:?}",
                            case(12)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_spread_never_yields_negative_or_nan_slots_in_small_areas() {
        // Work areas and picker areas from nothing to 40x40, and the
        // screenshot selector's area on an output its margins swallow.
        let big = Rectangle::new((0, 32).into(), (1280, 768).into());
        for extreme in [false, true] {
            for (w, h) in (0..=40).flat_map(|w| (0..=40).map(move |h| (w, h))) {
                let area = Rectangle::new((0, 0).into(), (w, h).into());
                for count in 1..=12 {
                    let windows: Vec<_> = sweep_windows(count, extreme)
                        .iter()
                        .filter(|w| w.workspace == 1)
                        .map(|w| (w.id, w.geometry))
                        .collect();
                    let expected = if w == 0 || h == 0 { 0 } else { windows.len() };
                    for (workarea, monitor_height, spacing) in [
                        (area, h, PREVIEW_SPACING),
                        (area, h, SELECTOR_SPACING),
                        (big, 800, SELECTOR_SPACING),
                    ] {
                        let slots =
                            window_slots_spaced(workarea, monitor_height, area, &windows, spacing);
                        let case = || {
                            format!(
                                "{count} windows (extreme {extreme}) in {w}x{h} over \
                                 {workarea:?}, spacing {spacing}: {slots:?}"
                            )
                        };
                        assert_eq!(slots.len(), expected, "{}", case());
                        for (_, rect, scale) in &slots {
                            assert!(rect.size.w >= 0 && rect.size.h >= 0, "{}", case());
                            assert!(scale.is_finite() && *scale >= 0.0, "{}", case());
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn previews_the_spacing_leaves_no_room_for_come_back_empty() {
        // Three previews a row need 24px of selector spacing between
        // them; a 1x1 area (`screenshot::selector_area` on an output no
        // larger than its margins) has none to give.
        let mine: Vec<_> = unplugged_windows()
            .iter()
            .map(|w| (w.id, w.geometry))
            .collect();
        let workarea = Rectangle::new((0, 32).into(), (1280, 768).into());
        let area = Rectangle::new((100, 100).into(), (1, 1).into());
        let slots = window_slots_spaced(workarea, 800, area, &mine, SELECTOR_SPACING);
        assert_eq!(slots.len(), 3);
        for (_, rect, scale) in slots {
            assert_eq!(rect.size, Size::from((0, 0)));
            assert_eq!(scale, 0.0);
        }
    }

    #[test]
    fn a_window_taller_than_the_monitor_scales_as_in_gnome_51() {
        // gnome-shell's `_computeWindowScale` does not clamp its lerp: a
        // 1080x1920 window (a portrait secondary monitor's) weighs
        // lerp(1.5, 1, 1920 / 1080) = 0.611 against a 1080px primary.
        let gnome: f64 = 1.5 - 0.5 * 1920.0 / 1080.0;
        assert!((gnome - 0.6111).abs() < 1e-4);
        assert!((window_scale_for(1920, 1080) - gnome).abs() < 1e-12);
        assert_eq!(window_scale_for(540, 1080), 1.25);
        assert_eq!(window_scale_for(1080, 1080), 1.0);
        // In the spread: beside a half-height window (1.25) in the same
        // row, the previews' scales keep that proportion.
        let primary = Rectangle::new((0, 0).into(), (1920, 1080).into());
        let windows = [
            win(1, 0, 1920, 0, 1080, 1920),
            win(2, 0, 100, 100, 960, 540),
        ];
        let l = layout(primary, 32, &[0], 0, &windows);
        let scale = |id| {
            let p = l.previews.iter().find(|p| p.active && p.id == id).unwrap();
            assert!(p.scale < MAX_PREVIEW_SCALE, "{p:?}");
            p.scale
        };
        assert!((scale(1) / scale(2) - gnome / 1.25).abs() < 1e-9, "{l:?}");
    }

    #[test]
    fn a_window_past_three_monitor_heights_gets_a_minimal_preview() {
        // gnome-shell's lerp reaches zero at three monitor heights and is
        // negative past it (2600px on an 800px monitor: -0.125), which
        // sized the previews negatively. Such a window weighs
        // `MIN_WINDOW_SCALE` instead.
        assert_eq!(window_scale_for(2400, 800), MIN_WINDOW_SCALE);
        assert_eq!(window_scale_for(2600, 800), MIN_WINDOW_SCALE);
        assert!(window_scale_for(2380, 800) > MIN_WINDOW_SCALE);
        let windows = [
            win(1, 0, 100, 100, 600, 2600),
            win(2, 0, 100, 100, 600, 400),
        ];
        let l = layout(output(), 32, &[0], 0, &windows);
        let card = l.cards[0].rect;
        // The picker, a pixel of rounding either way.
        let picker = Rectangle::new(
            (card.loc.x - PICKER_PAD_X - 1, card.loc.y - PICKER_PAD_Y - 1).into(),
            (
                card.size.w + 2 * PICKER_PAD_X + 2,
                card.size.h + 2 * PICKER_PAD_Y + 2,
            )
                .into(),
        );
        let active: Vec<_> = l.previews.iter().filter(|p| p.active).collect();
        assert_eq!(active.len(), 2);
        for p in &active {
            assert!(p.rect.size.w > 0 && p.rect.size.h > 0, "{p:?}");
            assert!(p.scale > 0.0 && p.scale <= MAX_PREVIEW_SCALE, "{p:?}");
            assert!(picker.contains_rect(p.rect), "{p:?} inside {picker:?}");
        }
        assert!(!active[0].rect.overlaps(active[1].rect), "{active:?}");
        // Near no weight: the oversized window's preview is a sliver.
        let tall = active.iter().find(|p| p.id == 1).unwrap();
        assert!(tall.scale <= MAX_PREVIEW_SCALE * MIN_WINDOW_SCALE + 1e-12);
    }
}
