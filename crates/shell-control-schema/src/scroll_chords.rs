//! Scroll mode's fixed chords. The compositor dispatches Super chords and
//! Super+wheel from these tables and the shell's shortcuts overlay lists
//! them, so what the overlay says is what the compositor does (#2001).

use crate::{MOD_ALT, MOD_CTRL, MOD_SHIFT};

/// What a scroll-mode key chord does. An `i32` is the way: -1 for left, up,
/// smaller or backward, 1 for the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollAction {
    FocusColumn(i32),
    FocusEndColumn(i32),
    MoveColumn(i32),
    MoveColumnToEnd(i32),
    /// In a column of one window the arrows keep their other meaning.
    FocusInColumn(i32),
    /// Super+Shift+arrows, with the same exception.
    MoveInSharedColumn(i32),
    MoveInColumn(i32),
    CycleWidth(i32),
    CycleHeight(i32),
    ResetHeight,
    ResizeWidth(i32),
    ResizeHeight(i32),
    ToggleFullWidth,
    ExpandColumn,
    ToggleFullscreen,
    ToggleWindowedFullscreen,
    CenterColumn,
    CenterVisibleColumns,
    CycleCenteringMode,
    MoveColumnToWorkspace(i32),
    ToggleTabbed,
    ConsumeIntoColumn,
    ExpelFromColumn,
    ExpelFocused,
    ConsumeOrExpel(i32),
    Drift(i32),
    TakeOrDrop,
    TakeAnother,
    CycleOpenPosition,
    ToggleTopBar,
    CloseWindow,
}

/// The keys the chords use. The compositor matches them by their place on
/// a US keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollKey {
    B,
    C,
    F,
    I,
    O,
    R,
    T,
    W,
    Minus,
    Equal,
    BracketLeft,
    BracketRight,
    Comma,
    Period,
    BackSpace,
    Home,
    End,
    PageUp,
    PageDown,
    Left,
    Right,
    Up,
    Down,
}

impl ScrollKey {
    /// The key's keysym name, as in a GNOME accelerator.
    pub fn name(self) -> &'static str {
        match self {
            Self::B => "b",
            Self::C => "c",
            Self::F => "f",
            Self::I => "i",
            Self::O => "o",
            Self::R => "r",
            Self::T => "t",
            Self::W => "w",
            Self::Minus => "minus",
            Self::Equal => "equal",
            Self::BracketLeft => "bracketleft",
            Self::BracketRight => "bracketright",
            Self::Comma => "comma",
            Self::Period => "period",
            Self::BackSpace => "BackSpace",
            Self::Home => "Home",
            Self::End => "End",
            Self::PageUp => "Page_Up",
            Self::PageDown => "Page_Down",
            Self::Left => "Left",
            Self::Right => "Right",
            Self::Up => "Up",
            Self::Down => "Down",
        }
    }
}

/// One action, its description and every chord for it: the modifiers held
/// with Super (`MOD_*` bits, matched exactly) and the key.
#[derive(Debug, Clone, Copy)]
pub struct ScrollChord {
    pub action: ScrollAction,
    pub title: &'static str,
    pub keys: &'static [(u32, ScrollKey)],
}

const fn chord(
    action: ScrollAction,
    title: &'static str,
    keys: &'static [(u32, ScrollKey)],
) -> ScrollChord {
    ScrollChord {
        action,
        title,
        keys,
    }
}

const NONE: u32 = 0;
const SHIFT: u32 = MOD_SHIFT;
const CTRL: u32 = MOD_CTRL;
const ALT: u32 = MOD_ALT;

