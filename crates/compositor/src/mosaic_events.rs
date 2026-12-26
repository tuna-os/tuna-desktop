//! What the user did in Mosaic mode, for the layout's tour (#2015): two
//! [`Snapshot`]s of the arrangement, a tick apart, tell which
//! [`MosaicEvent`]s lie between them. This only observes; it changes nothing.

use std::collections::{BTreeMap, BTreeSet};

use tuna_shell_control::features::mosaic_event::MosaicEvent;

/// Mosaic's arrangement at one moment.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Snapshot {
    /// Every window, in the arrangement or not.
    pub windows: BTreeSet<u64>,
    /// The windows still opening, which may yet join the arrangement.
    pub opening: BTreeSet<u64>,
    /// The windows that take part in the arrangement of their workspace,
    /// tiled or overflowing: no dialog, floated or minimized one.
    pub arranged: BTreeSet<u64>,
    /// The active workspace's tiled windows, as last laid out.
    pub tiled: BTreeSet<u64>,
    /// The active workspace's windows that did not fit, as last laid out.
    pub overflowed: BTreeSet<u64>,
    /// The active workspace.
    pub workspace: u32,
    /// The arranged windows that are on all workspaces.
    pub everywhere: BTreeSet<u64>,
    /// How often the user let go of a dragged window or swapped two by key.
    pub drops: u64,
    /// A window is being moved or resized: the layout waits for it.
    pub grabbed: bool,
}

/// What the layout last made of a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fit {
    /// It just joined and has not been laid out.
    New,
    Tiled,
    Overflowed,
}

/// Turns the arrangement at each tick into the events since the last one.
#[derive(Debug, Default)]
pub struct MosaicEvents {
    /// What the next snapshot is compared with.
    last: Option<Snapshot>,
    /// Each window's fit, kept while its workspace is out of view or the
    /// window is out of the arrangement, so it is not told twice.
    fits: BTreeMap<u64, Fit>,
    /// The windows there when Mosaic was turned on. One first opened in
    /// Scrolling has yet to be placed, but it did not open now.
    before: BTreeSet<u64>,
}

