//! What the user did in scroll mode, for the layout's tour (#2015): two
//! [`Snapshot`]s of the layout, a tick apart, tell which [`LayoutEvent`]s
//! lie between them. This only observes; it changes nothing.

use std::collections::{BTreeMap, BTreeSet};

use tuna_shell_control::features::layout_event::LayoutEvent;

/// A column's width, as far as the user chooses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Width {
    /// The preset width it has; `None` is the one it opened with.
    pub preset: Option<usize>,
    /// A width of its own, over the preset.
    pub fixed: Option<i32>,
    /// Full width, over both.
    pub full: bool,
    /// Its window has yet to choose the width it opens with.
    pub awaits_client: bool,
    /// How often the user gave the column a width of its own. Shrinking
    /// from full width to the width kept underneath looks the same as
    /// toggling full width off, but for this, and a width the user sets
    /// looks the same as one its window chooses.
    pub own_sets: u64,
}

/// A strip column and its windows, top to bottom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub id: u64,
    pub windows: Vec<u64>,
    pub width: Width,
}

/// Where a [`Snapshot`] keeps the columns shown on every workspace, those
/// of secondary outputs under `workspaces-only-on-primary`. No
/// [`WorkspaceKeys`] key is 0.
pub const EVERY_WORKSPACE: u64 = 0;

/// Scroll mode's layout at one moment. Workspaces go by their
/// [`WorkspaceKeys`] key.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Snapshot {
    pub active: u64,
    /// The fixed number of workspaces, if it is fixed.
    pub fixed_workspaces: Option<u32>,
    /// Each workspace's columns, left to right, and under
    /// [`EVERY_WORKSPACE`] those shown on all of them.
    pub workspaces: BTreeMap<u64, Vec<Column>>,
    /// Every window, with the ones no column shows: dialogs, minimized
    /// windows and those on all workspaces.
    pub windows: BTreeSet<u64>,
    /// How often a rule or a restored session, not the user, moved each
    /// window to another workspace or output.
    pub sent_moves: BTreeMap<u64, u64>,
    /// The windows still opening, whose `window-rules` or client may yet
    /// make their column full width.
    pub opening: BTreeSet<u64>,
    /// The focused window, or the one its dialog belongs to.
    pub focused: Option<u64>,
    /// Where the active workspace's view is going.
    pub offset: f64,
    /// Changes whenever the user slides the view.
    pub slides: u64,
    /// A swipe, a drift key or a pointer at the edge holds the view.
    pub sliding: bool,
    /// A window is being dragged or resized in the strip.
    pub grabbed: bool,
    pub overview: bool,
}

impl Snapshot {
    /// Each column window's workspace and column index.
    fn places(&self) -> BTreeMap<u64, (u64, usize)> {
        let mut places = BTreeMap::new();
        for (workspace, columns) in &self.workspaces {
            for (index, column) in columns.iter().enumerate() {
                for window in &column.windows {
                    places.insert(*window, (*workspace, index));
                }
            }
        }
        places
    }

    /// The columns in sight that hold the focused window: the active
    /// workspace's, or else those shown on every workspace.
    fn columns(&self) -> &[Column] {
        let place = self
            .focused_column()
            .map_or(self.active, |(place, _)| place);
        self.workspaces.get(&place).map_or(&[], Vec::as_slice)
    }

    /// Where the focused column in sight is, and its index there.
    fn focused_column(&self) -> Option<(u64, usize)> {
        let focused = self.focused?;
        [self.active, EVERY_WORKSPACE]
            .into_iter()
            .find_map(|place| {
                let columns = self.workspaces.get(&place)?;
                let index = columns
                    .iter()
                    .position(|column| column.windows.contains(&focused))?;
                Some((place, index))
            })
    }
}

/// The windows the user moved to another workspace between `before` and
/// `after`: those `WindowMovedToWorkspace` is about.
fn moved_windows(before: &Snapshot, after: &Snapshot) -> Vec<u64> {
    // Another number of workspaces moves windows by itself.
    if before.fixed_workspaces != after.fixed_workspaces {
        return Vec::new();
    }
    let (was, is) = (before.places(), after.places());
    is.into_iter()
        .filter(|(window, (now, _))| {
            was.get(window).is_some_and(|&(then, _)| {
                // To or from another output is no move to another workspace.
                then != *now && then != EVERY_WORKSPACE && *now != EVERY_WORKSPACE
            })
        })
        .map(|(window, _)| window)
        .filter(|window| before.sent_moves.get(window) == after.sent_moves.get(window))
        .collect()
}

