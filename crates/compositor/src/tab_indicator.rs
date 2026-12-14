//! Tabbed column display and compositor-drawn tab indicator (niri
//! `src/layout/tab_indicator.rs`, #1667).
//!
//! A column toggled with Super+W shows its active window at full column
//! height while hiding its other tabs. Beside the column, in the strip's
//! left gap, the compositor draws one clickable pill per tab.

use smithay::utils::{Logical, Point, Rectangle};

/// Display mode of one scroll-mode strip column (niri `ColumnDisplay`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ColumnDisplay {
    /// Windows stack vertically inside the column (the default).
    #[default]
    Normal,
    /// Only the active tab shows at full column height, with a tab indicator.
    Tabbed,
}

/// Logical width of each tab pill (niri `tab-indicator` default `width`).
pub const INDICATOR_WIDTH: i32 = 4;

/// Logical gap between the column's left edge and the tab indicator
/// (niri `tab-indicator` default `gap`, clearing the 4px focus ring).
pub const INDICATOR_GAP: i32 = 5;

/// Logical gap between consecutive tab pills (niri `gaps-between-tabs`).
pub const TAB_GAP: i32 = 2;

/// Fraction of the column's height filled by the tab indicator (`0.5`).
pub const LENGTH_RATIO: f64 = 0.5;

/// Horizontal padding added on the outer/inner sides of a pill for
/// comfortable pointer clicking, still staying clear of the window edge.
const HIT_PAD_OUTER: i32 = 2;
const HIT_PAD_INNER: i32 = 2;

/// One rendered pill in a tabbed column's tab indicator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TabPill {
    pub id: u64,
    pub rect: Rectangle<i32, Logical>,
    pub active: bool,
    pub urgent: bool,
}

/// Color (RGBA, premultiplied/opaque `[r, g, b, a]`) for a tab pill.
/// Matches niri's default `#7fc8ff` active, `#505050` inactive, `#9b0000`
/// urgent, and dims the active tab on unfocused columns so it stays
/// distinguishable from inactive tabs.
pub fn pill_color(focused_column: bool, pill: TabPill) -> [f32; 4] {
    if pill.urgent {
        [155.0 / 255.0, 0.0, 0.0, 1.0]
    } else if pill.active {
        if focused_column {
            [127.0 / 255.0, 200.0 / 255.0, 1.0, 1.0]
        } else {
            [154.0 / 255.0, 154.0 / 255.0, 154.0 / 255.0, 1.0]
        }
    } else {
        [80.0 / 255.0, 80.0 / 255.0, 80.0 / 255.0, 1.0]
    }
}

/// Compute the tab pills for a tabbed column drawn at `column_rect`.
/// Returns an empty vector if `tabs` is empty or `column_rect` has no area.
pub fn tab_pills(
    column_rect: Rectangle<i32, Logical>,
    tabs: &[u64],
    active_id: u64,
    urgent: impl Fn(u64) -> bool,
) -> Vec<TabPill> {
    let n = tabs.len();
    if n == 0 || column_rect.size.w <= 0 || column_rect.size.h <= 0 {
        return Vec::new();
    }
    let total_gaps = (n.saturating_sub(1) as i32).saturating_mul(TAB_GAP);
    let desired = ((f64::from(column_rect.size.h) * LENGTH_RATIO).round() as i32)
        .max(n as i32 + total_gaps)
        .min(column_rect.size.h);
    let available = (desired - total_gaps).max(n as i32);
    let total_height = available + total_gaps;
    let start_y = column_rect.loc.y + (column_rect.size.h - total_height) / 2;
    let pill_x = column_rect.loc.x - INDICATOR_GAP - INDICATOR_WIDTH;

    tabs.iter()
        .enumerate()
        .map(|(i, &id)| {
            let idx = i as i32;
            let count = n as i32;
            let offset0 = (idx * available) / count;
            let offset1 = ((idx + 1) * available) / count;
            let y = start_y + offset0 + idx * TAB_GAP;
            let h = (offset1 - offset0).max(1);
            TabPill {
                id,
                rect: Rectangle::new((pill_x, y).into(), (INDICATOR_WIDTH, h).into()),
                active: id == active_id,
                urgent: urgent(id),
            }
        })
        .collect()
}

