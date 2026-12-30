//! GNOME Shell's own keybindings (`org.gnome.shell.keybindings`), as
//! windowManager.js, screenshot.js and brightnessManager.js bind them:
//! the overview and app view, the message tray and quick settings, the
//! dash's apps by number, screenshots, and the brightness keys. Keys
//! come from GSettings when GNOME's schema is installed, else GNOME 51's
//! defaults; the compositor grabs them like any accelerator.

use gio::prelude::*;

use tuna_shell_control::{
    SwitcherKey, SwitcherKeyKind, KEYSYM_ABOVE_TAB, MODE_LOCK_SCREEN, MODE_NORMAL, MODE_OVERVIEW,
    MODE_POPUP, MODE_UNLOCK_SCREEN,
};

pub const SCHEMA: &str = "org.gnome.shell.keybindings";
/// GNOME's window-manager keys (gsettings-desktop-schemas).
pub const WM_SCHEMA: &str = "org.gnome.desktop.wm.keybindings";
/// Mutter's own keys (half tiling).
pub const MUTTER_SCHEMA: &str = "org.gnome.mutter.keybindings";
pub const MEDIA_SCHEMA: &str = "org.gnome.settings-daemon.plugins.media-keys";
/// gnome-settings-daemon's media-keys plugin, which owns [`MEDIA_SCHEMA`]'s
/// bindings in GNOME.
pub const MEDIA_KEYS_DAEMON: &str = "org.gnome.SettingsDaemon.MediaKeys";

/// What a binding does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    ToggleOverview,
    LockScreen,
    /// GNOME's Run a Command dialog (`panel-run-dialog`, Alt+F2;
    /// main.js binds it in NORMAL|OVERVIEW).
    RunDialog,
    ToggleApplicationView,
    ToggleMessageTray,
    ToggleQuickSettings,
    /// Tuna's clipboard history popover (`org.tuna.shell.clipboard
    /// toggle-clipboard-history`, #1556); bound only while it is on.
    ToggleClipboardHistory,
    /// Focus the nth dash app (1-based), launching it when not running.
    SwitchToApplication(u8),
    /// Open a new window of the nth dash app.
    OpenNewWindow(u8),
    /// Open another window of the focused app (PaperWM's `new-window`,
    /// Super+Return, #2019); bound only in scroll mode.
    NewWindowOfFocusedApp,
    ShowScreenshotUi,
    /// The screenshot UI in screencast mode, or the recording stopped.
    ShowScreenRecordingUi,
    Screenshot,
    ScreenshotWindow,
    VolumeUp {
        precise: bool,
    },
    VolumeDown {
        precise: bool,
    },
    VolumeMute,
    VolumeUpQuiet,
    VolumeDownQuiet,
    VolumeMuteQuiet,
    MicrophoneMute,
    BrightnessUp,
    BrightnessDown,
    BrightnessUpMonitor,
    BrightnessDownMonitor,
    BrightnessCycle,
    BrightnessCycleMonitor,
    FocusActiveNotification,
    ShiftOverviewUp,
    ShiftOverviewDown,
    /// `gsd-media-keys`' `magnifier`: flip `screen-magnifier-enabled`.
    ToggleMagnifier,
    /// `magnifier-zoom-in` / `magnifier-zoom-out`: one rounded step.
    MagnifierZoom {
        zoom_in: bool,
    },
    /// `gsd-media-keys`' `screenreader`: flip `screen-reader-enabled`.
    ToggleScreenReader,
    /// GNOME's Ctrl+Alt+Tab "Switch system controls"
    /// (`switch-panels`): move keyboard focus into the top bar, where
    /// Tab/arrows walk every control and Enter activates it. GNOME
    /// 51 shows a group switcher first (ctrlAltTab.js); with one bar
    /// the chord focuses it directly: the first control, or the last
    /// when `backward` (`switch-panels-backward`). Tray icons, the
    /// accessibility menu and the screencast stop button have no
    /// other keyboard route.
    FocusPanel {
        backward: bool,
    },
    /// Window-manager keys on the focused window or the workspaces.
    WindowMenu,
    ToggleMaximized,
    Unmaximize,
    BeginMove,
    BeginResize,
    /// GNOME's maximize, minimize and close keys on the focused window.
    Maximize,
    Minimize,
    Close,
    /// Always on Top, on or off (`toggle-above`).
    ToggleAbove,
    /// Always on Visible Workspace, on or off (`toggle-on-all-workspaces`).
    ToggleSticky,
    /// Mutter's half tiling (toggles back).
    TileLeft,
    TileRight,
    /// The next or previous keyboard input source.
    NextInputSource,
    PreviousInputSource,
    /// Switch to a workspace: first, last, or one step left/right.
    Workspace(Target),
    /// Move the focused window there and follow it.
    MoveToWorkspace(Target),
    /// `switch-to-workspace-up`/`down`: [`Action::Workspace`] in scroll
    /// mode, which stacks the workspaces (#2004), and [`Action::Swallow`]
    /// in the other layouts, as in GNOME's one row
    /// (windowManager.js:1854-1861). See [`resolve_layout_actions`].
    WorkspaceInColumn(Target),
    /// `move-to-workspace-up`/`down`, the same way.
    MoveToWorkspaceInColumn(Target),
    /// Tuna's own keyboard shortcuts overlay
    /// (`org.tuna.shell.keybindings show-keyboard-shortcuts`).
    ShowKeyboardShortcuts,
    /// Open `org.tuna.shell default-agent` (a CLI in a terminal)
    /// (`org.tuna.shell.keybindings open-agent`, unbound by default;
    /// #1912, docs/default-agent.md).
    OpenAgent,
    /// Read Aloud: speak the selection, or the focused text
    /// (`org.tuna.shell.keybindings speak-selection`).
    SpeakSelection,
    /// Read Aloud: speak the active window's text (`read-window`).
    ReadWindow,
    /// Start or stop dictation in the focused text field
    /// (`org.tuna.shell.keybindings dictate`, docs/dictation.md).
    Dictate,
    /// One of mutter's other window keys, carried out by the compositor
    /// on the focused window (`show-desktop` needs none).
    Window(tuna_shell_control::WindowAction),
    /// Grabbed and consumed, doing nothing: GNOME 51's keys that have
    /// no effect in its layout (the up and down workspace keys with one
    /// row of workspaces; `cycle-panels` with no X11 docks).
    /// Grabbing them keeps the chord from reaching the focused app, as
    /// in GNOME.
    Swallow,
    /// GNOME's switch-monitor popup (`switch-monitor`, switchMonitor.js):
    /// Mirror, Join Displays, External Only, Built-in Only.
    SwitchMonitor,
    /// Mutter's `rotate-monitor` (`XF86RotateWindows`, #1536): step the
    /// built-in panel to its next transform.
    RotateMonitor,
    /// Turn the displays off until the next input
    /// (`org.tuna.shell.keybindings power-off-monitors`, unbound by
    /// default; niri's action, #2031).
    PowerOffMonitors,
    /// Hide or recall scroll mode's floating windows
    /// (`org.tuna.shell.keybindings toggle-floating-layer` and
    /// `toggle-recent-floating-window`, unbound by default, #2012).
    FloatingLayer(tuna_shell_control::features::floating_layer::FloatingLayer),
}

/// A workspace a key goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    First,
    Last,
    Left,
    Right,
    /// The nth workspace by index (0-based): `switch-to-workspace-N` is
    /// N - 1. Mutter ignores an index past the last workspace.
    Index(u32),
}

impl Target {
    /// The workspace id for this target, from `active` among `workspaces`
    /// with windows on `occupied`. GNOME's workspaces are dynamic: one
    /// empty workspace always follows the last occupied one, and that is
    /// where Last goes. Right on that last workspace has nowhere to go:
    /// mutter clamps (workspace.c:1312-1321), so it never opens another.
    pub fn resolve(self, active: u32, workspaces: &[u32], occupied: &[u32]) -> Option<u32> {
        let first = workspaces.iter().copied().min().unwrap_or(0);
        let trailing = occupied.iter().copied().max().map_or(0, |m| m + 1);
        let last = workspaces
            .iter()
            .copied()
            .max()
            .unwrap_or(active)
            .max(trailing);
        match self {
            Target::First => Some(first),
            Target::Last => Some(last),
            Target::Left => (active > first).then(|| active - 1),
            Target::Right => (active < last).then(|| active + 1),
            Target::Index(index) => (index <= last).then_some(index),
        }
    }

