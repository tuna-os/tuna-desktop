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
//! is a reimplementation of the idea, not of its code: no search budget,
//! no stability heuristics, one total order of candidates so a layout is a
//! function of its inputs alone.
//!
//! - The windows keep their given order (open order, until the user's
//!   drags change it: [`drop_order`], [`place_order`], [`swap_order`]). Every way to cut
//!   that order into consecutive shelves is a candidate, as rows (shelves
//!   stacked top to bottom) and as columns (shelves side by side). Up to
//!   [`EXHAUSTIVE_LIMIT`] windows every cut is tried; past it only even
//!   cuts into k shelves.
//! - A candidate fits when every shelf fits the work area (less a
//!   [`GAP`] margin) along its axis and the shelves together fit across.
//!   Each shelf is centred along its axis, the block of shelves is
//!   centred across, and a window is centred within its shelf's depth.
//! - Among fitting candidates the most compact wins: the smallest largest
//!   distance between two window centres, each axis measured in work-area
//!   fractions (MosaicWM's density score). Ties keep the first found:
//!   rows before columns, fewer shelves first.
//! - Windows join in order, oldest first. When a window does not fit
//!   with the ones already in at their sizes, windows shrink toward
//!   their minimum ("Shrink before overflowing", #1720), the least
//!   recently used first (#2037): each window carries a recency rank, and
//!   a rank shrinks only once every less recent one is at its minimum.
//!   Windows of equal rank shrink together. Each size is
//!   `min + (own - min) * shrink / 1000`, and the fewest steps of
//!   [`SHRINK_STEP`] that fit win. Fixed-size windows (minimum equals own
//!   size) never shrink.
//! - Before a window overflows, the windows already in are tried in other
//!   orders (#1721): every permutation up to [`PERMUTATION_LIMIT`] windows,
//!   else the area- and height-descending orders. The fewest steps win,
//!   then the arrangement that moves the fewest of the current rectangles,
//!   then the least total movement, then the given order. A window the
//!   open order would overflow can still tile when another order fits.
//! - A window that does not fit even then, at the minimum sizes, overflows,
//!   and the next window is tried: one window that does not fit never
//!   pushes out a newer, smaller one. So the newest window overflows first,
//!   and a single window larger than the work area overflows too. Windows
//!   that overflow leave the others where they are.

use std::cmp::Ordering;

/// Scores closer than this are a tie.
const SCORE_EPSILON: f64 = 1e-9;

/// Space between windows, and between windows and the work area's edges
/// (MosaicWM's `WINDOW_SPACING`).
pub const GAP: i32 = 8;

/// Up to this many windows every cut into shelves is a candidate
/// (2^(n-1) cuts per orientation: 512 at ten).
pub const EXHAUSTIVE_LIMIT: usize = 10;

/// Up to this many windows, every order of them is tried before one
/// overflows (120 at five); past it only the area- and height-descending
/// orders are.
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

/// One window to arrange: its id, the size it wants, the smallest size
/// Mosaic may shrink it to (equal to the size it wants: never shrunk) and
/// how recently it was used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Tile {
    pub id: u64,
    pub w: i32,
    pub h: i32,
    pub min_w: i32,
    pub min_h: i32,
    /// Recency rank: 0 is the most recently used. Higher ranks shrink
    /// first, equal ranks together; only the order of ranks matters.
    pub recency: u32,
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
            recency: 0,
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
            recency: 0,
        }
    }

    /// The same window at recency rank `recency`.
    pub const fn with_recency(self, recency: u32) -> Self {
        Self { recency, ..self }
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

    /// The tile's size while windows of rank `shrinking` are at `shrink`:
    /// less recently used ones are at their minimum, others at their own
    /// size.
    fn shrunk(self, shrinking: u32, shrink: u32) -> Self {
        match self.recency.cmp(&shrinking) {
            Ordering::Greater => self.at(0),
            Ordering::Equal => self.at(shrink),
            Ordering::Less => self,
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
    /// has the window's size at `shrinking` and `shrink`.
    pub placed: Vec<(u64, Rect)>,
    /// Windows that did not fit, in the input order.
    pub overflow: Vec<u64>,
    /// How the shelves run, when anything was placed.
    pub orientation: Option<Orientation>,
    /// Windows per shelf, in shelf order.
    pub shelves: Vec<usize>,
    /// The recency rank `shrink` applies to: windows of higher ranks (less
    /// recently used) are at their minimum, those of lower ranks at their
    /// own size.
    pub shrinking: u32,
    /// How far the windows of rank `shrinking` sit from their minimum
    /// toward their own size, in thousandths: [`NATURAL`] only when no
    /// window shrank.
    pub shrink: u32,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            placed: Vec::new(),
            overflow: Vec::new(),
            orientation: None,
            shelves: Vec::new(),
            shrinking: u32::MAX,
            shrink: NATURAL,
        }
    }
}

use tuna_shell_control::Direction;

impl Layout {
    /// The tiled windows shelf by shelf as they stand on screen, which is
    /// not always the input order (#1721).
    fn on_screen(&self) -> Vec<Vec<(u64, Rect)>> {
        // Columns are rows of the transposed problem.
        let mut placed: Vec<(u64, Rect)> = match self.orientation {
            Some(Orientation::Columns) => self
                .placed
                .iter()
                .map(|(id, r)| (*id, r.transposed()))
                .collect(),
            _ => self.placed.clone(),
        };
        // A shelf's windows share a centre line, give or take rounding.
        placed.sort_by_key(|(_, r)| 2 * r.y + r.h);
        let mut rest = placed.into_iter();
        self.shelves
            .iter()
            .map(|&count| {
                let mut shelf: Vec<_> = rest.by_ref().take(count).collect();
                shelf.sort_by_key(|(_, r)| r.x);
                shelf
            })
            .collect()
    }