/// Scroll mode's Super chords: PaperWM's defaults plus niri's.
#[rustfmt::skip]
pub const SCROLL_CHORDS: &[ScrollChord] = {
    use ScrollAction as A;
    use ScrollKey as K;
    &[
        chord(A::FocusColumn(-1), "Focus the column on the left", &[(NONE, K::Left), (NONE, K::Comma)]),
        chord(A::FocusColumn(1), "Focus the column on the right", &[(NONE, K::Right), (NONE, K::Period)]),
        chord(A::FocusEndColumn(-1), "Focus the first column", &[(NONE, K::Home)]),
        chord(A::FocusEndColumn(1), "Focus the last column", &[(NONE, K::End)]),
        chord(A::MoveColumn(-1), "Move the column left", &[
            (SHIFT, K::Left), (CTRL, K::Left), (CTRL | SHIFT, K::Left),
            (SHIFT, K::Comma), (CTRL, K::Comma), (CTRL | SHIFT, K::Comma),
        ]),
        chord(A::MoveColumn(1), "Move the column right", &[
            (SHIFT, K::Right), (CTRL, K::Right), (CTRL | SHIFT, K::Right),
            (SHIFT, K::Period), (CTRL, K::Period), (CTRL | SHIFT, K::Period),
        ]),
        chord(A::MoveColumnToEnd(-1), "Move the column to the first place", &[(CTRL, K::Home)]),
        chord(A::MoveColumnToEnd(1), "Move the column to the last place", &[(CTRL, K::End)]),
        chord(A::FocusInColumn(-1), "Focus the window above in the column", &[(NONE, K::Up)]),
        chord(A::FocusInColumn(1), "Focus the window below in the column", &[(NONE, K::Down)]),
        chord(A::MoveInSharedColumn(-1), "Move the window up in the column", &[(SHIFT, K::Up)]),
        chord(A::MoveInSharedColumn(1), "Move the window down in the column", &[(SHIFT, K::Down)]),
        chord(A::MoveInColumn(-1), "Move the window up in the column", &[(CTRL, K::Up), (CTRL | SHIFT, K::Up)]),
        chord(A::MoveInColumn(1), "Move the window down in the column", &[(CTRL, K::Down), (CTRL | SHIFT, K::Down)]),
        chord(A::CycleWidth(1), "Cycle the column width", &[(NONE, K::R)]),
        chord(A::CycleWidth(-1), "Cycle the column width backward", &[(ALT, K::R)]),
        chord(A::CycleHeight(1), "Cycle the window height", &[(SHIFT, K::R), (CTRL | SHIFT, K::R)]),
        chord(A::CycleHeight(-1), "Cycle the window height backward", &[(ALT | SHIFT, K::R), (CTRL | ALT | SHIFT, K::R)]),
        chord(A::ResetHeight, "Reset the window height", &[(CTRL, K::R)]),
        chord(A::ResizeWidth(1), "Widen the column", &[(NONE, K::Equal)]),
        chord(A::ResizeWidth(-1), "Narrow the column", &[(NONE, K::Minus)]),
        chord(A::ResizeHeight(1), "Make the window taller", &[(SHIFT, K::Equal)]),
        chord(A::ResizeHeight(-1), "Make the window shorter", &[(SHIFT, K::Minus)]),
        chord(A::ToggleFullWidth, "Give the column the full width, or its width back", &[(NONE, K::F)]),
        chord(A::ExpandColumn, "Widen the column into the free space", &[(CTRL, K::F)]),
        chord(A::ToggleFullscreen, "Toggle fullscreen", &[(SHIFT, K::F)]),
        chord(A::ToggleWindowedFullscreen, "Toggle windowed fullscreen", &[(CTRL | SHIFT, K::F)]),
        chord(A::CenterColumn, "Center the column", &[(NONE, K::C)]),
        chord(A::CenterVisibleColumns, "Center the visible columns", &[(CTRL, K::C)]),
        chord(A::CycleCenteringMode, "Cycle the focused column's centering mode", &[(SHIFT, K::C)]),
        chord(A::MoveColumnToWorkspace(-1), "Move the column to the previous workspace", &[(CTRL, K::PageUp)]),
        chord(A::MoveColumnToWorkspace(1), "Move the column to the next workspace", &[(CTRL, K::PageDown)]),
        chord(A::ToggleTabbed, "Show the column as tabs, or stacked", &[(NONE, K::W)]),
        chord(A::ConsumeIntoColumn, "Take the next column's top window into this column", &[(NONE, K::I)]),
        chord(A::ExpelFromColumn, "Move the column's bottom window out", &[(NONE, K::O)]),
        chord(A::ExpelFocused, "Move the focused window out of the column", &[(SHIFT, K::O)]),
        chord(A::ConsumeOrExpel(-1), "Move the window into or out of the column on the left", &[(SHIFT, K::BracketLeft)]),
        chord(A::ConsumeOrExpel(1), "Move the window into or out of the column on the right", &[(SHIFT, K::BracketRight)]),
        chord(A::Drift(-1), "Slide the view left", &[(NONE, K::BracketLeft)]),
        chord(A::Drift(1), "Slide the view right", &[(NONE, K::BracketRight)]),
        chord(A::TakeOrDrop, "Pick up the window, or drop those picked up", &[(NONE, K::T)]),
        chord(A::TakeAnother, "Pick up another window", &[(CTRL, K::T)]),
        chord(A::CycleOpenPosition, "Change where new windows open", &[(SHIFT, K::W)]),
        chord(A::ToggleTopBar, "Hide or show the top bar", &[(CTRL, K::B)]),
        chord(A::CloseWindow, "Close the window", &[(NONE, K::BackSpace)]),
    ]
};

