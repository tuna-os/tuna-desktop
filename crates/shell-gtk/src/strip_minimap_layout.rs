//! Where scroll mode's minimap ([`strip_minimap`](crate::strip_minimap)) draws
//! the strip's columns, their icons and the frame of the part in view.

use tuna_shell_control::{StripMinimap, StripView, STRIP_VIEW_SCALE};

/// The part in view is this wide, unless the strip then outgrows the
/// monitor.
const VIEW_WIDTH: f64 = 240.0;
/// The strip's height, unless a column has more windows than fit in it.
const HEIGHT: i32 = 96;
/// From the view's frame to a column's top and bottom.
pub const COLUMN_INSET: i32 = 6;
/// From a column's edges to its icons, and between them.
pub const ICON_GAP: i32 = 4;
const MAX_ICON: i32 = 32;
const MIN_ICON: i32 = 8;

/// One column on the minimap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tile {
    pub x: i32,
    pub width: i32,
    /// Its icons' size; 0 when the column is too narrow for any.
    pub icon: i32,
}

/// Where everything is on the minimap, in pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub width: i32,
    pub height: i32,
    pub columns: Vec<Tile>,
    /// The part in view, as (left edge, width).
    pub view: (i32, i32),
}

/// Lay `map` out at most `max_width` wide.
pub fn layout(map: &StripMinimap, max_width: i32) -> Layout {
    let scale = f64::from(STRIP_VIEW_SCALE);
    let shown = f64::from(map.view.end - map.view.start) / scale;
    let width = (VIEW_WIDTH / shown)
        .min(f64::from(max_width.max(1)))
        .round();
    let at = |part: u32| (f64::from(part) * width / scale).round() as i32;
    let rows = |windows: usize, icon: i32| windows as i32 * (icon + ICON_GAP) + ICON_GAP;
    let tallest = map.columns.iter().map(|column| column.windows.len()).max();
    let height = HEIGHT.max(rows(tallest.unwrap_or(0), MIN_ICON) + 2 * COLUMN_INSET);
    let columns = map
        .columns
        .iter()
        .map(|column| {
            let x = at(column.start);
            let width = (at(column.end) - x).max(1);
            let icon = (MIN_ICON..=MAX_ICON)
                .rev()
                .find(|icon| {
                    icon + 2 * ICON_GAP <= width.max(MIN_ICON + 2 * ICON_GAP)
                        && rows(column.windows.len(), *icon) <= height - 2 * COLUMN_INSET
                })
                .filter(|icon| *icon <= width)
                .unwrap_or(0);
            Tile { x, width, icon }
        })
        .collect();
    let (left, thumb) = crate::strip_view::thumb(map.view, width);
    Layout {
        width: width as i32,
        height,
        columns,
        view: (left.round() as i32, thumb.round() as i32),
    }
}

/// The minimap's accessible name, which differs from the position bar's.
pub fn name(view: StripView) -> String {
    format!("Strip minimap: {}", crate::strip_view::text(view))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuna_shell_control::{StripMinimapColumn, MAX_STRIP_MINIMAP_WINDOWS};

    /// Columns given as (start, end, windows), the view as (start, end).
    fn map(view: (u32, u32), columns: &[(u32, u32, usize)]) -> StripMinimap {
        let map = StripMinimap {
            view: StripView {
                columns: columns.len() as u32,
                focused: Some(0),
                start: view.0,
                end: view.1,
            },
            columns: columns
                .iter()
                .map(|(start, end, windows)| StripMinimapColumn {
                    start: *start,
                    end: *end,
                    windows: vec![1; *windows],
                })
                .collect(),
        };
        assert!(map.is_valid(), "{map:?}");
        map
    }

    #[test]
    fn strip_minimap_draws_columns_and_the_view_in_proportion() {
        // Half the strip in view: the strip is twice the view's width.
        let half = map((250, 750), &[(10, 240, 1), (260, 740, 1), (760, 990, 1)]);
        let tile = |x, width| Tile { x, width, icon: 32 };
        assert_eq!(
            layout(&half, 1200),
            Layout {
                width: 480,
                height: HEIGHT,
                columns: vec![tile(5, 110), tile(125, 230), tile(365, 110)],
                view: (120, 240),
            }
        );
        // A strip that fits is wholly in view.
        let whole = map((0, 1000), &[(10, 490, 1), (510, 990, 1)]);
        let whole = layout(&whole, 1200);
        assert_eq!((whole.width, whole.view), (240, (0, 240)));
    }

    #[test]
    fn strip_minimap_scales_a_long_strip_to_the_monitor() {
        // A tenth in view would be 2400px wide.
        let columns: Vec<_> = (0..20).map(|i| (i * 50 + 2, i * 50 + 48, 1)).collect();
        let long = layout(&map((900, 1000), &columns), 1000);
        assert_eq!((long.width, long.view), (1000, (900, 100)));
        assert!(long.columns.iter().all(|c| c.width == 46 && c.icon == 32));
        let last = long.columns.last().unwrap();
        assert!(last.x + last.width <= long.width);
        // Narrow columns shrink their icons, then drop them.
        let narrow = map((0, 1000), &[(0, 100, 1), (100, 140, 1), (200, 201, 1)]);
        let icons: Vec<_> = layout(&narrow, 1000)
            .columns
            .iter()
            .map(|c| (c.width, c.icon))
            .collect();
        assert_eq!(icons, [(24, 16), (10, 8), (1, 0)]);
    }

    #[test]
    fn strip_minimap_fits_every_icon_of_a_stacked_column() {
        for windows in 1..=MAX_STRIP_MINIMAP_WINDOWS {
            let map = map((0, 1000), &[(10, 490, windows), (510, 990, 1)]);
            let layout = layout(&map, 1200);
            let icon = layout.columns[0].icon;
            assert!((MIN_ICON..=MAX_ICON).contains(&icon), "{windows}: {icon}");
            let stack = windows as i32 * (icon + ICON_GAP) + ICON_GAP;
            assert!(stack <= layout.height - 2 * COLUMN_INSET, "{windows}");
        }
    }

    #[test]
    fn strip_minimap_name_differs_from_the_position_bars() {
        let map = map((0, 669), &[(8, 331, 1), (339, 661, 1), (669, 992, 1)]);
        assert_eq!(
            name(map.view),
            "Strip minimap: Column 1 of 3, showing 0–67% of the strip"
        );
    }
}