    /// The tiled window next to tiled window `id` in `direction`: the next
    /// one on its shelf, or across shelves the one of the next shelf whose
    /// centre is nearest along it. `None` at the edge of the mosaic.
    pub fn neighbour(&self, id: u64, direction: Direction) -> Option<u64> {
        let shelves = self.on_screen();
        let (shelf, index) = shelves.iter().enumerate().find_map(|(shelf, members)| {
            let index = members.iter().position(|(other, _)| *other == id)?;
            Some((shelf, index))
        })?;
        let along = matches!(direction, Direction::Left | Direction::Right)
            == (self.orientation != Some(Orientation::Columns));
        let back = matches!(direction, Direction::Left | Direction::Up);
        let step = |at: usize| {
            if back {
                at.checked_sub(1)
            } else {
                at.checked_add(1)
            }
        };
        if along {
            return shelves[shelf].get(step(index)?).map(|(id, _)| *id);
        }
        let centre = |r: &Rect| 2 * r.x + r.w;
        let from = centre(&shelves[shelf][index].1);
        shelves
            .get(step(shelf)?)?
            .iter()
            .min_by_key(|(_, r)| (centre(r) - from).abs())
            .map(|(id, _)| *id)
    }

    /// The order of `tiles` (which this layout arranges in `work`) that
    /// swaps tiled window `id` with its neighbour in `direction`. `None`
    /// without a neighbour, or when the sizes do not let the window move
    /// that way with every tiled window still tiled.
    pub fn swapped(
        &self,
        work: Rect,
        tiles: &[Tile],
        id: u64,
        direction: Direction,
    ) -> Option<Vec<u64>> {
        let other = self.neighbour(id, direction)?;
        // Start from the order on screen, so that only the two windows
        // change places, and put the overflowing ones last, so that they
        // cannot take the room of a tiled one.
        let mut order: Vec<u64> = self.on_screen().iter().flatten().map(|(i, _)| *i).collect();
        let a = order.iter().position(|i| *i == id)?;
        let b = order.iter().position(|i| *i == other)?;
        order.swap(a, b);
        order.extend(&self.overflow);
        let reordered: Vec<Tile> = order
            .iter()
            .filter_map(|id| tiles.iter().find(|t| t.id == *id).copied())
            .collect();
        let after = layout(work, &reordered);
        let centre = |layout: &Layout| {
            let (_, r) = layout.placed.iter().find(|(i, _)| *i == id)?;
            Some((2 * r.x + r.w, 2 * r.y + r.h))
        };
        let (from, to) = (centre(self)?, centre(&after)?);
        let moved = match direction {
            Direction::Left => to.0 < from.0,
            Direction::Right => to.0 > from.0,
            Direction::Up => to.1 < from.1,
            Direction::Down => to.1 > from.1,
        };
        (moved && after.overflow == self.overflow).then_some(order)
    }
}

/// Arrange `tiles`, in this order, inside `work`.
pub fn layout(work: Rect, tiles: &[Tile]) -> Layout {
    let inner = Rect::new(
        work.x + GAP,
        work.y + GAP,
        work.w - 2 * GAP,
        work.h - 2 * GAP,
    );
    let ranks = shrink_order(tiles);
    // The windows in so far, how many steps they shrank, and the best
    // arrangement of exactly them at that.
    let mut kept: Vec<Tile> = Vec::with_capacity(tiles.len());
    let mut level = 0;
    let mut found: Option<Candidate> = None;
    let mut overflow = Vec::new();
    for tile in tiles {
        kept.push(*tile);
        let prev: &[(u64, Rect)] = found.as_ref().map_or(&[], |f| &f.placed);
        let attempt = fit(inner, &kept, &ranks, level)
            .or_else(|| fit_reordered(inner, &kept, &ranks, level, prev));
        match attempt {
            Some((candidate, fitted)) => {
                found = Some(candidate);
                level = fitted;
            }
            None => {
                kept.pop();
                overflow.push(tile.id);
            }
        }
    }
    let (shrinking, shrink) = stage(&ranks, level);
    match found {
        Some(found) => Layout {
            placed: found.placed,
            overflow,
            orientation: Some(found.orientation),
            shelves: found.shelves,
            shrinking,
            shrink,
        },
        None => Layout {
            overflow,
            ..Layout::default()
        },
    }
}

/// The order `tiles` take once the user drops the tiled window `dragged`
/// on the slot of the tiled window `target` (#2033): `dragged` takes
/// `target`'s place, and those between move up to close the gap. Windows
/// that overflow go last, so none gets in ahead of a tiled one. `None`
/// when either is not tiled, when they are the same window, or when a
/// tiled window would overflow in the new order.
pub fn drop_order(work: Rect, tiles: &[Tile], dragged: u64, target: u64) -> Option<Vec<u64>> {
    let now = layout(work, tiles);
    let mut order: Vec<u64> = now.placed.iter().map(|(id, _)| *id).collect();
    let from = order.iter().position(|id| *id == dragged)?;
    let to = order.iter().position(|id| *id == target)?;
    if from == to {
        return None;
    }
    let id = order.remove(from);
    order.insert(to, id);
    order.extend(&now.overflow);
    keeps_tiled(work, tiles, &now, &order).then_some(order)
}

