//! Where scroll mode's view is in the strip, as the top bar's position bar
//! shows it (#2010): [`tuna_shell_control::StripView`].

use tuna_shell_control::{StripView, STRIP_VIEW_SCALE};

/// The view of a strip of `columns` columns, `focused` the focused one's
/// index. `total` is the strip's width with its end gaps, `view_w` the
/// view's and `offset` how far the view has scrolled, all in pixels. `None`
/// without a column or without a view to show it in.
pub fn strip_view(
    columns: usize,
    focused: Option<usize>,
    total: f64,
    view_w: f64,
    offset: f64,
) -> Option<StripView> {
    if columns == 0 || view_w <= 0.0 {
        return None;
    }
    // A strip that fits is wholly in view.
    let total = total.max(view_w);
    let offset = offset.clamp(0.0, total - view_w);
    let scale = f64::from(STRIP_VIEW_SCALE);
    let part = |at: f64| (at / total * scale).round() as u32;
    // The range keeps a width however long the strip is.
    let start = part(offset).min(STRIP_VIEW_SCALE - 1);
    let end = part(offset + view_w).clamp(start + 1, STRIP_VIEW_SCALE);
    Some(StripView {
        columns: columns as u32,
        focused: focused
            .filter(|focused| *focused < columns)
            .map(|focused| focused as u32),
        start,
        end,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Three 616px columns with 16px gaps on a 1280px work area.
    const TOTAL: f64 = 3.0 * 616.0 + 4.0 * 16.0;
    const VIEW: f64 = 1280.0;
    const MAX: f64 = TOTAL - VIEW;

    fn range(total: f64, offset: f64) -> (u32, u32) {
        let view = strip_view(3, Some(1), total, VIEW, offset).unwrap();
        assert!(view.is_valid(), "{view:?}");
        assert_eq!((view.columns, view.focused), (3, Some(1)));
        (view.start, view.end)
    }

    #[test]
    fn strip_view_spans_the_visible_part_of_an_overflowing_strip() {
        assert_eq!(range(TOTAL, 0.0), (0, 669));
        assert_eq!(range(TOTAL, MAX / 2.0), (165, 835));
        assert_eq!(range(TOTAL, MAX), (331, 1000));
        // Offsets past the ends (columns just closed) stay in the strip.
        assert_eq!(range(TOTAL, -50.0), (0, 669));
        assert_eq!(range(TOTAL, MAX + 500.0), (331, 1000));
    }

    #[test]
    fn strip_view_is_the_whole_of_a_strip_that_fits() {
        assert_eq!(range(VIEW, 0.0), (0, 1000));
        assert_eq!(range(640.0, 0.0), (0, 1000));
    }

    #[test]
    fn strip_view_of_a_very_long_strip_keeps_a_width() {
        let long = VIEW * 10_000.0;
        assert_eq!(range(long, 0.0), (0, 1));
        assert_eq!(range(long, long - VIEW), (999, 1000));
    }

    #[test]
    fn strip_view_needs_a_column_and_drops_a_focus_outside_the_strip() {
        assert_eq!(strip_view(0, None, 32.0, VIEW, 0.0), None);
        assert_eq!(strip_view(1, Some(0), 648.0, 0.0, 0.0), None);
        let view = strip_view(2, None, VIEW, VIEW, 0.0).unwrap();
        assert_eq!((view.columns, view.focused), (2, None));
        let view = strip_view(2, Some(2), VIEW, VIEW, 0.0).unwrap();
        assert_eq!(view.focused, None);
    }
}
