//! Tuna's desktop-wide keyboard shortcuts overlay (Super+?): every
//! shortcut the session honors as it is bound right now, in the shape of
//! an app's Ctrl+? shortcuts window, for the whole desktop.
//!
//! The content is live: each open reads the same GSettings the shell
//! grabs from (`org.gnome.shell.keybindings`,
//! `org.gnome.desktop.wm.keybindings`, `org.gnome.mutter.keybindings`,
//! `org.gnome.settings-daemon.plugins.media-keys` and its custom
//! shortcuts, Tuna's `org.tuna.shell.keybindings`) through
//! [`keybindings::bindings`] and [`keybindings::switcher_keys`], so a
//! rebound key shows its new chord, and an open overlay rebuilds when
//! any of them changes. Dakota's and Bluefin's overrides are dconf and
//! schema-override defaults of those same keys, so they show as set.
//! Scroll mode's shortcuts (`org.tuna.shell.strip.keybindings`) are read
//! the same way. The compositor's fixed chords (Super+Shift+T, Mosaic),
//! its Super+wheel binds and the touch gestures are listed beside them.
//! In scroll mode the list describes that layout: a chord a strip key takes
//! is not listed on another row, nor is Super+Up or Down, which the
//! compositor keeps, except on Maximize and Restore. One the switcher takes
//! first is not listed on the strip's, and the swipes are the ones the strip
//! settings give.
//!
//! The layout follows ChromeOS's shortcut viewer, drawn natively with
//! libadwaita: categories in a sidebar on the left, a search over the
//! action descriptions, each chord drawn as key caps like GTK's
//! `GtkShortcutLabel`, and a row of modifier caps: holding Super, Ctrl,
//! Alt or Shift (or toggling its cap) highlights the shortcuts that use
//! it. Every row is a labelled accessible row whose description speaks
//! the chord, so Orca reads "Maximize window, Super+Up". Escape or the
//! overlay's own key closes it. The surface asks for no output, and the
//! compositor opens [`NAMESPACE`] on the current monitor (the pointer's,
//! else the focused window's).
//!
//! Footer buttons start the whole tour, or Scrolling's or Mosaic's (#2015). It is an action, not
//! a shortcut, so it is not an [`Entry`] and stays up through any search.

use gio::prelude::*;

use tuna_shell_control::features::floating_layer::FloatingLayer;
use tuna_shell_control::scroll_chords::{WheelAxis, SCROLL_WHEEL_BINDS};
use tuna_shell_control::{
    SwitcherKeyKind, MODE_NORMAL, MODE_OVERVIEW, MOD_ALT, MOD_CTRL, MOD_LOGO, MOD_SHIFT,
};

use crate::clipboard;
use crate::keybindings::{self, Action, Binding, Target};
use crate::layout_mode::{self, Layout};
use crate::layout_tour::Swipes;

/// Tuna's own shell keybindings.
pub const SCHEMA: &str = "org.tuna.shell.keybindings";

/// Scroll mode's settings, its swipes' among them.
const SWIPE_SCHEMA: &str = "org.tuna.shell.strip";
/// What the overlay calls its own key.
pub const OWN_TITLE: &str = "Show keyboard shortcuts";
/// The overlay's key in [`SCHEMA`].
pub const KEY: &str = "show-keyboard-shortcuts";
/// [`KEY`]'s default, used too when the schema is not installed.
pub const DEFAULT_ACCELERATOR: &str = "<Super>question";
/// The layer-shell namespace (the compositor places it on the current
/// monitor).
pub const NAMESPACE: &str = "tuna-shortcuts";
/// The window title and its accessible name.
pub const TITLE: &str = "Keyboard Shortcuts";

const MUTTER_SCHEMA: &str = "org.gnome.mutter";
const CUSTOM_SCHEMA: &str = "org.gnome.settings-daemon.plugins.media-keys.custom-keybinding";

/// A sidebar category (ChromeOS's left column).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Category {
    Popular,
    Windows,
    Workspaces,
    Overview,
    Tiling,
    System,
    Media,
    Custom,
}

impl Category {
    pub const ALL: [Category; 8] = [
        Category::Popular,
        Category::Windows,
        Category::Workspaces,
        Category::Overview,
        Category::Tiling,
        Category::System,
        Category::Media,
        Category::Custom,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Category::Popular => "Popular",
            Category::Windows => "Windows",
            Category::Workspaces => "Workspaces",
            Category::Overview => "Overview & Apps",
            Category::Tiling => "Tiling & Scroll Mode",
            Category::System => "System",
            Category::Media => "Media & Hardware Keys",
            Category::Custom => "Custom Shortcuts",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Category::Popular => "starred-symbolic",
            Category::Windows => "focus-windows-symbolic",
            Category::Workspaces => "view-paged-symbolic",
            Category::Overview => "view-app-grid-symbolic",
            Category::Tiling => "view-dual-symbolic",
            Category::System => "emblem-system-symbolic",
            Category::Media => "audio-volume-high-symbolic",
            Category::Custom => "preferences-desktop-keyboard-shortcuts-symbolic",
        }
    }
}

/// One shortcut row: an action, every chord bound to it and its touch
/// gestures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub category: Category,
    pub title: String,
    /// Mutter accelerator strings, as bound.
    pub accels: Vec<String>,
    pub gestures: Vec<&'static str>,
    /// Only in scroll mode (the compositor's strip chords).
    pub scroll_mode: bool,
    /// Only in the Mosaic layout (`org.tuna.shell.wm layout-mode` = `mosaic`).
    pub mosaic: bool,
    /// Also listed under [`Category::Popular`].
    pub popular: bool,
}

impl Entry {
    fn new(category: Category, title: impl Into<String>) -> Self {
        Self {
            category,
            title: title.into(),
            accels: Vec::new(),
            gestures: Vec::new(),
            scroll_mode: false,
            mosaic: false,
            popular: false,
        }
    }

    /// Whether `held` (MOD_* bits, nonzero) are all in one of its chords.
    pub fn uses(&self, held: u32) -> bool {
        held != 0
            && self
                .accels
                .iter()
                .filter_map(|a| accel_mods(a))
                .any(|mods| mods & held == held)
    }

    /// Whether the search `query` finds it: its description, its keys
    /// or its gestures, ignoring case.
    pub fn matches(&self, query: &str) -> bool {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return true;
        }
        let words = query.split_whitespace().collect::<Vec<_>>();
        let haystack = format!(
            "{} {} {}",
            self.title,
            self.accels
                .iter()
                .filter_map(|a| key_caps(a))
                .map(|caps| caps.join("+"))
                .collect::<Vec<_>>()
                .join(" "),
            self.gestures.join(" ")
        )
        .to_lowercase();
        words.iter().all(|w| haystack.contains(w))
    }

    /// What a screen reader says after the title: every chord, then the
    /// gestures ("Super+Up or Alt+F10; gesture: …").
    pub fn spoken(&self) -> String {
        let chords: Vec<String> = self
            .accels
            .iter()
            .filter_map(|a| key_caps(a))
            .map(|caps| caps.join("+"))
            .collect();
        let mut out = chords.join(" or ");
        for gesture in &self.gestures {
            if !out.is_empty() {
                out.push_str("; ");
            }
            out.push_str("gesture: ");
            out.push_str(gesture);
        }
        if self.scroll_mode {
            out.push_str(" (scroll mode)");
        }
        if self.mosaic {
            out.push_str(" (Mosaic)");
        }
        out
    }
}

/// The key caps of a Mutter accelerator, modifiers first in GNOME's
/// order: `<Shift><Super>Page_Up` is Super, Shift, Page Up.
pub fn key_caps(accelerator: &str) -> Option<Vec<String>> {
    let mods = accel_mods(accelerator)?;
    let key = accelerator.rsplit('>').next()?.trim();
    let mut caps: Vec<String> = [
        (MOD_LOGO, "Super"),
        (MOD_CTRL, "Ctrl"),
        (MOD_ALT, "Alt"),
        (MOD_SHIFT, "Shift"),
    ]
    .iter()
    .filter(|(bit, _)| mods & bit != 0)
    .map(|(_, name)| (*name).to_owned())
    .collect();
    caps.push(key_label(key));
    Some(caps)
}

/// A key's cap text: printable keys as their character (`question` is
/// "?"), arrows as arrows, hardware keys by what they do.
pub fn key_label(name: &str) -> String {
    let named = match name {
        "Above_Tab" => "`",
        "space" => "Space",
        "Return" | "KP_Enter" | "ISO_Enter" => "Enter",
        "Escape" => "Esc",
        "BackSpace" => "Backspace",
        "Delete" => "Delete",
        "Insert" => "Insert",
        "Tab" => "Tab",
        "Page_Up" | "Prior" => "Page Up",
        "Page_Down" | "Next" => "Page Down",
        "Home" => "Home",
        "End" => "End",
        "Print" => "Print",
        WHEEL_VERTICAL => "Wheel ↑↓",
        WHEEL_HORIZONTAL => "Wheel ←→",
        "Up" => "↑",
        "Down" => "↓",
        "Left" => "←",
        "Right" => "→",
        "Super_L" | "Super_R" => "Super",
        "XF86AudioRaiseVolume" => "Volume Up",
        "XF86AudioLowerVolume" => "Volume Down",
        "XF86AudioMute" => "Mute",
        "XF86AudioMicMute" => "Mic Mute",
        "XF86AudioPlay" => "Play",
        "XF86AudioPause" => "Pause",
        "XF86AudioStop" => "Stop",
        "XF86AudioNext" => "Next Track",
        "XF86AudioPrev" => "Previous Track",
        "XF86MonBrightnessUp" => "Brightness Up",
        "XF86MonBrightnessDown" => "Brightness Down",
        "XF86MonBrightnessCycle" => "Brightness Cycle",
        "XF86KbdBrightnessUp" => "Keyboard Light Up",
        "XF86KbdBrightnessDown" => "Keyboard Light Down",
        "XF86WWW" => "Browser",
        "XF86PowerOff" => "Power",
        _ => "",
    };
    if !named.is_empty() {
        return named.to_owned();
    }
    if let Some(rest) = name.strip_prefix("XF86") {
        // XF86TouchpadToggle -> "Touchpad Toggle".
        let mut out = String::new();
        for (i, c) in rest.chars().enumerate() {
            if i > 0 && c.is_uppercase() {
                out.push(' ');
            }
            out.push(c);
        }
        return out;
    }
    if name.len() > 1 && name.starts_with('F') && name[1..].chars().all(|c| c.is_ascii_digit()) {
        return name.to_owned();
    }
    if let Some(c) =
        crate::keysyms::character(name).filter(|c| !c.is_control() && !c.is_whitespace())
    {
        return c.to_uppercase().collect();
    }
    name.replace('_', " ")
}

