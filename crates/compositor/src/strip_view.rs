//! Where scroll mode's view is in the strip, as the top bar's position bar
//! shows it (#2010): [`tuna_shell_control::StripView`]; and the strip in
//! small, for the minimap: [`tuna_shell_control::StripMinimap`].

use tuna_shell_control::{StripMinimap, StripMinimapColumn, StripView, STRIP_VIEW_SCALE};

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

/// The minimap of the strip `view` was made from: `total` and `view_w` are
/// the ones given to [`strip_view`], `gap` is the space at the strip's ends
/// and between its columns, and `columns` are their widths, in pixels, and
/// windows. `None` for a strip over the message's bounds.
pub fn strip_minimap(
    view: StripView,
    total: f64,
    view_w: f64,
    gap: f64,
    columns: impl IntoIterator<Item = (f64, Vec<u64>)>,
) -> Option<StripMinimap> {
    let total = total.max(view_w);
    let part = |at: f64| (at / total * f64::from(STRIP_VIEW_SCALE)).round() as u32;
    let (mut left, mut edge) = (gap, 0);
    let columns = columns
        .into_iter()
        .map(|(width, windows)| {
            // Every column keeps a width, past the one before it.
            let start = part(left).max(edge);
            edge = part(left + width).max(start + 1);
            left += width + gap;
            StripMinimapColumn {
                start,
                end: edge,
                windows,
            }
        })
        .collect();
    let map = StripMinimap { view, columns };
    map.is_valid().then_some(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuna_shell_control::{MAX_STRIP_MINIMAP_COLUMNS, MAX_STRIP_MINIMAP_WINDOWS};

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

    fn minimap(columns: &[(f64, usize)]) -> Option<StripMinimap> {
        let gap = 16.0;
        let total = columns.iter().map(|(w, _)| w + gap).sum::<f64>() + gap;
        let view = strip_view(columns.len(), Some(0), total, VIEW, 0.0).unwrap();
        let columns = columns.iter().map(|(w, n)| (*w, vec![1; *n]));
        strip_minimap(view, total, VIEW, gap, columns)
    }

    fn ranges(columns: &[(f64, usize)]) -> Vec<(u32, u32)> {
        let map = minimap(columns).unwrap();
        map.columns.iter().map(|c| (c.start, c.end)).collect()
    }

    #[test]
    fn strip_minimap_columns_keep_their_widths_and_gaps() {
        // 1912px: the end gaps and the ones between show, and the view of
        // the first two columns ends in the gap after them.
        let half = (616.0, 1);
        assert_eq!(
            ranges(&[half, half, half]),
            [(8, 331), (339, 661), (669, 992)]
        );
        // One of twice the width takes twice the map.
        assert_eq!(ranges(&[(400.0, 1), (800.0, 2)]), [(13, 325), (338, 963)]);
        // A strip that fits leaves the rest of the view empty.
        assert_eq!(ranges(&[(320.0, 1), (320.0, 1)]), [(13, 263), (275, 525)]);
    }

    #[test]
    fn strip_minimap_keeps_a_sliver_of_a_column_apart_from_its_neighbours() {
        let wide = (5120.0, 1);
        let mut columns = vec![wide; 60];
        columns.insert(1, (120.0, 1));
        let ranges = ranges(&columns);
        assert_eq!(ranges.len(), 61);
        assert_eq!(ranges[1].1 - ranges[1].0, 1);
    }

    #[test]
    fn strip_minimap_is_none_over_its_bounds() {
        let column = (616.0, 1);
        assert!(minimap(&vec![column; MAX_STRIP_MINIMAP_COLUMNS]).is_some());
        assert_eq!(minimap(&vec![column; MAX_STRIP_MINIMAP_COLUMNS + 1]), None);
        assert!(minimap(&[column, (616.0, MAX_STRIP_MINIMAP_WINDOWS)]).is_some());
        assert_eq!(
            minimap(&[column, (616.0, MAX_STRIP_MINIMAP_WINDOWS + 1)]),
            None
        );
    }
}