/// Whether every window `now` tiles is still tiled with `tiles` in `order`.
fn keeps_tiled(work: Rect, tiles: &[Tile], now: &Layout, order: &[u64]) -> bool {
    let moved: Vec<Tile> = order
        .iter()
        .filter_map(|id| tiles.iter().find(|t| t.id == *id).copied())
        .collect();
    let then = layout(work, &moved);
    then.overflow.iter().all(|id| now.overflow.contains(id))
}

/// The order `tiles` take once the user drops the tiled window `dragged` in
/// free space at `point` (#2033): the place nearest to it among the shelves
/// as the others stand on them. That is on the shelf whose band is nearest,
/// ahead of the first window whose centre is past the point. Windows that
/// overflow go last. `None` when `dragged` is not tiled, when that is the
/// place it has, or when a tiled window would overflow in the new order.
pub fn place_order(
    work: Rect,
    tiles: &[Tile],
    dragged: u64,
    point: (f64, f64),
) -> Option<Vec<u64>> {
    let now = layout(work, tiles);
    let mut shelves = now.on_screen();
    let order_of = |shelves: &[Vec<(u64, Rect)>]| -> Vec<u64> {
        let tiled = shelves.iter().flatten().map(|(id, _)| *id);
        tiled.chain(now.overflow.iter().copied()).collect()
    };
    let present = order_of(&shelves);
    let own = shelves
        .iter()
        .flatten()
        .find(|(id, _)| *id == dragged)
        .copied()?;
    for shelf in &mut shelves {
        shelf.retain(|(id, _)| *id != dragged);
    }
    shelves.retain(|shelf| !shelf.is_empty());
    // `on_screen` turns columns into rows: so must the point.
    let (along, across) = match now.orientation {
        Some(Orientation::Columns) => (point.1, point.0),
        _ => point,
    };
    let distance = |shelf: &[(u64, Rect)]| {
        let top = shelf.iter().map(|(_, r)| r.y).min().unwrap_or(0);
        let bottom = shelf.iter().map(|(_, r)| r.y + r.h).max().unwrap_or(0);
        (f64::from(top) - across)
            .max(across - f64::from(bottom))
            .max(0.0)
    };
    // The first of equally near shelves.
    let shelf = shelves
        .iter_mut()
        .min_by(|a, b| distance(a).total_cmp(&distance(b)))?;
    let at = shelf
        .iter()
        .position(|(_, r)| f64::from(2 * r.x + r.w) > 2.0 * along)
        .unwrap_or(shelf.len());
    shelf.insert(at, own);
    let order = order_of(&shelves);
    (order != present && keeps_tiled(work, tiles, &now, &order)).then_some(order)
}

/// The order `tiles` take once the user swaps the overflowing window
/// `transient` with the tiled window `tiled` (#2033): `transient` takes its
/// place, and `tiled` goes right behind the tiled windows, ahead of the
/// others that overflow. It may still fit there. `None` when either is not
/// what it is taken for, when `transient` would not be tiled in the new
/// order, or when another tiled window would overflow.
pub fn swap_order(work: Rect, tiles: &[Tile], transient: u64, tiled: u64) -> Option<Vec<u64>> {
    let now = layout(work, tiles);
    if !now.overflow.contains(&transient) {
        return None;
    }
    let mut order: Vec<u64> = now.placed.iter().map(|(id, _)| *id).collect();
    let at = order.iter().position(|id| *id == tiled)?;
    order[at] = transient;
    let stay = order.clone();
    order.push(tiled);
    order.extend(now.overflow.iter().filter(|id| **id != transient));
    let swapped: Vec<Tile> = order
        .iter()
        .filter_map(|id| tiles.iter().find(|t| t.id == *id).copied())
        .collect();
    let then = layout(work, &swapped);
    stay.iter()
        .all(|id| !then.overflow.contains(id))
        .then_some(order)
}

/// Where a window of size `w` x `h` that starts to overflow goes: centred
/// over `work`, from its top left corner if it is larger.
pub fn centred(work: Rect, w: i32, h: i32) -> Rect {
    Rect::new(
        work.x + (work.w - w).max(0) / 2,
        work.y + (work.h - h).max(0) / 2,
        w,
        h,
    )
}

/// `rect` moved back inside `area`, only as far as needed; along an axis it
/// is too large for, it starts at `area`'s edge.
pub fn kept_inside(area: Rect, rect: Rect) -> Rect {
    Rect::new(
        rect.x.min(area.x + area.w - rect.w).max(area.x),
        rect.y.min(area.y + area.h - rect.h).max(area.y),
        rect.w,
        rect.h,
    )
}

/// Every permutation of `items`, pushed onto `out`.
fn permute(items: &mut Vec<usize>, from: usize, out: &mut Vec<Vec<usize>>) {
    if from == items.len() {
        out.push(items.clone());
        return;
    }
    for i in from..items.len() {
        items.swap(from, i);
        permute(items, from + 1, out);
        items.swap(from, i);
    }
}

/// Steps from a window's own size to its minimum.
const STEPS: u32 = NATURAL / SHRINK_STEP;

/// The recency ranks among `tiles`, least recently used first: the order
/// they shrink in.
fn shrink_order(tiles: &[Tile]) -> Vec<u32> {
    let mut ranks: Vec<u32> = tiles.iter().map(|t| t.recency).collect();
    ranks.sort_unstable_by(|a, b| b.cmp(a));
    ranks.dedup();
    ranks
}