/// What the user did between `before` and `after`; `None` is after scroll
/// mode was left. Each kind of event is there at most once.
pub fn between(before: &Snapshot, after: Option<&Snapshot>) -> Vec<LayoutEvent> {
    let Some(after) = after else {
        return vec![LayoutEvent::LayoutLeft];
    };
    let mut events = Vec::new();
    // Another number of workspaces moves windows, and the view, by itself.
    if before.fixed_workspaces != after.fixed_workspaces {
        return events;
    }
    let (was, is) = (before.places(), after.places());
    if is.keys().any(|window| !before.windows.contains(window)) {
        events.push(LayoutEvent::WindowOpened);
    }

    // The windows in a column both times that stayed on their workspace.
    // One a rule sent to another output, on the same workspace, changed
    // the columns by itself.
    let stayed: Vec<u64> = is
        .keys()
        .copied()
        .filter(|window| was.get(window).is_some_and(|at| at.0 == is[window].0))
        .filter(|window| before.sent_moves.get(window) == after.sent_moves.get(window))
        .collect();
    let moved = moved_windows(before, after);
    if !moved.is_empty() {
        events.push(LayoutEvent::WindowMovedToWorkspace);
    }
    let followed = moved.iter().any(|window| is[window].0 == after.active);
    if before.active != after.active && !followed {
        events.push(LayoutEvent::WorkspaceSwitched);
    }

    // The columns of the windows that stayed. One a window opened in,
    // closed in or left for another workspace is the same column.
    let stayed: BTreeSet<u64> = stayed.into_iter().collect();
    let kept = |snapshot: &Snapshot| -> BTreeMap<u64, Vec<BTreeSet<u64>>> {
        let keep = |column: &Column| -> BTreeSet<u64> {
            let windows = column.windows.iter().copied();
            windows.filter(|window| stayed.contains(window)).collect()
        };
        snapshot
            .workspaces
            .iter()
            .map(|(workspace, columns)| {
                let columns = columns.iter().map(keep);
                let columns = columns.filter(|column| !column.is_empty()).collect();
                (*workspace, columns)
            })
            .collect()
    };
    let (kept_before, kept_after) = (kept(before), kept(after));
    let none = Vec::new();
    let mut joined = false;
    let mut left = false;
    let mut reordered = false;
    for (workspace, new) in &kept_after {
        let old = kept_before.get(workspace).unwrap_or(&none);
        // Some two windows share a column in `a` and do not in `b`.
        let parted = |a: &[BTreeSet<u64>], b: &[BTreeSet<u64>]| {
            a.iter()
                .any(|column| !b.iter().any(|other| column.is_subset(other)))
        };
        joined |= parted(new, old);
        left |= parted(old, new);
        // A column that lost or gained a window did not move by that.
        let order: Vec<_> = old.iter().filter(|column| new.contains(column)).collect();
        reordered |= !order
            .into_iter()
            .eq(new.iter().filter(|column| old.contains(column)));
    }
    if reordered {
        events.push(LayoutEvent::ColumnMoved);
    }
    if joined {
        events.push(LayoutEvent::WindowJoinedColumn);
    }
    if left {
        events.push(LayoutEvent::WindowLeftColumn);
    }

    let widths: BTreeMap<u64, (Width, bool)> = before
        .workspaces
        .values()
        .flatten()
        .map(|column| {
            let opening = column.windows.iter().any(|id| before.opening.contains(id));
            (column.id, (column.width, opening))
        })
        .collect();
    let mut cycled = false;
    let mut adjusted = false;
    for column in after.workspaces.values().flatten() {
        let new = column.width;
        let Some(&(old, opening)) = widths.get(&column.id) else {
            continue;
        };
        // A window can also open into a column that was there before it.
        let opening = opening
            || column
                .windows
                .iter()
                .any(|id| before.opening.contains(id) || !before.windows.contains(id));
        let set = new.own_sets != old.own_sets;
        // Its window, not the user, chose the width of its own.
        let chosen = old.awaits_client && !new.awaits_client && !set;
        let lost_own = old.fixed.is_some() && new.fixed.is_none();
        if opening {
            // Full width may be from a rule or the client, but only the
            // user sets a width or picks a preset.
            if set {
                adjusted = true;
            } else if new.preset != old.preset || lost_own {
                cycled = true;
            }
        } else if new.fixed.is_some()
            && !new.full
            && !chosen
            && (new.fixed != old.fixed || (old.full && set))
        {
            adjusted = true;
        } else if (new.preset, new.full) != (old.preset, old.full) || lost_own {
            cycled = true;
        }
    }
    if cycled {
        events.push(LayoutEvent::ColumnWidthCycled);
    }
    if adjusted {
        events.push(LayoutEvent::ColumnWidthAdjusted);
    }

    // Focus that follows a window, a column or the workspace is no step of
    // its own, nor is a view that follows any of them. A window can take
    // the focus along from another workspace too.
    if before.active == after.active && before.windows == after.windows && was == is {
        let (old, new) = (before.focused_column(), after.focused_column());
        if old.is_some() && new.is_some() && old != new {
            events.push(LayoutEvent::ColumnFocused);
        } else if before.focused == after.focused
            && before.columns() == after.columns()
            && before.offset != after.offset
            && before.slides != after.slides
        {
            events.push(LayoutEvent::ViewMoved);
        }
    }
    if after.overview && !before.overview {
        events.push(LayoutEvent::OverviewOpened);
    }
    events
}