impl MosaicEvents {
    /// The events since the last snapshot; `now` is `None` outside Mosaic.
    /// The first snapshot has none, and what changes while `locked` is not
    /// reported, then or later. Each kind of event is there at most once.
    pub fn observe(&mut self, locked: bool, now: Option<Snapshot>) -> Vec<MosaicEvent> {
        if locked {
            *self = Self::default();
            return Vec::new();
        }
        let Some(now) = now else {
            let left = self.last.is_some();
            *self = Self::default();
            return left
                .then_some(MosaicEvent::LayoutLeft)
                .into_iter()
                .collect();
        };
        let Some(last) = self.last.as_ref() else {
            let tiled = now.tiled.iter().map(|id| (*id, Fit::Tiled));
            let overflowed = now.overflowed.iter().map(|id| (*id, Fit::Overflowed));
            self.fits = tiled.chain(overflowed).collect();
            self.before.clone_from(&now.windows);
            self.last = Some(now);
            return Vec::new();
        };
        // A drag or resize counts once it is committed.
        if now.grabbed {
            return Vec::new();
        }
        let closed = last.arranged.iter().any(|id| !now.windows.contains(id));
        let dropped = now.drops != last.drops;
        // A window on all workspaces may fit one and not the next: what
        // switching shows of it is laid out anew, not news.
        if now.workspace != last.workspace {
            self.fits
                .retain(|id, fit| *fit == Fit::New || !now.everywhere.contains(id));
        }
        let mut opened = false;
        for id in now.arranged.difference(&last.arranged) {
            // Not one back from being minimized, floated or maximized.
            if !self.before.contains(id)
                && (!last.windows.contains(id) || last.opening.contains(id))
            {
                opened = true;
                self.fits.entry(*id).or_insert(Fit::New);
            }
        }
        for id in &now.tiled {
            self.fits.insert(*id, Fit::Tiled);
        }
        let mut overflowed = false;
        for id in &now.overflowed {
            overflowed |= match self.fits.insert(*id, Fit::Overflowed) {
                Some(Fit::New) => true,
                // A drop can swap a tiled window out: that is the drop.
                Some(Fit::Tiled) => !dropped,
                // Laid out for the first time, or told already.
                Some(Fit::Overflowed) | None => false,
            };
        }
        self.fits.retain(|id, _| now.windows.contains(id));
        self.last = Some(now);
        [
            (closed, MosaicEvent::WindowClosed),
            (dropped, MosaicEvent::WindowDropped),
            (opened, MosaicEvent::WindowOpened),
            (overflowed, MosaicEvent::WindowOverflowed),
        ]
        .into_iter()
        .filter_map(|(happened, event)| happened.then_some(event))
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use MosaicEvent as E;

    /// Settled windows, tiled and overflowing.
    fn layout(tiled: &[u64], overflowed: &[u64]) -> Snapshot {
        let all: BTreeSet<u64> = tiled.iter().chain(overflowed).copied().collect();
        Snapshot {
            windows: all.clone(),
            arranged: all,
            tiled: tiled.iter().copied().collect(),
            overflowed: overflowed.iter().copied().collect(),
            ..Snapshot::default()
        }
    }

    fn with(mut snapshot: Snapshot, change: impl FnOnce(&mut Snapshot)) -> Snapshot {
        change(&mut snapshot);
        snapshot
    }

    fn after(before: Snapshot) -> MosaicEvents {
        let mut events = MosaicEvents::default();
        assert_eq!(events.observe(false, Some(before)), []);
        events
    }

    #[track_caller]
    fn check(events: &mut MosaicEvents, now: Snapshot, due: &[E]) {
        assert_eq!(events.observe(false, Some(now)), due);
    }

    #[test]
    fn a_window_that_is_still_opening_joins_later() {
        let unplaced = with(layout(&[1], &[]), |s| {
            s.windows.insert(2);
            s.opening.insert(2);
        });
        let mut events = after(layout(&[1], &[]));
        check(&mut events, unplaced, &[]);
        check(
            &mut events,
            layout(&[1], &[2]),
            &[E::WindowOpened, E::WindowOverflowed],
        );
        check(&mut events, layout(&[1], &[2]), &[]);
    }

    #[test]
    fn a_window_from_before_mosaic_did_not_open() {
        // Opened in Scrolling, so not yet placed as a floating window.
        let unplaced = with(Snapshot::default(), |s| {
            s.windows.insert(1);
            s.opening.insert(1);
        });
        let mut events = after(unplaced);
        check(&mut events, layout(&[1], &[]), &[]);
        check(&mut events, layout(&[1, 2], &[]), &[E::WindowOpened]);
    }

    #[test]
    fn a_window_back_in_the_arrangement_did_not_open() {
        let minimized = with(layout(&[1], &[]), |s| {
            s.windows.insert(2);
        });
        let mut events = after(layout(&[1, 2], &[]));
        // Nor did minimizing close it.
        check(&mut events, minimized.clone(), &[]);
        check(&mut events, layout(&[1, 2], &[]), &[]);
        // Back to find no room, it did not fit.
        check(&mut events, minimized, &[]);
        check(&mut events, layout(&[1], &[2]), &[E::WindowOverflowed]);
    }

    #[test]
    fn only_an_arranged_window_closing_counts() {
        let dialog = with(layout(&[1], &[]), |s| {
            s.windows.insert(2);
        });
        let mut events = after(dialog);
        check(&mut events, layout(&[1], &[]), &[]);
        check(&mut events, layout(&[], &[]), &[E::WindowClosed]);
    }

    #[test]
    fn a_layout_not_looked_at_is_not_told_twice_or_at_all() {
        // Out of view: its workspace's tiles are not in the snapshot.
        let away = |s: &mut Snapshot| {
            s.tiled.clear();
            s.overflowed.clear();
        };
        let mut events = after(layout(&[1], &[2]));
        check(&mut events, with(layout(&[1], &[2]), away), &[]);
        check(&mut events, layout(&[1], &[2]), &[]);
        // One first laid out when the user gets there.
        let mut events = after(with(layout(&[1], &[2]), away));
        check(&mut events, layout(&[1], &[2]), &[]);
    }

    #[test]
    fn switching_tells_nothing_of_a_window_on_all_workspaces() {
        let on = |workspace: u32, mut snapshot: Snapshot| {
            snapshot.workspace = workspace;
            snapshot.everywhere.insert(1);
            snapshot
        };
        let mut events = after(on(0, layout(&[1], &[])));
        for _ in 0..2 {
            check(&mut events, on(1, layout(&[], &[1])), &[]);
            check(&mut events, on(0, layout(&[1], &[])), &[]);
        }
        // Running out of room where the user is still counts.
        check(
            &mut events,
            on(0, layout(&[], &[1])),
            &[E::WindowOverflowed],
        );
    }

    #[test]
    fn a_window_a_drop_swaps_out_is_only_the_drop() {
        let mut events = after(layout(&[1], &[2]));
        let swapped = with(layout(&[2], &[1]), |s| s.drops = 1);
        check(&mut events, swapped, &[E::WindowDropped]);
    }

    #[test]
    fn a_drop_is_told_when_the_grab_ends() {
        let mut events = after(layout(&[1], &[]));
        let held = with(layout(&[1], &[]), |s| {
            s.grabbed = true;
            s.drops = 1;
        });
        check(&mut events, held, &[]);
        let dropped = with(layout(&[1], &[]), |s| s.drops = 1);
        check(&mut events, dropped, &[E::WindowDropped]);
    }

    #[test]
    fn leaving_is_reported_once_and_never_from_behind_the_lock() {
        let mut events = after(layout(&[1], &[]));
        assert_eq!(events.observe(false, None), [E::LayoutLeft]);
        assert_eq!(events.observe(false, None), []);
        let mut events = after(layout(&[1], &[]));
        assert_eq!(events.observe(true, None), []);
        assert_eq!(events.observe(false, None), []);
    }
}
