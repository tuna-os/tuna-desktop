//! Mosaic: GNOME Design's automatic, non-overlapping window layout, as a
//! pure function (experiment, off by default; see
//! `docs/experimental-modes.md`).
//!
//! GNOME's design ("Rethinking Window Management", Tobias Bernard and
//! Allan Day, 2023-07; os-mockups `mosaic/`, with the transient-windows
//! mockup of 2026-12-03): windows open at the size they ask for and are
//! arranged to fill the screen without overlapping. A window that does
//! not fit is not squeezed in: it becomes "transient", floating above the
//! tiled windows.
//!
//! The arrangement is centred "shelves", the shape the MosaicWM GNOME
//! Shell extension (Cleo Menezes Jr., GPL-2.0-or-later) packs into. This
//! is a reimplementation of the idea, not of its code: no search budget
//! and no history, one total order of candidates so a layout is a
//! function of its inputs alone. The only "stability" term is a
//! function of the rectangles last applied, which are an input too.
//!
//! - The windows keep their given order (open order, later the user's
//!   drags). Every way to cut that order into consecutive shelves is a
//!   candidate, as rows (shelves stacked top to bottom) and as columns
//!   (shelves side by side). Up to [`EXHAUSTIVE_LIMIT`] windows every cut
//!   is tried; past it only even cuts into k shelves.
//! - A candidate fits when every shelf fits the work area (less a
//!   [`GAP`] margin) along its axis and the shelves together fit across.
//!   Each shelf is centred along its axis, the block of shelves is
//!   centred across, and a window is centred within its shelf's depth.
//! - Among fitting candidates the most compact wins: the smallest largest
//!   distance between two window centres, each axis measured in work-area
//!   fractions (MosaicWM's density score). Ties keep the first found:
//!   rows before columns, fewer shelves first.
//! - Windows join in order, oldest first. When a window does not fit
//!   with the ones already in at their sizes, every window shrinks
//!   together toward its minimum ("Shrink before overflowing", #1720):
//!   each size is `min + (own - min) * shrink / 1000`, and the largest
//!   [`SHRINK_STEP`] multiple of `shrink` that fits wins. Fixed-size
//!   windows (minimum equals own size) never shrink. A window that does
//!   not fit even with everyone at the minimum overflows, and the next
//!   window is tried: one window that does not fit never pushes out a
//!   newer, smaller one. So the newest window overflows first, and a
//!   single window larger than the work area overflows too. The others
//!   land exactly where they would without the overflowing windows.
//! - The open order is the tie-breaker, not the only candidate (#1721).
//!   When it overflows, every permutation of up to
//!   [`PERMUTATION_LIMIT`] windows is tried, then the area-descending
//!   and height-descending orders. The order that overflows the fewest
//!   windows wins; ties prefer the one that moves already placed
//!   windows the least (fewest moved, then the smallest distance from
//!   their current rectangles). The chosen order is part of the result,
//!   and the search has no clock budget: the layout is still a function
//!   of its inputs alone.

use std::collections::HashMap;

/// Scores closer than this are a tie.
const SCORE_EPSILON: f64 = 1e-9;

/// Space between windows, and between windows and the work area's edges
/// (MosaicWM's `WINDOW_SPACING`).
pub const GAP: i32 = 8;

/// Up to this many windows every cut into shelves is a candidate
/// (2^(n-1) cuts per orientation: 512 at ten).
pub const EXHAUSTIVE_LIMIT: usize = 10;

/// Up to this many windows every permutation is a candidate order
/// (5! = 120 at five).
pub const PERMUTATION_LIMIT: usize = 5;

/// `shrink` moves in steps of this many thousandths.
pub const SHRINK_STEP: u32 = 50;

/// `shrink` at windows' own sizes.
pub const NATURAL: u32 = 1000;

/// A rectangle in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    /// Whether `other` lies wholly inside this rectangle.
    pub fn contains(&self, other: &Rect) -> bool {
        other.x >= self.x
            && other.y >= self.y
            && other.x + other.w <= self.x + self.w
            && other.y + other.h <= self.y + self.h
    }

    /// Whether the two rectangles share any area (touching edges do not).
    pub fn overlaps(&self, other: &Rect) -> bool {
        self.x < other.x + other.w
            && other.x < self.x + self.w
            && self.y < other.y + other.h
            && other.y < self.y + self.h
    }

    fn transposed(self) -> Self {
        Self::new(self.y, self.x, self.h, self.w)
    }
}

/// One window to arrange: its id, the size it wants and the smallest
/// size Mosaic may shrink it to (equal to the size it wants: never
/// shrunk).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Tile {
    pub id: u64,
    pub w: i32,
    pub h: i32,
    pub min_w: i32,
    pub min_h: i32,
}

impl Tile {
    /// A window Mosaic never resizes.
    pub const fn fixed(id: u64, w: i32, h: i32) -> Self {
        Self {
            id,
            w,
            h,
            min_w: w,
            min_h: h,
        }
    }

    /// A window that may shrink to `min` (clamped to its own size).
    pub fn shrinkable(id: u64, w: i32, h: i32, min_w: i32, min_h: i32) -> Self {
        Self {
            id,
            w,
            h,
            min_w: min_w.clamp(1, w.max(1)),
            min_h: min_h.clamp(1, h.max(1)),
        }
    }