    /// Where the key goes from `active`, with `fixed` GNOME's fixed
    /// workspace count: [`resolve`](Self::resolve) bounded by the fixed
    /// count, and `active` itself where there is nowhere to go (Left on
    /// the first workspace, Right on the last fixed one). Mutter's
    /// `meta_workspace_get_neighbor` returns the workspace itself there
    /// (workspace.c:1312-1321) and GNOME still shows the switcher popup
    /// for it (windowManager.js:1869-1880).
    pub fn destination(
        self,
        active: u32,
        workspaces: &[u32],
        occupied: &[u32],
        fixed: Option<u32>,
    ) -> u32 {
        self.resolve(active, workspaces, occupied)
            .and_then(|workspace| match fixed {
                Some(count) if self == Target::Last => Some(count.saturating_sub(1)),
                Some(count) if workspace >= count => None,
                _ => Some(workspace),
            })
            .unwrap_or(active)
    }
}

/// The edge a workspace switch ran into (#1726): -1 for Left and 1 for
/// Right when `destination` is `active` itself (the first workspace, or the
/// last one). The compositor bumps the strip for it when `edge-feedback`
/// is on; any other key, or a real switch, has none.
pub fn edge_direction(target: Target, active: u32, destination: u32) -> Option<i32> {
    if destination != active {
        return None;
    }
    match target {
        Target::Left => Some(-1),
        Target::Right => Some(1),
        _ => None,
    }
}

/// GNOME 51 windowManager.js:1824-1829: moving a window left from the first
/// workspace prepends a new one, on dynamic workspaces only. `Target::destination`
/// clamps to the active workspace there, so the caller needs this to know the
/// compositor has to be asked anyway.
pub fn prepends_on_move(
    target: Target,
    active: u32,
    workspaces: &[u32],
    fixed: Option<u32>,
) -> bool {
    let first = workspaces.iter().copied().min().unwrap_or(0);
    target == Target::Left && fixed.is_none() && active == first
}

/// Workspace of a window for the switcher popup's occupied maximum after a
/// prepend: the moved (focused) window lands on the new workspace 0 and every
/// other window shifts down one.
pub fn prepended_workspace(workspace: u32, moved: bool) -> u32 {
    if moved {
        0
    } else {
        workspace + 1
    }
}

/// Which schema a key lives in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Schema {
    Shell,
    Wm,
    Mutter,
    Media,
}

/// One key, its action, GNOME 51's default accelerators, and its modes.
struct Spec {
    schema: Schema,
    key: String,
    action: Action,
    defaults: Vec<&'static str>,
    modes: u32,
}

const NORMAL_OVERVIEW: u32 = MODE_NORMAL | MODE_OVERVIEW;
const ALL: u32 = MODE_NORMAL | MODE_OVERVIEW | MODE_LOCK_SCREEN | MODE_UNLOCK_SCREEN | MODE_POPUP;

const DIGIT_DEFAULTS: [&str; 9] = [
    "<Super>1", "<Super>2", "<Super>3", "<Super>4", "<Super>5", "<Super>6", "<Super>7", "<Super>8",
    "<Super>9",
];
const NEW_WINDOW_DEFAULTS: [&str; 9] = [
    "<Super><Control>1",
    "<Super><Control>2",
    "<Super><Control>3",
    "<Super><Control>4",
    "<Super><Control>5",
    "<Super><Control>6",
    "<Super><Control>7",
    "<Super><Control>8",
    "<Super><Control>9",
];

