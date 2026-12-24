//! The choices of GNOME 51's switch-monitor popup and how its keys go through
//! them ([`crate::monitor_switch`] draws it). No GTK in here.

use tuna_shell_control::MonitorSwitchConfig;

/// `Meta.MonitorSwitchConfigType.UNKNOWN`, after the four choices.
const UNKNOWN_CONFIG: usize = 4;

/// One choice of the popup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Item {
    pub icon: &'static str,
    pub label: &'static str,
    pub config: MonitorSwitchConfig,
}

/// `SwitchMonitorPopup._init`: Mirror and Join Displays, plus External
/// Only and Built-in Only with a built-in panel.
pub fn items(has_builtin: bool) -> Vec<Item> {
    let mut items = vec![
        Item {
            icon: "shell-display-mirror-symbolic",
            label: "Mirror",
            config: MonitorSwitchConfig::AllMirror,
        },
        Item {
            icon: "shell-display-extend-all-symbolic",
            label: "Join Displays",
            config: MonitorSwitchConfig::AllLinear,
        },
    ];
    if has_builtin {
        items.push(Item {
            icon: "shell-display-external-only-symbolic",
            label: "External Only",
            config: MonitorSwitchConfig::External,
        });
        items.push(Item {
            icon: "shell-display-built-in-only-symbolic",
            label: "Built-in Only",
            config: MonitorSwitchConfig::Builtin,
        });
    }
    items
}

/// `_initialSelection`: `(currentConfig + 1) % items.length`, with the
/// choice's `Meta.MonitorSwitchConfigType` value as the index and UNKNOWN
/// (any other configuration in effect) after the four.
pub fn initial_selection(current: Option<MonitorSwitchConfig>, len: usize) -> usize {
    let current = match current {
        Some(MonitorSwitchConfig::AllMirror) => 0,
        Some(MonitorSwitchConfig::AllLinear) => 1,
        Some(MonitorSwitchConfig::External) => 2,
        Some(MonitorSwitchConfig::Builtin) => 3,
        None => UNKNOWN_CONFIG,
    };
    (current + 1) % len.max(1)
}

/// `SwitcherPopup._next` and `_previous`: wrap around.
pub fn step(selected: usize, len: usize, backward: bool) -> usize {
    if backward {
        (selected + len - 1) % len
    } else {
        (selected + 1) % len
    }
}
