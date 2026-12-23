//! The scroll-mode focus selection, after PaperWM (#1497).
//!
//! PaperWM marks the selected window with a `tile-preview` widget placed
//! behind it: GNOME's accent at partial opacity, protruding
//! `selection-border-size` (10px by default, capped by the gap) past the
//! window frame, with rounded corners. Tuna Desktop draws the same shape
//! beneath the focused column, `org.tuna.shell.strip
//! selection-border-size` past it (#2027; not capped by the gap). Its
//! corners take `selection-border-radius`, by default concentric with
//! libadwaita's 15px window radius. Its outer edge is feathered, and high
//! contrast turns it opaque with a plain antialiased edge.
//!
//! The renderer has no rounded-rectangle primitive, so the shape is cut
//! into solid rectangles of equal coverage: one row of pixels at a time
//! where the rounded ends bend it, and full-height columns along the
//! straight sides. Pixels with the same coverage in a row merge into one
//! rectangle, and the middle of every row is a single span.

use smithay::utils::{Physical, Rectangle};

/// How far the selection reaches past the window frame by default, in
/// logical pixels (PaperWM's `selection-border-size` default).
pub const DEFAULT_SIZE: i32 = 10;

/// libadwaita's window corner radius (`--window-radius: 15px`).
pub const WINDOW_RADIUS: f64 = 15.0;

/// PaperWM's selection is `tile-preview`: Tuna Desktop's tile preview fills
/// at half opacity.
pub const OPACITY: f32 = 0.5;

/// Width of the soft outer edge in logical pixels, beyond the one-pixel
/// antialiasing ramp.
pub const FEATHER: f64 = 2.0;

/// Coverage is kept to this many steps, so neighbouring pixels merge.
const LEVELS: f32 = 64.0;

/// A rectangle of the shape and its coverage, `0 < coverage <= 1`.
pub type Piece = (Rectangle<i32, Physical>, f32);