fn specs() -> Vec<Spec> {
    let mut specs = vec![
        Spec {
            schema: Schema::Media,
            key: "screensaver".into(),
            action: Action::LockScreen,
            defaults: vec!["<Super>l"],
            modes: NORMAL_OVERVIEW,
        },
        Spec {
            schema: Schema::Shell,
            key: "toggle-overview".into(),
            action: Action::ToggleOverview,
            defaults: vec![],
            modes: NORMAL_OVERVIEW,
        },
        Spec {
            schema: Schema::Shell,
            key: "toggle-application-view".into(),
            action: Action::ToggleApplicationView,
            defaults: vec!["<Super>a"],
            modes: NORMAL_OVERVIEW,
        },
        Spec {
            schema: Schema::Shell,
            key: "toggle-message-tray".into(),
            action: Action::ToggleMessageTray,
            defaults: vec!["<Super>v", "<Super>m"],
            modes: NORMAL_OVERVIEW,
        },
        Spec {
            schema: Schema::Shell,
            key: "toggle-quick-settings".into(),
            action: Action::ToggleQuickSettings,
            defaults: vec!["<Super>s"],
            modes: NORMAL_OVERVIEW,
        },
        Spec {
            schema: Schema::Shell,
            key: "show-screenshot-ui".into(),
            action: Action::ShowScreenshotUi,
            defaults: vec!["Print"],
            modes: NORMAL_OVERVIEW,
        },
        Spec {
            schema: Schema::Shell,
            key: "show-screen-recording-ui".into(),
            action: Action::ShowScreenRecordingUi,
            defaults: vec!["<Ctrl><Shift><Alt>R"],
            modes: NORMAL_OVERVIEW,
        },
        Spec {
            schema: Schema::Shell,
            key: "screenshot".into(),
            action: Action::Screenshot,
            defaults: vec!["<Shift>Print"],
            modes: NORMAL_OVERVIEW,
        },
        Spec {
            schema: Schema::Shell,
            key: "screenshot-window".into(),
            action: Action::ScreenshotWindow,
            defaults: vec!["<Alt>Print"],
            modes: NORMAL_OVERVIEW,
        },
        Spec {
            schema: Schema::Shell,
            key: "screen-brightness-up".into(),
            action: Action::BrightnessUp,
            defaults: vec!["XF86MonBrightnessUp"],
            modes: ALL,
        },
        Spec {
            schema: Schema::Shell,
            key: "screen-brightness-down".into(),
            action: Action::BrightnessDown,
            defaults: vec!["XF86MonBrightnessDown"],
            modes: ALL,
        },
    ];
    for (key, action, defaults, modes) in [
        (
            "focus-active-notification",
            Action::FocusActiveNotification,
            vec!["<Super>n"],
            NORMAL_OVERVIEW,
        ),
        (
            "shift-overview-up",
            Action::ShiftOverviewUp,
            vec!["<Super><Alt>Up"],
            NORMAL_OVERVIEW,
        ),
        (
            "shift-overview-down",
            Action::ShiftOverviewDown,
            vec!["<Super><Alt>Down"],
            NORMAL_OVERVIEW,
        ),
        (
            "screen-brightness-up-monitor",
            Action::BrightnessUpMonitor,
            vec!["<Shift>XF86MonBrightnessUp"],
            ALL,
        ),
        (
            "screen-brightness-down-monitor",
            Action::BrightnessDownMonitor,
            vec!["<Shift>XF86MonBrightnessDown"],
            ALL,
        ),
        (
            "screen-brightness-cycle",
            Action::BrightnessCycle,
            vec!["XF86MonBrightnessCycle"],
            ALL,
        ),
        (
            "screen-brightness-cycle-monitor",
            Action::BrightnessCycleMonitor,
            vec!["<Shift>XF86MonBrightnessCycle"],
            ALL,
        ),
    ] {
        specs.push(Spec {
            schema: Schema::Shell,
            key: key.into(),
            action,
            defaults,
            modes,
        });
    }
    // GNOME separates editable bindings from its hardware-key defaults.
    // Both families remain live, and an explicitly empty array disables it.
    let media = |key: &str, action, defaults: Vec<&'static str>| Spec {
        schema: Schema::Media,
        key: key.into(),
        action,
        defaults,
        modes: ALL,
    };
    for (key, action, defaults) in [
        (
            "volume-up",
            Action::VolumeUp { precise: false },
            vec!["XF86AudioRaiseVolume", "<Ctrl>XF86AudioRaiseVolume"],
        ),
        (
            "volume-down",
            Action::VolumeDown { precise: false },
            vec!["XF86AudioLowerVolume", "<Ctrl>XF86AudioLowerVolume"],
        ),
        ("volume-mute", Action::VolumeMute, vec!["XF86AudioMute"]),
        ("mic-mute", Action::MicrophoneMute, vec!["XF86AudioMicMute"]),
        (
            "volume-up-quiet",
            Action::VolumeUpQuiet,
            vec![
                "<Alt>XF86AudioRaiseVolume",
                "<Alt><Ctrl>XF86AudioRaiseVolume",
            ],
        ),
        (
            "volume-down-quiet",
            Action::VolumeDownQuiet,
            vec![
                "<Alt>XF86AudioLowerVolume",
                "<Alt><Ctrl>XF86AudioLowerVolume",
            ],
        ),
        (
            "volume-mute-quiet",
            Action::VolumeMuteQuiet,
            vec!["<Alt>XF86AudioMute"],
        ),
        (
            "volume-up-precise",
            Action::VolumeUp { precise: true },
            vec![
                "<Shift>XF86AudioRaiseVolume",
                "<Ctrl><Shift>XF86AudioRaiseVolume",
            ],
        ),
        (
            "volume-down-precise",
            Action::VolumeDown { precise: true },
            vec![
                "<Shift>XF86AudioLowerVolume",
                "<Ctrl><Shift>XF86AudioLowerVolume",
            ],
        ),
    ] {
        specs.push(media(key, action, vec![]));
        specs.push(media(&format!("{key}-static"), action, defaults));
    }
    // The magnifier and screen reader keys (`shortcuts-list.h`:
    // SHELL_ACTION_MODE_ALL), GNOME 51 defaults in
    // `org.gnome.settings-daemon.plugins.media-keys`.
    specs.extend([
        media("magnifier", Action::ToggleMagnifier, vec!["<Alt><Super>8"]),
        media(
            "screenreader",
            Action::ToggleScreenReader,
            vec!["<Alt><Super>s"],
        ),
        media(
            "magnifier-zoom-in",
            Action::MagnifierZoom { zoom_in: true },
            vec!["<Alt><Super>equal"],
        ),
        media(
            "magnifier-zoom-out",
            Action::MagnifierZoom { zoom_in: false },
            vec!["<Alt><Super>minus"],
        ),
    ]);
    // GNOME's window-manager keys (Super+PageUp/PageDown and Alt+Tab
    // stay the compositor's own; it drops its defaults for the rest
    // once these are grabbed, so they rebind).
    let wm = |key: &str, action, defaults: Vec<&'static str>| Spec {
        schema: Schema::Wm,
        key: key.into(),
        action,
        defaults,
        modes: NORMAL_OVERVIEW,
    };
    specs.extend([
        wm(
            "activate-window-menu",
            Action::WindowMenu,
            vec!["<Alt>space"],
        ),
        wm(
            "toggle-maximized",
            Action::ToggleMaximized,
            vec!["<Alt>F10"],
        ),
        wm(
            "unmaximize",
            Action::Unmaximize,
            vec!["<Super>Down", "<Alt>F5"],
        ),
        wm("maximize", Action::Maximize, vec!["<Super>Up"]),
        wm("minimize", Action::Minimize, vec!["<Super>h"]),
        wm("close", Action::Close, vec!["<Alt>F4"]),
        Spec {
            schema: Schema::Wm,
            key: "switch-input-source".into(),
            action: Action::NextInputSource,
            defaults: vec!["<Super>space", "XF86Keyboard"],
            modes: ALL,
        },
        Spec {
            schema: Schema::Wm,
            key: "switch-input-source-backward".into(),
            action: Action::PreviousInputSource,
            defaults: vec!["<Shift><Super>space", "<Shift>XF86Keyboard"],
            modes: ALL,
        },
        Spec {
            schema: Schema::Mutter,
            key: "toggle-tiled-left".into(),
            action: Action::TileLeft,
            defaults: vec!["<Super>Left"],
            modes: NORMAL_OVERVIEW,
        },
        Spec {
            schema: Schema::Mutter,
            key: "toggle-tiled-right".into(),
            action: Action::TileRight,
            defaults: vec!["<Super>Right"],
            modes: NORMAL_OVERVIEW,
        },
        // windowManager.js `setCustomKeybindingHandler('switch-monitor',
        // NORMAL | OVERVIEW)`; mutter's gschema binds Super+P and the
        // laptop's display key. POPUP joins them here: the popup holds
        // the keyboard exclusively, which puts the compositor in popup
        // mode, and a binding that stops matching there can never be
        // pressed again to step the popup (switch-input-source carries
        // ALL for the same reason).
        Spec {
            schema: Schema::Mutter,
            key: "switch-monitor".into(),
            action: Action::SwitchMonitor,
            defaults: vec!["<Super>p", "XF86Display"],
            modes: NORMAL_OVERVIEW | MODE_POPUP,
        },
        Spec {
            schema: Schema::Mutter,
            key: "rotate-monitor".into(),
            action: Action::RotateMonitor,
            defaults: vec!["XF86RotateWindows"],
            modes: NORMAL_OVERVIEW,
        },
        wm("begin-move", Action::BeginMove, vec!["<Alt>F7"]),
        wm("panel-run-dialog", Action::RunDialog, vec!["<Alt>F2"]),
        wm("begin-resize", Action::BeginResize, vec!["<Alt>F8"]),
        // GNOME binds these in NORMAL|OVERVIEW|LOCK|UNLOCK|LOGIN
        // (windowManager.js `_startA11ySwitcher`); the lock screen
        // shows no panel here, so NORMAL|OVERVIEW.
        Spec {
            schema: Schema::Wm,
            key: "switch-panels".into(),
            action: Action::FocusPanel { backward: false },
            defaults: vec!["<Control><Alt>Tab"],
            modes: NORMAL_OVERVIEW,
        },
        Spec {
            schema: Schema::Wm,
            key: "switch-panels-backward".into(),
            action: Action::FocusPanel { backward: true },
            defaults: vec!["<Shift><Control><Alt>Tab"],
            modes: NORMAL_OVERVIEW,
        },
        wm(
            "switch-to-workspace-1",
            Action::Workspace(Target::First),
            vec!["<Super>Home"],
        ),
        wm(
            "switch-to-workspace-last",
            Action::Workspace(Target::Last),
            vec!["<Super>End"],
        ),
        wm(
            "switch-to-workspace-left",
            Action::Workspace(Target::Left),
            vec![
                "<Super>Page_Up",
                "<Super>KP_Prior",
                "<Super><Alt>Left",
                "<Control><Alt>Left",
            ],
        ),
        wm(
            "switch-to-workspace-right",
            Action::Workspace(Target::Right),
            vec![
                "<Super>Page_Down",
                "<Super>KP_Next",
                "<Super><Alt>Right",
                "<Control><Alt>Right",
            ],
        ),
        // GNOME 51 binds only workspace 1 by default; 2-12 exist for
        // the user's own accelerators.
        wm("toggle-above", Action::ToggleAbove, vec![]),
        wm("toggle-on-all-workspaces", Action::ToggleSticky, vec![]),
        wm(
            "move-to-workspace-1",
            Action::MoveToWorkspace(Target::First),
            vec!["<Super><Shift>Home"],
        ),
        wm(
            "move-to-workspace-last",
            Action::MoveToWorkspace(Target::Last),
            vec!["<Super><Shift>End"],
        ),
        wm(
            "move-to-workspace-left",
            Action::MoveToWorkspace(Target::Left),
            vec![
                "<Super><Shift>Page_Up",
                "<Super><Shift>KP_Prior",
                "<Super><Shift><Alt>Left",
                "<Control><Shift><Alt>Left",
            ],
        ),
        wm(
            "move-to-workspace-right",
            Action::MoveToWorkspace(Target::Right),
            vec![
                "<Super><Shift>Page_Down",
                "<Super><Shift>KP_Next",
                "<Super><Shift><Alt>Right",
                "<Control><Shift><Alt>Right",
            ],
        ),
    ]);
    // Mutter 51's remaining window-manager keys (keybindings.c:2580-2657)
    // with gsettings-desktop-schemas 51's defaults.
    {
        use tuna_shell_control::{Direction as D, WindowAction as W, WindowPlace as P};
        let window = |key: &str, action, defaults: Vec<&'static str>| {
            wm(key, Action::Window(action), defaults)
        };
        specs.extend([
            window("toggle-fullscreen", W::ToggleFullscreen, vec![]),
            window("always-on-top", W::ToggleAbove, vec![]),
            window("raise", W::Raise, vec![]),
            window("lower", W::Lower, vec![]),
            window("raise-or-lower", W::RaiseOrLower, vec![]),
            window("maximize-vertically", W::MaximizeVertically, vec![]),
            window("maximize-horizontally", W::MaximizeHorizontally, vec![]),
            window("show-desktop", W::ToggleShowDesktop, vec![]),
            window(
                "move-to-monitor-left",
                W::MoveToMonitor { direction: D::Left },
                vec!["<Super><Shift>Left"],
            ),
            window(
                "move-to-monitor-right",
                W::MoveToMonitor {
                    direction: D::Right,
                },
                vec!["<Super><Shift>Right"],
            ),
            window(
                "move-to-monitor-up",
                W::MoveToMonitor { direction: D::Up },
                vec!["<Super><Shift>Up"],
            ),
            window(
                "move-to-monitor-down",
                W::MoveToMonitor { direction: D::Down },
                vec!["<Super><Shift>Down"],
            ),
        ]);
        for (key, place) in [
            ("move-to-corner-nw", P::NorthWest),
            ("move-to-corner-ne", P::NorthEast),
            ("move-to-corner-sw", P::SouthWest),
            ("move-to-corner-se", P::SouthEast),
            ("move-to-side-n", P::North),
            ("move-to-side-s", P::South),
            ("move-to-side-e", P::East),
            ("move-to-side-w", P::West),
            ("move-to-center", P::Center),
        ] {
            specs.push(window(key, W::MoveTo { place }, vec![]));
        }
        specs.extend([
            wm(
                "switch-to-workspace-up",
                Action::WorkspaceInColumn(Target::Left),
                vec!["<Control><Alt>Up"],
            ),
            wm(
                "switch-to-workspace-down",
                Action::WorkspaceInColumn(Target::Right),
                vec!["<Control><Alt>Down"],
            ),
            wm(
                "move-to-workspace-up",
                Action::MoveToWorkspaceInColumn(Target::Left),
                vec!["<Control><Shift><Alt>Up"],
            ),
            wm(
                "move-to-workspace-down",
                Action::MoveToWorkspaceInColumn(Target::Right),
                vec!["<Control><Shift><Alt>Down"],
            ),
            wm(
                "cycle-panels",
                Action::Swallow,
                vec!["<Control><Alt>Escape"],
            ),
            wm(
                "cycle-panels-backward",
                Action::Swallow,
                vec!["<Shift><Control><Alt>Escape"],
            ),
        ]);
    }
    for n in 2..=12u32 {
        specs.push(Spec {
            schema: Schema::Wm,
            key: format!("switch-to-workspace-{n}"),
            action: Action::Workspace(Target::Index(n - 1)),
            defaults: vec![],
            modes: NORMAL_OVERVIEW,
        });
        specs.push(Spec {
            schema: Schema::Wm,
            key: format!("move-to-workspace-{n}"),
            action: Action::MoveToWorkspace(Target::Index(n - 1)),
            defaults: vec![],
            modes: NORMAL_OVERVIEW,
        });
    }
    for n in 1..=9u8 {
        specs.push(Spec {
            schema: Schema::Shell,
            key: format!("switch-to-application-{n}"),
            action: Action::SwitchToApplication(n),
            defaults: vec![DIGIT_DEFAULTS[usize::from(n - 1)]],
            modes: NORMAL_OVERVIEW,
        });
        specs.push(Spec {
            schema: Schema::Shell,
            key: format!("open-new-window-application-{n}"),
            action: Action::OpenNewWindow(n),
            defaults: vec![NEW_WINDOW_DEFAULTS[usize::from(n - 1)]],
            modes: NORMAL_OVERVIEW,
        });
    }
    specs
}