    /// The tile at `shrink` thousandths of the way from its minimum to
    /// its own size.
    fn at(self, shrink: u32) -> Self {
        let lerp = |min: i32, own: i32| {
            min + ((i64::from(own - min) * i64::from(shrink)) / i64::from(NATURAL)) as i32
        };
        Self {
            w: lerp(self.min_w, self.w),
            h: lerp(self.min_h, self.h),
            ..self
        }
    }
}

/// How the shelves run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Orientation {
    /// Shelves are rows, stacked top to bottom.
    Rows,
    /// Shelves are columns, side by side.
    Columns,
}

/// A computed arrangement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// Where each tiled window goes, in the input order. Every rectangle
    /// has the window's size at `shrink`.
    pub placed: Vec<(u64, Rect)>,
    /// Windows that did not fit, in the input order.
    pub overflow: Vec<u64>,
    /// How the shelves run, when anything was placed.
    pub orientation: Option<Orientation>,
    /// Windows per shelf, in shelf order.
    pub shelves: Vec<usize>,
    /// How far the tiled windows sit from their minimum toward their own
    /// size, in thousandths: [`NATURAL`] when nothing shrank.
    pub shrink: u32,
    /// The window order the arrangement used, oldest first: the input
    /// order when no other order avoided more overflow.
    pub order: Vec<u64>,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            placed: Vec::new(),
            overflow: Vec::new(),
            orientation: None,
            shelves: Vec::new(),
            shrink: NATURAL,
            order: Vec::new(),
        }
    }
}

/// Arrange `tiles`, in this order, inside `work`.
///
/// This is [`layout_with_current`] with no current rectangles, so the
/// open order wins every tie between orders that overflow equally.
pub fn layout(work: Rect, tiles: &[Tile]) -> Layout {
    layout_with_current(work, tiles, &[])
}

/// Arrange `tiles` inside `work`, preferring an order that keeps the
/// windows in `current` (their rectangles from the last arrangement)
/// where they are.
///
/// The open order is used as is when it overflows nothing. Otherwise
/// candidate orders are tried: every permutation up to
/// [`PERMUTATION_LIMIT`] windows, or the area-descending and
/// height-descending orders past it. The candidate that overflows the
/// fewest windows wins; ties go to the one that moves the fewest windows
/// in `current`, then to the smallest total distance from their current
/// rectangles. There is no clock budget: the result depends on
/// `work`, `tiles` and `current` alone.
pub fn layout_with_current(work: Rect, tiles: &[Tile], current: &[(u64, Rect)]) -> Layout {
    let inner = Rect::new(
        work.x + GAP,
        work.y + GAP,
        work.w - 2 * GAP,
        work.h - 2 * GAP,
    );
    let mut best = arrange(inner, tiles);
    if !best.overflow.is_empty() {
        let mut best_stability = stability(work, tiles, current, &best);
        for order in candidate_orders(tiles).into_iter().skip(1) {
            let candidate = arrange(inner, &order);
            let score = stability(work, tiles, current, &candidate);
            if steadier(score, best_stability) {
                best = candidate;
                best_stability = score;
            }
        }
    }
    // The result reads in the open order, whichever order won.
    let position = |id: u64| tiles.iter().position(|t| t.id == id).unwrap_or(usize::MAX);
    let mut placed = best.placed;
    placed.sort_by_key(|(id, _)| position(*id));
    let mut overflow = best.overflow;
    overflow.sort_by_key(|id| position(*id));
    Layout {
        placed,
        overflow,
        orientation: best.orientation,
        shelves: best.shelves,
        shrink: best.shrink,
        order: best.order,
    }
}

/// The arrangement of one candidate order.
struct Found {
    placed: Vec<(u64, Rect)>,
    overflow: Vec<u64>,
    orientation: Option<Orientation>,
    shelves: Vec<usize>,
    shrink: u32,
    order: Vec<u64>,
}

impl Found {
    fn empty() -> Self {
        Self {
            placed: Vec::new(),
            overflow: Vec::new(),
            orientation: None,
            shelves: Vec::new(),
            shrink: NATURAL,
            order: Vec::new(),
        }
    }
}

/// Join `tiles` in their given order: the open-order algorithm, without
/// trying any other order.
fn arrange(inner: Rect, tiles: &[Tile]) -> Found {
    // The windows in so far, how far they shrank, and the best
    // arrangement of exactly them at that.
    let mut kept: Vec<Tile> = Vec::with_capacity(tiles.len());
    let mut shrink = NATURAL;
    let mut found: Option<Candidate> = None;
    let mut overflow = Vec::new();
    for tile in tiles {
        kept.push(*tile);
        match fit(inner, &kept, shrink) {
            Some((candidate, fitted)) => {
                found = Some(candidate);
                shrink = fitted;
            }
            None => {
                kept.pop();
                overflow.push(tile.id);
            }
        }
    }
    match found {
        Some(found) => Found {
            placed: found.placed,
            overflow,
            orientation: Some(found.orientation),
            shelves: found.shelves,
            shrink,
            order: tiles.iter().map(|t| t.id).collect(),
        },
        None => Found {
            overflow,
            order: tiles.iter().map(|t| t.id).collect(),
            ..Found::empty()
        },
    }
}