/// The selection's pieces for `outer`, the physical rectangle the whole
/// shape fills (window plus its size on every side): corner `radius`
/// and an outer `ramp` (the width over which coverage falls from 1 to
/// 0), both in physical pixels.
pub fn pieces(outer: Rectangle<i32, Physical>, radius: f64, ramp: f64) -> Vec<Piece> {
    let (w, h) = (outer.size.w, outer.size.h);
    if w <= 0 || h <= 0 {
        return Vec::new();
    }
    let ramp = ramp.max(1.0);
    let (fw, fh) = (f64::from(w), f64::from(h));
    // The edge's midline sits half a ramp inside `outer`, so the ramp
    // ends at `outer`'s border.
    let half = ramp / 2.0;
    let r = (radius - half).clamp(0.0, (fw.min(fh) / 2.0 - half).max(0.0));
    let (bx, by) = ((fw / 2.0 - half).max(0.0), (fh / 2.0 - half).max(0.0));
    let coverage = |x: i32, y: i32| -> f32 {
        // Signed distance from the pixel centre to the rounded rectangle.
        let px = (f64::from(x) + 0.5 - fw / 2.0).abs();
        let py = (f64::from(y) + 0.5 - fh / 2.0).abs();
        let qx = px - bx + r;
        let qy = py - by + r;
        let outside = qx.max(0.0).hypot(qy.max(0.0));
        let d = outside + qx.max(qy).min(0.0) - r;
        let c = (0.5 - d / ramp).clamp(0.0, 1.0) as f32;
        (c * LEVELS).round() / LEVELS
    };
    // Rows and columns within `band` of an edge can differ from the
    // middle; everything else equals the middle row or column.
    let band = ((r + ramp).ceil() as i32 + 1).min(w / 2).min(h / 2).max(0);
    let mut out = Vec::new();
    let mut push = |x: i32, y: i32, width: i32, height: i32, c: f32| {
        if c > 0.0 && width > 0 && height > 0 {
            out.push((
                Rectangle::new(
                    (outer.loc.x + x, outer.loc.y + y).into(),
                    (width, height).into(),
                ),
                c,
            ));
        }
    };
    // Run-length encode one row (or the shared middle rows) of
    // `height` pixels starting at `y`, sampling coverage on row `sample`.
    let mut row = |y: i32, height: i32, sample: i32| {
        let mut runs: Vec<(i32, i32, f32)> = Vec::new();
        let mut extend = |x: i32, width: i32, c: f32| match runs.last_mut() {
            Some((_, rw, rc)) if *rc == c => *rw += width,
            _ => runs.push((x, width, c)),
        };
        for x in 0..band {
            extend(x, 1, coverage(x, sample));
        }
        extend(band, w - 2 * band, coverage(w / 2, sample));
        for x in w - band..w {
            extend(x, 1, coverage(x, sample));
        }
        for (x, width, c) in runs {
            push(x, y, width, height, c);
        }
    };
    for y in 0..band {
        row(y, 1, y);
    }
    if h - 2 * band > 0 {
        row(band, h - 2 * band, h / 2);
    }
    for y in h - band..h {
        row(y, 1, y);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Physical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    /// Coverage at one pixel, from the pieces.
    fn at(pieces: &[Piece], x: i32, y: i32) -> f32 {
        let hits: Vec<f32> = pieces
            .iter()
            .filter(|(r, _)| r.contains((x, y)))
            .map(|(_, c)| *c)
            .collect();
        assert!(hits.len() <= 1, "pieces overlap at {x},{y}: {hits:?}");
        hits.first().copied().unwrap_or(0.0)
    }

    #[test]
    fn pieces_tile_the_rounded_rectangle_without_overlap() {
        let outer = rect(100, 50, 400, 300);
        let pieces = pieces(outer, 25.0, 3.0);
        // Every pixel is covered at most once (checked by `at`).
        for y in 50..350 {
            for x in 100..500 {
                at(&pieces, x, y);
            }
        }
        // Nothing outside `outer`.
        assert!(pieces.iter().all(|(r, _)| outer.contains_rect(*r)));
        // Solid inside, along the straight edges' inner side too.
        assert_eq!(at(&pieces, 300, 200), 1.0);
        assert_eq!(at(&pieces, 100 + 5, 200), 1.0);
        assert_eq!(at(&pieces, 300, 50 + 5), 1.0);
    }

    #[test]
    fn corners_are_round_and_edges_soft() {
        let outer = rect(0, 0, 400, 300);
        let pieces = pieces(outer, 25.0, 3.0);
        // The very corner pixel lies outside the arc.
        assert_eq!(at(&pieces, 0, 0), 0.0);
        assert_eq!(at(&pieces, 399, 299), 0.0);
        // The arc passes the corner's diagonal well inside it.
        assert_eq!(at(&pieces, 5, 5), 0.0);
        assert!(at(&pieces, 12, 12) > 0.5);
        // The outermost column fades: partial, then solid further in.
        let edge = at(&pieces, 0, 150);
        assert!(edge > 0.0 && edge < 0.5, "outer pixel {edge}");
        assert!(at(&pieces, 1, 150) > edge);
        assert_eq!(at(&pieces, 4, 150), 1.0);
        // Symmetric left/right and top/bottom.
        for (x, y) in [(0, 150), (1, 150), (2, 3), (10, 1)] {
            assert_eq!(at(&pieces, x, y), at(&pieces, 399 - x, y));
            assert_eq!(at(&pieces, x, y), at(&pieces, x, 299 - y));
        }
    }

    #[test]
    fn a_hard_edge_is_one_antialiased_pixel() {
        let pieces = pieces(rect(0, 0, 200, 200), 25.0, 1.0);
        assert_eq!(at(&pieces, 0, 100), 0.5);
        assert_eq!(at(&pieces, 1, 100), 1.0);
        assert_eq!(at(&pieces, 100, 1), 1.0);
    }

    #[test]
    fn the_piece_count_stays_small() {
        // A tall column at scale 2: pieces grow with the corner, not the
        // window.
        let small = pieces(rect(0, 0, 600, 700), 50.0, 5.0).len();
        let large = pieces(rect(0, 0, 1800, 2200), 50.0, 5.0).len();
        assert_eq!(small, large);
        assert!(large < 2000, "{large} pieces");
    }

    #[test]
    fn degenerate_rectangles_draw_nothing_or_a_box() {
        assert!(pieces(rect(0, 0, 0, 10), 25.0, 3.0).is_empty());
        let tiny = pieces(rect(0, 0, 6, 6), 25.0, 1.0);
        assert!(tiny.iter().all(|(r, _)| rect(0, 0, 6, 6).contains_rect(*r)));
    }
}