/// Turns the layout at each tick into the events since the last one.
#[derive(Debug, Default)]
pub struct LayoutEvents {
    /// What the next snapshot is compared with.
    last: Option<Snapshot>,
    /// This slide of the view was reported.
    slide_told: bool,
    /// The screen's edge sliding the view under a held window was reported.
    drag_told: bool,
    /// The windows the last snapshot found moved, until taken.
    moved: Vec<u64>,
}

impl LayoutEvents {
    /// The events since the last snapshot; `now` is `None` outside scroll
    /// mode. The first snapshot has none.
    pub fn observe(&mut self, now: Option<Snapshot>) -> Vec<LayoutEvent> {
        self.moved.clear();
        let Some(last) = self.last.as_ref() else {
            self.last = now;
            return Vec::new();
        };
        let mut now = now;
        if let Some(now) = now.as_mut() {
            // A drag or resize counts once it is committed. The view the
            // screen's edge slides under a held window is the exception:
            // the drop may put it back or move the window with it.
            if now.grabbed {
                let slid = now.sliding
                    && now.slides != last.slides
                    && now.active == last.active
                    && !self.drag_told;
                self.drag_told |= slid;
                return slid.then_some(LayoutEvent::ViewMoved).into_iter().collect();
            }
            // Focus that went to the shell or nowhere comes back to its
            // column without the user having focused another.
            if now.focused_column().is_none() && now.active == last.active {
                let place = now.places();
                now.focused = last.focused.filter(|window| place.contains_key(window));
            }
        }
        let mut events = between(last, now.as_ref());
        if let Some(now) = now.as_ref() {
            self.moved = moved_windows(last, now);
        }
        // A swipe or a held key slides the view tick after tick, and it
        // still settles after they let go.
        if !last.sliding {
            self.slide_told = false;
        }
        if std::mem::take(&mut self.drag_told) {
            events.retain(|event| *event != LayoutEvent::ViewMoved);
        }
        if events.contains(&LayoutEvent::ViewMoved) {
            if self.slide_told {
                events.retain(|event| *event != LayoutEvent::ViewMoved);
            }
            self.slide_told = true;
        }
        self.last = now;
        events
    }

    /// The windows the last [`Self::observe`] reported moved to another
    /// workspace (`WindowMovedToWorkspace`), once.
    pub fn take_moved(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.moved)
    }

    /// Forget the last snapshot: what changes before the next one is not
    /// reported.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// A number for each workspace that stays the same when dynamic workspaces
/// or a workspace move renumber them.
#[derive(Debug, Default)]
pub struct WorkspaceKeys {
    keys: BTreeMap<u32, u64>,
    next: u64,
}

impl WorkspaceKeys {
    /// `workspace`'s key.
    pub fn key(&mut self, workspace: u32) -> u64 {
        *self.keys.entry(workspace).or_insert_with(|| {
            self.next += 1;
            self.next
        })
    }