/// A bound accelerator: its action, accelerator string, modes and
/// GNOME grab flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    pub action: Action,
    pub accelerator: String,
    pub modes: u32,
    pub flags: u32,
}

impl Action {
    /// The `MetaKeyBindingFlags` GNOME grabs this action with: the
    /// magnifier and screen reader toggles ignore autorepeat
    /// (`shortcuts-list.h` at gsd 51.0), so holding the chord flips once.
    pub fn grab_flags(self) -> u32 {
        use tuna_shell_control::WindowAction as W;
        match self {
            Action::ToggleMagnifier | Action::ToggleScreenReader => {
                tuna_shell_control::GRAB_IGNORE_AUTOREPEAT
            }
            // Holding the chord opens one window.
            Action::NewWindowOfFocusedApp => tuna_shell_control::GRAB_IGNORE_AUTOREPEAT,
            // Holding the chord blanks once: input meanwhile wakes for good.
            Action::PowerOffMonitors => tuna_shell_control::GRAB_IGNORE_AUTOREPEAT,
            // Holding the chord toggles once.
            Action::FloatingLayer(_) => tuna_shell_control::GRAB_IGNORE_AUTOREPEAT,
            Action::SpeakSelection | Action::ReadWindow | Action::Dictate => {
                tuna_shell_control::GRAB_IGNORE_AUTOREPEAT
            }
            // META_KEY_BINDING_IGNORE_AUTOREPEAT in mutter 51's
            // keybindings.c: holding the chord acts once.
            Action::Window(
                W::ToggleFullscreen
                | W::Raise
                | W::Lower
                | W::RaiseOrLower
                | W::MaximizeVertically
                | W::MaximizeHorizontally
                | W::MoveTo { .. }
                | W::ToggleAbove
                // Tuna's own quarter toggles (#1644), for the same reason.
                | W::ToggleTiledTopLeft
                | W::ToggleTiledTopRight
                | W::ToggleTiledBottomLeft
                | W::ToggleTiledBottomRight
                | W::ToggleMosaicFloat,
            ) => tuna_shell_control::GRAB_IGNORE_AUTOREPEAT,
            _ => 0,
        }
    }
}

/// The current bindings: each key's accelerators from its GNOME schema
/// (`shell`, `wm` or `mutter`) when installed, else GNOME 51's defaults.
/// The media-keys schema's keys (volume, mic-mute, screensaver, magnifier) are
/// gnome-settings-daemon's in GNOME: while `gsd_media_keys` runs it grabs
/// them through org.gnome.Shell, so the shell binds none of them and the
/// grabs cannot collide. Without it (the nested preview, which starts no
/// session services) the shell keeps its native subset.
pub fn bindings(
    shell: Option<&gio::Settings>,
    wm: Option<&gio::Settings>,
    mutter: Option<&gio::Settings>,
    media: Option<&gio::Settings>,
    gsd_media_keys: bool,
    clipboard: &[String],
) -> Vec<Binding> {
    // Tuna's clipboard history shortcut wins over the same chord in
    // GNOME's own bindings, so an image can give it Super+V (Ohio does)
    // even where GNOME's schema is not installed and its default
    // toggle-message-tray ['<Super>v', '<Super>m'] applies; the other
    // accelerators of that key keep working.
    let taken: Vec<String> = clipboard.iter().map(|a| a.to_ascii_lowercase()).collect();
    let clipboard = clipboard.iter().map(|accelerator| Binding {
        action: Action::ToggleClipboardHistory,
        accelerator: accelerator.clone(),
        modes: NORMAL_OVERVIEW,
        flags: Action::ToggleClipboardHistory.grab_flags(),
    });
    specs()
        .into_iter()
        .filter(|spec| !(gsd_media_keys && spec.schema == Schema::Media))
        .flat_map(|spec| {
            let settings = match spec.schema {
                Schema::Shell => shell,
                Schema::Wm => wm,
                Schema::Mutter => mutter,
                Schema::Media => media,
            };
            let has = settings
                .and_then(|s| s.settings_schema())
                .is_some_and(|schema| schema.has_key(&spec.key));
            let accels: Vec<String> = match settings {
                Some(s) if has => s.strv(&spec.key).iter().map(|a| a.to_string()).collect(),
                _ => spec.defaults.iter().map(|a| (*a).to_owned()).collect(),
            };
            accels
                .into_iter()
                .filter(|a| !a.is_empty())
                .map(move |accelerator| Binding {
                    action: spec.action,
                    accelerator,
                    modes: spec.modes,
                    flags: spec.action.grab_flags(),
                })
        })
        .filter(|binding| !taken.contains(&binding.accelerator.to_ascii_lowercase()))
        .chain(clipboard)
        .collect()
}

/// The shell's bindings that exist only in scroll mode: PaperWM's
/// `new-window` on Super+Return.
pub fn scroll_bindings(scrolling: bool) -> Vec<Binding> {
    let action = Action::NewWindowOfFocusedApp;
    scrolling
        .then(|| Binding {
            action,
            accelerator: "<Super>Return".to_owned(),
            modes: MODE_NORMAL,
            flags: action.grab_flags(),
        })
        .into_iter()
        .collect()
}

/// Add [`scroll_bindings`] to `list`. While they are active they win over
/// any other binding of the same accelerator, as the clipboard chord does
/// in [`bindings`].
pub fn add_scroll_bindings(list: &mut Vec<Binding>, scrolling: bool) {
    let ours = scroll_bindings(scrolling);
    list.retain(|binding| {
        !ours
            .iter()
            .any(|own| own.accelerator.eq_ignore_ascii_case(&binding.accelerator))
    });
    list.extend(ours);
}

