//! The app grid state's vertical layout, shared by the compositor (which
//! draws the workspace strip) and the shell (which places the icon grid
//! below it): GNOME Shell 51 `overviewControls.js`
//! `ControlsManagerLayout._computeWorkspacesBoxForState` and
//! `_getAppDisplayBoxForState` for `ControlsState.APP_GRID`.
//!
//! GNOME puts the workspaces box at a fixed distance below the work area's
//! top (`startY + searchHeight + spacing`), `SMALL_WORKSPACE_RATIO` of the
//! work area tall, and the app display below that box. Both sides must use
//! these numbers: a strip placed by one formula and a grid by another
//! overlap on any output other than the one the constants were read on.

/// `SMALL_WORKSPACE_RATIO`: the strip's height as a fraction of the work
/// area's.
pub const SMALL_WORKSPACE_RATIO: f64 = 0.15;
/// From the work area's top to the strip's: the search entry and the
/// spacing below it (102 on GNOME 51's 1280x800 under its 32 px bar).
pub const SEARCH_BAND: i32 = 70;
/// From the strip's bottom to the app display's top (232 on 1280x800).
pub const GRID_GAP: i32 = 15;

/// The workspace strip's top, relative to the work area's top, and its
/// height, for a work area `work_height` tall.
pub fn workspace_strip(work_height: i32) -> (i32, i32) {
    let height = (f64::from(work_height.max(0)) * SMALL_WORKSPACE_RATIO).round() as i32;
    (SEARCH_BAND, height)
}

/// The app display's top, relative to the work area's top: below the
/// workspace strip, never over it.
pub fn grid_top(work_height: i32) -> i32 {
    let (top, height) = workspace_strip(work_height);
    top + height + GRID_GAP
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gnome_51_at_1280x800() {
        // Under the 32 px bar: strip 115 tall at 102, grid from 232.
        assert_eq!(workspace_strip(768), (70, 115));
        assert_eq!(grid_top(768), 200);
    }

    #[test]
    fn the_grid_starts_below_the_strip_at_every_height() {
        for work_height in [688, 736, 768, 1048, 1168, 1408, 2128] {
            let (top, height) = workspace_strip(work_height);
            assert!(grid_top(work_height) >= top + height, "{work_height}");
        }
        // himachal, 1920x1200 at scale 1: strip 102..277, grid from 292.
        assert_eq!(workspace_strip(1168), (70, 175));
        assert_eq!(grid_top(1168), 260);
    }
}