/// What a shell or window-manager binding is, where it goes, and whether
/// it is one of the popular few.
fn describe(action: Action) -> (Category, String, bool) {
    use Category as C;
    let s = |c: Category, t: &str| (c, t.to_owned(), false);
    let p = |c: Category, t: &str| (c, t.to_owned(), true);
    match action {
        Action::Maximize => p(C::Windows, "Maximize window"),
        Action::Unmaximize => s(C::Windows, "Restore window"),
        Action::ToggleMaximized => s(C::Windows, "Toggle maximization state"),
        Action::Minimize => p(C::Windows, "Hide window"),
        Action::Close => p(C::Windows, "Close window"),
        Action::WindowMenu => s(C::Windows, "Activate the window menu"),
        Action::BeginMove => s(C::Windows, "Move window"),
        Action::BeginResize => s(C::Windows, "Resize window"),
        Action::ToggleAbove => s(C::Windows, "Toggle window always on top"),
        Action::ToggleSticky => s(C::Windows, "Toggle window on all workspaces"),
        Action::TileLeft => p(C::Windows, "View split on left"),
        Action::TileRight => p(C::Windows, "View split on right"),
        Action::Workspace(target) => match target {
            Target::First => s(C::Workspaces, "Switch to workspace 1"),
            Target::Last => s(C::Workspaces, "Switch to last workspace"),
            Target::Left => p(C::Workspaces, "Move to workspace on the left"),
            Target::Right => p(C::Workspaces, "Move to workspace on the right"),
            Target::Index(i) => (
                C::Workspaces,
                format!("Switch to workspace {}", i + 1),
                false,
            ),
        },
        Action::MoveToWorkspace(target) => match target {
            Target::First => s(C::Workspaces, "Move window to workspace 1"),
            Target::Last => s(C::Workspaces, "Move window to last workspace"),
            Target::Left => s(C::Workspaces, "Move window one workspace to the left"),
            Target::Right => s(C::Workspaces, "Move window one workspace to the right"),
            Target::Index(i) => (
                C::Workspaces,
                format!("Move window to workspace {}", i + 1),
                false,
            ),
        },
        Action::ToggleOverview => p(C::Overview, "Show the overview"),
        Action::ToggleApplicationView => p(C::Overview, "Show all apps"),
        Action::RunDialog => s(C::Overview, "Show the run command prompt"),
        Action::SwitchToApplication(n) => {
            (C::Overview, format!("Switch to app {n} in the dash"), false)
        }
        Action::OpenNewWindow(n) => (
            C::Overview,
            format!("Open a new window of app {n} in the dash"),
            false,
        ),
        Action::NewWindowOfFocusedApp => s(C::Tiling, "Open a new window of the app"),
        Action::ToggleMessageTray => p(C::Overview, "Show the notification list"),
        Action::ToggleClipboardHistory => s(C::Overview, "Show clipboard history"),
        Action::ToggleQuickSettings => s(C::Overview, "Open the quick settings menu"),
        Action::FocusActiveNotification => s(C::Overview, "Focus the active notification"),
        Action::ShiftOverviewUp => s(C::Overview, "Move up through the overview"),
        Action::ShiftOverviewDown => s(C::Overview, "Move down through the overview"),
        Action::FocusPanel { backward: false } => s(C::Overview, "Switch system controls"),
        Action::FocusPanel { backward: true } => s(C::Overview, "Switch system controls backward"),
        Action::ShowKeyboardShortcuts => p(C::Overview, OWN_TITLE),
        Action::OpenAgent => s(C::Overview, "Open the default coding agent"),
        Action::SpeakSelection => s(C::System, "Speak the selection (Read Aloud)"),
        Action::ReadWindow => s(C::System, "Read the window aloud (Read Aloud)"),
        Action::Dictate => s(C::System, "Dictate into the focused text field"),
        Action::SwitchMonitor => s(C::System, "Switch monitor"),
        Action::RotateMonitor => s(C::System, "Rotate monitor"),
        Action::PowerOffMonitors => s(C::System, "Turn off the displays"),
        Action::FloatingLayer(FloatingLayer::ToggleLayer) => {
            s(C::Windows, "Hide or show the floating windows")
        }
        Action::FloatingLayer(FloatingLayer::ToggleRecent) => {
            s(C::Windows, "Hide or recall a floating window")
        }
        Action::LockScreen => p(C::System, "Lock screen"),
        Action::ShowScreenshotUi => p(C::System, "Take a screenshot interactively"),
        Action::ShowScreenRecordingUi => s(C::System, "Record a screencast interactively"),
        Action::Screenshot => s(C::System, "Take a screenshot"),
        Action::ScreenshotWindow => s(C::System, "Take a screenshot of a window"),
        Action::ToggleScreenReader => s(C::System, "Turn the screen reader on or off"),
        Action::ToggleMagnifier => s(C::System, "Turn zoom on or off"),
        Action::MagnifierZoom { zoom_in: true } => s(C::System, "Zoom in"),
        Action::MagnifierZoom { zoom_in: false } => s(C::System, "Zoom out"),
        Action::NextInputSource => p(C::System, "Switch to next input source"),
        Action::PreviousInputSource => s(C::System, "Switch to previous input source"),
        Action::VolumeUp { precise: false } => s(C::Media, "Volume up"),
        Action::VolumeUp { precise: true } => s(C::Media, "Volume up by a small step"),
        Action::VolumeDown { precise: false } => s(C::Media, "Volume down"),
        Action::VolumeDown { precise: true } => s(C::Media, "Volume down by a small step"),
        Action::VolumeMute => s(C::Media, "Mute or unmute the volume"),
        Action::VolumeUpQuiet => s(C::Media, "Volume up without the sound"),
        Action::VolumeDownQuiet => s(C::Media, "Volume down without the sound"),
        Action::VolumeMuteQuiet => s(C::Media, "Mute or unmute without the sound"),
        Action::MicrophoneMute => s(C::Media, "Mute or unmute the microphone"),
        Action::BrightnessUp => s(C::Media, "Increase screen brightness"),
        Action::BrightnessDown => s(C::Media, "Decrease screen brightness"),
        Action::BrightnessUpMonitor => s(C::Media, "Increase this monitor's brightness"),
        Action::BrightnessDownMonitor => s(C::Media, "Decrease this monitor's brightness"),
        Action::BrightnessCycle => s(C::Media, "Cycle screen brightness"),
        Action::BrightnessCycleMonitor => s(C::Media, "Cycle this monitor's brightness"),
        Action::Window(action) => describe_window(action),
        // The entry says these work in scroll mode only (`entries`).
        Action::WorkspaceInColumn(target) | Action::MoveToWorkspaceInColumn(target) => {
            let up = target == Target::Left;
            let title = match (action, up) {
                (Action::WorkspaceInColumn(_), true) => "Move to workspace above",
                (Action::WorkspaceInColumn(_), false) => "Move to workspace below",
                (_, true) => "Move window one workspace up",
                (_, false) => "Move window one workspace down",
            };
            s(C::Workspaces, title)
        }
        // GNOME grabs these so the chord does not reach the focused app,
        // even though the layout gives them nothing to do.
        Action::Swallow => s(C::System, "Reserved (does nothing)"),
    }
}

/// Mutter's other window keys, as `describe` lists them.
fn describe_window(action: tuna_shell_control::WindowAction) -> (Category, String, bool) {
    use tuna_shell_control::{Direction as D, WindowAction as W, WindowPlace as P};
    let s = |t: &str| (Category::Windows, t.to_owned(), false);
    match action {
        W::Minimize => s("Hide window"),
        W::ToggleMaximize => s("Toggle maximization state"),
        W::Move => s("Move window"),
        W::Resize => s("Resize window"),
        W::MoveToWorkspaceLeft => s("Move window one workspace to the left"),
        W::MoveToWorkspaceRight => s("Move window one workspace to the right"),
        W::ToggleAbove => s("Toggle window always on top"),
        W::ToggleSticky => s("Toggle window on all workspaces"),
        W::ShowMenu => s("Activate the window menu"),
        W::Unmaximize => s("Restore window"),
        W::MoveToWorkspace { workspace } => (
            Category::Workspaces,
            format!("Move window to workspace {}", workspace + 1),
            false,
        ),
        W::Maximize => s("Maximize window"),
        W::ToggleTiledLeft => s("View split on left"),
        W::ToggleTiledRight => s("View split on right"),
        W::ToggleTiledTopLeft => s("Tile window to top left"),
        W::ToggleTiledTopRight => s("Tile window to top right"),
        W::ToggleTiledBottomLeft => s("Tile window to bottom left"),
        W::ToggleTiledBottomRight => s("Tile window to bottom right"),
        W::ToggleMosaicFloat => s("Float window above the mosaic"),
        W::ToggleCaptureExclusion => s("Hide window from screen sharing"),
        W::ToggleStripFloat => s("Float window above the strip, or tile it"),
        W::ToggleFullscreen => s("Toggle fullscreen"),
        W::Raise => s("Raise window above other windows"),
        W::Lower => s("Lower window below other windows"),
        W::RaiseOrLower => s("Raise or lower window"),
        W::MaximizeVertically => s("Maximize window vertically"),
        W::MaximizeHorizontally => s("Maximize window horizontally"),
        W::MoveToMonitor { direction } => {
            let way = match direction {
                D::Left => "left",
                D::Right => "right",
                D::Up => "above",
                D::Down => "below",
            };
            s(&format!("Move window to the monitor {way}"))
        }
        W::MoveTo { place } => {
            let where_ = match place {
                P::NorthWest => "the top left corner",
                P::NorthEast => "the top right corner",
                P::SouthWest => "the bottom left corner",
                P::SouthEast => "the bottom right corner",
                P::North => "the top edge",
                P::South => "the bottom edge",
                P::East => "the right edge",
                P::West => "the left edge",
                P::Center => "the centre",
            };
            s(&format!("Move window to {where_}"))
        }
        W::ToggleShowDesktop => s("Hide all windows and show the desktop"),
    }
}

fn describe_switcher(kind: SwitcherKeyKind) -> (&'static str, bool) {
    use SwitcherKeyKind as K;
    match kind {
        K::Applications => ("Switch applications", true),
        K::ApplicationsBackward => ("Switch applications backward", false),
        K::Group => ("Switch windows of an application", false),
        K::GroupBackward => ("Switch windows of an application backward", false),
        K::Windows => ("Switch windows", false),
        K::WindowsBackward => ("Switch windows backward", false),
        K::CycleWindows => ("Switch windows directly", false),
        K::CycleWindowsBackward => ("Switch windows directly backward", false),
        K::CycleGroup => ("Switch windows of an app directly", false),
        K::CycleGroupBackward => ("Switch windows of an app directly backward", false),
    }
}

/// Scroll mode's rows that are neither keys of [`STRIP_SCHEMA`] nor in
/// [`SCROLL_WHEEL_BINDS`], as `(title, accelerator, scroll mode only)`: the
/// toggle into and out of it, which the compositor takes in every mode, and
/// the shell's own grab ([`keybindings::scroll_bindings`]).
const SCROLL_CHORDS: [(&str, &str, bool); 2] = [
    (
        "Switch between floating and scroll mode",
        "<Super><Shift>t",
        false,
    ),
    ("Open a new window of the app", "<Super>Return", true),
];

/// The compositor's scroll-mode shortcuts, one key per action (#2002). A
/// row's title is its key's summary.
const STRIP_SCHEMA: &str = "org.tuna.shell.strip.keybindings";