/// Every candidate order, the open order first: all permutations up to
/// [`PERMUTATION_LIMIT`] windows, then area-descending and
/// height-descending (ties keep the open order, as `sort_by_key` is
/// stable). Duplicate heuristic orders are dropped.
fn candidate_orders(tiles: &[Tile]) -> Vec<Vec<Tile>> {
    let mut orders = vec![tiles.to_vec()];
    if tiles.len() <= PERMUTATION_LIMIT {
        let mut indices: Vec<usize> = (0..tiles.len()).collect();
        while next_permutation(&mut indices).is_some() {
            orders.push(indices.iter().map(|&i| tiles[i]).collect());
        }
    } else {
        let by_area = {
            let mut order = tiles.to_vec();
            order.sort_by_key(|t| std::cmp::Reverse(i64::from(t.w) * i64::from(t.h)));
            order
        };
        let by_height = {
            let mut order = tiles.to_vec();
            order.sort_by_key(|t| std::cmp::Reverse(t.h));
            order
        };
        for order in [by_area, by_height] {
            let same = |a: &[Tile], b: &[Tile]| a.iter().map(|t| t.id).eq(b.iter().map(|t| t.id));
            if !orders.iter().any(|seen| same(seen, &order)) {
                orders.push(order);
            }
        }
    }
    orders
}

/// The next lexicographic permutation of `indices`, or `None` after the
/// last one.
fn next_permutation(indices: &mut [usize]) -> Option<()> {
    let pivot = (0..indices.len().checked_sub(1)?)
        .rev()
        .find(|&i| indices[i] < indices[i + 1])?;
    let successor = (pivot + 1..indices.len())
        .rev()
        .find(|&i| indices[i] > indices[pivot])?;
    indices.swap(pivot, successor);
    indices[pivot + 1..].reverse();
    Some(())
}

/// How a candidate fares: windows overflowing, windows in `current`
/// that moved, and their total distance from `current`.
fn stability(
    work: Rect,
    tiles: &[Tile],
    current: &[(u64, Rect)],
    found: &Found,
) -> (usize, usize, f64) {
    let placed: HashMap<u64, Rect> = found.placed.iter().copied().collect();
    let ids: Vec<u64> = tiles.iter().map(|t| t.id).collect();
    let mut moved = 0;
    let mut distance = 0.0;
    for (id, from) in current {
        // A window that left the arrangement is not a move.
        if !ids.contains(id) {
            continue;
        }
        match placed.get(id) {
            Some(to) if to == from => {}
            Some(to) => {
                moved += 1;
                distance += centre_distance(work, *from, *to);
            }
            None => {
                moved += 1;
                distance += 1.0;
            }
        }
    }
    (found.overflow.len(), moved, distance)
}

/// Strictly better on overflow count, then moved count, then distance.
fn steadier(a: (usize, usize, f64), b: (usize, usize, f64)) -> bool {
    a.0 < b.0 || (a.0 == b.0 && (a.1 < b.1 || (a.1 == b.1 && a.2 < b.2 - SCORE_EPSILON)))
}

/// Distance between two rectangles' centres, each axis in work-area
/// fractions.
fn centre_distance(work: Rect, a: Rect, b: Rect) -> f64 {
    let centre = |r: &Rect| {
        (
            (f64::from(r.x) + f64::from(r.w) / 2.0) / f64::from(work.w.max(1)),
            (f64::from(r.y) + f64::from(r.h) / 2.0) / f64::from(work.h.max(1)),
        )
    };
    let (ax, ay) = centre(&a);
    let (bx, by) = centre(&b);
    (ax - bx).hypot(ay - by)
}

/// `tiles` at `shrink`.
fn scaled(tiles: &[Tile], shrink: u32) -> Vec<Tile> {
    tiles.iter().map(|t| t.at(shrink)).collect()
}

/// The best arrangement of `tiles` at the largest `shrink` up to `from`
/// (a [`SHRINK_STEP`] multiple) that fits, or `None` when they do not
/// fit even at their minimum sizes. Fitting only gets easier as windows
/// shrink, so a binary search over the steps finds it.
fn fit(inner: Rect, tiles: &[Tile], from: u32) -> Option<(Candidate, u32)> {
    if let Some(found) = best(inner, &scaled(tiles, from)) {
        return Some((found, from));
    }
    let at_min = best(inner, &scaled(tiles, 0))?;
    // Steps: `lo` fits, `hi` does not.
    let (mut lo, mut hi) = (0, from / SHRINK_STEP);
    let mut found = at_min;
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        match best(inner, &scaled(tiles, mid * SHRINK_STEP)) {
            Some(candidate) => {
                lo = mid;
                found = candidate;
            }
            None => hi = mid,
        }
    }
    Some((found, lo * SHRINK_STEP))
}

