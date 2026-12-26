//! Preserve fully visible, fitting floating windows, and visible title bars,
//! across logical workarea changes.
//! Mutter 51 constraints.c retains require_fully_onscreen for non-user changes;
//! intentional offscreen placement and client minimum-size conflicts are separate.

pub(crate) type Rect = (i32, i32, i32, i32);

fn contains(area: Rect, window: Rect) -> bool {
    let (ax, ay, aw, ah) = area;
    let (x, y, w, h) = window;
    aw > 0
        && ah > 0
        && w > 0
        && h > 0
        && x >= ax
        && y >= ay
        && i64::from(x) + i64::from(w) <= i64::from(ax) + i64::from(aw)
        && i64::from(y) + i64::from(h) <= i64::from(ay) + i64::from(ah)
}

/// Mutter 51's `constrain_fully_onscreen` for a window an output change
/// moved from `before` to `moved`: one wholly inside the old workarea `old`
/// that fits the new workarea `new` ends wholly inside `new`. `None` when it
/// was not wholly visible, does not fit, or already sits inside. Never
/// resizes a client.
pub(crate) fn keep_fully_visible(before: Rect, old: Rect, moved: Rect, new: Rect) -> Option<Rect> {
    if !contains(old, before) || moved.2 > new.2 || moved.3 > new.3 {
        return None;
    }
    let max_x = i64::from(new.0) + i64::from(new.2) - i64::from(moved.2);
    let max_y = i64::from(new.1) + i64::from(new.3) - i64::from(moved.3);
    if max_x < i64::from(new.0) || max_y < i64::from(new.1) {
        return None;
    }
    let x = i64::from(moved.0).clamp(i64::from(new.0), max_x);
    let y = i64::from(moved.1).clamp(i64::from(new.1), max_y);
    let result = (
        i32::try_from(x).ok()?,
        i32::try_from(y).ok()?,
        moved.2,
        moved.3,
    );
    (result != moved).then_some(result)
}

/// The size half of Mutter 51's `constrain_fully_onscreen` on a monitor
/// change, a move *and* resize (`meta_window_move_between_rects`): a window
/// wholly inside `old` that no longer fits `new` shrinks into it, unless the
/// client's minimum size `min` (zero: none) does not fit either.
pub(crate) fn shrink_to_fit(
    before: Rect,
    old: Rect,
    moved: Rect,
    min: (i32, i32),
    new: Rect,
) -> Option<Rect> {
    let (ax, ay, aw, ah) = new;
    if !contains(old, before) || aw <= 0 || ah <= 0 || min.0 > aw || min.1 > ah {
        return None;
    }
    let (x, y, w, h) = moved;
    if w <= aw && h <= ah {
        return None;
    }
    let (w, h) = (w.min(aw), h.min(ah));
    Some((
        x.clamp(ax, ax.saturating_add(aw - w)),
        y.clamp(ay, ay.saturating_add(ah - h)),
        w,
        h,
    ))
}

/// The height of title bar kept inside a workarea.
const TITLE_BAR: i32 = 32;

/// How much of a title bar's width has to stay inside a workarea to drag
/// the window back by (Mutter's `constrain_titlebar_visible`).
fn title_bar_grip(width: i32) -> i32 {
    (width / 4).clamp(10, 75).min(width)
}

fn title_bar_visible(area: Rect, window: Rect) -> bool {
    let (ax, ay, aw, ah) = area;
    let (x, y, w, h) = window;
    let grip = i64::from(title_bar_grip(w));
    w > 0
        && h > 0
        && i64::from(x) + i64::from(w) >= i64::from(ax) + grip
        && i64::from(x) <= i64::from(ax) + i64::from(aw) - grip
        && y >= ay
        && i64::from(y) <= i64::from(ay) + i64::from(ah) - i64::from(TITLE_BAR)
}

/// [`keep_fully_visible`] for an output that stayed and changed its scale or
/// mode, after [`shrink_to_fit`]. A window it does not cover, too large or
/// only partly visible, still keeps a title bar that was visible before: never
/// above `new`, and enough of it inside to drag. A too tall window that was horizontally inside `old`
/// and fits `new`'s width also stays horizontally inside.
pub(crate) fn keep_visible_on_same_output(
    before: Rect,
    old: Rect,
    moved: Rect,
    new: Rect,
) -> Option<Rect> {
    if let Some(inside) = keep_fully_visible(before, old, moved, new) {
        return Some(inside);
    }
    let (x, y, w, h) = moved;
    let grip = title_bar_grip(w);
    if !title_bar_visible(old, before) || new.2 < grip || new.3 < TITLE_BAR {
        return None;
    }
    let too_tall = before.3 > old.3 || h > new.3;
    let inside_x = contains((old.0, before.1, old.2, before.3), before);
    let (min_x, max_x) = if too_tall && inside_x && w <= new.2 {
        (new.0, new.0.saturating_add(new.2 - w))
    } else {
        (
            new.0.saturating_sub(w - grip),
            new.0.saturating_add(new.2 - grip),
        )
    };
    let max_y = new.1.saturating_add(new.3 - TITLE_BAR);
    let result = (x.clamp(min_x, max_x), y.clamp(new.1, max_y), w, h);
    (result != moved).then_some(result)
}

