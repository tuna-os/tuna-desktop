//! niri's touchpad view gesture for the scroll-mode strip (#1648).
//!
//! In scroll mode a three-finger horizontal swipe moves the strip's view
//! as niri 26.04 does (`src/layout/scrolling.rs`
//! `view_offset_gesture_{begin,update,end}`, `src/input/swipe_tracker.rs`):
//! the view follows the fingers, `VIEW_GESTURE_WORKING_AREA_MOVEMENT`
//! touchpad units moving it one work-area width; on release the fingers'
//! momentum is projected forward (an exponential deceleration of 0.997
//! per millisecond, velocity measured over the last 150 ms), the view
//! settles on the column edge nearest that projection, and focus moves
//! to the furthest column wholly visible there in the swipe's direction.
//!
//! `org.tuna.shell.strip strip-swipe-sensitivity` and
//! `strip-swipe-friction` scale the travel and the deceleration
//! ([`SwipeTuning`], #2028).
//!
//! Offsets here are the strip's own (`WindowManager::strip_offset`):
//! column `i` starts `start` pixels into the strip and is drawn at
//! `gap + start - offset` in the work area. niri's view position is this
//! offset less one gap.

use std::collections::VecDeque;

/// Touchpad units that move the view one work-area width
/// (`VIEW_GESTURE_WORKING_AREA_MOVEMENT`).
pub const VIEW_GESTURE_WORKING_AREA_MOVEMENT: f64 = 1200.0;
/// How far back the velocity looks (`HISTORY_LIMIT`), in ms.
const HISTORY_LIMIT_MS: u32 = 150;
/// Per-millisecond deceleration of a released swipe
/// (`DECELERATION_TOUCHPAD`).
const DECELERATION_TOUCHPAD: f64 = 0.997;

/// niri's `SwipeTracker`: the gesture's position and recent history.
#[derive(Debug, Default, Clone)]
pub struct SwipeTracker {
    /// `(delta, time ms)` of the events within the history limit.
    history: VecDeque<(f64, u32)>,
    pos: f64,
}

impl SwipeTracker {
    /// One reading; an event older than the last is ignored.
    pub fn push(&mut self, delta: f64, time: u32) {
        if self.history.back().is_some_and(|(_, last)| time < *last) {
            return;
        }
        self.history.push_back((delta, time));
        self.pos += delta;
        while let Some((_, first)) = self.history.front() {
            if time <= first.saturating_add(HISTORY_LIMIT_MS) {
                break;
            }
            self.history.pop_front();
        }
    }

    /// Total travel so far.
    pub fn pos(&self) -> f64 {
        self.pos
    }

    /// Travel per second over the history.
    pub fn velocity(&self) -> f64 {
        let (Some((_, first)), Some((_, last))) = (self.history.front(), self.history.back())
        else {
            return 0.0;
        };
        let seconds = f64::from(last - first) / 1000.0;
        if seconds == 0.0 {
            return 0.0;
        }
        self.history.iter().map(|(delta, _)| delta).sum::<f64>() / seconds
    }

    /// How far the gesture carries on while decelerating.
    fn coast(&self) -> f64 {
        -self.velocity() / (1000.0 * DECELERATION_TOUCHPAD.ln())
    }

    /// Where the gesture comes to rest after decelerating.
    pub fn projected_end_pos(&self) -> f64 {
        self.pos + self.coast()
    }
}

/// `org.tuna.shell.strip strip-swipe-sensitivity` and
/// `strip-swipe-friction` (#2028), multipliers of niri's gesture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SwipeTuning {
    /// Multiplies how far the view moves for the same finger travel.
    pub sensitivity: f64,
    /// Divides how far the view coasts once the fingers lift.
    pub friction: f64,
}

impl Default for SwipeTuning {
    /// niri's gesture.
    fn default() -> Self {
        Self {
            sensitivity: 1.0,
            friction: 1.0,
        }
    }
}

/// A held strip swipe.
#[derive(Debug, Clone)]
pub struct StripGesture {
    tracker: SwipeTracker,
    /// The offset the tracker's zero maps to (`delta_from_tracker`).
    base: f64,
    /// Pixels per touchpad unit.
    norm: f64,
    /// Divides the coast after the release.
    friction: f64,
}