/// The wheel's names in an [`Entry`]'s accelerators, where GDK has none.
const WHEEL_VERTICAL: &str = "Wheel_Vertical";
const WHEEL_HORIZONTAL: &str = "Wheel_Horizontal";

/// The `(title, accelerator)` of every scroll-mode wheel bind.
fn wheel_chords() -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    for bind in SCROLL_WHEEL_BINDS {
        for (mods, axis) in bind.wheels {
            let held: String = [(MOD_CTRL, "<Control>"), (MOD_SHIFT, "<Shift>")]
                .iter()
                .filter(|(bit, _)| mods & bit != 0)
                .map(|(_, name)| *name)
                .collect();
            let wheel = match axis {
                WheelAxis::Vertical => WHEEL_VERTICAL,
                WheelAxis::Horizontal => WHEEL_HORIZONTAL,
            };
            out.push((bind.title, format!("<Super>{held}{wheel}")));
        }
    }
    out
}

/// The modifiers of an [`Entry`]'s accelerator, a wheel's too.
fn accel_mods(accelerator: &str) -> Option<u32> {
    let key = accelerator
        .replace(WHEEL_VERTICAL, "Up")
        .replace(WHEEL_HORIZONTAL, "Left");
    crate::shell_dbus::parse_accelerator(&key).map(|(_, mods)| mods)
}

/// The touch gestures GNOME 51 has (swipeTracker.js, keyboard.js), as
/// `(category, title, gesture)`: the title merges with a keyboard row of
/// the same action.
const GESTURES: [(Category, &str, &str); 4] = [
    (
        Category::Overview,
        "Show the overview",
        "Three-finger swipe up",
    ),
    (
        Category::Workspaces,
        "Move to workspace on the left",
        "Three-finger swipe sideways",
    ),
    (
        Category::Workspaces,
        "Move to workspace on the right",
        "Three-finger swipe sideways",
    ),
    (
        Category::System,
        // A gesture cannot wrap, so the longer half goes in the title.
        "Show the on-screen keyboard on a touchscreen",
        "Swipe up from the bottom",
    ),
];

/// A touchpad swipe of three fingers, else of four.
fn swipe(fingers: u32, way: SwipeWay) -> &'static str {
    let [three, four] = match way {
        SwipeWay::Up => ["Three-finger swipe up", "Four-finger swipe up"],
        SwipeWay::Sideways => ["Three-finger swipe sideways", "Four-finger swipe sideways"],
        SwipeWay::Vertical => [
            "Three-finger swipe up or down",
            "Four-finger swipe up or down",
        ],
    };
    if fingers == 3 {
        three
    } else {
        four
    }
}

#[derive(Clone, Copy)]
enum SwipeWay {
    Up,
    Sideways,
    Vertical,
}

/// The compositor's Mosaic chords (`crates/compositor/src/windows.rs`
/// `mosaic_key`): fixed keys, active only while `org.tuna.shell.wm
/// layout-mode` is `mosaic`.
const MOSAIC_CHORDS: [(&str, &str); 8] = [
    ("Focus the window on the left", "<Super><Control>Left"),
    ("Focus the window on the right", "<Super><Control>Right"),
    ("Focus the window above", "<Super><Control>Up"),
    ("Focus the window below", "<Super><Control>Down"),
    (
        "Swap the window with the one on the left",
        "<Super><Control><Shift>Left",
    ),
    (
        "Swap the window with the one on the right",
        "<Super><Control><Shift>Right",
    ),
    (
        "Swap the window with the one above",
        "<Super><Control><Shift>Up",
    ),
    (
        "Swap the window with the one below",
        "<Super><Control><Shift>Down",
    ),
];

/// The media-keys schema keys Tuna lists through [`keybindings::bindings`]
/// already (the rest of gnome-settings-daemon's keys come from its
/// schema's summaries).
const LISTED_MEDIA_KEYS: [&str; 14] = [
    "screensaver",
    "volume-up",
    "volume-down",
    "volume-mute",
    "mic-mute",
    "volume-up-quiet",
    "volume-down-quiet",
    "volume-mute-quiet",
    "volume-up-precise",
    "volume-down-precise",
    "magnifier",
    "screenreader",
    "magnifier-zoom-in",
    "magnifier-zoom-out",
];

/// One key of a shortcuts schema (gnome-settings-daemon's media keys, or
/// [`STRIP_SCHEMA`]): `(key, summary, accels)`.
pub type MediaKey = (String, String, Vec<String>);

/// gnome-settings-daemon's other bound keys (launchers, playback, power),
/// one row per key: a `-static` key folds into its key, those Tuna
/// already lists and `custom-keybindings` are left out. Accessibility
/// and launcher keys go to System, the rest to Media.
pub fn media_extras(keys: Vec<MediaKey>) -> Vec<Entry> {
    let mut out: Vec<(String, Entry)> = Vec::new();
    for (key, summary, accels) in keys {
        let base = key.strip_suffix("-static").unwrap_or(&key).to_owned();
        if base == "custom-keybindings" || LISTED_MEDIA_KEYS.contains(&base.as_str()) {
            continue;
        }
        let accels: Vec<String> = accels.into_iter().filter(|a| !a.is_empty()).collect();
        let system = [
            "on-screen-keyboard",
            "increase-text-size",
            "decrease-text-size",
            "toggle-contrast",
            "calculator",
            "control-center",
            "email",
            "help",
            "home",
            "search",
            "www",
            "terminal",
            "logout",
            "screensaver",
        ]
        .contains(&base.as_str());
        let category = if system {
            Category::System
        } else {
            Category::Media
        };
        match out.iter_mut().find(|(k, _)| *k == base) {
            Some((_, entry)) => {
                for a in accels {
                    if !entry.accels.contains(&a) {
                        entry.accels.push(a);
                    }
                }
                if key == base && !summary.is_empty() {
                    entry.title = summary;
                }
            }
            None => {
                let mut entry = Entry::new(
                    category,
                    if summary.is_empty() {
                        base.clone()
                    } else {
                        summary
                    },
                );
                entry.accels = accels;
                out.push((base, entry));
            }
        }
    }
    out.into_iter()
        .map(|(_, e)| e)
        .filter(|e| !e.accels.is_empty())
        .collect()
}

/// One custom shortcut (Settings > Keyboard > Custom Shortcuts):
/// `(name, binding, command)`.
pub type Custom = (String, String, String);

/// Everything the overlay lists.
#[derive(Debug, Default)]
pub struct Sources {
    pub bindings: Vec<Binding>,
    pub switcher: Vec<(String, SwitcherKeyKind)>,
    /// `org.gnome.mutter overlay-key`, alone it shows the overview.
    pub overlay_key: Option<String>,
    pub media: Vec<MediaKey>,
    /// [`STRIP_SCHEMA`]'s keys.
    pub strip: Vec<MediaKey>,
    pub custom: Vec<Custom>,
    /// The touchpad swipes of scroll mode, when the session is in it.
    pub scroll: Option<Swipes>,
}

/// Every row, in category order, rows of one action merged.
pub fn entries(sources: &Sources) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    let mut add = |mut entry: Entry| {
        if let Some(existing) = out
            .iter_mut()
            .find(|e| e.category == entry.category && e.title == entry.title)
        {
            for a in entry.accels.drain(..) {
                if !existing.accels.contains(&a) {
                    existing.accels.push(a);
                }
            }
            for g in entry.gestures.drain(..) {
                if !existing.gestures.contains(&g) {
                    existing.gestures.push(g);
                }
            }
            existing.popular |= entry.popular;
            existing.scroll_mode &= entry.scroll_mode;
            existing.mosaic &= entry.mosaic;
        } else {
            out.push(entry);
        }
    };
    // In scroll mode the strip's keys and the compositor's Up and Down arrows
    // win over the shell's grabs, but the switcher's chords and the layout
    // toggle win over the strip's.
    let strip_takes = |accel: &str| sources.scroll.is_some() && takes(&sources.strip, accel, None);
    if let Some(key) = sources.overlay_key.as_deref().filter(|k| !k.is_empty()) {
        let mut entry = Entry::new(Category::Overview, "Show the overview");
        // GNOME 51's default names both Super keys, which is no keysym.
        let key = if key == "Super" { "Super_L" } else { key };
        entry.accels.push(key.to_owned());
        entry.popular = true;
        add(entry);
    }
    for binding in &sources.bindings {
        let arrow = match binding.action {
            Action::Maximize => Some("Up"),
            Action::Unmaximize => Some("Down"),
            _ => None,
        };
        if sources.scroll.is_some() && takes(&sources.strip, &binding.accelerator, arrow) {
            continue;
        }
        let (category, title, popular) = describe(binding.action);
        let mut entry = Entry::new(category, title);
        entry.accels.push(binding.accelerator.clone());
        entry.popular = popular;
        entry.scroll_mode = matches!(
            binding.action,
            Action::WorkspaceInColumn(_) | Action::MoveToWorkspaceInColumn(_)
        );
        add(entry);
    }
    for (accel, kind) in &sources.switcher {
        let (title, popular) = describe_switcher(*kind);
        let mut entry = Entry::new(Category::Windows, title);
        entry.accels.push(accel.clone());
        entry.popular = popular;
        add(entry);
    }
    for (title, accel, scroll) in SCROLL_CHORDS {
        // The shell grabs the scroll-only ones.
        if scroll && strip_takes(accel) {
            continue;
        }
        let mut entry = Entry::new(Category::Tiling, title);
        entry.accels.push(accel.to_owned());
        entry.scroll_mode = scroll;
        add(entry);
    }
    let swipes = sources.scroll.map(Swipes::listed);
    for (key, summary, accels) in &sources.strip {
        let accels = accels.iter().filter(|a| {
            !a.is_empty() && !(sources.scroll.is_some() && taken_first(&sources.switcher, a))
        });
        let mut entry = Entry::new(Category::Tiling, summary);
        entry.accels.extend(accels.cloned());
        entry.scroll_mode = true;
        entry.popular =
            swipes.is_some() && matches!(key.as_str(), "focus-column-left" | "focus-column-right");
        if let Some(fingers) = swipes
            .and_then(|s| s.view)
            .filter(|_| matches!(key.as_str(), "drift-left" | "drift-right"))
        {
            entry.gestures.push(swipe(fingers, SwipeWay::Sideways));
        }
        if !entry.accels.is_empty() || !entry.gestures.is_empty() {
            add(entry);
        }
    }
    for (title, accel) in wheel_chords() {
        let mut entry = Entry::new(Category::Tiling, title);
        entry.accels.push(accel);
        entry.scroll_mode = true;
        add(entry);
    }
    for (title, accel) in MOSAIC_CHORDS {
        let mut entry = Entry::new(Category::Tiling, title);
        entry.accels.push(accel.to_owned());
        entry.mosaic = true;
        add(entry);
    }
    for (category, title, gesture) in GESTURES {
        // Scroll mode takes some of GNOME's swipes for its own.
        let gesture = match (category, swipes) {
            (Category::Overview, Some(s)) => Some(swipe(s.overview, SwipeWay::Up)),
            (Category::Workspaces, Some(s)) => s.sideways.map(|n| swipe(n, SwipeWay::Sideways)),
            _ => Some(gesture),
        };
        let Some(gesture) = gesture else {
            continue;
        };
        let mut entry = Entry::new(category, title);
        entry.gestures.push(gesture);
        add(entry);
    }
    if let Some(fingers) = swipes.and_then(|s| s.vertical) {
        for target in [Target::Left, Target::Right] {
            let (category, title, _) = describe(Action::WorkspaceInColumn(target));
            let mut entry = Entry::new(category, title);
            entry.gestures.push(swipe(fingers, SwipeWay::Vertical));
            entry.scroll_mode = true;
            add(entry);
        }
    }
    let mut media = sources.media.clone();
    for (_, _, accels) in &mut media {
        accels.retain(|a| !strip_takes(a));
    }
    for entry in media_extras(media) {
        add(entry);
    }
    for (name, binding, command) in &sources.custom {
        if binding.is_empty() || strip_takes(binding) {
            continue;
        }
        let title = if name.trim().is_empty() {
            command.clone()
        } else {
            name.clone()
        };
        let mut entry = Entry::new(Category::Custom, title);
        entry.accels.push(binding.clone());
        add(entry);
    }
    out.sort_by_key(|e| e.category);
    out
}

