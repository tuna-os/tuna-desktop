//! Scroll mode stacks workspaces one above the other, as niri does, so the
//! top bar's workspace indicator is a column of rows. This is the layout
//! and the words, with no GTK in it, so Runa shares it.

use tuna_shell_control::features::strip_scroll::StripScroll;
use tuna_shell_control::{StripView, STRIP_VIEW_SCALE};

use crate::strip_view;

/// The most a row is drawn high: the strip position bar's own height.
pub const MAX_ROW: f64 = 6.0;
/// Less than this and a row is no longer told from the next.
pub const MIN_ROW: f64 = 2.0;
pub const GAP: f64 = 1.0;
/// How wide a row is, and the strip's track in it.
pub const WIDTH: f64 = 40.0;
/// Space before the rows inside the Activities button: a press there still
/// toggles the overview.
pub const GUTTER: f64 = 10.0;
/// Rows of the other workspaces, and the strip's track.
pub const TRACK_ALPHA: f64 = 0.35;

/// Which rows are drawn and how.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rows {
    pub first: usize,
    pub count: usize,
    pub height: f64,
}

impl Rows {
    pub fn top(&self, row: usize) -> f64 {
        (row - self.first) as f64 * (self.height + GAP)
    }

    pub fn shown(&self, workspace: usize) -> bool {
        (self.first..self.first + self.count).contains(&workspace)
    }

    /// The workspace whose row is at `y` points from the top of `room`.
    /// The gaps belong to the row above, so no press falls between rows.
    pub fn workspace_at(&self, room: f64, y: f64) -> Option<usize> {
        let top = (room - self.total_height()) / 2.0;
        if self.count == 0 || y < top {
            return None;
        }
        let row = ((y - top) / (self.height + GAP)).floor() as usize;
        Some(self.first + row.min(self.count - 1))
    }

    pub fn total_height(&self) -> f64 {
        match self.count {
            0 => 0.0,
            n => n as f64 * self.height + (n - 1) as f64 * GAP,
        }
    }
}

/// The rows for `workspaces` in `room` points of height. More workspaces
/// than fit show the ones around `active`.
pub fn rows(workspaces: usize, active: usize, room: f64) -> Rows {
    let fit = (((room + GAP) / (MIN_ROW + GAP)).floor() as usize).max(1);
    let count = workspaces.min(fit);
    let gaps = count.saturating_sub(1) as f64 * GAP;
    let height = ((room - gaps) / count.max(1) as f64)
        .floor()
        .clamp(MIN_ROW, MAX_ROW);
    let first = active
        .saturating_sub(count / 2)
        .min(workspaces.saturating_sub(count));
    Rows {
        first,
        count,
        height,
    }
}

/// The accessible name: the workspace, and the column when the strip has one.
pub fn text(active: usize, workspaces: usize, view: Option<StripView>) -> String {
    let workspace = format!("Workspace {} of {workspaces}", active + 1);
    match view.and_then(|view| view.focused.map(|column| (column, view.columns))) {
        Some((column, columns)) => format!("{workspace}, column {} of {columns}", column + 1),
        None => workspace,
    }
}

/// Where the part of the strip in view is in a row.
pub fn thumb(view: StripView) -> (f64, f64) {
    strip_view::thumb(view, WIDTH)
}

/// What the shell asks of the compositor for the indicator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Scroll(StripScroll),
    /// The column this many places to the right, or to the left when negative.
    Column(i32),
    /// The workspace at this place in the compositor's list.
    Workspace(usize),
    /// A key moved the view, and the compositor then focuses a window: the
    /// bar asks for its keyboard again so the next key still reaches it.
    KeepKeyboard,
}

/// A drag that holds the thumb: the view's start follows the pointer 1:1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Drag {
    press_x: f64,
    start: u32,
    span: u32,
}

impl Drag {
    pub fn to(&self, x: f64) -> StripScroll {
        let moved = (x - self.press_x) / WIDTH * f64::from(STRIP_VIEW_SCALE);
        let latest = f64::from(STRIP_VIEW_SCALE - self.span);
        StripScroll::Drag {
            start: (f64::from(self.start) + moved).clamp(0.0, latest).round() as u32,
        }
    }
}

/// What a press on the indicator starts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Press {
    Nothing,
    Workspace(usize),
    Thumb(Drag),
    Track(StripScroll),
}

/// A press at `x` from the rows' left edge and `y` from the top of `room`.
/// Only the active workspace's row has a strip to scroll.
pub fn press(
    rows: &Rows,
    room: f64,
    active: usize,
    view: Option<StripView>,
    x: f64,
    y: f64,
) -> Press {
    let Some(workspace) = rows.workspace_at(room, y) else {
        return Press::Nothing;
    };
    if workspace != active {
        return Press::Workspace(workspace);
    }
    let Some(view) = strip_view::shown(view) else {
        return Press::Nothing;
    };
    let (left, width) = thumb(view);
    let span = view.end - view.start;
    if (left..=left + width).contains(&x) {
        return Press::Thumb(Drag {
            press_x: x,
            start: view.start,
            span,
        });
    }
    let centre = x / WIDTH * f64::from(STRIP_VIEW_SCALE);
    let latest = f64::from(STRIP_VIEW_SCALE - span);
    let start = (centre - f64::from(span) / 2.0).clamp(0.0, latest).round() as u32;
    Press::Track(StripScroll::Jump { start })
}

