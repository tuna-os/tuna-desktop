//! Scroll mode's fixed Super+wheel binds. The compositor dispatches them
//! from this table and the shell's shortcuts overlay lists them, so what
//! the overlay says is what the compositor does (#2001). The key chords are
//! settings, `org.tuna.shell.strip.keybindings`, which both read (#2002).

use crate::{MOD_CTRL, MOD_SHIFT};

const NONE: u32 = 0;
const SHIFT: u32 = MOD_SHIFT;
const CTRL: u32 = MOD_CTRL;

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
    use crate::MOD_ALT;

    #[test]
    fn every_wheel_step_with_super_is_bound_once() {
        for mods in [NONE, SHIFT, CTRL, CTRL | SHIFT] {
            for axis in [WheelAxis::Vertical, WheelAxis::Horizontal] {
                let binds = SCROLL_WHEEL_BINDS
                    .iter()
                    .filter(|bind| bind.wheels.contains(&(mods, axis)));
                assert_eq!(binds.count(), 1, "{mods} {axis:?}");
                assert_eq!(
                    scroll_wheel_action(mods | MOD_ALT, axis),
                    scroll_wheel_action(mods, axis)
                );
            }
        }
    }
}