/// Whether the compositor takes `accel` before it tries the strip's keys: as
/// a switcher chord, Shift reversing a forward one, or as the layout toggle,
/// whatever else is held with Super+Shift.
fn taken_first(switcher: &[(String, SwitcherKeyKind)], accel: &str) -> bool {
    // GDK has no name for mutter's key above Tab.
    let parse = |a: &str| crate::shell_dbus::parse_accelerator(&a.replace("Above_Tab", "grave"));
    let Some((keysym, mods)) = parse(accel) else {
        return false;
    };
    let toggle = MOD_LOGO | MOD_SHIFT;
    parse("t").is_some_and(|(t, _)| t == keysym && mods & toggle == toggle)
        || switcher
            .iter()
            .filter_map(|(a, _)| parse(a))
            .any(|(k, m)| k == keysym && (m == mods || m | MOD_SHIFT == mods))
}

/// Whether scroll mode takes `accel` from the shell's grabs: a key of the
/// strip holds it, or the compositor keeps it to maximize or restore
/// (`strip_leaves_arrow`: Up or Down with Super, but not with Ctrl and no
/// Alt). `arrow` is the one of the two that does what the row says. A column of
/// one window leaves it that meaning when only the keys that focus or move a
/// window in the column hold the chord.
fn takes(strip: &[MediaKey], accel: &str, arrow: Option<&str>) -> bool {
    let parse = crate::shell_dbus::parse_accelerator;
    let Some(chord) = parse(accel) else {
        return false;
    };
    let (keysym, mods) = chord;
    let kept = ["Up", "Down"]
        .into_iter()
        .find(|key| parse(key).is_some_and(|(k, _)| k == keysym))
        .filter(|_| mods & MOD_LOGO != 0 && (mods & MOD_CTRL == 0 || mods & MOD_ALT != 0));
    if kept.is_some() && kept != arrow {
        return true;
    }
    strip.iter().any(|(key, _, accels)| {
        let in_column = matches!(
            key.as_str(),
            "focus-window-up" | "focus-window-down" | "move-window-up" | "move-window-down"
        );
        !(kept.is_some() && in_column) && accels.iter().any(|a| parse(a) == Some(chord))
    })
}

/// The rows a view shows: a category (Popular gathers the popular rows
/// of every category), or with a search, every row it finds.
pub fn visible<'a>(all: &'a [Entry], category: Category, query: &str) -> Vec<&'a Entry> {
    if !query.trim().is_empty() {
        return all.iter().filter(|e| e.matches(query)).collect();
    }
    all.iter()
        .filter(|e| {
            if category == Category::Popular {
                e.popular
            } else {
                e.category == category
            }
        })
        .collect()
}

/// The footer's tour controls, in the order shown. Scrolling's is last, so
/// one Shift+Tab from the search entry reaches it.
pub const TOURS: [(Layout, &str, &str); 3] = [
    (Layout::Windowed, layout_mode::WHOLE_TOUR_TITLE, "Tuna Tour"),
    (
        Layout::Mosaic,
        layout_mode::MOSAIC_TOUR_TITLE,
        "Mosaic Tour",
    ),
    (Layout::Scrolling, layout_mode::TOUR_TITLE, "Scrolling Tour"),
];

/// The tours whose footer control the search `query` names, as
/// `(button, heading)`.
pub fn finds_tour(query: &str) -> Vec<(&'static str, &'static str)> {
    let query = query.to_lowercase();
    TOURS
        .into_iter()
        .filter(|(_, button, _)| {
            let button = button.to_lowercase();
            let mut words = query.split_whitespace().peekable();
            words.peek().is_some() && words.all(|word| button.contains(word))
        })
        .map(|(_, button, heading)| (button, heading))
        .collect()
}

/// What a result list with no rows says, as `(title, description)`; `tours`
/// is whether the footer has the tours' controls.
pub fn empty_state(query: &str, tours: bool) -> (&'static str, String) {
    let found = if tours { finds_tour(query) } else { Vec::new() };
    match found[..] {
        [] => ("No Results Found", "Try a different search".to_owned()),
        [(button, heading)] => (heading, format!("Choose {button} below")),
        _ => {
            let buttons: Vec<_> = found.iter().map(|(button, _)| *button).collect();
            let buttons = buttons.join(" or ");
            ("Layout Tours", format!("Choose {buttons} below"))
        }
    }
}

/// [`SCHEMA`]'s key that opens the default coding agent (#1912); unbound
/// by default.
pub const OPEN_AGENT_KEY: &str = "open-agent";

pub const SPEAK_SELECTION_KEY: &str = "speak-selection";
pub const SPEAK_SELECTION_ACCELERATOR: &str = "<Super><Alt>v";
pub const READ_WINDOW_KEY: &str = "read-window";
pub const READ_WINDOW_ACCELERATOR: &str = "<Super><Alt>w";
pub const DICTATE_KEY: &str = "dictate";
pub const DICTATE_ACCELERATORS: [&str; 2] = ["F9", "XF86Dictate"];

/// [`SCHEMA`]'s key that turns the displays off until the next input
/// (#2031); unbound by default.
pub const POWER_OFF_MONITORS_KEY: &str = "power-off-monitors";

/// [`SCHEMA`]'s toggles on the focused window, unbound by default: tile it
/// to a quarter, or untile it (#1644; `org.tuna.shell.wm corner-tiling`
/// governs dragging only, so these work without it), and float it above
/// the Mosaic layout, or tile it again (#2038).
const WINDOW_TOGGLE_KEYS: [(&str, tuna_shell_control::WindowAction); 5] = {
    use tuna_shell_control::WindowAction as W;
    [
        ("toggle-tiled-top-left", W::ToggleTiledTopLeft),
        ("toggle-tiled-top-right", W::ToggleTiledTopRight),
        ("toggle-tiled-bottom-left", W::ToggleTiledBottomLeft),
        ("toggle-tiled-bottom-right", W::ToggleTiledBottomRight),
        ("toggle-mosaic-float", W::ToggleMosaicFloat),
    ]
};

/// [`SCHEMA`]'s keys for scroll mode's floating layer, unbound by default
/// (#2012).
const FLOATING_LAYER_KEYS: [(&str, FloatingLayer); 2] = [
    ("toggle-floating-layer", FloatingLayer::ToggleLayer),
    ("toggle-recent-floating-window", FloatingLayer::ToggleRecent),
];

/// Tuna's own bindings from [`SCHEMA`]: the overlay's [`KEY`] (else
/// [`DEFAULT_ACCELERATOR`]), [`OPEN_AGENT_KEY`],
/// [`POWER_OFF_MONITORS_KEY`] and [`WINDOW_TOGGLE_KEYS`] (else none) when
/// installed.
pub fn own_bindings(settings: Option<&gio::Settings>) -> Vec<Binding> {
    let read = |key: &str, default: &[&str]| -> Vec<String> {
        match settings.filter(|s| {
            s.settings_schema()
                .is_some_and(|schema| schema.has_key(key))
        }) {
            Some(s) => s.strv(key).iter().map(|a| a.to_string()).collect(),
            None => default.iter().map(|a| (*a).to_owned()).collect(),
        }
    };
    [
        (
            Action::ShowKeyboardShortcuts,
            read(KEY, &[DEFAULT_ACCELERATOR]),
        ),
        (Action::OpenAgent, read(OPEN_AGENT_KEY, &[])),
        (
            Action::SpeakSelection,
            read(SPEAK_SELECTION_KEY, &[SPEAK_SELECTION_ACCELERATOR]),
        ),
        (
            Action::ReadWindow,
            read(READ_WINDOW_KEY, &[READ_WINDOW_ACCELERATOR]),
        ),
        (Action::PowerOffMonitors, read(POWER_OFF_MONITORS_KEY, &[])),
    ]
    .into_iter()
    .chain(WINDOW_TOGGLE_KEYS.map(|(key, action)| (Action::Window(action), read(key, &[]))))
    .chain(FLOATING_LAYER_KEYS.map(|(key, toggle)| (Action::FloatingLayer(toggle), read(key, &[]))))
    .flat_map(|(action, accels)| {
        accels
            .into_iter()
            .filter(|a| !a.is_empty())
            .map(move |accelerator| Binding {
                action,
                accelerator,
                modes: MODE_NORMAL | MODE_OVERVIEW,
                flags: action.grab_flags(),
            })
    })
    .collect()
}

/// Runa's dictation key: F9 is taken from applications only while dictation is on.
pub fn dictation_bindings(settings: Option<&gio::Settings>, enabled: bool) -> Vec<Binding> {
    if !enabled {
        return vec![];
    }
    let accelerators: Vec<String> = match settings.filter(|s| {
        s.settings_schema()
            .is_some_and(|schema| schema.has_key(DICTATE_KEY))
    }) {
        Some(s) => s.strv(DICTATE_KEY).iter().map(|a| a.to_string()).collect(),
        None => DICTATE_ACCELERATORS.map(str::to_owned).to_vec(),
    };
    accelerators
        .into_iter()
        .filter(|a| !a.is_empty())
        .map(|accelerator| Binding {
            action: Action::Dictate,
            accelerator,
            modes: MODE_NORMAL | MODE_OVERVIEW,
            flags: Action::Dictate.grab_flags(),
        })
        .collect()
}

/// A schema's settings when installed.
fn schema(id: &str) -> Option<gio::Settings> {
    let source = gio::SettingsSchemaSource::default()?;
    source.lookup(id, true)?;
    Some(gio::Settings::new(id))
}

/// [`SCHEMA`]'s settings when installed.
pub fn settings() -> Option<gio::Settings> {
    schema(SCHEMA)
}