impl StripGesture {
    /// Fingers committed at drawn offset `offset` over a work area
    /// `work_w` wide. `tuning` holds until the release.
    pub fn new(offset: f64, work_w: i32, time: u32, tuning: SwipeTuning) -> Self {
        let mut tracker = SwipeTracker::default();
        // GNOME and niri seed nothing; a zero sample at the begin keeps
        // the first update's velocity finite.
        tracker.push(0.0, time);
        Self {
            tracker,
            base: offset,
            norm: f64::from(work_w.max(1)) / VIEW_GESTURE_WORKING_AREA_MOVEMENT
                * tuning.sensitivity,
            friction: tuning.friction,
        }
    }

    /// The fingers moved `delta` touchpad units (positive moves the view
    /// toward later columns); returns the offset, kept within
    /// `0..=max`. Travel past an end is dropped, so turning back moves
    /// the view at once.
    pub fn update(&mut self, delta: f64, time: u32, max: f64) -> f64 {
        self.tracker.push(delta, time);
        let offset = self.base + self.tracker.pos() * self.norm;
        let clamped = offset.clamp(0.0, max.max(0.0));
        self.base += clamped - offset;
        clamped
    }

    /// The offset the gesture holds now.
    pub fn offset(&self, max: f64) -> f64 {
        (self.base + self.tracker.pos() * self.norm).clamp(0.0, max.max(0.0))
    }

    /// Released at `time`: `(current offset, projected rest offset,
    /// velocity in pixels per second)`.
    pub fn release(&mut self, time: u32, max: f64) -> (f64, f64, f64) {
        // Idle time between the last event and the release counts.
        self.tracker.push(0.0, time);
        let current = self.offset(max);
        let rest = self.tracker.pos() + self.tracker.coast() / self.friction;
        let projected = self.base + rest * self.norm;
        (current, projected, self.tracker.velocity() * self.norm)
    }
}