/// Keys the focused indicator answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Left,
    Right,
    Home,
    End,
}

pub fn key(key: Key, view: Option<StripView>) -> Option<Request> {
    let view = strip_view::shown(view)?;
    Some(match key {
        Key::Left => Request::Column(-1),
        Key::Right => Request::Column(1),
        Key::Home => Request::Scroll(StripScroll::Jump { start: 0 }),
        Key::End => Request::Scroll(StripScroll::Jump {
            start: STRIP_VIEW_SCALE - (view.end - view.start),
        }),
    })
}

/// The slider's value: the focused column and how many there are.
pub fn column_value(view: Option<StripView>) -> Option<(u32, u32)> {
    let view = view?;
    Some((view.focused? + 1, view.columns))
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: StripView = StripView {
        columns: 3,
        focused: Some(2),
        start: 500,
        end: 1000,
    };

    #[test]
    fn rows_shrink_to_fit_the_bar() {
        let heights: Vec<f64> = [1, 2, 4, 8]
            .into_iter()
            .map(|n| rows(n, 0, 24.0).height)
            .collect();
        assert_eq!(heights, [6.0, 6.0, 5.0, 2.0]);
        for n in 1..=8 {
            assert!(rows(n, 0, 24.0).total_height() <= 24.0, "{n} workspaces");
        }
    }

    #[test]
    fn more_workspaces_than_fit_show_those_around_the_active_one() {
        let at = |active| rows(12, active, 24.0);
        assert_eq!((at(0).first, at(0).count), (0, 8));
        assert_eq!(at(6).first, 2);
        assert_eq!(at(11).first, 4);
        assert!(at(11).shown(11) && !at(11).shown(3));
        assert!(at(5).total_height() <= 24.0);
    }

    #[test]
    fn a_larger_bar_gives_rows_more_room() {
        assert_eq!(rows(8, 0, 48.0).height, 5.0);
        assert_eq!(rows(2, 0, 4.0).count, 1);
    }

    #[test]
    fn rows_stack_from_the_top() {
        let rows = rows(3, 1, 24.0);
        assert_eq!(rows.top(0), 0.0);
        assert_eq!(rows.top(2), 14.0);
    }

    #[test]
    fn a_press_finds_its_row_whatever_the_gaps() {
        let rows = rows(4, 0, 24.0);
        let at = |y| rows.workspace_at(24.0, y);
        assert_eq!(at(0.2), None);
        assert_eq!(at(5.0), Some(0));
        assert_eq!(at(6.4), Some(0));
        assert_eq!(at(6.6), Some(1));
        assert_eq!(at(23.9), Some(3));
    }

    #[test]
    fn pressing_the_thumb_drags_it_one_to_one() {
        let rows = rows(2, 0, 24.0);
        let y = 6.0;
        let middle = StripView {
            start: 250,
            end: 750,
            ..VIEW
        };
        let Press::Thumb(drag) = press(&rows, 24.0, 0, Some(middle), 20.0, y) else {
            panic!("the thumb is at 10..30");
        };
        let at = |x| drag.to(x);
        assert_eq!(at(20.0), StripScroll::Drag { start: 250 });
        assert_eq!(at(24.0), StripScroll::Drag { start: 350 });
        assert_eq!(at(0.0), StripScroll::Drag { start: 0 });
        assert_eq!(at(100.0), StripScroll::Drag { start: 500 });
    }

    #[test]
    fn pressing_the_track_centres_the_view_there() {
        let rows = rows(2, 0, 24.0);
        let press = |x| press(&rows, 24.0, 0, Some(VIEW), x, 6.0);
        assert_eq!(press(10.0), Press::Track(StripScroll::Jump { start: 0 }));
        assert_eq!(press(2.0), Press::Track(StripScroll::Jump { start: 0 }));
        let one_column = StripView { columns: 1, ..VIEW };
        assert_eq!(
            super::press(&rows, 24.0, 0, Some(one_column), 10.0, 6.0),
            Press::Nothing
        );
    }

    #[test]
    fn pressing_another_row_switches_to_it() {
        let rows = rows(3, 0, 24.0);
        assert_eq!(
            press(&rows, 24.0, 0, Some(VIEW), 10.0, 12.0),
            Press::Workspace(1)
        );
    }

    #[test]
    fn keys_move_a_column_or_go_to_an_end() {
        assert_eq!(key(Key::Left, Some(VIEW)), Some(Request::Column(-1)));
        assert_eq!(
            key(Key::Home, Some(VIEW)),
            Some(Request::Scroll(StripScroll::Jump { start: 0 }))
        );
        assert_eq!(
            key(Key::End, Some(VIEW)),
            Some(Request::Scroll(StripScroll::Jump { start: 500 }))
        );
        assert_eq!(key(Key::Right, None), None);
        assert_eq!(column_value(Some(VIEW)), Some((3, 3)));
    }

    #[test]
    fn the_name_says_the_workspace_and_the_column() {
        assert_eq!(text(1, 3, Some(VIEW)), "Workspace 2 of 3, column 3 of 3");
        assert_eq!(text(0, 2, None), "Workspace 1 of 2");
        let unfocused = StripView {
            focused: None,
            ..VIEW
        };
        assert_eq!(text(0, 2, Some(unfocused)), "Workspace 1 of 2");
    }
}