/// The GSettings the overlay reads, held for change notification. The
/// layout tour's prompts read them too.
pub struct Watched {
    shell: Option<gio::Settings>,
    wm: Option<gio::Settings>,
    mutter_keys: Option<gio::Settings>,
    media: Option<gio::Settings>,
    pub own: Option<gio::Settings>,
    mutter: Option<gio::Settings>,
    clipboard: Option<gio::Settings>,
    strip: Option<gio::Settings>,
    swipes: Option<gio::Settings>,
    layout: Option<gio::Settings>,
    /// Set by Runa only: the dictation key's switch, watched and listed.
    pub dictation: Option<gio::Settings>,
}

impl Watched {
    pub fn new() -> Self {
        Self::with(schema)
    }

    /// [`Self::new`], with `schema` finding Tuna's strip settings.
    fn with(schema_of: impl Fn(&str) -> Option<gio::Settings>) -> Self {
        Self {
            shell: keybindings::settings(),
            wm: keybindings::wm_settings(),
            mutter_keys: keybindings::mutter_settings(),
            media: keybindings::media_settings(),
            own: settings(),
            mutter: schema(MUTTER_SCHEMA),
            clipboard: clipboard::settings(),
            strip: schema_of(STRIP_SCHEMA),
            swipes: schema_of(SWIPE_SCHEMA),
            layout: layout_mode::settings(),
            dictation: None,
        }
    }

    /// The shell's own bindings, the dictation key's included when watched.
    pub fn own_bindings(&self) -> Vec<Binding> {
        let mut own = own_bindings(self.own.as_ref());
        if let Some(dictation) = &self.dictation {
            let enabled = dictation.boolean(tuna_ibus::dictation::ENABLED_KEY);
            own.extend(dictation_bindings(self.own.as_ref(), enabled));
        }
        own
    }

    pub fn all(&self) -> impl Iterator<Item = &gio::Settings> {
        [
            &self.shell,
            &self.wm,
            &self.mutter_keys,
            &self.media,
            &self.own,
            &self.mutter,
            &self.clipboard,
            &self.strip,
            &self.swipes,
            &self.layout,
            &self.dictation,
        ]
        .into_iter()
        .flatten()
    }

    /// Read every source now.
    pub fn read(&self) -> Sources {
        // gsd's keys too: the overlay lists them whoever grabs them.
        let mut bindings = keybindings::bindings(
            self.shell.as_ref(),
            self.wm.as_ref(),
            self.mutter_keys.as_ref(),
            self.media.as_ref(),
            false,
            &clipboard::accelerators(self.clipboard.as_ref()),
        );
        bindings.extend(self.own_bindings());
        let overlay_key = match self.mutter.as_ref() {
            Some(m)
                if m.settings_schema()
                    .is_some_and(|s| s.has_key("overlay-key")) =>
            {
                Some(m.string("overlay-key").to_string())
            }
            _ => Some("Super_L".to_owned()),
        };
        let mut media = Vec::new();
        let mut custom = Vec::new();
        if let Some(settings) = self.media.as_ref() {
            if let Some(schema) = settings.settings_schema() {
                media = accelerator_keys(settings, &schema);
                if schema.has_key("custom-keybindings") {
                    custom = custom_shortcuts(settings);
                }
            }
        }
        let mut strip = self
            .strip
            .as_ref()
            .and_then(|s| Some(accelerator_keys(s, &s.settings_schema()?)))
            .unwrap_or_default();
        // The schema lists its keys in no order.
        strip.sort();
        Sources {
            bindings,
            switcher: keybindings::switcher_keys(self.wm.as_ref()),
            overlay_key,
            media,
            strip,
            custom,
            scroll: self
                .layout
                .as_ref()
                .filter(|layout| layout_mode::scrolling(layout))
                .map(|_| Swipes::read(self.swipes.as_ref())),
        }
    }
}

/// A schema's accelerator lists: every key holding an array of strings.
fn accelerator_keys(settings: &gio::Settings, schema: &gio::SettingsSchema) -> Vec<MediaKey> {
    schema
        .list_keys()
        .iter()
        .filter(|key| schema.key(key).value_type().as_str() == "as")
        .map(|key| {
            let summary = schema.key(key).summary();
            let accels = settings.strv(key).iter().map(|a| a.to_string()).collect();
            (
                key.to_string(),
                summary.map(|s| s.to_string()).unwrap_or_default(),
                accels,
            )
        })
        .collect()
}