/// Where a released swipe settles: the strip offset and the column to
/// focus (niri `view_offset_gesture_end` with `center-focused-column
/// "never"`; `edge` focuses the column it aligned). `columns` are each
/// column's `(start, width)` in strip pixels; `max` is the farthest
/// offset.
pub fn snap(
    columns: &[(f64, f64)],
    gap: f64,
    view_w: f64,
    max: f64,
    current: f64,
    projected: f64,
    centering: crate::windows::CenterFocusedColumn,
) -> Option<(f64, usize)> {
    let last = columns.len().checked_sub(1)?;
    let max = max.max(0.0);
    // Column edges are snap points in the default mode. Centering modes
    // instead snap to the focused column's centered position.
    let mut snaps = vec![(0.0, 0, false), (max, last, false)];
    for (index, (start, width)) in columns.iter().enumerate() {
        let center = match centering {
            crate::windows::CenterFocusedColumn::Never
            | crate::windows::CenterFocusedColumn::Edge => false,
            crate::windows::CenterFocusedColumn::Always => true,
            crate::windows::CenterFocusedColumn::OnOverflow => width + 2.0 * gap > view_w,
        };
        if center {
            let view = start + gap + width / 2.0 - view_w / 2.0;
            if (0.0..=max).contains(&view) {
                snaps.push((view, index, true));
            }
        } else {
            for view in [*start, start + width + 2.0 * gap - view_w] {
                if 0.0 < view && view < max {
                    snaps.push((view, index, false));
                }
            }
        }
    }
    snaps.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (target, mut column, centered_snap) = snaps.iter().copied().min_by(|a, b| {
        (a.0 - projected)
            .abs()
            .total_cmp(&(b.0 - projected).abs())
            .then_with(|| b.2.cmp(&a.2))
    })?;
    if centering == crate::windows::CenterFocusedColumn::Edge {
        // Focus the column whose edge this is, or following the focus would
        // move the view again; columns sharing it go by the swipe.
        let sharing = snaps.iter().filter(|snap| snap.0 == target);
        let toward = if projected >= current {
            sharing.map(|snap| snap.1).max()
        } else {
            sharing.map(|snap| snap.1).min()
        };
        column = toward.unwrap_or(column);
    } else if !centered_snap {
        // Focus the furthest column wholly shown, toward the swipe.
        if projected >= current {
            for (index, (start, width)) in columns.iter().enumerate().skip(column + 1) {
                if target + view_w < start + width + 2.0 * gap {
                    break;
                }
                column = index;
            }
        } else {
            for index in (0..column).rev() {
                if columns[index].0 < target {
                    break;
                }
                column = index;
            }
        }
    }
    Some((target, column))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Three 616px columns with 16px gaps on a 1280px work area: the
    /// strip `scroll_axis_clamps_at_overflow_bounds` lays out.
    const COLUMNS: [(f64, f64); 3] = [(0.0, 616.0), (632.0, 616.0), (1264.0, 616.0)];
    const GAP: f64 = 16.0;
    const VIEW: f64 = 1280.0;
    const MAX: f64 = 632.0;

    #[test]
    fn the_view_follows_the_fingers_at_niris_rate() {
        // 1200 units move the view one work-area width.
        let mut gesture = StripGesture::new(0.0, 1280, 1000, SwipeTuning::default());
        assert_eq!(gesture.update(300.0, 1010, 10_000.0), 320.0);
        assert_eq!(gesture.update(-150.0, 1020, 10_000.0), 160.0);
        // Begins where the view is drawn.
        let mut gesture = StripGesture::new(400.0, 1200, 0, SwipeTuning::default());
        assert_eq!(gesture.update(-100.0, 10, 10_000.0), 300.0);
    }

    #[test]
    fn sensitivity_scales_held_travel_and_the_release() {
        let release = |sensitivity| {
            let tuning = SwipeTuning {
                sensitivity,
                ..Default::default()
            };
            let mut gesture = StripGesture::new(0.0, 1280, 0, tuning);
            let held = gesture.update(120.0, 40, 10_000.0);
            (held, gesture.release(40, 10_000.0))
        };
        let (held, (current, projected, velocity)) = release(1.0);
        assert_eq!((held, current), (128.0, 128.0));
        assert_eq!(
            release(2.0),
            (256.0, (256.0, 2.0 * projected, 2.0 * velocity))
        );
    }

    #[test]
    fn friction_shortens_only_the_coast() {
        let release = |friction| {
            let tuning = SwipeTuning {
                friction,
                ..Default::default()
            };
            let mut gesture = StripGesture::new(0.0, 1280, 0, tuning);
            assert_eq!(gesture.update(120.0, 40, 10_000.0), 128.0);
            gesture.release(40, 10_000.0)
        };
        let (current, projected, velocity) = release(1.0);
        let (stiff_current, stiff_projected, stiff_velocity) = release(2.0);
        assert_eq!((stiff_current, stiff_velocity), (current, velocity));
        let (coast, stiff_coast) = (projected - current, stiff_projected - current);
        assert!(coast > 0.0);
        assert!((stiff_coast - coast / 2.0).abs() < 1e-9, "{stiff_coast}");
    }

    #[test]
    fn default_tuning_is_niris_gesture() {
        let mut gesture = StripGesture::new(40.0, 1366, 0, SwipeTuning::default());
        let mut tracker = SwipeTracker::default();
        tracker.push(0.0, 0);
        for (delta, time) in [(33.3, 7), (51.7, 19), (12.1, 31)] {
            gesture.update(delta, time, 10_000.0);
            tracker.push(delta, time);
        }
        tracker.push(0.0, 35);
        let norm = 1366.0 / VIEW_GESTURE_WORKING_AREA_MOVEMENT;
        assert_eq!(
            gesture.release(35, 10_000.0),
            (
                40.0 + tracker.pos() * norm,
                40.0 + tracker.projected_end_pos() * norm,
                tracker.velocity() * norm
            )
        );
    }

    #[test]
    fn travel_past_an_end_is_dropped_so_turning_back_moves_at_once() {
        let mut gesture = StripGesture::new(600.0, 1200, 0, SwipeTuning::default());
        assert_eq!(gesture.update(500.0, 10, MAX), MAX);
        // Back 10 units: 10px from the end, not from 1100.
        assert_eq!(gesture.update(-10.0, 20, MAX), MAX - 10.0);
        assert_eq!(gesture.update(-5000.0, 30, MAX), 0.0);
        assert_eq!(gesture.update(20.0, 40, MAX), 20.0);
    }

    #[test]
    fn velocity_reads_the_last_150ms_and_projects_niris_deceleration() {
        let mut tracker = SwipeTracker::default();
        tracker.push(0.0, 0);
        for step in 1..=10 {
            tracker.push(10.0, step * 10);
        }
        // 100 units over 100 ms.
        assert!((tracker.velocity() - 1000.0).abs() < 1e-9);
        // A sample 200 ms later drops all but itself and the last
        // within 150 ms of it.
        tracker.push(0.0, 300);
        assert_eq!(tracker.velocity(), 0.0);
        assert_eq!(tracker.pos(), 100.0);
        // An older event is ignored.
        tracker.push(50.0, 100);
        assert_eq!(tracker.pos(), 100.0);
        // pos - v / (1000 ln 0.997): about a third of a second's travel.
        let mut flick = SwipeTracker::default();
        flick.push(0.0, 0);
        flick.push(100.0, 50);
        let expected = 100.0 - 2000.0 / (1000.0 * 0.997f64.ln());
        assert!((flick.projected_end_pos() - expected).abs() < 1e-9);
        assert!((flick.projected_end_pos() - 765.7).abs() < 0.1);
    }

    #[test]
    fn a_held_release_settles_on_the_nearest_column_edge() {
        // Released still at 200: the left snap of column 1 (632) is 432
        // away, the start 200; the strip start wins.
        assert_eq!(
            snap(
                &COLUMNS,
                GAP,
                VIEW,
                MAX,
                200.0,
                200.0,
                crate::windows::CenterFocusedColumn::Never
            ),
            Some((0.0, 1))
        );
        // At 400 the end (632) is nearer: column 2 is focused.
        assert_eq!(
            snap(
                &COLUMNS,
                GAP,
                VIEW,
                MAX,
                400.0,
                400.0,
                crate::windows::CenterFocusedColumn::Never
            ),
            Some((MAX, 2))
        );
    }

    #[test]
    fn a_swipe_focuses_the_furthest_whole_column_toward_it() {
        // Moving right to the end: columns 1 and 2 are whole there.
        assert_eq!(
            snap(
                &COLUMNS,
                GAP,
                VIEW,
                MAX,
                300.0,
                500.0,
                crate::windows::CenterFocusedColumn::Never
            ),
            Some((MAX, 2))
        );
        // Moving left to the start: columns 0 and 1 are whole; 0 is the
        // furthest left.
        assert_eq!(
            snap(
                &COLUMNS,
                GAP,
                VIEW,
                MAX,
                300.0,
                100.0,
                crate::windows::CenterFocusedColumn::Never
            ),
            Some((0.0, 0))
        );
    }

    #[test]
    fn interior_snaps_align_either_column_edge_with_the_view() {
        // Five 400px columns: interior left snaps at each start and right
        // snaps where a column's right edge sits a gap from the view's.
        let columns: Vec<(f64, f64)> = (0..5).map(|i| (f64::from(i) * 416.0, 400.0)).collect();
        let max = 5.0 * 416.0 + 16.0 - VIEW;
        // The strip ends at 816, so column 2's left snap (832) is out and
        // the end stands for column 4.
        assert_eq!(max, 816.0);
        assert_eq!(
            snap(
                &columns,
                GAP,
                VIEW,
                max,
                700.0,
                820.0,
                crate::windows::CenterFocusedColumn::Never
            ),
            Some((max, 4))
        );
        // Moving left onto 416: column 1, nothing further left is whole.
        assert_eq!(
            snap(
                &columns,
                GAP,
                VIEW,
                max,
                700.0,
                420.0,
                crate::windows::CenterFocusedColumn::Never
            ),
            Some((416.0, 1))
        );
        // Right snap of column 3: 1248+400+32-1280 = 400.
        assert_eq!(
            snap(
                &columns,
                GAP,
                VIEW,
                max,
                300.0,
                398.0,
                crate::windows::CenterFocusedColumn::Never
            ),
            Some((400.0, 3))
        );
    }

    #[test]
    fn centering_modes_choose_their_niri_snap_points() {
        use crate::windows::CenterFocusedColumn::{Always, Never, OnOverflow};

        let columns = [(0.0, 400.0), (416.0, 400.0), (832.0, 400.0)];
        let max = 464.0;
        assert_eq!(
            snap(&columns, GAP, 800.0, max, 200.0, 300.0, Never),
            Some((416.0, 1))
        );
        assert_eq!(
            snap(&columns, GAP, 800.0, max, 200.0, 300.0, Always),
            Some((232.0, 1))
        );
        assert_eq!(
            snap(&columns, GAP, 800.0, max, 200.0, 300.0, OnOverflow),
            Some((416.0, 1)),
            "a column that fits keeps the edge snap points"
        );

        let overflowing = [(0.0, 900.0)];
        assert_eq!(
            snap(&overflowing, GAP, 800.0, 132.0, 60.0, 50.0, OnOverflow),
            Some((66.0, 0)),
            "an overflowing column centers only in on-overflow mode"
        );
        assert_eq!(
            snap(&overflowing, GAP, 800.0, 132.0, 60.0, 50.0, Never),
            Some((0.0, 0))
        );
    }

    #[test]
    fn centered_snap_keeps_its_column_when_multiple_columns_fit() {
        use crate::windows::CenterFocusedColumn::Always;

        let columns: Vec<(f64, f64)> = (0..10).map(|i| (f64::from(i) * 116.0, 100.0)).collect();
        let centered_offset = 4.0 * 116.0 + GAP + 50.0 - 800.0 / 2.0;

        assert_eq!(
            snap(
                &columns,
                GAP,
                800.0,
                376.0,
                centered_offset,
                centered_offset,
                Always
            ),
            Some((centered_offset, 4))
        );
    }

    #[test]
    fn edge_snap_focuses_the_column_it_aligned() {
        use crate::windows::CenterFocusedColumn::{Edge, Never};

        // Ten 100px columns, about six of them in view: `Never` walks on
        // to the furthest whole column, which is at neither edge.
        let columns: Vec<(f64, f64)> = (0..10).map(|i| (f64::from(i) * 116.0, 100.0)).collect();
        let settle =
            |current, projected, mode| snap(&columns, GAP, 800.0, 376.0, current, projected, mode);
        // Column 2's left edge, swiping right.
        assert_eq!(settle(200.0, 230.0, Edge), Some((232.0, 2)));
        assert_eq!(settle(200.0, 230.0, Never), Some((232.0, 7)));
        // Column 8's right edge (928 + 132 - 800), swiping left.
        assert_eq!(settle(300.0, 262.0, Edge), Some((260.0, 8)));
        assert_eq!(settle(300.0, 262.0, Never), Some((260.0, 3)));
        // The strip's ends belong to the first and last columns.
        assert_eq!(settle(50.0, 0.0, Edge), Some((0.0, 0)));
        assert_eq!(settle(300.0, 400.0, Edge), Some((376.0, 9)));

        // Both ends of a strip that fits are the same view: the swipe's
        // direction picks between them.
        let fits = [(0.0, 400.0), (416.0, 400.0)];
        assert_eq!(
            snap(&fits, GAP, VIEW, 0.0, 0.0, 300.0, Edge),
            Some((0.0, 1))
        );
        assert_eq!(
            snap(&fits, GAP, VIEW, 0.0, 0.0, -300.0, Edge),
            Some((0.0, 0))
        );
    }

    #[test]
    fn centered_snap_at_strip_start_keeps_its_column() {
        use crate::windows::CenterFocusedColumn::Always;

        let columns = [(0.0, 168.0), (184.0, 400.0), (600.0, 100.0), (716.0, 300.0)];

        assert_eq!(
            snap(&columns, GAP, 800.0, 248.0, 0.0, 0.0, Always),
            Some((0.0, 1))
        );
    }

    #[test]
    fn a_strip_that_fits_only_snaps_home() {
        let columns = [(0.0, 400.0), (416.0, 400.0)];
        assert_eq!(
            snap(
                &columns,
                GAP,
                VIEW,
                0.0,
                0.0,
                300.0,
                crate::windows::CenterFocusedColumn::Never
            ),
            Some((0.0, 1))
        );
        assert_eq!(
            snap(
                &columns,
                GAP,
                VIEW,
                0.0,
                0.0,
                -300.0,
                crate::windows::CenterFocusedColumn::Never
            ),
            Some((0.0, 0))
        );
        assert_eq!(
            snap(
                &[],
                GAP,
                VIEW,
                0.0,
                0.0,
                0.0,
                crate::windows::CenterFocusedColumn::Never
            ),
            None
        );
    }

    #[test]
    fn a_flick_carries_past_where_the_fingers_lifted() {
        // 120 units in 40 ms from offset 0 on a 1280px area: the view is
        // at 128 but the projection lands past the end.
        let mut gesture = StripGesture::new(0.0, 1280, 0, SwipeTuning::default());
        gesture.update(60.0, 20, MAX);
        let offset = gesture.update(60.0, 40, MAX);
        assert_eq!(offset, 128.0);
        let (current, projected, velocity) = gesture.release(40, MAX);
        assert_eq!(current, 128.0);
        assert!(projected > MAX, "{projected}");
        assert!((velocity - 3000.0 * 1280.0 / 1200.0).abs() < 1e-6);
        assert_eq!(
            snap(
                &COLUMNS,
                GAP,
                VIEW,
                MAX,
                current,
                projected,
                crate::windows::CenterFocusedColumn::Never
            ),
            Some((MAX, 2))
        );
    }
}