/// Whether `layout` is a valid arrangement of `tiles` in `work`: every
/// placed window has its size at `layout.shrink` (between its minimum and
/// its own size), lies inside the work area and overlaps no other, and
/// every window is either placed or overflows. The proofs and the tests
/// both hold layouts to this.
pub fn validate(work: Rect, tiles: &[Tile], layout: &Layout) -> Result<(), String> {
    let mut seen: Vec<u64> = layout.placed.iter().map(|(id, _)| *id).collect();
    seen.extend(&layout.overflow);
    let mut want: Vec<u64> = tiles.iter().map(|t| t.id).collect();
    seen.sort_unstable();
    want.sort_unstable();
    if seen != want {
        return Err(format!("windows {seen:?} differ from input {want:?}"));
    }
    for (i, (id, rect)) in layout.placed.iter().enumerate() {
        let tile = tiles.iter().find(|t| t.id == *id).expect("checked above");
        let shrunk = tile.at(layout.shrink);
        if (rect.w, rect.h) != (shrunk.w, shrunk.h) {
            return Err(format!("window {id} sized {rect:?}, not {shrunk:?}"));
        }
        if rect.w < tile.min_w || rect.h < tile.min_h || rect.w > tile.w || rect.h > tile.h {
            return Err(format!(
                "window {id} at {rect:?} leaves its size range {tile:?}"
            ));
        }
        if !work.contains(rect) {
            return Err(format!("window {id} at {rect:?} leaves {work:?}"));
        }
        for (other, theirs) in &layout.placed[i + 1..] {
            if rect.overlaps(theirs) {
                return Err(format!("window {id} {rect:?} overlaps {other} {theirs:?}"));
            }
        }
    }
    Ok(())
}

struct Candidate {
    placed: Vec<(u64, Rect)>,
    orientation: Orientation,
    shelves: Vec<usize>,
    score: f64,
}

/// The most compact fitting candidate, if any fits.
fn best(inner: Rect, tiles: &[Tile]) -> Option<Candidate> {
    if inner.w <= 0 || inner.h <= 0 {
        return None;
    }
    let mut winner: Option<Candidate> = None;
    for orientation in [Orientation::Rows, Orientation::Columns] {
        for shelves in cuts(tiles.len()) {
            let Some(placed) = place(inner, tiles, &shelves, orientation) else {
                continue;
            };
            let score = spread(inner, &placed);
            // Strictly better by more than rounding: ties keep the first.
            let better = winner
                .as_ref()
                .is_none_or(|w| score < w.score - SCORE_EPSILON);
            if better {
                winner = Some(Candidate {
                    placed,
                    orientation,
                    shelves,
                    score,
                });
            }
        }
    }
    winner
}

/// Every candidate cut of `n` windows into consecutive shelves, fewer
/// shelves first: all of them up to [`EXHAUSTIVE_LIMIT`], else the even
/// cut into each shelf count (larger shelves first).
fn cuts(n: usize) -> Vec<Vec<usize>> {
    if n == 0 {
        return Vec::new();
    }
    if n > EXHAUSTIVE_LIMIT {
        return (1..=n)
            .map(|k| (0..k).map(|i| n / k + usize::from(i < n % k)).collect())
            .collect();
    }
    let mut all: Vec<Vec<usize>> = (0u32..1 << (n - 1))
        .map(|mask| {
            // Bit i set: a shelf ends after window i.
            let mut shelves = Vec::new();
            let mut run = 0;
            for i in 0..n {
                run += 1;
                if i == n - 1 || mask & (1 << i) != 0 {
                    shelves.push(run);
                    run = 0;
                }
            }
            shelves
        })
        .collect();
    // Stable: equal shelf counts keep the mask order.
    all.sort_by_key(Vec::len);
    all
}

/// Place `tiles` as `shelves` in `inner`, or `None` when they do not fit.
fn place(
    inner: Rect,
    tiles: &[Tile],
    shelves: &[usize],
    orientation: Orientation,
) -> Option<Vec<(u64, Rect)>> {
    // Columns are rows of the transposed problem.
    let flip = |r: Rect| match orientation {
        Orientation::Rows => r,
        Orientation::Columns => r.transposed(),
    };
    let area = flip(inner);
    let sizes: Vec<(i32, i32)> = tiles
        .iter()
        .map(|t| {
            let r = flip(Rect::new(0, 0, t.w, t.h));
            (r.w, r.h)
        })
        .collect();
    // Each shelf's length along and depth across.
    let mut extents = Vec::with_capacity(shelves.len());
    let mut start = 0;
    for &count in shelves {
        let members = &sizes[start..start + count];
        let length = members.iter().map(|s| s.0).sum::<i32>() + GAP * (count as i32 - 1);
        let depth = members.iter().map(|s| s.1).max().unwrap_or(0);
        if length > area.w {
            return None;
        }
        extents.push((length, depth));
        start += count;
    }
    let total = extents.iter().map(|e| e.1).sum::<i32>() + GAP * (shelves.len() as i32 - 1);
    if total > area.h {
        return None;
    }
    let mut placed = Vec::with_capacity(tiles.len());
    let mut y = area.y + (area.h - total) / 2;
    let mut index = 0;
    for (&count, &(length, depth)) in shelves.iter().zip(&extents) {
        let mut x = area.x + (area.w - length) / 2;
        for _ in 0..count {
            let (w, h) = sizes[index];
            let rect = Rect::new(x, y + (depth - h) / 2, w, h);
            placed.push((tiles[index].id, flip(rect)));
            x += w + GAP;
            index += 1;
        }
        y += depth + GAP;
    }
    Some(placed)
}