/// Bounding rectangle covering all `pills` in a column's tab indicator.
pub fn indicator_bounds(pills: &[TabPill]) -> Option<Rectangle<i32, Logical>> {
    pills
        .iter()
        .map(|pill| pill.rect)
        .reduce(|acc, rect| acc.merge(rect))
}

/// Return the tab window id whose clickable pill contains `pos`, if any.
pub fn hit_test(pills: &[TabPill], pos: Point<f64, Logical>) -> Option<u64> {
    pills.iter().find_map(|pill| {
        let left = f64::from(pill.rect.loc.x - HIT_PAD_OUTER);
        let right = f64::from(pill.rect.loc.x + pill.rect.size.w + HIT_PAD_INNER);
        let top = f64::from(pill.rect.loc.y);
        let bottom = f64::from(pill.rect.loc.y + pill.rect.size.h);
        (pos.x >= left && pos.x < right && pos.y >= top && pos.y < bottom).then_some(pill.id)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col_rect() -> Rectangle<i32, Logical> {
        Rectangle::new((16, 48).into(), (616, 736).into())
    }

    #[test]
    fn single_tab_pill_is_centered_half_height_in_left_gap() {
        let pills = tab_pills(col_rect(), &[10], 10, |_| false);
        assert_eq!(pills.len(), 1);
        assert_eq!(pills[0].id, 10);
        assert!(pills[0].active);
        assert_eq!(pills[0].rect.loc.x, 16 - INDICATOR_GAP - INDICATOR_WIDTH);
        assert_eq!(pills[0].rect.size.w, INDICATOR_WIDTH);
        assert_eq!(pills[0].rect.size.h, 368);
        assert_eq!(pills[0].rect.loc.y, 48 + (736 - 368) / 2);
    }

    #[test]
    fn multiple_tab_pills_split_evenly_with_gaps_and_no_overlap() {
        let pills = tab_pills(col_rect(), &[1, 2, 3], 2, |id| id == 3);
        assert_eq!(pills.len(), 3);
        assert!(!pills[0].active && pills[1].active && !pills[2].active);
        assert!(!pills[0].urgent && !pills[1].urgent && pills[2].urgent);
        for pair in pills.windows(2) {
            let end_prev = pair[0].rect.loc.y + pair[0].rect.size.h;
            assert_eq!(pair[1].rect.loc.y - end_prev, TAB_GAP);
        }
        let bounds = indicator_bounds(&pills).unwrap();
        assert_eq!(bounds.size.h, 368);
        assert_eq!(bounds.loc.x, 16 - INDICATOR_GAP - INDICATOR_WIDTH);
    }

    #[test]
    fn hit_test_matches_pills_and_leaves_window_edge_free() {
        let pills = tab_pills(col_rect(), &[1, 2], 1, |_| false);
        let p0 = pills[0].rect;
        let p1 = pills[1].rect;
        assert_eq!(
            hit_test(
                &pills,
                (
                    f64::from(p0.loc.x) + 2.0,
                    f64::from(p0.loc.y + p0.size.h / 2)
                )
                    .into()
            ),
            Some(1)
        );
        assert_eq!(
            hit_test(
                &pills,
                (
                    f64::from(p1.loc.x) + 2.0,
                    f64::from(p1.loc.y + p1.size.h / 2)
                )
                    .into()
            ),
            Some(2)
        );
        // Inside the window (and right at its left edge) is not a tab click.
        assert_eq!(
            hit_test(&pills, (16.0, f64::from(p0.loc.y + 10)).into()),
            None
        );
        assert_eq!(
            hit_test(&pills, (15.0, f64::from(p0.loc.y + 10)).into()),
            None
        );
        // Past the gap to the left is not a tab click.
        assert_eq!(
            hit_test(&pills, (1.0, f64::from(p0.loc.y + 10)).into()),
            None
        );
    }

    #[test]
    fn empty_or_zero_rect_produces_no_pills() {
        assert!(tab_pills(col_rect(), &[], 1, |_| false).is_empty());
        assert!(tab_pills(
            Rectangle::new((0, 0).into(), (0, 100).into()),
            &[1],
            1,
            |_| false
        )
        .is_empty());
    }
}