/// Give the up and down workspace keys their meaning in the current
/// layout: the previous and next workspace in scroll mode, nothing in the
/// others. They stay in `list` either way, so the chord never reaches the
/// focused app.
pub fn resolve_layout_actions(list: &mut [Binding], scrolling: bool) {
    for binding in list {
        binding.action = match binding.action {
            Action::WorkspaceInColumn(target) if scrolling => Action::Workspace(target),
            Action::MoveToWorkspaceInColumn(target) if scrolling => Action::MoveToWorkspace(target),
            Action::WorkspaceInColumn(_) | Action::MoveToWorkspaceInColumn(_) => Action::Swallow,
            action => action,
        };
    }
}

/// The app [`Action::NewWindowOfFocusedApp`] opens a window of: the
/// focused window's, unless no desktop file claims it or it has a single
/// main window.
pub fn new_window_app<'a>(
    apps: &'a tuna_shell_host::apps::AppProvider,
    focused_app_id: Option<&str>,
) -> Option<&'a tuna_shell_host::apps::AppEntry> {
    crate::providers::window_entry(apps, focused_app_id?)
        .filter(|entry| entry.can_open_new_window())
}

/// Whether a fired binding runs while Ctrl+Alt+Tab holds the bar's
/// exclusive keyboard (`mode`: the `MODE_*` bit it fired in). Session
/// chords pause while held: a NORMAL/OVERVIEW fire then is spurious
/// (the hold owns the keyboard), so only the hold's own chord —
/// re-anchoring the bar — and the lock screen stay live. POPUP-mode
/// system keys (volume, brightness) keep working: the hold lets them
/// through, as the compositor's popup mode does.
pub fn runs_while_panel_held(action: Action, mode: u32) -> bool {
    if mode != MODE_NORMAL && mode != MODE_OVERVIEW {
        return true;
    }
    matches!(action, Action::FocusPanel { .. } | Action::LockScreen)
}

/// The switcher's keys (`switch-applications`, `switch-group` and
/// their backward keys) from the window-manager schema when installed,
/// else GNOME 51's defaults. The compositor drives the switcher from
/// them: it holds the popup open while the chord's modifiers are held.
pub fn switcher_keys(wm: Option<&gio::Settings>) -> Vec<(String, SwitcherKeyKind)> {
    switcher_specs()
        .into_iter()
        .flat_map(|(key, kind, defaults)| {
            let has = wm
                .and_then(|s| s.settings_schema())
                .is_some_and(|schema| schema.has_key(key));
            let accels: Vec<String> = match wm {
                Some(s) if has => s.strv(key).iter().map(|a| a.to_string()).collect(),
                _ => defaults.iter().map(|a| (*a).to_owned()).collect(),
            };
            accels
                .into_iter()
                .filter(|a| !a.is_empty())
                .map(move |a| (a, kind))
        })
        .collect()
}

/// The switcher's keys, their kinds and GNOME 51's defaults.
fn switcher_specs() -> Vec<(&'static str, SwitcherKeyKind, Vec<&'static str>)> {
    use SwitcherKeyKind as K;
    let mut keys: Vec<(&str, K, Vec<&str>)> = vec![
        (
            "switch-applications",
            K::Applications,
            vec!["<Super>Tab", "<Alt>Tab"],
        ),
        (
            "switch-applications-backward",
            K::ApplicationsBackward,
            vec!["<Shift><Super>Tab", "<Shift><Alt>Tab"],
        ),
        (
            "switch-group",
            K::Group,
            vec!["<Super>Above_Tab", "<Alt>Above_Tab"],
        ),
        (
            "switch-group-backward",
            K::GroupBackward,
            vec!["<Shift><Super>Above_Tab", "<Shift><Alt>Above_Tab"],
        ),
    ];
    keys.extend([
        ("switch-windows", K::Windows, vec![]),
        ("switch-windows-backward", K::WindowsBackward, vec![]),
        ("cycle-windows", K::CycleWindows, vec!["<Alt>Escape"]),
        (
            "cycle-windows-backward",
            K::CycleWindowsBackward,
            vec!["<Shift><Alt>Escape"],
        ),
        ("cycle-group", K::CycleGroup, vec!["<Alt>F6"]),
        (
            "cycle-group-backward",
            K::CycleGroupBackward,
            vec!["<Shift><Alt>F6"],
        ),
    ]);
    keys
}

/// Every key the shell registers: its schema id, key and GNOME 51
/// defaults (the parity table in docs/keybinding-parity.md).
#[cfg(test)]
pub fn registered() -> Vec<(&'static str, String, Vec<&'static str>)> {
    let mut keys: Vec<_> = specs()
        .into_iter()
        .map(|spec| {
            let schema = match spec.schema {
                Schema::Shell => SCHEMA,
                Schema::Wm => WM_SCHEMA,
                Schema::Mutter => MUTTER_SCHEMA,
                Schema::Media => MEDIA_SCHEMA,
            };
            (schema, spec.key, spec.defaults)
        })
        .collect();
    keys.extend(
        switcher_specs()
            .into_iter()
            .map(|(key, _, defaults)| (WM_SCHEMA, key.to_owned(), defaults)),
    );
    keys
}

/// A switcher accelerator as the compositor matches it: Mutter's
/// `Above_Tab` becomes [`KEYSYM_ABOVE_TAB`], the key above Tab.
pub fn parse_switcher_key(accelerator: &str, kind: SwitcherKeyKind) -> Option<SwitcherKey> {
    let (accelerator, above_tab) = match accelerator.strip_suffix("Above_Tab") {
        Some(mods) => (format!("{mods}Tab"), true),
        None => (accelerator.to_owned(), false),
    };
    let (keysym, mods) = crate::shell_dbus::parse_accelerator(&accelerator)?;
    Some(SwitcherKey {
        keysym: if above_tab { KEYSYM_ABOVE_TAB } else { keysym },
        mods,
        kind,
    })
}

/// GNOME Shell's keybinding schema, when installed.
pub fn settings() -> Option<gio::Settings> {
    schema(SCHEMA)
}

/// GNOME's window-manager keybinding schema, when installed.
pub fn wm_settings() -> Option<gio::Settings> {
    schema(WM_SCHEMA)
}

/// Mutter's keybinding schema, when installed.
pub fn media_settings() -> Option<gio::Settings> {
    schema(MEDIA_SCHEMA)
}

pub fn mutter_settings() -> Option<gio::Settings> {
    schema(MUTTER_SCHEMA)
}

fn schema(id: &str) -> Option<gio::Settings> {
    let source = gio::SettingsSchemaSource::default()?;
    source.lookup(id, true)?;
    Some(gio::Settings::new(id))
}