/// The custom shortcuts' relocatable settings, in the list's order.
fn custom_shortcuts(media: &gio::Settings) -> Vec<Custom> {
    let Some(source) = gio::SettingsSchemaSource::default() else {
        return Vec::new();
    };
    let Some(schema) = source.lookup(CUSTOM_SCHEMA, true) else {
        return Vec::new();
    };
    media
        .strv("custom-keybindings")
        .iter()
        .filter(|path| path.starts_with('/') && path.ends_with('/'))
        .map(|path| {
            let s = gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, Some(path));
            (
                s.string("name").to_string(),
                s.string("binding").to_string(),
                s.string("command").to_string(),
            )
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn searching_for_the_tour_finds_its_control() {
        for query in [
            "tour",
            "Scrolling",
            " scrolling TOUR ",
            "take the",
            "Mosaic",
            " mosaic tour ",
        ] {
            assert!(!finds_tour(query).is_empty(), "{query}");
        }
        for query in ["", "  ", "terminal", "tour terminal"] {
            assert!(finds_tour(query).is_empty(), "{query}");
        }
    }

    #[test]
    fn a_search_that_finds_only_the_tour_points_to_its_control() {
        for (query, heading, button) in [
            ("scrolling", "Scrolling Tour", layout_mode::TOUR_TITLE),
            ("mosaic", "Mosaic Tour", layout_mode::MOSAIC_TOUR_TITLE),
        ] {
            let (title, description) = empty_state(query, true);
            assert_eq!(title, heading);
            assert_eq!(description, format!("Choose {button} below"));
        }
        // A search that names both points to both.
        let (title, description) = empty_state("tour", true);
        assert_eq!(title, "Layout Tours");
        assert!(description.contains(layout_mode::TOUR_TITLE));
        assert!(description.contains(layout_mode::MOSAIC_TOUR_TITLE));
        // Without the control, and for any other search, nothing was found.
        for (query, tour) in [("tour", false), ("qqq", true)] {
            assert_eq!(empty_state(query, tour).0, "No Results Found", "{query}");
        }
    }

    fn binding(action: Action, accelerator: &str) -> Binding {
        Binding {
            action,
            accelerator: accelerator.to_owned(),
            modes: MODE_NORMAL,
            flags: 0,
        }
    }

    /// The shipped schema's settings, in memory.
    fn shipped_settings() -> gio::Settings {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("org.tuna.shell.gschema.xml"),
            include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"),
        )
        .unwrap();
        assert!(std::process::Command::new("glib-compile-schemas")
            .arg(dir.path())
            .status()
            .expect("glib-compile-schemas")
            .success());
        let source = gio::SettingsSchemaSource::from_directory(dir.path(), None, false).unwrap();
        gio::Settings::new_full(
            &source.lookup(SCHEMA, false).unwrap(),
            Some(&gio::memory_settings_backend_new()),
            None,
        )
    }

    #[test]
    fn chords_become_key_caps_modifiers_first() {
        assert_eq!(key_caps("<Super>question").unwrap(), ["Super", "?"]);
        assert_eq!(
            key_caps("<Shift><Super>Page_Up").unwrap(),
            ["Super", "Shift", "Page Up"]
        );
        assert_eq!(key_caps("<Control><Alt>t").unwrap(), ["Ctrl", "Alt", "T"]);
        assert_eq!(key_caps("<Super>Left").unwrap(), ["Super", "←"]);
        assert_eq!(key_caps("<Alt>F10").unwrap(), ["Alt", "F10"]);
        assert_eq!(key_caps("XF86AudioRaiseVolume").unwrap(), ["Volume Up"]);
        assert_eq!(key_caps("XF86TouchpadToggle").unwrap(), ["Touchpad Toggle"]);
        assert_eq!(key_caps("<Super>bracketleft").unwrap(), ["Super", "["]);
        assert_eq!(key_caps("Super_L").unwrap(), ["Super"]);
        assert!(key_caps("<Bogus>x").is_none());
        assert!(key_caps("").is_none());
    }

    #[test]
    fn the_overlay_key_defaults_to_super_question_and_follows_the_schema() {
        let own: Vec<Binding> = own_bindings(None)
            .into_iter()
            .filter(|b| b.action == Action::ShowKeyboardShortcuts)
            .collect();
        assert_eq!(own.len(), 1);
        assert_eq!(own[0].accelerator, "<Super>question");
        assert_eq!(own[0].modes, MODE_NORMAL | MODE_OVERVIEW);
        // The shipped schema carries the same default.
        let xml = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        assert!(xml.contains(
            r#"<schema id="org.tuna.shell.keybindings" path="/org/tuna/shell/keybindings/">"#
        ));
        assert!(xml.contains(r#"<key name="show-keyboard-shortcuts" type="as">"#));
        assert!(xml.contains("<default>['&lt;Super&gt;question']</default>"));
    }

    #[test]
    fn the_read_aloud_keys_default_to_free_chords_and_follow_the_schema() {
        let chord = |action| {
            own_bindings(None)
                .into_iter()
                .find(|b| b.action == action)
                .map(|b| b.accelerator)
        };
        assert_eq!(
            chord(Action::SpeakSelection).as_deref(),
            Some("<Super><Alt>v")
        );
        assert_eq!(chord(Action::ReadWindow).as_deref(), Some("<Super><Alt>w"));
        let xml = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        for (key, accelerator) in [
            (SPEAK_SELECTION_KEY, "&lt;Super&gt;&lt;Alt&gt;v"),
            (READ_WINDOW_KEY, "&lt;Super&gt;&lt;Alt&gt;w"),
        ] {
            let schema_key = xml
                .split(&format!(r#"<key name="{key}" type="as">"#))
                .nth(1)
                .unwrap();
            assert!(schema_key.contains(&format!("<default>['{accelerator}']</default>")));
        }
    }

    #[test]
    fn only_the_dictation_bindings_take_f9_and_only_while_dictation_is_on() {
        let dictate = |on| {
            dictation_bindings(None, on)
                .into_iter()
                .map(|b| b.accelerator)
                .collect::<Vec<_>>()
        };
        assert!(dictate(false).is_empty());
        assert!(own_bindings(None)
            .iter()
            .all(|b| b.action != Action::Dictate));
        assert_eq!(dictate(true), ["F9", "XF86Dictate"]);
        let xml = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        let key = xml
            .split(r#"<key name="dictate" type="as">"#)
            .nth(1)
            .unwrap();
        assert!(key.contains("<default>['F9', 'XF86Dictate']</default>"));
        let keybindings =
            include_str!("../../../share/gnome-control-center/keybindings/50-tuna-shell.xml");
        assert!(keybindings.contains(r#"<KeyListEntry name="dictate" description="Dictation"/>"#));
    }

    #[test]
    fn the_open_agent_key_is_unbound_by_default_and_follows_the_schema() {
        // GNOME parity: no new default chord (#1912).
        assert!(own_bindings(None)
            .iter()
            .all(|b| b.action != Action::OpenAgent));
        let xml = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        let key = xml
            .split(r#"<key name="open-agent" type="as">"#)
            .nth(1)
            .expect("open-agent in org.tuna.shell.keybindings");
        assert!(key.trim_start().starts_with("<default>[]</default>"));
        // Listed for rebinding in Settings > Keyboard.
        let keys =
            include_str!("../../../share/gnome-control-center/keybindings/50-tuna-shell.xml");
        assert!(keys.contains(r#"<KeyListEntry name="open-agent""#));
        assert_eq!(
            describe(Action::OpenAgent).1,
            "Open the default coding agent"
        );
    }

    #[test]
    fn the_power_off_monitors_key_is_unbound_by_default_and_follows_a_rebinding() {
        let off = |b: &Binding| b.action == Action::PowerOffMonitors;
        // GNOME parity: no new default chord (#2031).
        assert!(!own_bindings(None).iter().any(off));
        let own = shipped_settings();
        assert!(own.strv(POWER_OFF_MONITORS_KEY).is_empty());
        assert!(!own_bindings(Some(&own)).iter().any(off));
        own.set_strv(POWER_OFF_MONITORS_KEY, ["<Shift><Super>p"])
            .unwrap();
        let bound: Vec<Binding> = own_bindings(Some(&own)).into_iter().filter(off).collect();
        assert_eq!(bound.len(), 1);
        assert_eq!(bound[0].accelerator, "<Shift><Super>p");
        // Holding the chord blanks once.
        assert_eq!(bound[0].flags, tuna_shell_control::GRAB_IGNORE_AUTOREPEAT);
        // Listed for rebinding in Settings > Keyboard.
        let keys =
            include_str!("../../../share/gnome-control-center/keybindings/50-tuna-shell.xml");
        assert!(keys.contains(r#"<KeyListEntry name="power-off-monitors""#));
        let (category, title, _) = describe(Action::PowerOffMonitors);
        assert_eq!(category, Category::System);
        assert_eq!(title, "Turn off the displays");
    }

    #[test]
    fn the_floating_layer_keys_are_unbound_by_default_and_follow_a_rebinding() {
        let own = shipped_settings();
        let panel =
            include_str!("../../../share/gnome-control-center/keybindings/50-tuna-shell.xml");
        for (key, toggle) in FLOATING_LAYER_KEYS {
            let action = Action::FloatingLayer(toggle);
            let bound = |b: &Binding| b.action == action;
            assert!(!own_bindings(None).iter().any(bound));
            assert!(!own_bindings(Some(&own)).iter().any(bound));
            own.set_strv(key, ["<Super>F6"]).unwrap();
            let found: Vec<Binding> = own_bindings(Some(&own)).into_iter().filter(bound).collect();
            assert_eq!(found.len(), 1, "{key}");
            assert_eq!(found[0].flags, tuna_shell_control::GRAB_IGNORE_AUTOREPEAT);
            assert!(panel.contains(&format!(r#"<KeyListEntry name="{key}""#)));
            assert_eq!(describe(action).0, Category::Windows);
        }
    }

    #[test]
    fn quarter_tiling_keys_are_unbound_by_default() {
        use tuna_shell_control::WindowAction as W;
        // GNOME parity: no new default chord (#1644).
        let quarters = [
            (
                "toggle-tiled-top-left",
                W::ToggleTiledTopLeft,
                "Tile window to top left",
            ),
            (
                "toggle-tiled-top-right",
                W::ToggleTiledTopRight,
                "Tile window to top right",
            ),
            (
                "toggle-tiled-bottom-left",
                W::ToggleTiledBottomLeft,
                "Tile window to bottom left",
            ),
            (
                "toggle-tiled-bottom-right",
                W::ToggleTiledBottomRight,
                "Tile window to bottom right",
            ),
            (
                "toggle-mosaic-float",
                W::ToggleMosaicFloat,
                "Float window above the mosaic",
            ),
        ];
        let xml = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        let own_schema = xml
            .split(r#"<schema id="org.tuna.shell.keybindings""#)
            .nth(1)
            .and_then(|rest| rest.split("</schema>").next())
            .expect("org.tuna.shell.keybindings");
        let panel =
            include_str!("../../../share/gnome-control-center/keybindings/50-tuna-shell.xml");
        for (key, action, title) in quarters {
            let action = Action::Window(action);
            assert!(own_bindings(None).iter().all(|b| b.action != action));
            let declared = own_schema
                .split(&format!(r#"<key name="{key}" type="as">"#))
                .nth(1)
                .unwrap_or_else(|| panic!("{key} in org.tuna.shell.keybindings"));
            assert!(declared.trim_start().starts_with("<default>[]</default>"));
            assert!(panel.contains(&format!(r#"<KeyListEntry name="{key}""#)));
            assert_eq!(describe(action).1, title);
        }
    }

    #[test]
    fn bound_quarter_tiling_keys_tile_that_quarter() {
        use tuna_shell_control::WindowAction as W;
        let own = shipped_settings();
        for (key, action) in [
            ("toggle-tiled-top-left", W::ToggleTiledTopLeft),
            ("toggle-tiled-top-right", W::ToggleTiledTopRight),
            ("toggle-tiled-bottom-left", W::ToggleTiledBottomLeft),
            ("toggle-tiled-bottom-right", W::ToggleTiledBottomRight),
            ("toggle-mosaic-float", W::ToggleMosaicFloat),
        ] {
            let quarter = |b: &Binding| b.action == Action::Window(action);
            assert!(!own_bindings(Some(&own)).iter().any(quarter));
            own.set_strv(key, ["<Super>F5"]).unwrap();
            let bound: Vec<Binding> = own_bindings(Some(&own))
                .into_iter()
                .filter(quarter)
                .collect();
            assert_eq!(bound.len(), 1, "{key}");
            assert_eq!(bound[0].accelerator, "<Super>F5");
            // A toggle: holding the chord acts once.
            assert_eq!(bound[0].flags, tuna_shell_control::GRAB_IGNORE_AUTOREPEAT);
        }
    }

    #[test]
    fn super_question_is_free_in_gnome_51_and_dakota() {
        // Every GNOME 51 default the shell grabs, the switcher's and the
        // compositor's own chords: none is Super+? (Super+Shift+/).
        let mut all: Vec<String> = keybindings::bindings(None, None, None, None, false, &[])
            .into_iter()
            .map(|b| b.accelerator)
            .collect();
        all.extend(keybindings::switcher_keys(None).into_iter().map(|(a, _)| a));
        all.extend(SCROLL_CHORDS.iter().map(|(_, a, _)| (*a).to_owned()));
        all.extend(shipped_strip_keys().into_iter().flat_map(|(_, _, a)| a));
        // Bluefin's and Dakota's custom shortcuts and wm overrides
        // (projectbluefin/common 02-bluefin-keybindings,
        // zz0-bluefin-modifications, ohio 06-dakota-keybindings).
        all.extend(
            [
                "<Control><Alt>t",
                "<Control><Alt>Return",
                "<Control><Shift>Escape",
                "<Control><Alt>BackSpace",
                "<Super>e",
                "<Super><Shift>Return",
                "<Super>d",
                "<Super>Tab",
                "<Shift><Super>Tab",
            ]
            .map(str::to_owned),
        );
        let ours = crate::shell_dbus::parse_accelerator(DEFAULT_ACCELERATOR).unwrap();
        let slash = crate::shell_dbus::parse_accelerator("<Super><Shift>slash").unwrap();
        for accel in &all {
            // Mutter's Above_Tab is the key above Tab, never `/`.
            let accel = accel.replace("Above_Tab", "grave");
            let theirs = crate::shell_dbus::parse_accelerator(&accel).unwrap();
            assert_ne!(theirs, ours, "{accel}");
            assert_ne!(theirs, slash, "{accel}");
        }
    }

    #[test]
    fn mosaic_chords_are_free_in_gnome_51() {
        let mut taken: Vec<String> = keybindings::bindings(None, None, None, None, false, &[])
            .into_iter()
            .map(|b| b.accelerator)
            .collect();
        taken.extend(keybindings::switcher_keys(None).into_iter().map(|(a, _)| a));
        // Every default GNOME 51 ships, grabbed by the shell or not.
        taken.extend(
            include_str!("testdata/gnome51-keybinding-defaults.txt")
                .lines()
                .flat_map(|line| line.split('\'').skip(1).step_by(2))
                .map(str::to_owned),
        );
        let taken: Vec<(u32, u32)> = taken
            .iter()
            .filter_map(|a| crate::shell_dbus::parse_accelerator(a))
            .collect();
        assert!(taken.len() > 100);
        for (title, accel) in MOSAIC_CHORDS {
            let chord = crate::shell_dbus::parse_accelerator(accel).unwrap();
            assert!(!taken.contains(&chord), "{title}: {accel}");
        }
    }

    /// [`STRIP_SCHEMA`]'s keys as shipped, for `change` to alter.
    pub(crate) fn strip_keys(change: impl FnOnce(&gio::Settings)) -> Vec<MediaKey> {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("org.tuna.shell.gschema.xml"),
            include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"),
        )
        .unwrap();
        assert!(std::process::Command::new("glib-compile-schemas")
            .arg(dir.path())
            .status()
            .unwrap()
            .success());
        let source = gio::SettingsSchemaSource::from_directory(dir.path(), None, false).unwrap();
        let schema = source.lookup(STRIP_SCHEMA, false).unwrap();
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&schema, Some(&backend), None);
        change(&settings);
        accelerator_keys(&settings, &schema)
    }

    fn shipped_strip_keys() -> Vec<MediaKey> {
        strip_keys(|_| ())
    }

    #[test]
    fn scroll_mode_rows_follow_the_strip_keybindings() {
        let strip = strip_keys(|settings| {
            settings
                .set_strv("cycle-column-width", ["<Super>y"])
                .unwrap();
            settings.set_strv("center-column", [""; 0]).unwrap();
        });
        assert!(strip.iter().all(|(_, summary, _)| !summary.is_empty()));
        let all = entries(&Sources {
            strip,
            ..Default::default()
        });
        let find = |title: &str| all.iter().find(|e| e.title == title);
        let width = find("Cycle the column width").unwrap();
        assert_eq!(width.accels, ["<Super>y"]);
        assert!(width.scroll_mode);
        assert_eq!(find("Center the column"), None, "no chord, no row");
    }

    /// GNOME 51's default bindings and the strip's, with `change` made to
    /// the `org.tuna.shell.strip` swipes; scroll mode off without it.
    fn layout_sources(strip: Vec<MediaKey>, change: Option<&[(&str, &str)]>) -> Sources {
        let scroll = change.map(|change| {
            let fixture = crate::test_settings::SettingsFixture::new(include_str!(
                "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
            ));
            let settings = fixture.settings("org.tuna.shell.strip");
            for (key, value) in change {
                settings.set_string(key, value).unwrap();
            }
            Swipes::read(Some(&settings))
        });
        Sources {
            bindings: keybindings::bindings(None, None, None, None, false, &[]),
            overlay_key: Some("Super_L".into()),
            strip,
            scroll,
            ..Default::default()
        }
    }

    fn row<'a>(all: &'a [Entry], title: &str) -> Option<&'a Entry> {
        all.iter().find(|e| e.title == title)
    }

    #[test]
    fn in_scroll_mode_a_chord_the_strip_takes_is_not_gnomes() {
        let _guard = crate::test_dispatch_guard();
        let off = entries(&layout_sources(shipped_strip_keys(), None));
        let split = row(&off, "View split on left").unwrap();
        assert_eq!(split.accels, ["<Super>Left"]);
        assert!(!row(&off, "Focus the column on the left").unwrap().popular);

        let on = entries(&layout_sources(shipped_strip_keys(), Some(&[])));
        assert_eq!(row(&on, "View split on left"), None);
        assert_eq!(row(&on, "View split on right"), None);
        let popular: Vec<_> = visible(&on, Category::Popular, "")
            .iter()
            .map(|e| (e.title.as_str(), e.accels.clone()))
            .collect();
        for (side, key) in [("left", "Left"), ("right", "Right")] {
            let title = format!("Focus the column on the {side}");
            let (_, accels) = popular.iter().find(|(t, _)| *t == title).unwrap();
            assert!(accels.contains(&format!("<Super>{key}")), "{accels:?}");
        }

        // Rebound away, the chord is GNOME's again, and the key that the
        // strip takes instead leaves its GNOME row.
        let rebound = strip_keys(|settings| {
            settings
                .set_strv("focus-column-left", ["<Super>h"])
                .unwrap();
        });
        let on = entries(&layout_sources(rebound, Some(&[])));
        let split = row(&on, "View split on left").unwrap();
        assert_eq!(split.accels, ["<Super>Left"]);
        assert_eq!(row(&on, "Hide window"), None);
    }

    #[test]
    fn in_scroll_mode_the_swipes_follow_the_strip_settings() {
        let _guard = crate::test_dispatch_guard();
        let gestures = |all: &[Entry], title: &str| -> Vec<&'static str> {
            row(all, title).map_or_else(Vec::new, |e| e.gestures.clone())
        };
        let titles = [
            "Show the overview",
            "Move to workspace on the left",
            "Move to workspace on the right",
            "Slide the view left without moving focus",
            "Move to workspace above",
        ];
        let off = entries(&layout_sources(shipped_strip_keys(), None));
        let side = "Three-finger swipe sideways";
        let expected: [&[&str]; 5] = [&["Three-finger swipe up"], &[side], &[side], &[], &[]];
        assert_eq!(titles.map(|t| gestures(&off, t)), expected);

        let up3 = "Three-finger swipe up";
        let up4 = "Four-finger swipe up";
        let side4 = "Four-finger swipe sideways";
        let vert3 = "Three-finger swipe up or down";
        let vert4 = "Four-finger swipe up or down";
        for (mode, strip, workspace, expected) in [
            ("niri", "three", "three", [up4, "", side, vert3]),
            ("niri", "four", "three", [up4, "", side4, vert3]),
            ("niri", "three", "four", [up3, "", side, vert4]),
            ("niri", "disabled", "three", [up4, "", "", vert3]),
            ("niri", "three", "disabled", [up3, "", side, ""]),
            ("gnome", "four", "four", [up3, side, "", ""]),
        ] {
            let change = [
                ("touchpad-swipe", mode),
                ("strip-swipe-fingers", strip),
                ("workspace-swipe-fingers", workspace),
            ];
            let on = entries(&layout_sources(shipped_strip_keys(), Some(&change)));
            let [overview, sideways, view, vertical] =
                expected.map(|g| Vec::from_iter((!g.is_empty()).then_some(g)));
            assert_eq!(
                titles.map(|t| gestures(&on, t)),
                [overview, sideways.clone(), sideways, view, vertical],
                "{change:?}"
            );
        }
    }

    #[test]
    fn in_scroll_mode_the_list_reads_and_watches_the_swipe_settings() {
        let _guard = crate::test_dispatch_guard();
        let fixture = crate::test_settings::SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let mut watched = Watched::with(|id| Some(fixture.settings(id)));
        let wm = fixture.settings("org.tuna.shell.wm");
        watched.layout = Some(wm.clone());
        fixture
            .settings("org.tuna.shell.strip")
            .set_string("strip-swipe-fingers", "four")
            .unwrap();

        assert_eq!(watched.read().scroll, None);
        wm.set_string("layout-mode", "scrolling").unwrap();
        let all = entries(&watched.read());
        let slide = row(&all, "Slide the view left without moving focus").unwrap();
        assert_eq!(slide.gestures, ["Four-finger swipe sideways"]);
        let watches: Vec<_> = watched.all().filter_map(|s| s.schema_id()).collect();
        assert!(watches.iter().any(|id| id == "org.tuna.shell.strip"));
    }

    #[test]
    fn in_scroll_mode_a_lone_windows_arrows_stay_gnomes() {
        let _guard = crate::test_dispatch_guard();
        let on = entries(&layout_sources(shipped_strip_keys(), Some(&[])));
        let accels = |all: &[Entry], title: &str| {
            row(all, title).map_or_else(Vec::new, |e| e.accels.clone())
        };
        assert_eq!(accels(&on, "Maximize window"), ["<Super>Up"]);
        assert!(accels(&on, "Restore window").contains(&"<Super>Down".to_owned()));
        // With a monitor there the strip focuses it, and without one the
        // compositor maximizes the window, so the grab never runs.
        let monitor = "Move window to the monitor above";
        assert_eq!(row(&on, monitor), None);
        let unfocused = strip_keys(|settings| {
            settings.set_strv("focus-monitor-up", [""; 0]).unwrap();
        });
        let on = entries(&layout_sources(unfocused, Some(&[])));
        assert_eq!(row(&on, monitor), None);
        // Any other strip key takes the arrow from a lone window.
        let taken = strip_keys(|settings| {
            settings.set_strv("center-column", ["<Super>Up"]).unwrap();
        });
        let on = entries(&layout_sources(taken, Some(&[])));
        assert_eq!(row(&on, "Maximize window"), None);
    }

    #[test]
    fn in_scroll_mode_the_compositor_keeps_super_up_and_down() {
        let _guard = crate::test_dispatch_guard();
        // No strip key holds any of these.
        let unbound = strip_keys(|settings| {
            for key in settings.settings_schema().unwrap().list_keys() {
                settings.set_strv(&key, [""; 0]).unwrap();
            }
        });
        let custom = |name: &str, accel: &str| (name.into(), accel.into(), "true".into());
        let taken = [
            "<Super>Up",
            "<Super>Down",
            "<Super><Shift>Up",
            "<Super><Alt>Down",
            "<Super><Control><Alt>Up",
        ];
        let kept = [
            "<Super><Control>Up",
            "<Super><Control><Shift>Down",
            "<Alt>Up",
        ];
        let mut sources = layout_sources(unbound, Some(&[]));
        sources.custom = taken.iter().chain(&kept).map(|a| custom(a, a)).collect();
        sources.media = vec![(
            "screensaver".into(),
            "Lock".into(),
            vec!["<Super>Up".into()],
        )];
        let on = entries(&sources);
        for accel in taken {
            assert_eq!(row(&on, accel), None, "{accel}");
        }
        for accel in kept {
            assert!(row(&on, accel).is_some(), "{accel}");
        }
        assert!(on.iter().all(|e| e.title != "Lock"));

        // Up maximizes and Down restores, whichever row holds the chord.
        sources.bindings = vec![
            binding(Action::Maximize, "<Super>Down"),
            binding(Action::Unmaximize, "<Super>Up"),
            binding(Action::ToggleMaximized, "<Super><Alt>Up"),
        ];
        let on = entries(&sources);
        for title in [
            "Maximize window",
            "Restore window",
            "Toggle maximization state",
        ] {
            assert_eq!(row(&on, title), None, "{title}");
        }
        sources.bindings = vec![
            binding(Action::Maximize, "<Super><Shift>Up"),
            binding(Action::Unmaximize, "<Super><Alt>Down"),
        ];
        let on = entries(&sources);
        assert!(row(&on, "Maximize window").is_some());
        assert!(row(&on, "Restore window").is_some());

        sources.scroll = None;
        let off = entries(&sources);
        for accel in taken {
            assert!(row(&off, accel).is_some(), "{accel}");
        }
    }

    #[test]
    fn in_scroll_mode_the_switcher_and_the_toggle_keep_their_chords() {
        let _guard = crate::test_dispatch_guard();
        // The compositor tries the switcher's chords, their Shift reverses
        // among them, and Super+Shift+T before the strip's keys.
        let strip = strip_keys(|settings| {
            for (key, accel) in [
                ("center-column", "<Super>Tab"),
                ("cycle-column-width", "<Control><Super>Tab"),
                ("expand-column-to-available-width", "<Super>grave"),
                ("toggle-fullscreen", "<Super><Shift>t"),
            ] {
                settings.set_strv(key, [accel]).unwrap();
            }
        });
        let mut sources = layout_sources(strip, Some(&[]));
        sources.switcher = vec![
            ("<Super>Tab".into(), SwitcherKeyKind::Applications),
            ("<Control><Super>Tab".into(), SwitcherKeyKind::Windows),
            ("<Super>Above_Tab".into(), SwitcherKeyKind::Group),
        ];
        let all = entries(&sources);
        let accels = |title: &str| row(&all, title).map_or_else(Vec::new, |e| e.accels.clone());
        assert_eq!(accels("Switch applications"), ["<Super>Tab"]);
        assert_eq!(accels("Switch windows"), ["<Control><Super>Tab"]);
        assert_eq!(
            accels("Switch windows of an application"),
            ["<Super>Above_Tab"]
        );
        assert_eq!(
            accels("Switch between floating and scroll mode"),
            ["<Super><Shift>t"]
        );
        for (key, summary, _) in &sources.strip {
            if [
                "center-column",
                "cycle-column-width",
                "expand-column-to-available-width",
                "toggle-fullscreen",
            ]
            .contains(&key.as_str())
            {
                assert_eq!(row(&all, summary), None, "{key}");
            }
        }
        // Shift on a forward chord steps the switcher backward.
        let shifted = strip_keys(|settings| {
            settings
                .set_strv("center-column", ["<Super><Shift>Tab"])
                .unwrap();
        });
        sources.strip = shifted;
        let all = entries(&sources);
        assert_eq!(row(&all, "Center the column"), None);
    }

    #[test]
    fn in_scroll_mode_the_shells_own_rows_lose_a_chord_the_strip_takes() {
        let _guard = crate::test_dispatch_guard();
        let strip = strip_keys(|settings| {
            settings
                .set_strv("center-column", ["<Super>Return"])
                .unwrap();
            settings
                .set_strv("cycle-column-width", ["<Super>F9"])
                .unwrap();
        });
        let custom = vec![("Mine".into(), "<Super>F9".into(), "true".into())];
        let titles = ["Open a new window of the app", "Mine"];
        let mut sources = layout_sources(strip, None);
        sources.custom = custom.clone();
        let off = entries(&sources);
        assert!(titles.iter().all(|t| row(&off, t).is_some()));

        sources.scroll = layout_sources(Vec::new(), Some(&[])).scroll;
        let on = entries(&sources);
        for title in titles {
            assert_eq!(row(&on, title), None, "{title}");
        }
    }

    #[test]
    fn rows_merge_per_action_and_follow_rebinding() {
        let sources = Sources {
            bindings: vec![
                binding(Action::Maximize, "<Super>F9"),
                binding(Action::Unmaximize, "<Super>Down"),
                binding(Action::Unmaximize, "<Alt>F5"),
                binding(Action::ShowKeyboardShortcuts, "<Super>question"),
            ],
            switcher: vec![("<Alt>Tab".into(), SwitcherKeyKind::Applications)],
            overlay_key: Some("Super_L".into()),
            media: vec![],
            strip: shipped_strip_keys(),
            custom: vec![
                (
                    "Terminal".into(),
                    "<Control><Alt>t".into(),
                    "xdg-terminal-exec".into(),
                ),
                ("Unbound".into(), String::new(), "true".into()),
            ],
            scroll: None,
        };
        let all = entries(&sources);
        let find = |title: &str| all.iter().find(|e| e.title == title).unwrap();
        assert_eq!(find("Maximize window").accels, ["<Super>F9"]);
        assert_eq!(find("Restore window").accels, ["<Super>Down", "<Alt>F5"]);
        assert_eq!(find("Restore window").spoken(), "Super+↓ or Alt+F5");
        // The overlay key and the gesture share the overview's row.
        let overview = find("Show the overview");
        assert_eq!(overview.accels, ["Super_L"]);
        assert_eq!(overview.gestures, ["Three-finger swipe up"]);
        assert!(overview.popular);
        assert_eq!(find("Terminal").category, Category::Custom);
        assert!(!all.iter().any(|e| e.title == "Unbound"));
        assert!(find("Cycle the column width").scroll_mode);
        assert!(find("Hide or show the top bar").scroll_mode);
        for (title, accel) in [
            (
                "Move the column to the next workspace",
                "<Super><Control>Page_Down",
            ),
            (
                "Move the column to the previous workspace",
                "<Super><Control>Page_Up",
            ),
            ("Move the workspace down", "<Super><Shift>Page_Down"),
            ("Move the workspace up", "<Super><Shift>Page_Up"),
        ] {
            assert_eq!(find(title).accels, [accel]);
            assert!(find(title).scroll_mode);
        }
        let new_window = find("Open a new window of the app");
        assert_eq!(new_window.accels, ["<Super>Return"]);
        assert!(new_window.scroll_mode);
        assert!(!find("Switch between floating and scroll mode").scroll_mode);
        // Mosaic's chords (#2034), marked as working only there.
        let focus = find("Focus the window on the left");
        assert_eq!(focus.accels, ["<Super><Control>Left"]);
        assert!(focus.mosaic && !focus.scroll_mode);
        assert_eq!(focus.spoken(), "Super+Ctrl+← (Mosaic)");
        let swap = find("Swap the window with the one below");
        assert_eq!(swap.accels, ["<Super><Control><Shift>Down"]);
        assert_eq!(swap.category, Category::Tiling);
        assert_eq!(find("Switch applications").category, Category::Windows);
        // Category order: Popular's rows come from every category.
        let categories: Vec<Category> = all.iter().map(|e| e.category).collect();
        let mut sorted = categories.clone();
        sorted.sort();
        assert_eq!(categories, sorted);
        let popular = visible(&all, Category::Popular, "");
        assert!(popular.iter().any(|e| e.title == "Show keyboard shortcuts"));
        assert!(popular.iter().any(|e| e.title == "Maximize window"));
        assert!(!popular.iter().any(|e| e.title == "Restore window"));
    }

    #[test]
    fn up_and_down_workspace_keys_are_listed_for_scroll_mode_only() {
        let all = entries(&Sources {
            bindings: keybindings::bindings(None, None, None, None, false, &[]),
            ..Default::default()
        });
        for (title, accel, spoken) in [
            ("Move to workspace above", "<Control><Alt>Up", "Ctrl+Alt+↑"),
            (
                "Move to workspace below",
                "<Control><Alt>Down",
                "Ctrl+Alt+↓",
            ),
            (
                "Move window one workspace up",
                "<Control><Shift><Alt>Up",
                "Ctrl+Alt+Shift+↑",
            ),
            (
                "Move window one workspace down",
                "<Control><Shift><Alt>Down",
                "Ctrl+Alt+Shift+↓",
            ),
        ] {
            let row = all.iter().find(|e| e.title == title).expect(title);
            assert_eq!(row.category, Category::Workspaces);
            assert_eq!(row.accels, [accel]);
            assert!(row.scroll_mode && !row.mosaic);
            assert_eq!(row.spoken(), format!("{spoken} (scroll mode)"));
        }
        // GNOME's own keys work in every layout.
        let left = all
            .iter()
            .find(|e| e.title == "Move to workspace on the left");
        assert!(!left.unwrap().scroll_mode);
        // cycle-panels alone is left doing nothing.
        let reserved = all
            .iter()
            .find(|e| e.title == "Reserved (does nothing)")
            .unwrap();
        assert_eq!(
            reserved.accels,
            ["<Control><Alt>Escape", "<Shift><Control><Alt>Escape"]
        );
    }

    #[test]
    fn scroll_mode_rows_say_what_the_compositor_does() {
        let strip = shipped_strip_keys();
        let all = entries(&Sources {
            strip: strip.clone(),
            ..Default::default()
        });
        let titles = |accel: &str| -> Vec<&str> {
            all.iter()
                .filter(|e| e.scroll_mode && e.accels.iter().any(|a| a == accel))
                .map(|e| e.title.as_str())
                .collect()
        };
        for (accel, title) in [
            ("<Super><Shift>r", "Cycle the window height"),
            ("<Super><Alt>r", "Cycle the column width backward"),
            ("<Super>comma", "Focus the column on the left"),
            ("<Super>period", "Focus the column on the right"),
            (
                "<Super>bracketleft",
                "Slide the view left without moving focus",
            ),
            ("<Super>equal", "Grow the column"),
            ("<Super>Home", "Focus the first column"),
            ("<Super>BackSpace", "Close the focused window"),
        ] {
            assert_eq!(titles(accel), [title], "{accel}");
        }
        // Every chord and wheel bind the compositor dispatches has a row,
        // which draws and speaks it; an action without a chord has none.
        let (keys, unbound): (Vec<_>, Vec<_>) = strip
            .iter()
            .map(|(_, title, a)| (title.as_str(), a.len()))
            .partition(|(_, chords)| *chords > 0);
        assert!(unbound.iter().any(|(t, _)| *t == "Focus the second column"));
        for (title, _) in unbound {
            assert!(all.iter().all(|e| e.title != title), "{title}");
        }
        let keys = keys.into_iter();
        let wheels = SCROLL_WHEEL_BINDS.iter().map(|b| (b.title, b.wheels.len()));
        for (title, _) in keys.clone().chain(wheels.clone()) {
            assert!(all.iter().any(|e| e.scroll_mode && e.title == title));
        }
        let listed: usize = all
            .iter()
            .filter(|e| e.scroll_mode)
            .map(|e| e.accels.iter().filter(|a| key_caps(a).is_some()).count())
            .sum();
        // Super+Return is the shell's.
        let bound: usize = keys.chain(wheels).map(|(_, n)| n).sum();
        assert_eq!(listed, bound + 1);
        let wheel = all
            .iter()
            .find(|e| e.title == "Move the column to the workspace above or below")
            .unwrap();
        assert_eq!(wheel.spoken(), "Super+Ctrl+Wheel ↑↓ (scroll mode)");
        assert!(wheel.uses(MOD_LOGO | MOD_CTRL));
    }

    #[test]
    fn search_matches_descriptions_keys_and_gestures_across_categories() {
        let all = entries(&Sources {
            bindings: vec![
                binding(Action::Maximize, "<Super>Up"),
                binding(Action::LockScreen, "<Super>l"),
            ],
            ..Sources::default()
        });
        let titles = |q: &str| -> Vec<String> {
            visible(&all, Category::Media, q)
                .iter()
                .map(|e| e.title.clone())
                .collect()
        };
        assert_eq!(titles("MAXIMIZE"), ["Maximize window"]);
        assert_eq!(titles("lock screen"), ["Lock screen"]);
        assert!(titles("super+l").contains(&"Lock screen".to_owned()));
        assert!(titles("swipe")
            .iter()
            .any(|t| t == "Move to workspace on the left"));
        assert!(titles("no such thing").is_empty());
        // No search: only the selected category.
        assert!(visible(&all, Category::Media, "").is_empty());
    }

    #[test]
    fn a_held_modifier_lights_the_shortcuts_that_use_it() {
        let mut e = Entry::new(Category::Windows, "x");
        e.accels = vec!["<Super>Up".into(), "<Alt>F10".into()];
        assert!(e.uses(MOD_LOGO));
        assert!(e.uses(MOD_ALT));
        assert!(!e.uses(MOD_CTRL));
        assert!(!e.uses(MOD_LOGO | MOD_ALT));
        assert!(!e.uses(0));
        let mut chord = Entry::new(Category::Windows, "y");
        chord.accels = vec!["<Super><Shift>Page_Up".into()];
        assert!(chord.uses(MOD_LOGO | MOD_SHIFT));
    }

    #[test]
    fn gsd_keys_fold_their_static_twin_and_skip_what_tuna_lists() {
        let extras = media_extras(vec![
            ("play".into(), "Play (or play/pause)".into(), vec![]),
            (
                "play-static".into(),
                "Play (or play/pause)".into(),
                vec!["XF86AudioPlay".into(), String::new()],
            ),
            ("calculator".into(), "Launch calculator".into(), vec![]),
            (
                "calculator-static".into(),
                "Launch calculator".into(),
                vec!["XF86Calculator".into()],
            ),
            (
                "volume-up".into(),
                "Volume up".into(),
                vec!["<Super>F12".into()],
            ),
            (
                "custom-keybindings".into(),
                String::new(),
                vec!["/x/".into()],
            ),
            ("email".into(), "Launch email client".into(), vec![]),
        ]);
        assert_eq!(extras.len(), 2);
        assert_eq!(extras[0].title, "Play (or play/pause)");
        assert_eq!(extras[0].accels, ["XF86AudioPlay"]);
        assert_eq!(extras[0].category, Category::Media);
        assert_eq!(extras[1].title, "Launch calculator");
        assert_eq!(extras[1].category, Category::System);
    }

    #[test]
    fn every_action_and_category_has_words() {
        for category in Category::ALL {
            assert!(!category.title().is_empty());
        }
        let all = keybindings::bindings(None, None, None, None, false, &["<Super>v".to_owned()]);
        for b in all.iter().chain(own_bindings(None).iter()) {
            let (_, title, _) = describe(b.action);
            assert_ne!(title, format!("{:?}", b.action), "no description");
        }
    }
}