    /// Workspaces were renumbered as `(old, new)` says; one it leaves out
    /// is gone.
    pub fn remap(&mut self, indices: &[(u32, u32)]) {
        let old = std::mem::take(&mut self.keys);
        self.keys = indices
            .iter()
            .filter_map(|(from, to)| Some((*to, *old.get(from)?)))
            .collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use LayoutEvent as E;

    /// Workspaces 1, 2, ... with their columns' windows, the first one
    /// active. A column's id is ten times its first window.
    fn layout(workspaces: &[&[&[u64]]], focused: u64) -> Snapshot {
        let column = |windows: &&[u64]| Column {
            id: windows[0] * 10,
            windows: windows.to_vec(),
            width: Width::default(),
        };
        let workspaces: BTreeMap<_, Vec<Column>> = (1..)
            .zip(workspaces)
            .map(|(key, columns)| (key, columns.iter().map(column).collect()))
            .collect();
        let windows = workspaces.values().flatten();
        Snapshot {
            active: 1,
            windows: windows.flat_map(|c| c.windows.clone()).collect(),
            workspaces,
            focused: Some(focused),
            ..Snapshot::default()
        }
    }

    fn with(mut snapshot: Snapshot, change: impl FnOnce(&mut Snapshot)) -> Snapshot {
        change(&mut snapshot);
        snapshot
    }

    fn slid(snapshot: &Snapshot, offset: f64) -> Snapshot {
        with(snapshot.clone(), |s| {
            s.offset = offset;
            s.slides += 1;
        })
    }

    fn widened(snapshot: &Snapshot, width: Width) -> Snapshot {
        with(snapshot.clone(), |s| {
            s.workspaces.get_mut(&1).unwrap()[0].width = width;
        })
    }

    #[track_caller]
    fn check(before: &Snapshot, after: &Snapshot, events: &[E]) {
        assert_eq!(between(before, Some(after)), events);
    }

    #[test]
    fn nothing_changed_is_no_event() {
        let rest = layout(&[&[&[1, 2], &[3]], &[&[4]]], 1);
        check(&rest, &rest, &[]);
    }

    #[test]
    fn opening_a_window_is_only_that() {
        let before = layout(&[&[&[1], &[2]]], 1);
        // A new column takes focus and the view with it.
        let after = with(layout(&[&[&[1], &[3], &[2]]], 3), |s| s.offset = 500.0);
        check(&before, &after, &[E::WindowOpened]);
        // `open-window-position` can put it in the focused column.
        let into = layout(&[&[&[1, 3], &[2]]], 3);
        check(&before, &into, &[E::WindowOpened]);
        let above = layout(&[&[&[3, 1], &[2]]], 3);
        check(&before, &above, &[E::WindowOpened]);
    }

    #[test]
    fn a_dialog_that_becomes_a_column_was_open_before() {
        let before = with(layout(&[&[&[1]]], 1), |s| {
            s.windows.insert(2);
        });
        check(&before, &layout(&[&[&[1], &[2]]], 1), &[]);
        check(&layout(&[&[&[1], &[2]]], 1), &before, &[]);
    }

    #[test]
    fn closing_windows_is_no_event() {
        let before = layout(&[&[&[1, 2], &[3], &[4]]], 3);
        // The focused one, whose neighbour takes over; one of two in a
        // column; and the last.
        let after = with(layout(&[&[&[1, 2], &[4]]], 4), |s| s.offset = 9.0);
        check(&before, &after, &[]);
        let survivor = with(layout(&[&[&[2], &[3], &[4]]], 3), |s| {
            s.workspaces.get_mut(&1).unwrap()[0].id = 10;
        });
        check(&before, &survivor, &[]);
        check(&layout(&[&[&[1]]], 1), &layout(&[&[]], 1), &[]);
    }

    #[test]
    fn focus_counts_when_another_column_has_it() {
        let before = layout(&[&[&[1, 2], &[3]]], 1);
        let after = with(layout(&[&[&[1, 2], &[3]]], 3), |s| s.offset = 9.0);
        check(&before, &after, &[E::ColumnFocused]);
        // Not up or down inside a column.
        check(&before, &layout(&[&[&[1, 2], &[3]]], 2), &[]);
    }

    #[test]
    fn a_column_moves_past_another() {
        let before = layout(&[&[&[1, 2], &[3], &[4]]], 1);
        let after = with(layout(&[&[&[3], &[1, 2], &[4]]], 1), |s| s.offset = 9.0);
        check(&before, &after, &[E::ColumnMoved]);
        // Not a window past another in its column.
        check(&before, &layout(&[&[&[2, 1], &[3], &[4]]], 1), &[]);
    }

    #[test]
    fn a_window_joins_and_leaves_a_column() {
        let apart = layout(&[&[&[1], &[2], &[3]]], 1);
        let together = layout(&[&[&[1, 2], &[3]]], 1);
        check(&apart, &together, &[E::WindowJoinedColumn]);
        check(&together, &apart, &[E::WindowLeftColumn]);
        // From one column straight into another.
        let other = layout(&[&[&[1], &[3, 2]]], 2);
        check(
            &together,
            &other,
            &[E::WindowJoinedColumn, E::WindowLeftColumn],
        );
    }

    #[test]
    fn a_preset_and_full_width_cycle_and_a_width_of_its_own_adjusts() {
        let opened = layout(&[&[&[1], &[2]]], 1);
        let preset = Width {
            preset: Some(2),
            ..Width::default()
        };
        let own = |fixed| Width {
            fixed: Some(fixed),
            ..Width::default()
        };
        let full = |width| Width {
            full: true,
            ..width
        };
        let dragged = Width {
            fixed: Some(300),
            ..preset
        };
        let set_again = |width: Width| Width {
            own_sets: width.own_sets + 1,
            ..width
        };
        for (from, to, event) in [
            (Width::default(), preset, E::ColumnWidthCycled),
            (own(300), preset, E::ColumnWidthCycled),
            (preset, full(preset), E::ColumnWidthCycled),
            (full(preset), preset, E::ColumnWidthCycled),
            // Full width comes off the width it had.
            (own(300), full(own(300)), E::ColumnWidthCycled),
            (full(own(300)), own(300), E::ColumnWidthCycled),
            (preset, own(300), E::ColumnWidthAdjusted),
            (own(300), own(400), E::ColumnWidthAdjusted),
            (full(preset), own(300), E::ColumnWidthAdjusted),
            // An edge drag keeps the preset, which the next cycle can pick
            // again.
            (dragged, preset, E::ColumnWidthCycled),
            // Shrunk from full width to the width underneath.
            (full(own(300)), set_again(own(300)), E::ColumnWidthAdjusted),
        ] {
            // The view keeps the focused column in sight.
            let after = with(widened(&opened, to), |s| s.offset = 9.0);
            check(&widened(&opened, from), &after, &[event]);
        }
        // Set to the width it already had: nothing changed.
        check(
            &widened(&opened, own(300)),
            &widened(&opened, set_again(own(300))),
            &[],
        );
    }

    #[test]
    fn a_width_the_window_chooses_is_no_event() {
        let opened = layout(&[&[&[1]]], 1);
        let asked = Width {
            awaits_client: true,
            ..Width::default()
        };
        let chosen = Width {
            fixed: Some(500),
            ..Width::default()
        };
        check(&widened(&opened, asked), &widened(&opened, chosen), &[]);
        // Set by the user before it chose, also from full width.
        let set = Width {
            own_sets: 1,
            ..chosen
        };
        let full = Width {
            full: true,
            ..asked
        };
        for from in [asked, full] {
            let events = &[E::ColumnWidthAdjusted];
            check(&widened(&opened, from), &widened(&opened, set), events);
        }
        // Full width toggled off, and its window chose at once.
        let events = &[E::ColumnWidthCycled];
        check(&widened(&opened, full), &widened(&opened, chosen), events);
    }

    #[test]
    fn full_width_given_while_a_window_opens_is_no_event() {
        let opened = layout(&[&[&[1]]], 1);
        let opening = with(opened.clone(), |s| {
            s.opening.insert(1);
        });
        let full = Width {
            full: true,
            ..Width::default()
        };
        check(&opening, &widened(&opened, full), &[]);
        check(&opened, &widened(&opened, full), &[E::ColumnWidthCycled]);
        // No rule sets these: the user did.
        let own = Width {
            fixed: Some(300),
            own_sets: 1,
            ..Width::default()
        };
        let preset = Width {
            preset: Some(2),
            ..Width::default()
        };
        check(&opening, &widened(&opened, own), &[E::ColumnWidthAdjusted]);
        check(&opening, &widened(&opened, preset), &[E::ColumnWidthCycled]);
        // Even if the rule made the column full width in the same tick.
        let ruled = Width { full: true, ..own };
        check(
            &opening,
            &widened(&opened, ruled),
            &[E::ColumnWidthAdjusted],
        );
    }

    #[test]
    fn full_width_an_opening_window_brings_to_a_column_is_no_event() {
        let before = layout(&[&[&[1], &[2]]], 1);
        let full = Width {
            full: true,
            ..Width::default()
        };
        // It opens in the column, above or below.
        for column in [&[1, 3][..], &[3, 1]] {
            let into = with(layout(&[&[column, &[2]]], 3), |s| {
                s.workspaces.get_mut(&1).unwrap()[0].id = 10;
            });
            check(&before, &widened(&into, full), &[E::WindowOpened]);
            // It was open already: floating, until its rule let it go.
            let floating = with(before.clone(), |s| {
                s.windows.insert(3);
            });
            let opening = with(floating.clone(), |s| {
                s.opening.insert(3);
            });
            check(&opening, &widened(&into, full), &[]);
            // Once it has opened, full width is the user's again.
            let events = &[E::ColumnWidthCycled];
            check(&floating, &widened(&into, full), events);
            // So is a width the user sets as it opens.
            let own = Width {
                fixed: Some(300),
                own_sets: 1,
                ..Width::default()
            };
            let events = &[E::WindowOpened, E::ColumnWidthAdjusted];
            check(&before, &widened(&into, own), events);
        }
    }

    #[test]
    fn only_the_user_sliding_the_view_moves_it() {
        let before = layout(&[&[&[1], &[2]]], 1);
        check(&before, &slid(&before, 80.0), &[E::ViewMoved]);
        // A setting, or a click on the focused column, scrolled it.
        check(&before, &with(before.clone(), |s| s.offset = 80.0), &[]);
        // It slid while something else happened.
        let focused = layout(&[&[&[1], &[2]]], 2);
        check(&before, &slid(&focused, 80.0), &[E::ColumnFocused]);
        let moved = layout(&[&[&[2], &[1]]], 1);
        check(&before, &slid(&moved, 80.0), &[E::ColumnMoved]);
        let full = Width {
            full: true,
            ..Width::default()
        };
        let wide = widened(&before, full);
        check(&before, &slid(&wide, 80.0), &[E::ColumnWidthCycled]);
        // At the strip's end it stays.
        check(&before, &with(before.clone(), |s| s.slides += 1), &[]);
    }

    #[test]
    fn switching_workspaces_is_only_that() {
        let before = layout(&[&[&[1]], &[&[2]], &[]], 1);
        let to = |key, focused| {
            with(before.clone(), |s| {
                s.active = key;
                s.focused = focused;
                s.offset = 9.0;
            })
        };
        check(&before, &to(2, Some(2)), &[E::WorkspaceSwitched]);
        check(&before, &to(3, None), &[E::WorkspaceSwitched]);
    }

    #[test]
    fn moving_to_another_workspace_is_only_that() {
        let before = layout(&[&[&[1, 2], &[3]], &[&[4], &[5]]], 1);
        let follow = |snapshot| with(snapshot, |s| s.active = 2);
        let event = &[E::WindowMovedToWorkspace];
        // A window out of its column, a whole column, the view following
        // or not, and into the middle of the other strip.
        check(
            &before,
            &layout(&[&[&[2], &[3]], &[&[4], &[5], &[1]]], 2),
            event,
        );
        let column = layout(&[&[&[3]], &[&[4], &[1, 2], &[5]]], 1);
        check(&before, &column, event);
        check(&before, &follow(column), event);
        // One dropped on a new workspace in the overview, from another one,
        // has the active workspace focus its topmost window.
        let made = with(layout(&[&[&[1, 2], &[3]], &[&[5]], &[&[4]]], 3), |s| {
            s.offset = 9.0
        });
        check(&before, &made, event);
        // The user went elsewhere as well.
        let elsewhere = with(layout(&[&[&[1, 2], &[3], &[4]], &[&[5]]], 5), |s| {
            s.active = 2
        });
        check(
            &before,
            &elsewhere,
            &[E::WindowMovedToWorkspace, E::WorkspaceSwitched],
        );
    }

    #[test]
    fn windows_moved_by_a_rule_or_a_setting_are_no_event() {
        let before = layout(&[&[&[1], &[2]], &[&[3]]], 1);
        let after = layout(&[&[&[1]], &[&[3], &[2]]], 1);
        let sent = |snapshot: &Snapshot, moves| {
            with(snapshot.clone(), |s| {
                s.sent_moves.insert(2, moves);
            })
        };
        check(&sent(&before, 0), &sent(&after, 1), &[]);
        // Another rule can move it on, and so can the user.
        check(&sent(&before, 1), &sent(&after, 2), &[]);
        let moved = &[E::WindowMovedToWorkspace];
        check(&sent(&before, 1), &sent(&after, 1), moved);
        // Going to the workspace the user went to at once is still a switch.
        let there = with(sent(&after, 1), |s| s.active = 2);
        check(&sent(&before, 0), &there, &[E::WorkspaceSwitched]);
        let fewer = with(after, |s| {
            s.active = 2;
            s.fixed_workspaces = Some(2);
        });
        check(&before, &fewer, &[]);
    }

    #[test]
    fn a_window_a_rule_sent_to_another_output_is_no_event() {
        // Out of a shared column, and into another strip's order.
        let before = layout(&[&[&[1, 2], &[3]]], 1);
        let after = layout(&[&[&[1], &[3], &[2]]], 1);
        let sent = |snapshot: &Snapshot, moves| {
            with(snapshot.clone(), |s| {
                s.sent_moves.insert(2, moves);
            })
        };
        check(&sent(&before, 0), &sent(&after, 1), &[]);
        check(&sent(&before, 1), &sent(&after, 1), &[E::WindowLeftColumn]);
    }

    #[test]
    fn opening_the_overview_counts_and_closing_it_does_not() {
        let closed = layout(&[&[&[1]]], 1);
        let open = with(closed.clone(), |s| s.overview = true);
        check(&closed, &open, &[E::OverviewOpened]);
        check(&open, &closed, &[]);
    }

    #[test]
    fn leaving_scroll_mode_is_reported_once_and_entering_never() {
        let mut events = LayoutEvents::default();
        let strip = layout(&[&[&[1], &[2]]], 1);
        assert_eq!(events.observe(None), []);
        assert_eq!(events.observe(Some(strip.clone())), []);
        // Even in the middle of a drag, which leaving ends.
        let drag = with(strip.clone(), |s| s.grabbed = true);
        assert_eq!(events.observe(Some(drag)), []);
        assert_eq!(events.observe(None), [E::LayoutLeft]);
        assert_eq!(events.observe(None), []);
        // Other windows by the time it is on again.
        assert_eq!(events.observe(Some(layout(&[&[&[3]]], 3))), []);
    }

    #[test]
    fn what_changes_behind_the_lock_is_not_reported() {
        let mut events = LayoutEvents::default();
        events.observe(Some(layout(&[&[&[1], &[2]]], 1)));
        events.reset();
        let unlocked = layout(&[&[&[2], &[1], &[3]]], 3);
        assert_eq!(events.observe(Some(unlocked)), []);
        let focused = layout(&[&[&[2], &[1], &[3]]], 1);
        assert_eq!(events.observe(Some(focused)), [E::ColumnFocused]);
        // Nor is scroll mode having ended there.
        events.reset();
        assert_eq!(events.observe(None), []);
    }

    #[test]
    fn a_drag_or_resize_is_reported_once_when_it_ends() {
        let grabbed = |snapshot: &Snapshot| with(snapshot.clone(), |s| s.grabbed = true);
        let rest = layout(&[&[&[1], &[2]]], 1);
        let own = |fixed| {
            let fixed = Some(fixed);
            widened(
                &rest,
                Width {
                    fixed,
                    ..Width::default()
                },
            )
        };
        let mut events = LayoutEvents::default();
        events.observe(Some(rest.clone()));
        for width in [310, 320, 330] {
            assert_eq!(events.observe(Some(grabbed(&own(width)))), []);
        }
        assert_eq!(events.observe(Some(own(330))), [E::ColumnWidthAdjusted]);
        // Escape puts everything back.
        assert_eq!(events.observe(Some(grabbed(&own(400)))), []);
        assert_eq!(events.observe(Some(own(330))), []);
        // The screen's edge slides the view under a held window: said once,
        // at once, and not again for a view the drop leaves there.
        let edge = |offset| with(slid(&own(330), offset), |s| s.sliding = true);
        assert_eq!(events.observe(Some(grabbed(&edge(50.0)))), [E::ViewMoved]);
        assert_eq!(events.observe(Some(grabbed(&edge(60.0)))), []);
        let dropped = with(edge(60.0), |s| s.sliding = false);
        assert_eq!(events.observe(Some(dropped.clone())), []);
        // The next drag to the edge counts again, though its drop moves the
        // column and restores nothing of the view.
        let again = with(slid(&dropped, 90.0), |s| s.sliding = true);
        assert_eq!(events.observe(Some(grabbed(&again))), [E::ViewMoved]);
        let moved = with(again, |s| {
            s.workspaces.get_mut(&1).unwrap().reverse();
            s.sliding = false;
        });
        assert_eq!(events.observe(Some(moved)), [E::ColumnMoved]);
    }

    #[test]
    fn one_swipe_or_held_key_moves_the_view_once() {
        let rest = layout(&[&[&[1], &[2]]], 1);
        let held = |offset| with(slid(&rest, offset), |s| s.sliding = true);
        let step = |mut s: Snapshot, slides| {
            s.slides = slides;
            Some(s)
        };
        let mut events = LayoutEvents::default();
        events.observe(Some(rest.clone()));
        assert_eq!(events.observe(step(held(10.0), 1)), [E::ViewMoved]);
        assert_eq!(events.observe(step(held(20.0), 2)), []);
        // Let go, it settles, here on the next column.
        let settled = with(slid(&layout(&[&[&[1], &[2]]], 2), 30.0), |s| s.slides = 2);
        assert_eq!(events.observe(Some(settled.clone())), [E::ColumnFocused]);
        // The next one counts again.
        let again = with(settled, |s| {
            s.offset = 40.0;
            s.slides = 3;
            s.sliding = true;
        });
        assert_eq!(events.observe(Some(again)), [E::ViewMoved]);
    }

    #[test]
    fn focus_that_comes_back_from_the_shell_is_no_event() {
        let one = layout(&[&[&[1], &[2]]], 1);
        let none = with(one.clone(), |s| s.focused = None);
        let mut events = LayoutEvents::default();
        events.observe(Some(one.clone()));
        assert_eq!(events.observe(Some(none.clone())), []);
        assert_eq!(events.observe(Some(one)), []);
        assert_eq!(events.observe(Some(none.clone())), []);
        // On another column it is one.
        let two = with(none, |s| s.focused = Some(2));
        assert_eq!(events.observe(Some(two)), [E::ColumnFocused]);
        // The focused window closed first: the next one is not chosen.
        let mut events = LayoutEvents::default();
        events.observe(Some(layout(&[&[&[1], &[2], &[3]]], 1)));
        let closed = with(layout(&[&[&[2], &[3]]], 2), |s| s.focused = None);
        assert_eq!(events.observe(Some(closed)), []);
        assert_eq!(events.observe(Some(layout(&[&[&[2], &[3]]], 3))), []);
    }

    /// A moved window's id is there exactly when `WindowMovedToWorkspace` is.
    #[test]
    fn moved_windows_are_taken_once_with_their_event() {
        let before = layout(&[&[&[1], &[2]], &[&[3]]], 1);
        let after = layout(&[&[&[1]], &[&[3], &[2]]], 1);
        let mut events = LayoutEvents::default();
        events.observe(Some(before.clone()));
        let grabbed = with(after.clone(), |s| s.grabbed = true);
        assert_eq!(events.observe(Some(grabbed)), []);
        assert_eq!(events.take_moved(), [0; 0]);
        assert!(events
            .observe(Some(after.clone()))
            .contains(&E::WindowMovedToWorkspace));
        assert_eq!(events.take_moved(), [2]);
        assert_eq!(events.take_moved(), [0; 0]);
        // Not taken in time, it is not sent later.
        events.observe(Some(before.clone()));
        events.observe(Some(before.clone()));
        assert_eq!(events.take_moved(), [0; 0]);
        // Behind the lock screen nothing moves.
        events.reset();
        events.observe(Some(after.clone()));
        assert_eq!(events.take_moved(), [0; 0]);
        // Nor when a rule sent it there.
        let sent = with(before, |s| {
            s.sent_moves.insert(2, 1);
        });
        events.observe(Some(sent));
        assert_eq!(events.take_moved(), [0; 0]);
    }

    #[test]
    fn a_workspace_keeps_its_key_when_renumbered() {
        let mut keys = WorkspaceKeys::default();
        let [a, b, c] = [0, 1, 2].map(|workspace| keys.key(workspace));
        assert_eq!(keys.key(1), b);
        // The middle one went away.
        keys.remap(&[(0, 0), (2, 1)]);
        assert_eq!((keys.key(0), keys.key(1)), (a, c));
        assert!(![a, b, c].contains(&keys.key(2)), "a new one");
    }
}