/// GNOME's configurable percentage step (precise bindings always use 2%).
pub fn volume_step(media: Option<&gio::Settings>) -> f64 {
    media
        .filter(|s| {
            s.settings_schema()
                .is_some_and(|schema| schema.has_key("volume-step"))
        })
        .map_or(6.0, |s| f64::from(s.int("volume-step").clamp(1, 20)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_workspace_key_at_an_edge_reports_it() {
        let ws = [0, 1, 2];
        let fixed = None;
        let go = |target: Target, active| target.destination(active, &ws, &[0, 1], fixed);
        // Left on the first workspace, Right on the last.
        assert_eq!(
            edge_direction(Target::Left, 0, go(Target::Left, 0)),
            Some(-1)
        );
        assert_eq!(
            edge_direction(Target::Right, 2, go(Target::Right, 2)),
            Some(1)
        );
        // A real switch, or a key that is not a step, has no edge.
        assert_eq!(edge_direction(Target::Left, 1, go(Target::Left, 1)), None);
        assert_eq!(edge_direction(Target::Right, 0, go(Target::Right, 0)), None);
        assert_eq!(edge_direction(Target::First, 0, go(Target::First, 0)), None);
        assert_eq!(edge_direction(Target::Last, 2, go(Target::Last, 2)), None);
        // A fixed count clamps Right at its last workspace too.
        let last = Target::Right.destination(2, &[0, 1, 2], &[0, 1, 2], Some(3));
        assert_eq!(edge_direction(Target::Right, 2, last), Some(1));
    }

    #[test]
    fn prepend_popup_counts_moved_window_on_zero() {
        // A lone window on workspace 0 moves to the new 0: no extra dot.
        assert_eq!(prepended_workspace(0, true), 0);
        assert_eq!(prepended_workspace(0, false), 1);
        assert_eq!(prepended_workspace(2, false), 3);
    }

    #[test]
    fn prepends_only_for_left_on_first_dynamic_workspace() {
        let ws = [0, 1, 2];
        assert!(prepends_on_move(Target::Left, 0, &ws, None));
        assert!(!prepends_on_move(Target::Left, 0, &ws, Some(3)));
        assert!(!prepends_on_move(Target::Right, 0, &ws, None));
        assert!(!prepends_on_move(Target::Left, 1, &ws, None));
    }

    #[test]
    fn numbered_workspaces_2_to_12_register_unbound_and_resolve_by_index() {
        let specs = specs();
        for n in 2..=12u32 {
            for (prefix, move_) in [
                ("switch-to-workspace-", false),
                ("move-to-workspace-", true),
            ] {
                let spec = specs
                    .iter()
                    .find(|s| s.key == format!("{prefix}{n}"))
                    .unwrap();
                let target = Target::Index(n - 1);
                assert_eq!(
                    spec.action,
                    if move_ {
                        Action::MoveToWorkspace(target)
                    } else {
                        Action::Workspace(target)
                    }
                );
                assert!(spec.defaults.is_empty());
            }
        }
        // Occupied 0,1 -> workspaces 0..=2 exist (one trailing empty).
        let ws = [0, 1, 2];
        assert_eq!(Target::Index(2).resolve(0, &ws, &[0, 1]), Some(2));
        assert_eq!(Target::Index(3).resolve(0, &ws, &[0, 1]), None);
        assert_eq!(Target::Index(3).destination(1, &ws, &[0, 1], None), 1);
        assert_eq!(Target::Index(3).destination(0, &ws, &[], Some(3)), 0);
        assert!(specs.iter().any(|s| s.key == "toggle-above"));
        assert!(specs.iter().any(|s| s.key == "toggle-on-all-workspaces"));
    }

    #[test]
    fn workspace_targets_resolve_like_mutter() {
        let ws = [0, 1, 2];
        assert_eq!(Target::First.resolve(1, &ws, &[0, 1]), Some(0));
        assert_eq!(Target::Last.resolve(0, &ws, &[0, 1]), Some(2));
        assert_eq!(Target::Left.resolve(0, &ws, &[0]), None);
        assert_eq!(Target::Left.resolve(2, &ws, &[0]), Some(1));
        assert_eq!(Target::Right.resolve(1, &ws, &[0]), Some(2));
        // Right on the last workspace does not open a new one.
        assert_eq!(Target::Right.resolve(2, &ws, &[0]), None);
        // Occupied last workspace: the trailing empty one is still reachable.
        assert_eq!(Target::Right.resolve(1, &[0, 1], &[0, 1]), Some(2));
        assert_eq!(Target::Right.resolve(2, &[0, 1], &[0, 1]), None);
        // Everything on the first workspace: Last is the empty one after.
        assert_eq!(Target::Last.resolve(0, &[0], &[0]), Some(1));
    }

    #[test]
    fn workspace_keys_at_the_ends_stay_put_for_the_popup() {
        // Left on the first workspace: nowhere to go, the popup shows it.
        assert_eq!(Target::Left.destination(0, &[0, 1], &[0], None), 0);
        // Right on the last fixed workspace stays; within the count moves.
        assert_eq!(Target::Right.destination(3, &[0, 1, 2, 3], &[], Some(4)), 3);
        assert_eq!(Target::Right.destination(2, &[0, 1, 2, 3], &[], Some(4)), 3);
        assert_eq!(Target::Last.destination(0, &[0, 1, 2, 3], &[], Some(4)), 3);
        assert_eq!(Target::First.destination(2, &[0, 1, 2, 3], &[], Some(4)), 0);
        assert_eq!(Target::Left.destination(2, &[0, 1, 2], &[0], None), 1);
        // Dynamic workspaces: Right past the trailing empty one stays put.
        assert_eq!(Target::Right.destination(2, &[0, 1, 2], &[0, 1], None), 2);
    }

    #[test]
    fn switcher_keys_default_and_parse_like_mutter() {
        use tuna_shell_control::{MOD_ALT, MOD_LOGO, MOD_SHIFT};
        let keys: Vec<SwitcherKey> = switcher_keys(None)
            .iter()
            .filter_map(|(a, kind)| parse_switcher_key(a, *kind))
            .collect();
        assert_eq!(keys.len(), 12);
        let tab = 0xff09;
        assert_eq!(
            keys[1],
            SwitcherKey {
                keysym: tab,
                mods: MOD_ALT,
                kind: SwitcherKeyKind::Applications
            }
        );
        assert_eq!(
            keys[2],
            SwitcherKey {
                keysym: tab,
                mods: MOD_SHIFT | MOD_LOGO,
                kind: SwitcherKeyKind::ApplicationsBackward
            }
        );
        assert_eq!(
            keys[4],
            SwitcherKey {
                keysym: KEYSYM_ABOVE_TAB,
                mods: MOD_LOGO,
                kind: SwitcherKeyKind::Group
            }
        );
        assert_eq!(
            parse_switcher_key("<Control>grave", SwitcherKeyKind::Group).map(|k| k.keysym),
            Some(0x60)
        );
    }

    #[test]
    fn gnome_51_defaults_without_the_schema() {
        let all = bindings(None, None, None, None, false, &[]);
        let find = |action| {
            all.iter()
                .filter(|b| b.action == action)
                .map(|b| b.accelerator.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(find(Action::LockScreen), ["<Super>l"]);
        assert_eq!(
            find(Action::VolumeUp { precise: false }),
            ["XF86AudioRaiseVolume", "<Ctrl>XF86AudioRaiseVolume",]
        );
        assert_eq!(find(Action::VolumeMute), ["XF86AudioMute"]);
        assert_eq!(find(Action::ToggleMagnifier), ["<Alt><Super>8"]);
        assert_eq!(find(Action::ToggleScreenReader), ["<Alt><Super>s"]);
        assert_eq!(
            find(Action::MagnifierZoom { zoom_in: true }),
            ["<Alt><Super>equal"]
        );
        assert_eq!(
            find(Action::MagnifierZoom { zoom_in: false }),
            ["<Alt><Super>minus"]
        );
        let toggles =
            |action| matches!(action, Action::ToggleMagnifier | Action::ToggleScreenReader);
        for binding in all
            .iter()
            .filter(|b| toggles(b.action) || matches!(b.action, Action::MagnifierZoom { .. }))
        {
            // SHELL_ACTION_MODE_ALL: they work on the lock screen too.
            assert_eq!(binding.modes, ALL);
            assert_eq!(
                binding.flags & tuna_shell_control::GRAB_IGNORE_AUTOREPEAT != 0,
                toggles(binding.action)
            );
        }
        assert!(all
            .iter()
            .filter(|b| !toggles(b.action))
            .all(|b| b.flags == 0));
        assert_eq!(find(Action::VolumeMuteQuiet), ["<Alt>XF86AudioMute"]);
        assert_eq!(
            find(Action::VolumeUpQuiet),
            [
                "<Alt>XF86AudioRaiseVolume",
                "<Alt><Ctrl>XF86AudioRaiseVolume"
            ]
        );
        assert_eq!(
            find(Action::VolumeDownQuiet),
            [
                "<Alt>XF86AudioLowerVolume",
                "<Alt><Ctrl>XF86AudioLowerVolume"
            ]
        );
        assert_eq!(find(Action::MicrophoneMute), ["XF86AudioMicMute"]);
        assert_eq!(volume_step(None), 6.0);
        assert_eq!(find(Action::ToggleApplicationView), ["<Super>a"]);
        assert_eq!(find(Action::ToggleMessageTray), ["<Super>v", "<Super>m"]);
        assert_eq!(find(Action::ToggleQuickSettings), ["<Super>s"]);
        assert!(find(Action::ToggleOverview).is_empty());
        assert_eq!(find(Action::SwitchToApplication(3)), ["<Super>3"]);
        assert_eq!(find(Action::OpenNewWindow(9)), ["<Super><Control>9"]);
        assert_eq!(find(Action::BrightnessUp), ["XF86MonBrightnessUp"]);
        assert_eq!(find(Action::ShowScreenshotUi), ["Print"]);
        assert_eq!(find(Action::ShowScreenRecordingUi), ["<Ctrl><Shift><Alt>R"]);
        assert_eq!(find(Action::WindowMenu), ["<Alt>space"]);
        assert_eq!(find(Action::RunDialog), ["<Alt>F2"]);
        assert_eq!(
            find(Action::FocusPanel { backward: false }),
            ["<Control><Alt>Tab"]
        );
        assert_eq!(
            find(Action::FocusPanel { backward: true }),
            ["<Shift><Control><Alt>Tab"]
        );
        // GNOME 51's defaults for the keys the compositor used to own.
        assert_eq!(find(Action::Maximize), ["<Super>Up"]);
        assert_eq!(find(Action::Unmaximize), ["<Super>Down", "<Alt>F5"]);
        assert_eq!(find(Action::Minimize), ["<Super>h"]);
        assert_eq!(find(Action::BeginMove), ["<Alt>F7"]);
        assert_eq!(find(Action::BeginResize), ["<Alt>F8"]);
        assert_eq!(find(Action::Close), ["<Alt>F4"]);
        assert_eq!(find(Action::TileLeft), ["<Super>Left"]);
        assert_eq!(find(Action::TileRight), ["<Super>Right"]);
        assert_eq!(find(Action::SwitchMonitor), ["<Super>p", "XF86Display"]);
        assert_eq!(find(Action::RotateMonitor), ["XF86RotateWindows"]);
        assert_eq!(
            find(Action::NextInputSource),
            ["<Super>space", "XF86Keyboard"]
        );
        assert_eq!(
            find(Action::PreviousInputSource),
            ["<Shift><Super>space", "<Shift>XF86Keyboard"]
        );
        assert_eq!(find(Action::Workspace(Target::Last)), ["<Super>End"]);
        assert_eq!(
            find(Action::MoveToWorkspace(Target::Right)),
            [
                "<Super><Shift>Page_Down",
                "<Super><Shift>KP_Next",
                "<Super><Shift><Alt>Right",
                "<Control><Shift><Alt>Right"
            ]
        );
        assert_eq!(find(Action::Workspace(Target::Left))[0], "<Super>Page_Up");
        let brightness = all
            .iter()
            .find(|b| b.action == Action::BrightnessUp)
            .unwrap();
        assert_ne!(
            brightness.modes & MODE_LOCK_SCREEN,
            0,
            "brightness keys work locked"
        );
        // The switch-monitor popup holds the keyboard exclusively, which
        // puts the compositor in popup mode: the binding must keep
        // matching there or a second press can never step the popup.
        let switch_monitor = all
            .iter()
            .find(|b| b.action == Action::SwitchMonitor)
            .unwrap();
        assert_eq!(
            switch_monitor.modes,
            MODE_NORMAL | MODE_OVERVIEW | MODE_POPUP,
            "switch-monitor fires in normal, overview and popup modes"
        );
        // Every default parses into a grabbable key.
        for b in &all {
            assert!(
                crate::shell_dbus::parse_accelerator(&b.accelerator).is_some(),
                "{}",
                b.accelerator
            );
        }
    }

    #[test]
    fn gsd_media_keys_owns_every_media_schema_key_and_nothing_else() {
        let native = bindings(None, None, None, None, false, &[]);
        let standing_down = bindings(None, None, None, None, true, &[]);
        let media = [
            Action::LockScreen,
            Action::VolumeUp { precise: false },
            Action::VolumeUp { precise: true },
            Action::VolumeDown { precise: false },
            Action::VolumeDown { precise: true },
            Action::VolumeMute,
            Action::VolumeUpQuiet,
            Action::VolumeDownQuiet,
            Action::VolumeMuteQuiet,
            Action::MicrophoneMute,
            Action::ToggleMagnifier,
            Action::ToggleScreenReader,
            Action::MagnifierZoom { zoom_in: true },
            Action::MagnifierZoom { zoom_in: false },
        ];
        for action in media {
            assert!(native.iter().any(|b| b.action == action), "{action:?}");
            assert!(
                !standing_down.iter().any(|b| b.action == action),
                "{action:?} still bound beside gsd-media-keys"
            );
        }
        // GNOME Shell's own keys stay the shell's: brightness lives in
        // org.gnome.shell.keybindings in GNOME 51, not in gsd.
        let rest: Vec<_> = native
            .iter()
            .filter(|b| !media.contains(&b.action))
            .cloned()
            .collect();
        assert_eq!(standing_down, rest);
        assert!(standing_down
            .iter()
            .any(|b| b.action == Action::BrightnessUp && b.accelerator == "XF86MonBrightnessUp"));
        // Nothing left in the shell's reserved set grabs a gsd key.
        for b in &standing_down {
            assert!(!b.accelerator.contains("XF86Audio"), "{b:?}");
            assert_ne!(b.accelerator, "<Super>l");
        }
    }

    #[test]
    fn panel_hold_pauses_session_chords_but_keeps_its_own_and_lock() {
        use tuna_shell_control::{MODE_LOCK_SCREEN, MODE_UNLOCK_SCREEN};
        // The G-PANEL-FOCUS regression: Super+S (NORMAL) must not run
        // while the bar holds the keyboard, in either session mode.
        for mode in [MODE_NORMAL, MODE_OVERVIEW] {
            assert!(!runs_while_panel_held(Action::ToggleQuickSettings, mode));
            assert!(!runs_while_panel_held(Action::ToggleMessageTray, mode));
            assert!(!runs_while_panel_held(Action::ToggleOverview, mode));
            assert!(!runs_while_panel_held(Action::SwitchToApplication(1), mode));
            assert!(!runs_while_panel_held(Action::WindowMenu, mode));
            // The hold's own chord re-anchors; the lock screen stays live.
            assert!(runs_while_panel_held(
                Action::FocusPanel { backward: false },
                mode
            ));
            assert!(runs_while_panel_held(
                Action::FocusPanel { backward: true },
                mode
            ));
            assert!(runs_while_panel_held(Action::LockScreen, mode));
        }
        // Popup-mode system keys and lock-screen fires pass through.
        for mode in [MODE_POPUP, MODE_LOCK_SCREEN, MODE_UNLOCK_SCREEN] {
            assert!(runs_while_panel_held(Action::ToggleQuickSettings, mode));
            assert!(runs_while_panel_held(Action::VolumeUpQuiet, mode));
            assert!(runs_while_panel_held(Action::LockScreen, mode));
        }
    }

    /// GNOME 51.1's own defaults, dumped from its session.
    const GNOME_51: &str = include_str!("testdata/gnome51-keybinding-defaults.txt");

    /// Keys of GNOME 51's keybinding schemas the shell does not grab, and
    /// who handles them instead.
    const NOT_GRABBED: &[(&str, &str)] = &[
        // The compositor's own, below every grab (crates/compositor).
        (
            "restore-shortcuts",
            "compositor: Super+Escape ends shortcut inhibition",
        ),
        (
            "cancel-input-capture",
            "compositor: Super+Shift+Escape ends input capture",
        ),
        (
            "switch-to-session-",
            "compositor (DRM): Ctrl+Alt+F1..F12 change VT",
        ),
        // GNOME's own toggle-overview is unbound in 51; the overlay key
        // (Super) opens the overview in the compositor.
        ("set-spew-mark", "debug only: Mutter 51 just logs a marker"),
        ("panel-main-menu", "deprecated: GNOME 51 ignores it"),
    ];

    #[test]
    fn every_gnome_51_keybinding_is_grabbed_with_gnome_51s_defaults() {
        let registered = registered();
        let mut checked = 0;
        for line in GNOME_51.lines().filter(|l| !l.starts_with('#')) {
            let mut parts = line.splitn(3, ' ');
            let (Some(schema), Some(key), Some(value)) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let Ok(variant) = glib::Variant::parse(None, value) else {
                continue;
            };
            let Some(defaults) = variant.get::<Vec<String>>() else {
                // Non-accelerator keys (volume-step, custom-keybindings).
                continue;
            };
            let ours = registered.iter().find(|(s, k, _)| *s == schema && k == key);
            match ours {
                Some((_, _, tuna)) => {
                    // gsd-media-keys keeps its defaults in the -static keys;
                    // the shell's native subset uses those, not the empty
                    // user-facing key.
                    if schema != MEDIA_SCHEMA {
                        assert_eq!(tuna, &defaults, "{schema} {key}");
                    }
                    checked += 1;
                }
                None if schema == MEDIA_SCHEMA => {
                    // gnome-settings-daemon's own: it grabs them through
                    // org.gnome.Shell.GrabAccelerators in every session.
                }
                None => assert!(
                    NOT_GRABBED.iter().any(|(k, _)| key.starts_with(k)),
                    "{schema} {key} {defaults:?} is neither grabbed nor listed"
                ),
            }
        }
        assert!(checked > 100, "{checked}");
    }

    /// docs/keybinding-parity.md "Legacy and debug keys" decides every
    /// window-manager key of GNOME 51 the shell does not register, and
    /// nothing else (#347).
    #[test]
    fn every_unregistered_wm_key_has_a_recorded_compatibility_decision() {
        let registered = registered();
        let expected: Vec<&str> = GNOME_51
            .lines()
            .filter_map(|line| line.strip_prefix(WM_SCHEMA)?.split_whitespace().next())
            .filter(|key| {
                !registered
                    .iter()
                    .any(|(schema, name, _)| *schema == WM_SCHEMA && name == key)
            })
            .collect();
        let doc = include_str!("../../../docs/keybinding-parity.md");
        let section = doc
            .split("\n## ")
            .find_map(|section| section.strip_prefix("Legacy and debug keys\n"))
            .expect("docs/keybinding-parity.md has a \"Legacy and debug keys\" section");
        let mut decided = Vec::new();
        for row in section.lines().filter(|line| line.starts_with("| `")) {
            let cells: Vec<&str> = row.trim_matches('|').split('|').map(str::trim).collect();
            let [key, decision, reason] = cells[..] else {
                panic!("three cells needed: {row}");
            };
            assert!(
                ["Honored", "Swallowed", "Deliberately unsupported"].contains(&decision),
                "{row}"
            );
            assert!(!reason.is_empty(), "{row}");
            decided.push(key.trim_matches('`'));
        }
        assert_eq!(decided, expected);
    }

    #[test]
    fn super_return_opens_a_new_window_in_scroll_mode_only() {
        assert!(scroll_bindings(false).is_empty());
        let on = scroll_bindings(true);
        assert_eq!(on.len(), 1);
        assert_eq!(on[0].action, Action::NewWindowOfFocusedApp);
        assert_eq!(on[0].accelerator, "<Super>Return");
        assert_eq!(on[0].modes, MODE_NORMAL);
        assert_eq!(on[0].flags, tuna_shell_control::GRAB_IGNORE_AUTOREPEAT);
        assert!(crate::shell_dbus::parse_accelerator(&on[0].accelerator).is_some());
    }

    #[test]
    fn scroll_mode_takes_super_return_from_other_bindings() {
        let other = |accelerator: &str| Binding {
            action: Action::RunDialog,
            accelerator: accelerator.to_owned(),
            modes: MODE_NORMAL,
            flags: 0,
        };
        let before = vec![other("<super>return"), other("<Alt>F2")];
        let mut list = before.clone();
        add_scroll_bindings(&mut list, false);
        assert_eq!(list, before);
        add_scroll_bindings(&mut list, true);
        let bound: Vec<_> = list
            .iter()
            .map(|b| (b.action, b.accelerator.as_str()))
            .collect();
        assert_eq!(
            bound,
            [
                (Action::RunDialog, "<Alt>F2"),
                (Action::NewWindowOfFocusedApp, "<Super>Return"),
            ]
        );
    }

    /// What each up/down workspace key does with `list` in a layout.
    fn vertical_keys(mut list: Vec<Binding>, scrolling: bool, accels: [&str; 4]) -> Vec<Action> {
        resolve_layout_actions(&mut list, scrolling);
        accels
            .iter()
            .map(|accel| {
                let mut bound = list.iter().filter(|b| b.accelerator == *accel);
                let action = bound.next().expect(accel).action;
                assert!(bound.next().is_none(), "{accel} is bound twice");
                action
            })
            .collect()
    }

    const VERTICAL_DEFAULTS: [&str; 4] = [
        "<Control><Alt>Up",
        "<Control><Alt>Down",
        "<Control><Shift><Alt>Up",
        "<Control><Shift><Alt>Down",
    ];
    const VERTICAL_ACTIONS: [Action; 4] = [
        Action::Workspace(Target::Left),
        Action::Workspace(Target::Right),
        Action::MoveToWorkspace(Target::Left),
        Action::MoveToWorkspace(Target::Right),
    ];

    #[test]
    fn up_and_down_workspace_keys_act_in_scroll_mode_only() {
        let all = bindings(None, None, None, None, false, &[]);
        assert_eq!(
            vertical_keys(all.clone(), true, VERTICAL_DEFAULTS),
            VERTICAL_ACTIONS
        );
        // Windowed and Mosaic: still grabbed, doing nothing, as in GNOME.
        assert_eq!(
            vertical_keys(all.clone(), false, VERTICAL_DEFAULTS),
            [Action::Swallow; 4]
        );
        // Nothing else depends on the layout, cycle-panels included.
        for scrolling in [true, false] {
            let mut list = all.clone();
            resolve_layout_actions(&mut list, scrolling);
            assert_eq!(list.len(), all.len());
            for (before, after) in all.iter().zip(&list) {
                if !VERTICAL_DEFAULTS.contains(&before.accelerator.as_str()) {
                    assert_eq!(before, after);
                }
            }
        }
    }

    #[test]
    fn up_and_down_workspace_keys_use_the_users_accelerators() {
        let _guard = crate::test_dispatch_guard();
        let keys = [
            ("switch-to-workspace-up", "<Super>F1"),
            ("switch-to-workspace-down", "<Super>F2"),
            ("move-to-workspace-up", "<Super>F3"),
            ("move-to-workspace-down", "<Super>F4"),
        ];
        let schema: String = keys
            .iter()
            .map(|(key, _)| format!("<key name='{key}' type='as'><default>[]</default></key>"))
            .collect();
        let fixture = crate::test_settings::SettingsFixture::new(&format!(
            "<schemalist><schema id='{WM_SCHEMA}' path='/org/gnome/desktop/wm/keybindings/'>\
             {schema}</schema></schemalist>"
        ));
        let wm = fixture.settings(WM_SCHEMA);
        for (key, accel) in keys {
            wm.set_strv(key, [accel]).unwrap();
        }
        let list = bindings(None, Some(&wm), None, None, false, &[]);
        assert!(!list
            .iter()
            .any(|b| VERTICAL_DEFAULTS.contains(&b.accelerator.as_str())));
        let accels = keys.map(|(_, accel)| accel);
        assert_eq!(vertical_keys(list.clone(), true, accels), VERTICAL_ACTIONS);
        assert_eq!(vertical_keys(list, false, accels), [Action::Swallow; 4]);
    }

    #[test]
    fn a_new_window_needs_a_focused_app_that_can_open_one() {
        let entry = |app_id: &str, single_main_window| tuna_shell_host::apps::AppEntry {
            app_id: app_id.to_owned(),
            name: app_id.to_owned(),
            generic_name: None,
            keywords: Vec::new(),
            argv: Vec::new(),
            icon: None,
            categories: Vec::new(),
            new_window: tuna_shell_host::apps::NewWindow {
                single_main_window,
                action_argv: None,
            },
            terminal: false,
            startup_wm_class: None,
        };
        let apps = tuna_shell_host::apps::AppProvider::new(vec![
            entry("org.example.Many", None),
            entry("org.example.Solo", Some(true)),
        ]);
        let opens = |app_id| new_window_app(&apps, app_id).map(|e| e.app_id.as_str());
        assert_eq!(opens(Some("org.example.Many")), Some("org.example.Many"));
        assert_eq!(opens(Some("org.example.Solo")), None);
        assert_eq!(opens(Some("org.example.Missing")), None);
        assert_eq!(opens(None), None);
    }

    #[test]
    fn the_clipboard_history_key_is_bound_only_when_given() {
        let none = bindings(None, None, None, None, false, &[]);
        assert!(!none
            .iter()
            .any(|b| b.action == Action::ToggleClipboardHistory));
        let on = bindings(
            None,
            None,
            None,
            None,
            false,
            &["<Super><Shift>v".to_owned()],
        );
        let found: Vec<_> = on
            .iter()
            .filter(|b| b.action == Action::ToggleClipboardHistory)
            .collect();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].accelerator, "<Super><Shift>v");
        assert_eq!(found[0].modes, MODE_NORMAL | MODE_OVERVIEW);
        // Ohio's Super+V takes the chord from the notification list,
        // which keeps Super+M.
        let ohio = bindings(None, None, None, None, false, &["<Super>v".to_owned()]);
        let tray: Vec<_> = ohio
            .iter()
            .filter(|b| b.action == Action::ToggleMessageTray)
            .map(|b| b.accelerator.as_str())
            .collect();
        assert_eq!(tray, ["<Super>m"]);
        let super_v: Vec<_> = ohio
            .iter()
            .filter(|b| b.accelerator == "<Super>v")
            .map(|b| b.action)
            .collect();
        assert_eq!(super_v, [Action::ToggleClipboardHistory]);
        // GNOME 51 binds no Super+Shift+V of its own.
        assert!(!none
            .iter()
            .any(|b| b.accelerator.eq_ignore_ascii_case("<Super><Shift>v")));
    }
}