/// The largest distance between two window centres, each axis in
/// fractions of the work area: smaller is more compact.
fn spread(inner: Rect, placed: &[(u64, Rect)]) -> f64 {
    let centre = |r: &Rect| {
        (
            (f64::from(r.x) + f64::from(r.w) / 2.0) / f64::from(inner.w),
            (f64::from(r.y) + f64::from(r.h) / 2.0) / f64::from(inner.h),
        )
    };
    let mut widest: f64 = 0.0;
    for (i, (_, a)) in placed.iter().enumerate() {
        let a = centre(a);
        for (_, b) in &placed[i + 1..] {
            let b = centre(b);
            widest = widest.max((a.0 - b.0).hypot(a.1 - b.1));
        }
    }
    widest
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: Rect = Rect::new(0, 32, 1280, 768);

    fn tile(id: u64, w: i32, h: i32) -> Tile {
        Tile::fixed(id, w, h)
    }

    fn checked(work: Rect, tiles: &[Tile]) -> Layout {
        let out = layout(work, tiles);
        validate(work, tiles, &out).unwrap();
        out
    }

    /// A small deterministic generator: no `rand` dependency.
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self, lo: i32, hi: i32) -> i32 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            lo + ((self.0 >> 33) % (hi - lo + 1) as u64) as i32
        }
    }

    #[test]
    fn empty_input_is_empty() {
        assert_eq!(layout(WORK, &[]), Layout::default());
    }

    #[test]
    fn one_window_is_centred() {
        let out = checked(WORK, &[tile(1, 600, 400)]);
        assert_eq!(out.placed, vec![(1, Rect::new(340, 216, 600, 400))]);
        assert!(out.overflow.is_empty());
    }

    #[test]
    fn two_windows_share_a_row_centred() {
        let out = checked(WORK, &[tile(1, 500, 400), tile(2, 300, 200)]);
        assert_eq!(out.orientation, Some(Orientation::Rows));
        assert_eq!(out.shelves, vec![2]);
        // Row 808 wide, centred; the shorter window centred in its depth.
        assert_eq!(out.placed[0].1, Rect::new(236, 216, 500, 400));
        assert_eq!(out.placed[1].1, Rect::new(744, 316, 300, 200));
    }

    #[test]
    fn wide_windows_stack_into_rows() {
        let tiles = [tile(1, 900, 300), tile(2, 900, 300)];
        let out = checked(WORK, &tiles);
        assert_eq!(out.shelves, vec![1, 1]);
        assert_eq!(out.orientation, Some(Orientation::Rows));
    }

    #[test]
    fn tall_windows_stand_in_columns() {
        // Two tall windows cannot share a column; side by side they fit
        // as one row or as two columns, and the row is tried first.
        let tiles = [tile(1, 300, 700), tile(2, 300, 700), tile(3, 300, 700)];
        let out = checked(WORK, &tiles);
        assert_eq!(out.overflow, Vec::<u64>::new());
        assert_eq!(out.placed.len(), 3);
    }

    #[test]
    fn grid_of_four_is_two_by_two() {
        let tiles: Vec<Tile> = (1..=4).map(|id| tile(id, 560, 340)).collect();
        let out = checked(WORK, &tiles);
        assert_eq!(out.shelves, vec![2, 2]);
    }

    #[test]
    fn the_newest_window_overflows_and_the_rest_do_not_move() {
        let base = [tile(1, 600, 700), tile(2, 600, 700)];
        let before = checked(WORK, &base);
        let mut more = base.to_vec();
        more.push(tile(3, 600, 700));
        let after = checked(WORK, &more);
        assert_eq!(after.overflow, vec![3]);
        assert_eq!(after.placed, before.placed);
    }

    #[test]
    fn a_window_that_does_not_fit_leaves_room_for_later_ones() {
        // C fits with neither A nor B in any cut; D, newer and smaller,
        // still tiles below them instead of overflowing behind C.
        let tiles = [
            tile(1, 640, 420),
            tile(2, 480, 360),
            tile(3, 360, 480),
            tile(4, 300, 240),
        ];
        let out = checked(WORK, &tiles);
        assert_eq!(out.overflow, vec![3]);
        let tiled: Vec<u64> = out.placed.iter().map(|(id, _)| *id).collect();
        assert_eq!(tiled, vec![1, 2, 4]);
        let without = checked(WORK, &[tiles[0], tiles[1], tiles[3]]);
        assert_eq!(out.placed, without.placed);
    }

    #[test]
    fn an_oversized_window_overflows_alone() {
        let out = checked(WORK, &[tile(1, 400, 300), tile(2, 2000, 300)]);
        assert_eq!(out.overflow, vec![2]);
        let out = checked(WORK, &[tile(1, 2000, 300)]);
        assert_eq!(out.overflow, vec![1]);
        assert!(out.placed.is_empty());
        assert_eq!(out.orientation, None);
    }

    #[test]
    fn a_degenerate_work_area_overflows_everything() {
        let out = checked(Rect::new(0, 0, 10, 10), &[tile(1, 1, 1)]);
        assert_eq!(out.overflow, vec![1]);
    }

    #[test]
    fn the_same_windows_tile_whichever_opened_first() {
        // The two evaluation runs of #1721: the four windows
        // 360x480, 420x300 fixed, 480x360 and 300x240. In the first
        // the 360x480 window opened first and the 420x300 last, and all
        // four tiled. In the second the order was the other way round,
        // and the 360x480 window overflowed.
        let sizes = [(1, 360, 480), (2, 420, 300), (3, 480, 360), (4, 300, 240)];
        let tiles: Vec<Tile> = sizes.iter().map(|&(id, w, h)| tile(id, w, h)).collect();
        // Run one: the 360x480 window opens first, the 420x300 last.
        let b_then_e = [tiles[0], tiles[3], tiles[2], tiles[1]];
        // Run two: the same four windows, the outer two opened the
        // other way round.
        let e_then_b = [tiles[1], tiles[3], tiles[2], tiles[0]];
        let inner = Rect::new(GAP, 32 + GAP, 1280 - 2 * GAP, 768 - 2 * GAP);
        // The open order alone is exactly the unpredictable behaviour.
        let first = checked(WORK, &b_then_e);
        assert!(first.overflow.is_empty(), "{first:?}");
        let second_open = arrange(inner, &e_then_b);
        assert_eq!(second_open.overflow, vec![1]);
        // Trying other orders first tiles all four in both runs.
        let second = checked(WORK, &e_then_b);
        assert!(second.overflow.is_empty(), "{second:?}");
        assert_eq!(second.placed.len(), 4);
        assert_ne!(second.order, vec![2, 4, 3, 1]);
        let mut tiled: Vec<u64> = second.placed.iter().map(|(id, _)| *id).collect();
        tiled.sort_unstable();
        assert_eq!(tiled, vec![1, 2, 3, 4]);
        // Determinism: the same inputs give the same order every time.
        for _ in 0..5 {
            assert_eq!(layout(WORK, &e_then_b), second);
        }
    }

    #[test]
    fn every_permutation_of_the_same_windows_tiles_the_same_set() {
        let tiles = [
            tile(1, 360, 480),
            tile(2, 420, 300),
            tile(3, 480, 360),
            tile(4, 300, 240),
        ];
        // Open order alone tiles some permutations and overflows
        // another window in others; the order search makes the tiled
        // set independent of the order the windows opened in.
        let mut opens_overflow = false;
        for permutation in permutations(&tiles) {
            let open = arrange(
                Rect::new(GAP, 32 + GAP, 1280 - 2 * GAP, 768 - 2 * GAP),
                &permutation,
            );
            opens_overflow |= !open.overflow.is_empty();
            let out = checked(WORK, &permutation);
            let mut tiled: Vec<u64> = out.placed.iter().map(|(id, _)| *id).collect();
            tiled.sort_unstable();
            assert_eq!(tiled, vec![1, 2, 3, 4], "{:?}", out.order);
        }
        assert!(opens_overflow, "the case must exercise the order search");
    }

    #[test]
    fn order_search_leaves_already_placed_windows_where_they_are() {
        let base = [tile(1, 600, 700), tile(2, 600, 700)];
        let before = checked(WORK, &base);
        let mut more = base.to_vec();
        more.push(tile(3, 600, 700));
        let after = layout_with_current(WORK, &more, &before.placed);
        assert_eq!(after.overflow, vec![3]);
        assert_eq!(after.placed, before.placed);
        assert_eq!(after.order, vec![1, 2, 3]);
    }

    #[test]
    fn order_search_prefers_fewer_moves_when_overflow_counts_tie() {
        // The first three tile at these rectangles. The fourth
        // overflows in every order, and two orders overflow one window:
        // the open order leaves the first three exactly where they
        // are, the other moves all three.
        let tiles = [
            tile(1, 599, 308),
            tile(2, 303, 476),
            tile(3, 321, 413),
            tile(4, 820, 747),
        ];
        let before = checked(WORK, &tiles[..3]);
        let after = layout_with_current(WORK, &tiles, &before.placed);
        assert_eq!(after.overflow, vec![4]);
        assert_eq!(after.order, vec![1, 2, 3, 4]);
        assert_eq!(after.placed, before.placed);
    }

    #[test]
    fn order_search_prefers_shorter_moves_when_move_counts_tie() {
        // Two orders tile all four, but the first moves three windows
        // (all that were placed before) and the second moves the same
        // three farther. The closer one wins.
        let tiles = [
            tile(1, 249, 260),
            tile(2, 281, 640),
            tile(3, 511, 196),
            tile(4, 262, 617),
        ];
        let before = checked(WORK, &tiles[..3]);
        let after = layout_with_current(WORK, &tiles, &before.placed);
        assert!(after.overflow.is_empty(), "{after:?}");
        assert_eq!(after.order, vec![4, 2, 1, 3]);
    }

    #[test]
    fn more_than_five_windows_try_heuristic_orders() {
        // Open order overflows 6. Area descending (2, 3, 4, 6, 1, 5)
        // tiles all six.
        let tiles = [
            tile(1, 505, 161),
            tile(2, 622, 331),
            tile(3, 322, 462),
            tile(4, 269, 402),
            tile(5, 210, 261),
            tile(6, 444, 216),
        ];
        let open = arrange(
            Rect::new(GAP, 32 + GAP, 1280 - 2 * GAP, 768 - 2 * GAP),
            &tiles,
        );
        assert_eq!(open.overflow, vec![6]);
        let out = checked(WORK, &tiles);
        assert!(out.overflow.is_empty(), "{out:?}");
        assert_eq!(out.order, vec![2, 3, 4, 6, 1, 5]);
    }

    #[test]
    fn candidate_orders_are_the_permutations_or_heuristics() {
        let five = [
            tile(1, 1, 1),
            tile(2, 2, 2),
            tile(3, 3, 3),
            tile(4, 4, 4),
            tile(5, 5, 5),
        ];
        let orders = candidate_orders(&five);
        assert_eq!(orders.len(), 120);
        assert_eq!(
            orders[0].iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![1, 2, 3, 4, 5]
        );
        let mut seen: Vec<Vec<u64>> = orders
            .iter()
            .map(|order| order.iter().map(|t| t.id).collect())
            .collect();
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), 120);
        let six: Vec<Tile> = (1..=6)
            .map(|id| tile(id, 10 * id as i32, id as i32))
            .collect();
        // Area and height both descend here, so the duplicate
        // heuristic order is dropped.
        assert_eq!(candidate_orders(&six).len(), 2);
        assert_eq!(
            candidate_orders(&six)[1]
                .iter()
                .map(|t| t.id)
                .collect::<Vec<_>>(),
            vec![6, 5, 4, 3, 2, 1]
        );
    }

    /// Every permutation of `items`, lexicographically.
    fn permutations<T: Copy>(items: &[T]) -> Vec<Vec<T>> {
        fn visit<T: Copy>(items: &[T], at: usize, out: &mut Vec<Vec<T>>) {
            if at == items.len() {
                out.push(items.to_vec());
                return;
            }
            for i in at..items.len() {
                let mut next = items.to_vec();
                next.swap(at, i);
                visit(&next, at + 1, out);
            }
        }
        let mut out = Vec::new();
        visit(items, 0, &mut out);
        out
    }

    #[test]
    fn layouts_are_deterministic() {
        let tiles = [
            tile(4, 640, 420),
            tile(9, 300, 500),
            tile(2, 500, 250),
            tile(7, 420, 300),
        ];
        let first = checked(WORK, &tiles);
        for _ in 0..5 {
            assert_eq!(layout(WORK, &tiles), first);
        }
    }

    #[test]
    fn the_work_area_offset_carries_through() {
        let shifted = Rect::new(1280, 100, 1280, 768);
        let tiles = [tile(1, 500, 400), tile(2, 300, 200)];
        let here = checked(WORK, &tiles);
        let there = checked(shifted, &tiles);
        for ((_, a), (_, b)) in here.placed.iter().zip(&there.placed) {
            assert_eq!((b.x - a.x, b.y - a.y), (1280, 68));
        }
    }

    #[test]
    fn relayout_after_close_and_resize_stays_valid() {
        let mut tiles = vec![
            tile(1, 640, 420),
            tile(2, 480, 360),
            tile(3, 360, 240),
            tile(4, 300, 300),
        ];
        checked(WORK, &tiles);
        tiles.remove(1);
        checked(WORK, &tiles);
        tiles[0].w = 900;
        let out = checked(WORK, &tiles);
        assert!(out.overflow.is_empty(), "{out:?}");
    }

    #[test]
    fn cuts_cover_every_composition() {
        assert_eq!(cuts(1), vec![vec![1]]);
        assert_eq!(
            cuts(3),
            vec![vec![3], vec![1, 2], vec![2, 1], vec![1, 1, 1]]
        );
        assert_eq!(cuts(EXHAUSTIVE_LIMIT).len(), 1 << (EXHAUSTIVE_LIMIT - 1));
        let big = cuts(13);
        assert_eq!(big.len(), 13);
        assert_eq!(big[3], vec![4, 3, 3, 3]);
        assert!(big.iter().all(|c| c.iter().sum::<usize>() == 13));
    }

    #[test]
    fn many_small_windows_use_even_cuts() {
        let tiles: Vec<Tile> = (1..=14).map(|id| tile(id, 200, 150)).collect();
        let out = checked(WORK, &tiles);
        assert!(out.overflow.is_empty(), "{out:?}");
    }

    #[test]
    fn random_inputs_always_validate() {
        let mut rng = Lcg(51);
        let inner = Rect::new(GAP, 32 + GAP, 1280 - 2 * GAP, 768 - 2 * GAP);
        for round in 0..400 {
            let n = rng.next(1, 8) as usize;
            let tiles: Vec<Tile> = (0..n)
                .map(|i| tile(i as u64 + 1, rng.next(120, 1100), rng.next(90, 720)))
                .collect();
            let out = checked(WORK, &tiles);
            assert_eq!(layout(WORK, &tiles), out, "round {round}");
            // The result reads in the open order, whichever order won.
            let order: Vec<u64> = tiles
                .iter()
                .map(|t| t.id)
                .filter(|id| out.overflow.contains(id))
                .collect();
            assert_eq!(out.overflow, order, "round {round}");
            let mut tiled: Vec<u64> = out.placed.iter().map(|(id, _)| *id).collect();
            let mut want: Vec<u64> = tiles
                .iter()
                .map(|t| t.id)
                .filter(|id| !out.overflow.contains(id))
                .collect();
            tiled.sort_unstable();
            want.sort_unstable();
            assert_eq!(tiled, want, "round {round}");
            // The searched order is a permutation of the input.
            let mut searched = out.order.clone();
            searched.sort_unstable();
            let mut ids: Vec<u64> = tiles.iter().map(|t| t.id).collect();
            ids.sort_unstable();
            assert_eq!(searched, ids, "round {round}");
            // No candidate order overflows fewer windows than the
            // chosen one.
            for candidate in candidate_orders(&tiles) {
                assert!(
                    arrange(inner, &candidate).overflow.len() >= out.overflow.len(),
                    "round {round}: {:?} beats {:?}",
                    candidate.iter().map(|t| t.id).collect::<Vec<_>>(),
                    out.order
                );
            }
        }
    }

    /// The nested evaluation's eight windows (#1685), with a 360x240
    /// minimum and the fixed-size fourth.
    fn eight() -> Vec<Tile> {
        let soft = |id, w, h| Tile::shrinkable(id, w, h, 360, 240);
        vec![
            soft(1, 640, 420),
            soft(2, 480, 360),
            soft(3, 360, 480),
            Tile::fixed(4, 420, 300),
            soft(5, 300, 240),
            soft(6, 520, 300),
            soft(7, 280, 320),
            soft(8, 400, 260),
        ]
    }

    #[test]
    fn nothing_shrinks_while_everything_fits() {
        let tiles = [
            Tile::shrinkable(1, 500, 400, 200, 100),
            Tile::shrinkable(2, 300, 200, 200, 100),
        ];
        let out = checked(WORK, &tiles);
        assert_eq!(out.shrink, NATURAL);
        assert_eq!(out.placed[0].1, Rect::new(236, 216, 500, 400));
    }

    #[test]
    fn shrinking_tiles_windows_that_would_overflow() {
        let tiles = eight();
        let out = checked(WORK, &tiles);
        // At their own sizes 5 tile and 3 overflow (#1685); shrinking
        // toward 360x240 fits all eight.
        let fixed: Vec<Tile> = tiles.iter().map(|t| Tile::fixed(t.id, t.w, t.h)).collect();
        assert_eq!(checked(WORK, &fixed).overflow, vec![3, 7, 8]);
        assert!(out.overflow.is_empty(), "{out:?}");
        assert!(out.shrink < NATURAL);
        // The largest step that fits: one step more does not.
        let more = scaled(&tiles, out.shrink + SHRINK_STEP);
        let inner = Rect::new(GAP, 32 + GAP, 1280 - 2 * GAP, 768 - 2 * GAP);
        assert!(best(inner, &more).is_none());
        // The fixed-size window keeps its size.
        let four = out.placed.iter().find(|(id, _)| *id == 4).unwrap().1;
        assert_eq!((four.w, four.h), (420, 300));
    }

    #[test]
    fn closing_windows_lets_the_rest_grow_back() {
        let tiles = eight();
        let all = checked(WORK, &tiles);
        let fewer = checked(WORK, &tiles[..5]);
        assert!(
            fewer.shrink > all.shrink,
            "{} vs {}",
            fewer.shrink,
            all.shrink
        );
        let two = checked(WORK, &tiles[..2]);
        assert_eq!(two.shrink, NATURAL);
    }

    #[test]
    fn a_window_overflows_only_when_minimum_sizes_do_not_fit() {
        let mut tiles = eight();
        tiles.push(Tile::fixed(9, 1200, 700));
        let out = checked(WORK, &tiles);
        assert_eq!(out.overflow, vec![9]);
        // The others are where they would be without it.
        assert_eq!(out.placed, checked(WORK, &tiles[..8]).placed);
    }

    #[test]
    fn random_shrinkable_inputs_always_validate() {
        let mut rng = Lcg(52);
        for round in 0..200 {
            let n = rng.next(1, 9) as usize;
            let tiles: Vec<Tile> = (0..n)
                .map(|i| {
                    let (w, h) = (rng.next(160, 1100), rng.next(120, 720));
                    let (mw, mh) = (rng.next(100, w), rng.next(80, h));
                    Tile::shrinkable(i as u64 + 1, w, h, mw, mh)
                })
                .collect();
            let out = checked(WORK, &tiles);
            assert_eq!(layout(WORK, &tiles), out, "round {round}");
            assert_eq!(out.shrink % SHRINK_STEP, 0, "round {round}");
        }
    }

    #[test]
    fn validate_rejects_bad_layouts() {
        let tiles = [tile(1, 100, 100), tile(2, 100, 100)];
        let overlap = Layout {
            placed: vec![
                (1, Rect::new(0, 32, 100, 100)),
                (2, Rect::new(50, 32, 100, 100)),
            ],
            ..Layout::default()
        };
        assert!(validate(WORK, &tiles, &overlap).is_err());
        let outside = Layout {
            placed: vec![(1, Rect::new(-1, 32, 100, 100))],
            overflow: vec![2],
            ..Layout::default()
        };
        assert!(validate(WORK, &tiles, &outside).is_err());
        let missing = Layout {
            placed: vec![(1, Rect::new(0, 32, 100, 100))],
            ..Layout::default()
        };
        assert!(validate(WORK, &tiles, &missing).is_err());
    }
}