/// The action of `key` with Super and exactly `mods` held.
pub fn scroll_action(mods: u32, key: ScrollKey) -> Option<ScrollAction> {
    SCROLL_CHORDS
        .iter()
        .find(|chord| chord.keys.contains(&(mods, key)))
        .map(|chord| chord.action)
}

/// What a Super+wheel step does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollWheelAction {
    FocusWorkspace,
    MoveColumnToWorkspace,
    FocusColumn,
    MoveColumn,
}

/// The way a mouse wheel turns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WheelAxis {
    Vertical,
    Horizontal,
}

/// One wheel action, its description and the modifiers (Shift and Ctrl,
/// held with Super) and wheel axes for it.
#[derive(Debug, Clone, Copy)]
pub struct ScrollWheelBind {
    pub action: ScrollWheelAction,
    pub title: &'static str,
    pub wheels: &'static [(u32, WheelAxis)],
}

/// niri's default wheel binds.
pub const SCROLL_WHEEL_BINDS: &[ScrollWheelBind] = {
    use WheelAxis::{Horizontal, Vertical};
    &[
        ScrollWheelBind {
            action: ScrollWheelAction::FocusWorkspace,
            title: "Focus the workspace above or below",
            wheels: &[(NONE, Vertical)],
        },
        ScrollWheelBind {
            action: ScrollWheelAction::MoveColumnToWorkspace,
            title: "Move the column to the workspace above or below",
            wheels: &[(CTRL, Vertical)],
        },
        ScrollWheelBind {
            action: ScrollWheelAction::FocusColumn,
            title: "Focus the column on the left or right",
            wheels: &[(NONE, Horizontal), (SHIFT, Vertical), (SHIFT, Horizontal)],
        },
        ScrollWheelBind {
            action: ScrollWheelAction::MoveColumn,
            title: "Move the column left or right",
            wheels: &[
                (CTRL, Horizontal),
                (CTRL | SHIFT, Vertical),
                (CTRL | SHIFT, Horizontal),
            ],
        },
    ]
};

/// The action of a wheel step with Super and `mods` held; Alt is ignored.
pub fn scroll_wheel_action(mods: u32, axis: WheelAxis) -> Option<ScrollWheelAction> {
    let mods = mods & (SHIFT | CTRL);
    SCROLL_WHEEL_BINDS
        .iter()
        .find(|bind| bind.wheels.contains(&(mods, axis)))
        .map(|bind| bind.action)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scroll_chord_has_one_action() {
        let keys: Vec<_> = SCROLL_CHORDS.iter().flat_map(|c| c.keys).collect();
        for (i, key) in keys.iter().enumerate() {
            assert!(!keys[..i].contains(key), "{key:?} is listed twice");
        }
        // Super+Shift+T leaves scroll mode before these are looked at.
        assert_eq!(scroll_action(SHIFT, ScrollKey::T), None);
    }

    #[test]
    fn every_wheel_step_with_super_is_bound_once() {
        for mods in [NONE, SHIFT, CTRL, CTRL | SHIFT] {
            for axis in [WheelAxis::Vertical, WheelAxis::Horizontal] {
                let binds = SCROLL_WHEEL_BINDS
                    .iter()
                    .filter(|bind| bind.wheels.contains(&(mods, axis)));
                assert_eq!(binds.count(), 1, "{mods} {axis:?}");
                assert_eq!(
                    scroll_wheel_action(mods | ALT, axis),
                    scroll_wheel_action(mods, axis)
                );
            }
        }
    }
}