/// Where `level` steps of shrinking leave the windows: the rank of `ranks`
/// that is shrinking, and its `shrink`. Each rank takes [`STEPS`] steps to
/// its minimum before the next one starts.
fn stage(ranks: &[u32], level: u32) -> (u32, u32) {
    if level == 0 {
        return (u32::MAX, NATURAL);
    }
    let taken = level - 1;
    (
        ranks[(taken / STEPS) as usize],
        NATURAL - (taken % STEPS + 1) * SHRINK_STEP,
    )
}

/// `tiles` after `level` steps of shrinking in the order of `ranks`.
fn shrunk(tiles: &[Tile], ranks: &[u32], level: u32) -> Vec<Tile> {
    let (shrinking, shrink) = stage(ranks, level);
    tiles.iter().map(|t| t.shrunk(shrinking, shrink)).collect()
}

/// The best arrangement of `tiles` at the fewest shrink steps, `from` or
/// more, that fit, or `None` when they do not fit even at their minimum
/// sizes. Fitting only gets easier as windows shrink, so a binary search
/// over the steps finds it.
fn fit(inner: Rect, tiles: &[Tile], ranks: &[u32], from: u32) -> Option<(Candidate, u32)> {
    if let Some(found) = best(inner, &shrunk(tiles, ranks, from)) {
        return Some((found, from));
    }
    // Levels: `lo` does not fit, `hi` does.
    let (mut lo, mut hi) = (from, ranks.len() as u32 * STEPS);
    let mut found = best(inner, &shrunk(tiles, ranks, hi))?;
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        match best(inner, &shrunk(tiles, ranks, mid)) {
            Some(candidate) => {
                hi = mid;
                found = candidate;
            }
            None => lo = mid,
        }
    }
    Some((found, hi))
}

/// Fit `kept` in another order, when it does not fit in its given order.
/// The fewest shrink steps win; then the arrangement that moves the fewest of
/// `prev`'s rectangles, then the least total movement; then the order
/// tried first. The result lists windows in `kept`'s order.
fn fit_reordered(
    inner: Rect,
    kept: &[Tile],
    ranks: &[u32],
    from: u32,
    prev: &[(u64, Rect)],
) -> Option<(Candidate, u32)> {
    let mut winner: Option<(Candidate, u32, (usize, i64))> = None;
    for order in other_orders(kept) {
        let tiles: Vec<Tile> = order.iter().map(|&i| kept[i]).collect();
        let Some((mut candidate, fitted)) = fit(inner, &tiles, ranks, from) else {
            continue;
        };
        candidate
            .placed
            .sort_by_key(|(id, _)| kept.iter().position(|t| t.id == *id));
        let cost = movement(&candidate.placed, prev);
        let better = winner
            .as_ref()
            .is_none_or(|(_, f, c)| fitted < *f || (fitted == *f && cost < *c));
        if better {
            winner = Some((candidate, fitted, cost));
        }
    }
    winner.map(|(candidate, fitted, _)| (candidate, fitted))
}

/// The orders of `kept` to try besides its given order, as indexes into
/// `kept`: every permutation up to [`PERMUTATION_LIMIT`] windows, else the
/// area-descending and height-descending orders.
fn other_orders(kept: &[Tile]) -> Vec<Vec<usize>> {
    let identity: Vec<usize> = (0..kept.len()).collect();
    if kept.len() <= PERMUTATION_LIMIT {
        let mut all = Vec::new();
        permute(&mut identity.clone(), 0, &mut all);
        all.retain(|order| *order != identity);
        return all;
    }
    let by = |key: fn(&Tile) -> i64| {
        let mut order = identity.clone();
        order.sort_by_key(|&i| std::cmp::Reverse(key(&kept[i])));
        order
    };
    vec![
        by(|t| i64::from(t.w) * i64::from(t.h)),
        by(|t| i64::from(t.h)),
    ]
}

/// How many of `placed`'s windows moved away from their rectangle in
/// `prev`, and the total distance their centres moved (in doubled pixels,
/// so exact).
fn movement(placed: &[(u64, Rect)], prev: &[(u64, Rect)]) -> (usize, i64) {
    let mut moved = 0;
    let mut total = 0;
    for (id, rect) in placed {
        let Some((_, before)) = prev.iter().find(|(pid, _)| pid == id) else {
            continue;
        };
        if rect != before {
            moved += 1;
        }
        total += i64::from((2 * rect.x + rect.w - 2 * before.x - before.w).abs())
            + i64::from((2 * rect.y + rect.h - 2 * before.y - before.h).abs());
    }
    (moved, total)
}