/// Move only when the old title bar was visible on the same named output.
/// This pass never resizes a client, migrates a removed output, or undoes a
/// user move.
pub(crate) fn reposition(window: Rect, old: Rect, new: Rect) -> Option<Rect> {
    if old == new {
        return None;
    }
    keep_visible_on_same_output(window, old, window, new)
}

fn overlap(area: Rect, window: Rect) -> i64 {
    let span = |a: i32, al: i32, b: i32, bl: i32| {
        let end = (i64::from(a) + i64::from(al)).min(i64::from(b) + i64::from(bl));
        (end - i64::from(a.max(b))).max(0)
    };
    span(area.0, area.2, window.0, window.2) * span(area.1, area.3, window.1, window.3)
}

/// Output identity is stable across scale changes; output removal has its own
/// migration path and must not accidentally adopt another output's workarea.
/// A window belongs to the output that held most of it.
pub(crate) fn reposition_on_output(
    window: Rect,
    old: &[(String, Rect)],
    new: &[(String, Rect)],
) -> Option<Rect> {
    let (name, previous) = old
        .iter()
        .filter(|(_, area)| overlap(*area, window) > 0)
        .max_by_key(|(_, area)| overlap(*area, window))?;
    let (_, current) = new.iter().find(|(candidate, _)| candidate == name)?;
    reposition(window, *previous, *current)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn named_output_change_does_not_move_secondary_or_removed_output_windows() {
        let old = vec![
            ("primary".to_owned(), (0, 32, 1280, 768)),
            ("secondary".to_owned(), (1280, 32, 1280, 768)),
        ];
        let new = vec![
            ("primary".to_owned(), (0, 32, 1024, 608)),
            ("secondary".to_owned(), (1280, 32, 1280, 768)),
        ];
        assert_eq!(
            reposition_on_output((420, 306, 640, 420), &old, &new),
            Some((384, 220, 640, 420))
        );
        assert_eq!(
            reposition_on_output((1600, 306, 640, 420), &old, &new),
            None
        );
        assert_eq!(
            reposition_on_output((1600, 306, 640, 420), &old, &new[..1]),
            None
        );
    }
    #[test]
    fn fractional_scale_keeps_previously_visible_gamma_inside_workarea() {
        assert_eq!(
            reposition((420, 306, 640, 420), (0, 32, 1280, 768), (0, 32, 1024, 608)),
            Some((384, 220, 640, 420))
        );
    }
    #[test]
    fn independent_windows_and_unchanged_outputs_keep_their_geometry() {
        assert_eq!(
            reposition((100, 100, 640, 420), (0, 32, 1280, 768), (0, 32, 1024, 608)),
            None
        );
        assert_eq!(
            reposition(
                (1400, 100, 640, 420),
                (1280, 32, 1280, 768),
                (1280, 32, 1280, 768)
            ),
            None
        );
    }
    #[test]
    fn intentional_offscreen_and_nonfitting_clients_are_not_forced_or_resized() {
        assert_eq!(
            reposition((700, 500, 640, 420), (0, 32, 1280, 768), (0, 32, 1024, 608)),
            None
        );
        assert_eq!(
            reposition(
                (100, 100, 1100, 700),
                (0, 32, 1280, 768),
                (0, 32, 1024, 608)
            ),
            None
        );
    }
    /// Run 51628235206, `01292-guest-desktop-state.json`: System Monitor at
    /// (240,56) 800x720 on 1280x800, scaled to 1024x640, was centred at
    /// (112,-28), its header bar above the output.
    #[test]
    fn a_window_taller_than_the_new_workarea_keeps_its_title_bar_on_screen() {
        assert_eq!(
            keep_visible_on_same_output(
                (240, 56, 800, 720),
                (0, 32, 1280, 768),
                (112, -28, 800, 720),
                (0, 32, 1024, 608)
            ),
            Some((112, 32, 800, 720))
        );
    }
    const BIG: Rect = (0, 32, 1280, 768);
    const SMALL: Rect = (0, 32, 1024, 608);
    const SMALLER: Rect = (0, 32, 853, 501);
    #[test]
    fn a_clamped_tall_window_keeps_its_title_bar_across_the_next_change() {
        assert_eq!(
            keep_visible_on_same_output((112, 32, 800, 720), SMALL, (26, -84, 800, 720), SMALLER),
            Some((26, 32, 800, 720))
        );
    }
    #[test]
    fn a_partly_visible_window_keeps_its_title_bar() {
        // Hanging off the right edge, then centred above the workarea.
        assert_eq!(
            keep_visible_on_same_output((900, 32, 640, 500), BIG, (500, -62, 640, 500), SMALLER),
            Some((500, 32, 640, 500))
        );
        // Too wide for the new workarea, though its height fits.
        assert_eq!(
            keep_visible_on_same_output((100, 32, 900, 500), BIG, (30, -62, 900, 500), SMALLER),
            Some((30, 32, 900, 500))
        );
        // Left wholly off the right or bottom edge by a shrink: enough of
        // the title bar stays to drag it back.
        assert_eq!(
            reposition((1100, 100, 400, 300), BIG, SMALL),
            Some((949, 100, 400, 300))
        );
        assert_eq!(
            reposition((100, 700, 400, 300), BIG, SMALL),
            Some((100, 608, 400, 300))
        );
    }
    #[test]
    fn a_tall_window_is_also_kept_horizontally_inside() {
        assert_eq!(
            keep_visible_on_same_output((480, 56, 800, 720), BIG, (304, -28, 800, 720), SMALL),
            Some((224, 32, 800, 720))
        );
    }
    #[test]
    fn a_title_bar_that_was_already_off_screen_is_left_there() {
        assert_eq!(
            keep_visible_on_same_output((100, -40, 800, 720), BIG, (100, -90, 800, 720), SMALL),
            None
        );
    }
    #[test]
    fn a_window_straddling_two_outputs_follows_the_one_holding_most_of_it() {
        let old = vec![
            ("left".to_owned(), BIG),
            ("right".to_owned(), (1280, 32, 1280, 768)),
        ];
        let new = vec![
            ("left".to_owned(), SMALL),
            ("right".to_owned(), (1280, 32, 1280, 768)),
        ];
        assert_eq!(
            reposition_on_output((1180, 100, 640, 420), &old, &new),
            None
        );
    }
    #[test]
    fn moved_negative_origin_output_and_invalid_workareas_are_bounded() {
        assert_eq!(
            reposition(
                (-900, 100, 640, 420),
                (-1280, 32, 1280, 768),
                (-1024, 32, 1024, 608)
            ),
            None
        );
        assert_eq!(
            reposition((100, 100, 640, 420), (0, 32, 1280, 768), (0, 32, 0, 0)),
            None
        );
        assert_eq!(
            reposition(
                (100, 100, 640, 420),
                (0, 32, 1280, 768),
                (2000, 32, 1024, 608)
            ),
            Some((2000, 100, 640, 420))
        );
    }
    #[test]
    fn rehomed_window_stays_below_the_panel_only_when_it_was_wholly_visible() {
        // Re-homed from (0,40) on a 1024x768 output to 768x576 scaled: the
        // relative place lands at y=22, under the panel strip, so the
        // workarea constraint takes it back to the strip's edge.
        assert_eq!(
            keep_fully_visible(
                (0, 40, 480, 320),
                (0, 32, 1024, 736),
                (0, 22, 480, 320),
                (0, 32, 768, 544)
            ),
            Some((0, 32, 480, 320))
        );
        // Already wholly inside: nothing to do.
        assert_eq!(
            keep_fully_visible(
                (1296, 240, 480, 320),
                (1024, 32, 1024, 736),
                (2192, 137, 480, 320),
                (2048, 32, 768, 544)
            ),
            None
        );
        // Partly under the panel before the change: left where it landed.
        assert_eq!(
            keep_fully_visible(
                (0, 10, 480, 320),
                (0, 32, 1024, 736),
                (0, 5, 480, 320),
                (0, 32, 768, 544)
            ),
            None
        );
        // Larger than the new workarea: never resized or forced.
        assert_eq!(
            keep_fully_visible(
                (0, 40, 900, 320),
                (0, 32, 1024, 736),
                (-66, 22, 900, 320),
                (0, 32, 768, 544)
            ),
            None
        );
    }
}