/// Whether `layout` is a valid arrangement of `tiles` in `work`: every
/// placed window has its size at `layout.shrinking` and `shrink` (between
/// its minimum and its own size), lies inside the work area and overlaps no other, and every window is either placed or overflows. The proofs and
/// the tests both hold layouts to this.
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
        let shrunk = tile.shrunk(layout.shrinking, layout.shrink);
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

    /// `tiles`, all at `shrink`.
    fn scaled(tiles: &[Tile], shrink: u32) -> Vec<Tile> {
        tiles.iter().map(|t| t.at(shrink)).collect()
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
        for round in 0..400 {
            let n = rng.next(1, 8) as usize;
            let tiles: Vec<Tile> = (0..n)
                .map(|i| tile(i as u64 + 1, rng.next(120, 1100), rng.next(90, 720)))
                .collect();
            let out = checked(WORK, &tiles);
            assert_eq!(layout(WORK, &tiles), out, "round {round}");
            // Overflow keeps the input order, and the tiled windows sit
            // exactly where they would without the overflowing ones.
            let order: Vec<u64> = tiles
                .iter()
                .map(|t| t.id)
                .filter(|id| out.overflow.contains(id))
                .collect();
            assert_eq!(out.overflow, order, "round {round}");
            let kept: Vec<Tile> = tiles
                .iter()
                .copied()
                .filter(|t| !out.overflow.contains(&t.id))
                .collect();
            assert_eq!(layout(WORK, &kept).placed, out.placed, "round {round}");
            // Each overflowing window fits with none of the windows
            // before it that were kept.
            let inner = Rect::new(GAP, 32 + GAP, 1280 - 2 * GAP, 768 - 2 * GAP);
            for id in &out.overflow {
                let at = tiles.iter().position(|t| t.id == *id).unwrap();
                let mut with: Vec<Tile> = tiles[..at]
                    .iter()
                    .copied()
                    .filter(|t| !out.overflow.contains(&t.id))
                    .collect();
                with.push(tiles[at]);
                assert!(
                    best(inner, &scaled(&with, 0)).is_none(),
                    "round {round}: {id} fits"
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

    fn size_of(out: &Layout, id: u64) -> (i32, i32) {
        let rect = out.placed.iter().find(|(i, _)| *i == id).unwrap().1;
        (rect.w, rect.h)
    }

    #[test]
    fn the_least_recently_used_window_shrinks_first() {
        // Side by side, 1600 px of windows in 1256: one has to give way.
        let soft = |id, recency| Tile::shrinkable(id, 800, 600, 360, 240).with_recency(recency);
        let out = checked(WORK, &[soft(1, 0), soft(2, 1)]);
        assert_eq!(size_of(&out, 1), (800, 600));
        assert_eq!(size_of(&out, 2), (448, 312));
        assert_eq!((out.shrinking, out.shrink), (1, 200));
        // The rank decides, not the open order.
        let out = checked(WORK, &[soft(1, 1), soft(2, 0)]);
        assert_eq!(size_of(&out, 1), (448, 312));
        assert_eq!(size_of(&out, 2), (800, 600));
    }

    #[test]
    fn a_more_recent_window_shrinks_only_after_the_less_recent_are_at_their_minimum() {
        // Too tall to stack: 1248 px of width for the three of them, so 348
        // for the middle one.
        let soft = |id, recency| Tile::shrinkable(id, 600, 700, 300, 700).with_recency(recency);
        let out = checked(WORK, &[soft(1, 2), soft(2, 0), soft(3, 1)]);
        assert_eq!(size_of(&out, 1), (300, 700));
        assert_eq!(size_of(&out, 3), (345, 700));
        assert_eq!(size_of(&out, 2), (600, 700));
        // A fixed-size window has nothing to give: the next rank shrinks.
        let fixed = Tile::fixed(1, 300, 700).with_recency(2);
        let out = checked(WORK, &[fixed, soft(2, 0), soft(3, 1)]);
        assert_eq!(size_of(&out, 3), (345, 700));
        assert_eq!(size_of(&out, 2), (600, 700));
    }

    #[test]
    fn equal_ranks_shrink_together_and_deterministically() {
        let tiles = eight();
        let first = checked(WORK, &tiles);
        assert!(first.shrink < NATURAL);
        for recency in [0, 1, 7, u32::MAX] {
            let ranked: Vec<Tile> = tiles.iter().map(|t| t.with_recency(recency)).collect();
            let out = checked(WORK, &ranked);
            assert_eq!((&out.placed, out.shrink), (&first.placed, first.shrink));
            assert_eq!(layout(WORK, &ranked), out);
        }
    }

    #[test]
    fn random_recency_ranks_always_validate() {
        let mut rng = Lcg(53);
        for round in 0..200 {
            let n = rng.next(1, 8) as usize;
            let tiles: Vec<Tile> = (0..n)
                .map(|i| {
                    let (w, h) = (rng.next(160, 1100), rng.next(120, 720));
                    let (mw, mh) = (rng.next(100, w), rng.next(80, h));
                    Tile::shrinkable(i as u64 + 1, w, h, mw, mh).with_recency(rng.next(0, 4) as u32)
                })
                .collect();
            let out = checked(WORK, &tiles);
            assert_eq!(layout(WORK, &tiles), out, "round {round}");
            // Only the order of the ranks counts.
            let spread: Vec<Tile> = tiles
                .iter()
                .map(|t| t.with_recency(t.recency * 10 + 3))
                .collect();
            assert_eq!(layout(WORK, &spread).placed, out.placed, "round {round}");
            // Ranks decide who shrinks, never who overflows.
            let flat: Vec<Tile> = tiles.iter().map(|t| t.with_recency(0)).collect();
            assert_eq!(layout(WORK, &flat).overflow, out.overflow, "round {round}");
            // An overflowing window's rank shrinks nobody else.
            let kept: Vec<Tile> = tiles
                .iter()
                .copied()
                .filter(|t| !out.overflow.contains(&t.id))
                .collect();
            assert_eq!(layout(WORK, &kept).placed, out.placed, "round {round}");
        }
    }

    /// The four windows of #1721's evaluation (B, E and two others).
    fn four() -> Vec<Tile> {
        vec![
            tile(1, 360, 480),
            tile(2, 420, 300),
            tile(3, 480, 360),
            tile(4, 300, 240),
        ]
    }

    #[test]
    fn the_same_windows_tile_in_any_open_order() {
        // B then E tiled all four; E then B overflowed B (#1721).
        let mut orders = Vec::new();
        permute(&mut (0..4).collect(), 0, &mut orders);
        let base = four();
        for order in orders {
            let tiles: Vec<Tile> = order.iter().map(|&i| base[i]).collect();
            let out = checked(WORK, &tiles);
            assert!(out.overflow.is_empty(), "{tiles:?}: {out:?}");
            assert_eq!(out.placed.len(), 4);
        }
    }

    #[test]
    fn six_windows_try_the_area_and_height_orders() {
        // Given in this order, the sixth overflows; past five windows the
        // area-descending order tiles all six (#1721).
        let tiles = [
            tile(1, 259, 417),
            tile(2, 382, 288),
            tile(3, 544, 350),
            tile(4, 241, 247),
            tile(5, 366, 414),
            tile(6, 596, 184),
        ];
        let out = checked(WORK, &tiles);
        assert!(out.overflow.is_empty(), "{out:?}");
    }

    #[test]
    fn a_drop_takes_the_targets_slot() {
        let tiles: Vec<Tile> = (1..=4).map(|id| tile(id, 300, 200)).collect();
        assert_eq!(drop_order(WORK, &tiles, 1, 3), Some(vec![2, 3, 1, 4]));
        assert_eq!(drop_order(WORK, &tiles, 4, 2), Some(vec![1, 4, 2, 3]));
        assert_eq!(drop_order(WORK, &tiles, 2, 2), None);
        assert_eq!(drop_order(WORK, &tiles, 2, 9), None);
        assert_eq!(drop_order(WORK, &tiles, 9, 2), None);
    }

    #[test]
    fn a_drop_never_makes_a_tiled_window_overflow() {
        // The second window overflows, and must not get in ahead of a
        // tiled one because the user swapped the others.
        let tiles = [tile(1, 600, 700), tile(2, 700, 700), tile(3, 500, 700)];
        assert_eq!(checked(WORK, &tiles).overflow, vec![2]);
        assert_eq!(drop_order(WORK, &tiles, 1, 3), Some(vec![3, 1, 2]));
        // Neither end of a drop may be an overflowing window.
        assert_eq!(drop_order(WORK, &tiles, 2, 1), None);
        assert_eq!(drop_order(WORK, &tiles, 1, 2), None);

        let mut rng = Lcg(2033);
        for round in 0..200 {
            let n = rng.next(2, 7);
            let tiles: Vec<Tile> = (1..=n)
                .map(|id| tile(id as u64, rng.next(120, 900), rng.next(90, 600)))
                .collect();
            let (from, to) = (rng.next(1, n) as u64, rng.next(1, n) as u64);
            let Some(order) = drop_order(WORK, &tiles, from, to) else {
                continue;
            };
            let moved: Vec<Tile> = order.iter().map(|id| tiles[*id as usize - 1]).collect();
            let sorted = |mut ids: Vec<u64>| {
                ids.sort_unstable();
                ids
            };
            assert_eq!(
                sorted(checked(WORK, &moved).overflow),
                sorted(checked(WORK, &tiles).overflow),
                "round {round}"
            );
        }
    }

    #[test]
    fn a_drop_that_would_push_a_tiled_window_out_is_refused() {
        let sizes = [
            (131, 594),
            (711, 222),
            (466, 306),
            (852, 387),
            (241, 164),
            (175, 230),
            (350, 344),
        ];
        let tiles: Vec<Tile> = (1..)
            .zip(sizes)
            .map(|(id, (w, h))| tile(id, w, h))
            .collect();
        // Both windows are tiled, and only the fourth is not.
        assert_eq!(checked(WORK, &tiles).overflow, vec![4]);
        // In the order this drop gives, another one overflows.
        let moved: Vec<Tile> = [6, 1, 2, 3, 5, 7, 4]
            .map(|id: usize| tiles[id - 1])
            .to_vec();
        assert_ne!(checked(WORK, &moved).overflow, vec![4]);
        assert_eq!(drop_order(WORK, &tiles, 6, 1), None);
    }

    #[test]
    fn a_free_space_drop_takes_the_nearest_place_on_the_shelf() {
        // One row, the centres at 332, 640 and 948.
        let tiles: Vec<Tile> = (1..=3).map(|id| tile(id, 300, 700)).collect();
        assert_eq!(checked(WORK, &tiles).shelves, vec![3]);
        let at = |dragged, x| place_order(WORK, &tiles, dragged, (x, 780.0));
        assert_eq!(at(3, 50.0), Some(vec![3, 1, 2]));
        assert_eq!(at(1, 700.0), Some(vec![2, 1, 3]));
        assert_eq!(at(1, 1200.0), Some(vec![2, 3, 1]));
        // Nearest its own place.
        assert_eq!(at(1, 50.0), None);
        assert_eq!(at(2, 700.0), None);
        assert_eq!(at(3, 1200.0), None);
        assert_eq!(at(9, 50.0), None);
    }

    #[test]
    fn a_free_space_drop_picks_the_nearest_shelf() {
        // 1 at y 112..412, over 2 and 3 at y 420..720.
        let (tiles, _) = one_over_two();
        let at = |dragged, x, y| place_order(WORK, &tiles, dragged, (x, y));
        assert_eq!(at(3, 1200.0, 200.0), Some(vec![1, 3, 2]));
        assert_eq!(at(3, 50.0, 40.0), Some(vec![3, 1, 2]));
        assert_eq!(at(2, 1250.0, 790.0), Some(vec![1, 3, 2]));
        // Half way between the two: the first one.
        assert_eq!(at(3, 1200.0, 416.0), Some(vec![1, 3, 2]));
        assert_eq!(at(3, 1200.0, 417.0), None);
        // Its own shelf goes with it.
        assert_eq!(at(1, 640.0, 40.0), Some(vec![2, 1, 3]));
        assert_eq!(at(1, 50.0, 40.0), None);
    }

    #[test]
    fn a_free_space_drop_follows_columns() {
        // 1 alone on the left, 2 above 3 on the right.
        let tiles = [tile(1, 600, 700), tile(2, 600, 340), tile(3, 600, 340)];
        let out = checked(WORK, &tiles);
        assert_eq!(out.orientation, Some(Orientation::Columns));
        assert_eq!(out.shelves, vec![1, 2]);
        let at = |dragged, x, y| place_order(WORK, &tiles, dragged, (x, y));
        assert_eq!(at(3, 1260.0, 40.0), Some(vec![1, 3, 2]));
        assert_eq!(at(2, 1260.0, 790.0), Some(vec![1, 3, 2]));
        assert_eq!(at(3, 10.0, 40.0), Some(vec![3, 1, 2]));
        assert_eq!(at(2, 10.0, 790.0), None);
    }

    #[test]
    fn a_free_space_drop_never_changes_which_windows_overflow() {
        let tiles = [tile(1, 600, 700), tile(2, 700, 700), tile(3, 500, 700)];
        assert_eq!(checked(WORK, &tiles).overflow, vec![2]);
        assert_eq!(
            place_order(WORK, &tiles, 1, (1270.0, 400.0)),
            Some(vec![3, 1, 2])
        );
        assert_eq!(place_order(WORK, &tiles, 2, (10.0, 400.0)), None);

        let mut rng = Lcg(2033);
        let mut placed = 0;
        for round in 0..200 {
            let n = rng.next(2, 7);
            let tiles: Vec<Tile> = (1..=n)
                .map(|id| tile(id as u64, rng.next(120, 900), rng.next(90, 600)))
                .collect();
            let dragged = rng.next(1, n) as u64;
            let point = (rng.next(0, 1280).into(), rng.next(32, 800).into());
            let Some(order) = place_order(WORK, &tiles, dragged, point) else {
                continue;
            };
            placed += 1;
            let moved: Vec<Tile> = order.iter().map(|id| tiles[*id as usize - 1]).collect();
            let sorted = |mut ids: Vec<u64>| {
                ids.sort_unstable();
                ids
            };
            assert_eq!(
                sorted(checked(WORK, &moved).overflow),
                sorted(checked(WORK, &tiles).overflow),
                "round {round}"
            );
        }
        assert!(placed > 50, "only {placed} drops changed the order");
    }

    #[test]
    fn a_swap_puts_the_transient_in_the_tiled_windows_place() {
        // One tall window fits: the other two overflow.
        let tiles = [tile(1, 700, 600), tile(2, 720, 600), tile(3, 740, 600)];
        assert_eq!(checked(WORK, &tiles).overflow, vec![2, 3]);
        let order = swap_order(WORK, &tiles, 3, 1).unwrap();
        assert_eq!(order, vec![3, 1, 2]);
        let swapped = [tiles[2], tiles[0], tiles[1]];
        let out = checked(WORK, &swapped);
        assert_eq!(out.placed[0].0, 3);
        assert_eq!(out.overflow, vec![1, 2]);

        // It takes that very place among the others.
        let tiles = [
            tile(1, 300, 700),
            tile(2, 500, 700),
            tile(3, 300, 700),
            tile(4, 600, 700),
        ];
        assert_eq!(checked(WORK, &tiles).overflow, vec![4]);
        assert_eq!(swap_order(WORK, &tiles, 4, 2), Some(vec![1, 4, 3, 2]));
        let tiles = [tile(1, 600, 700), tile(2, 700, 700), tile(3, 100, 700)];
        assert_eq!(checked(WORK, &tiles).overflow, vec![2]);
        assert_eq!(swap_order(WORK, &tiles, 2, 1), Some(vec![2, 3, 1]));
    }

    #[test]
    fn a_swap_that_would_push_another_tiled_window_out_is_refused() {
        let tiles = [tile(1, 300, 700), tile(2, 700, 700), tile(3, 900, 700)];
        assert_eq!(checked(WORK, &tiles).overflow, vec![3]);
        // In 2's place it fits beside 1, in 1's place not beside 2.
        assert_eq!(swap_order(WORK, &tiles, 3, 2), Some(vec![1, 3, 2]));
        assert_eq!(swap_order(WORK, &tiles, 3, 1), None);
    }

    #[test]
    fn a_swap_with_a_transient_that_does_not_fit_is_refused() {
        // Larger than the work area, alone or not.
        let tiles = [tile(1, 300, 300), tile(2, 1300, 200)];
        assert_eq!(checked(WORK, &tiles).overflow, vec![2]);
        assert_eq!(swap_order(WORK, &tiles, 2, 1), None);
    }

    #[test]
    fn a_swap_needs_a_transient_and_a_tiled_window() {
        let tiles = [tile(1, 700, 600), tile(2, 720, 600), tile(3, 740, 600)];
        assert_eq!(swap_order(WORK, &tiles, 1, 2), None);
        assert_eq!(swap_order(WORK, &tiles, 2, 3), None);
        assert_eq!(swap_order(WORK, &tiles, 1, 1), None);
        assert_eq!(swap_order(WORK, &tiles, 2, 2), None);
        assert_eq!(swap_order(WORK, &tiles, 9, 1), None);
        assert_eq!(swap_order(WORK, &tiles, 2, 9), None);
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

    use Direction::{Down, Left, Right, Up};

    /// Three equal windows: 1 alone on the top row, 2 and 3 below it.
    fn one_over_two() -> (Vec<Tile>, Layout) {
        let tiles: Vec<Tile> = (1..=3).map(|id| tile(id, 600, 300)).collect();
        let out = checked(WORK, &tiles);
        assert_eq!(out.orientation, Some(Orientation::Rows));
        assert_eq!(out.shelves, vec![1, 2]);
        (tiles, out)
    }

    #[test]
    fn neighbours_follow_the_shelves() {
        let (_, rows) = one_over_two();
        assert_eq!(rows.neighbour(2, Right), Some(3));
        assert_eq!(rows.neighbour(3, Left), Some(2));
        assert_eq!(rows.neighbour(2, Up), Some(1));
        assert_eq!(rows.neighbour(3, Up), Some(1));
        assert_eq!(rows.neighbour(1, Down), Some(2));
        for (id, edge) in [
            (1, Up),
            (1, Left),
            (1, Right),
            (2, Left),
            (3, Right),
            (3, Down),
        ] {
            assert_eq!(rows.neighbour(id, edge), None, "{id} {edge:?}");
        }
        assert_eq!(rows.neighbour(9, Left), None);

        // The transposed problem: 1 alone in the left column.
        let columns = Layout {
            placed: rows
                .placed
                .iter()
                .map(|(id, r)| (*id, r.transposed()))
                .collect(),
            orientation: Some(Orientation::Columns),
            ..rows
        };
        assert_eq!(columns.neighbour(2, Down), Some(3));
        assert_eq!(columns.neighbour(3, Left), Some(1));
        assert_eq!(columns.neighbour(1, Right), Some(2));
        assert_eq!(columns.neighbour(1, Down), None);
    }

    #[test]
    fn swapping_exchanges_neighbours_only() {
        let (tiles, out) = one_over_two();
        assert_eq!(out.swapped(WORK, &tiles, 2, Right), Some(vec![1, 3, 2]));
        assert_eq!(out.swapped(WORK, &tiles, 3, Up), Some(vec![3, 2, 1]));
        assert_eq!(out.swapped(WORK, &tiles, 1, Up), None);

        // scripts/tuna-mosaic-proof's four windows: there and back.
        let four = [
            tile(1, 560, 380),
            tile(2, 360, 440),
            tile(3, 480, 280),
            tile(4, 320, 260),
        ];
        let out = checked(WORK, &four);
        assert_eq!(out.neighbour(4, Left), Some(3));
        assert_eq!(out.swapped(WORK, &four, 4, Left), Some(vec![1, 2, 4, 3]));
        let swapped = [four[0], four[1], four[3], four[2]];
        let there = checked(WORK, &swapped);
        assert_eq!(there.neighbour(4, Right), Some(3));
        assert_eq!(
            there.swapped(WORK, &swapped, 4, Right),
            Some(vec![1, 2, 3, 4])
        );
    }

    #[test]
    fn swaps_move_the_window_its_way_and_keep_every_tile() {
        let mut rng = Lcg(2034);
        let (mut asked, mut made) = (0, 0);
        for _ in 0..200 {
            let tiles: Vec<Tile> = (1..=rng.next(2, 7) as u64)
                .map(|id| {
                    let (w, h) = (rng.next(200, 800), rng.next(150, 600));
                    Tile::shrinkable(id, w, h, 360, 240).with_recency(rng.next(0, 4) as u32)
                })
                .collect();
            let before = checked(WORK, &tiles);
            for (id, from) in &before.placed {
                for direction in [Left, Right, Up, Down] {
                    let Some(other) = before.neighbour(*id, direction) else {
                        continue;
                    };
                    assert_ne!(other, *id);
                    asked += 1;
                    let Some(order) = before.swapped(WORK, &tiles, *id, direction) else {
                        continue;
                    };
                    made += 1;
                    let reordered: Vec<Tile> = order
                        .iter()
                        .map(|id| *tiles.iter().find(|t| t.id == *id).unwrap())
                        .collect();
                    let after = checked(WORK, &reordered);
                    assert_eq!(after.overflow, before.overflow);
                    let to = after.placed.iter().find(|(i, _)| i == id).unwrap().1;
                    let (dx, dy) = (
                        2 * to.x + to.w - 2 * from.x - from.w,
                        2 * to.y + to.h - 2 * from.y - from.h,
                    );
                    assert!(
                        match direction {
                            Left => dx < 0,
                            Right => dx > 0,
                            Up => dy < 0,
                            Down => dy > 0,
                        },
                        "{id} {direction:?}: {from:?} -> {to:?}"
                    );
                }
            }
        }
        println!("{made} of {asked} swaps possible");
        assert!(made * 10 >= asked * 9, "{made} of {asked} swaps possible");
    }
}
