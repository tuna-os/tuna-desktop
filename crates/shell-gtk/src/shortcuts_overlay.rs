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

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::gio;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use libadwaita as adw;
use libadwaita::prelude::*;

use tuna_shell_control::scroll_chords::{WheelAxis, SCROLL_WHEEL_BINDS};
use tuna_shell_control::{
    SwitcherKeyKind, MODE_NORMAL, MODE_OVERVIEW, MOD_ALT, MOD_CTRL, MOD_LOGO, MOD_SHIFT,
};

use crate::clipboard;
use crate::keybindings::{self, Action, Binding, Target};
use crate::layout_mode::{self, Layout};

/// Tuna's own shell keybindings.
pub const SCHEMA: &str = "org.tuna.shell.keybindings";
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

    fn icon(self) -> &'static str {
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
    if let Some(c) = gtk::gdk::Key::from_name(name)
        .and_then(|k| k.to_unicode())
        .filter(|c| !c.is_control() && !c.is_whitespace())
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
        Action::ShowKeyboardShortcuts => p(C::Overview, "Show keyboard shortcuts"),
        Action::OpenAgent => s(C::Overview, "Open the default coding agent"),
        Action::SwitchMonitor => s(C::System, "Switch monitor"),
        Action::RotateMonitor => s(C::System, "Rotate monitor"),
        Action::PowerOffMonitors => s(C::System, "Turn off the displays"),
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
    if let Some(key) = sources.overlay_key.as_deref().filter(|k| !k.is_empty()) {
        let mut entry = Entry::new(Category::Overview, "Show the overview");
        // GNOME 51's default names both Super keys, which is no keysym.
        let key = if key == "Super" { "Super_L" } else { key };
        entry.accels.push(key.to_owned());
        entry.popular = true;
        add(entry);
    }
    for binding in &sources.bindings {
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
        let mut entry = Entry::new(Category::Tiling, title);
        entry.accels.push(accel.to_owned());
        entry.scroll_mode = scroll;
        add(entry);
    }
    for (_, summary, accels) in &sources.strip {
        let accels = accels.iter().filter(|a| !a.is_empty());
        let mut entry = Entry::new(Category::Tiling, summary);
        entry.accels.extend(accels.cloned());
        entry.scroll_mode = true;
        if !entry.accels.is_empty() {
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
        let mut entry = Entry::new(category, title);
        entry.gestures.push(gesture);
        add(entry);
    }
    for entry in media_extras(sources.media.clone()) {
        add(entry);
    }
    for (name, binding, command) in &sources.custom {
        if binding.is_empty() {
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
const TOURS: [(Layout, &str, &str); 3] = [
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
fn finds_tour(query: &str) -> Vec<(&'static str, &'static str)> {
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
fn empty_state(query: &str, tours: bool) -> (&'static str, String) {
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
        (Action::PowerOffMonitors, read(POWER_OFF_MONITORS_KEY, &[])),
    ]
    .into_iter()
    .chain(WINDOW_TOGGLE_KEYS.map(|(key, action)| (Action::Window(action), read(key, &[]))))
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
    own: Option<gio::Settings>,
    mutter: Option<gio::Settings>,
    clipboard: Option<gio::Settings>,
    strip: Option<gio::Settings>,
}

impl Watched {
    pub fn new() -> Self {
        Self {
            shell: keybindings::settings(),
            wm: keybindings::wm_settings(),
            mutter_keys: keybindings::mutter_settings(),
            media: keybindings::media_settings(),
            own: settings(),
            mutter: schema(MUTTER_SCHEMA),
            clipboard: clipboard::settings(),
            strip: schema(STRIP_SCHEMA),
        }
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
        bindings.extend(own_bindings(self.own.as_ref()));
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

const CSS: &str = "
.tuna-shortcuts {
  background-color: @dialog_bg_color;
  color: @dialog_fg_color;
  border-radius: 15px;
  box-shadow: 0 1px 3px 1px rgba(0, 0, 0, 0.25), 0 0 0 1px rgba(0, 0, 0, 0.5);
  font-family: \"Adwaita Sans\", \"Cantarell\", sans-serif;
  font-size: 11pt;
}
.tuna-shortcuts .tuna-shortcuts-header { margin: 12px 18px; }
.tuna-shortcuts .tuna-shortcuts-sidebar { background: transparent; padding: 0; margin: 6px; }
.tuna-shortcuts .tuna-shortcuts-results { margin: 12px 18px 18px 18px; }
.tuna-shortcuts .tuna-shortcuts-modifiers { margin: 0 18px 12px 18px; }
.tuna-shortcuts .tuna-shortcuts-footer { margin: 9px 18px; }
.tuna-keycap {
  min-width: 20px;
  min-height: 24px;
  padding: 1px 7px;
  border-radius: 6px;
  background-color: alpha(currentColor, 0.1);
  box-shadow: inset 0 -2px alpha(currentColor, 0.15);
  font-size: smaller;
  font-weight: bold;
}
.tuna-shortcut-row.uses-held .tuna-keycap {
  background-color: @accent_bg_color;
  color: @accent_fg_color;
  box-shadow: inset 0 -2px alpha(black, 0.2);
}
.tuna-shortcut-row.held-dimmed { opacity: 0.45; }
.tuna-modifier-cap:checked .tuna-keycap,
.tuna-modifier-cap.held .tuna-keycap {
  background-color: @accent_bg_color;
  color: @accent_fg_color;
}
.tuna-modifier-cap { padding: 2px; min-height: 0; min-width: 0; }
.tuna-gesture-chip {
  padding: 1px 8px;
  border-radius: 99px;
  background-color: alpha(currentColor, 0.07);
  font-size: smaller;
}
.tuna-scroll-tag {
  padding: 1px 8px;
  border-radius: 99px;
  background-color: alpha(@accent_bg_color, 0.25);
  font-size: smaller;
}
";

/// A chord's caps, side by side.
fn chord_widget(accel: &str) -> Option<gtk::Box> {
    let caps = key_caps(accel)?;
    let chord = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    chord.set_valign(gtk::Align::Center);
    for cap in caps {
        let label = gtk::Label::new(Some(&cap));
        label.add_css_class("tuna-keycap");
        chord.append(&label);
    }
    Some(chord)
}

/// The card's size where the output has room for it; a smaller output, or
/// Large Text, shrinks it down to its content's minimum.
const CARD_SIZE: (i32, i32) = (860, 580);
/// Kept free between the card and the output's edges.
const CARD_MARGIN: i32 = 24;
/// Between a row's title and its chords (libadwaita's `border-spacing`),
/// between the chords, and between their lines when they wrap.
const KEYS_SPACING: i32 = 6;

mod closure_layout {
    use super::*;
    use gtk::subclass::prelude::*;
    use std::cell::OnceCell;

    type Measure = dyn Fn(&gtk::Widget, gtk::Orientation, i32) -> (i32, i32);
    type Allocate = dyn Fn(&gtk::Widget, i32, i32);

    #[derive(Default)]
    pub struct ClosureLayoutImp {
        pub measure: OnceCell<Box<Measure>>,
        pub allocate: OnceCell<Box<Allocate>>,
    }

    #[gtk::glib::object_subclass]
    impl ObjectSubclass for ClosureLayoutImp {
        const NAME: &'static str = "TunaShortcutsLayout";
        type Type = super::ClosureLayout;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for ClosureLayoutImp {}

    impl LayoutManagerImpl for ClosureLayoutImp {
        fn request_mode(&self, _: &gtk::Widget) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(
            &self,
            widget: &gtk::Widget,
            orientation: gtk::Orientation,
            for_size: i32,
        ) -> (i32, i32, i32, i32) {
            let (min, nat) = self
                .measure
                .get()
                .map_or((0, 0), |measure| measure(widget, orientation, for_size));
            (min, nat, -1, -1)
        }

        fn allocate(&self, widget: &gtk::Widget, width: i32, height: i32, _: i32) {
            if let Some(allocate) = self.allocate.get() {
                allocate(widget, width, height);
            }
        }
    }
}

gtk::glib::wrapper! {
    /// `GtkCustomLayout`, which gtk-rs does not bind, height for width.
    pub struct ClosureLayout(ObjectSubclass<closure_layout::ClosureLayoutImp>)
        @extends gtk::LayoutManager;
}

impl ClosureLayout {
    /// `measure` returns the minimum and natural size.
    fn new(
        measure: impl Fn(&gtk::Widget, gtk::Orientation, i32) -> (i32, i32) + 'static,
        allocate: impl Fn(&gtk::Widget, i32, i32) + 'static,
    ) -> Self {
        use gtk::subclass::prelude::ObjectSubclassIsExt;
        let layout: Self = gtk::glib::Object::new();
        let _ = layout.imp().measure.set(Box::new(measure));
        let _ = layout.imp().allocate.set(Box::new(allocate));
        layout
    }
}

/// Lay out one child, asking for `natural(orientation, measured)` where
/// there is room and never for more than the child's own minimum.
fn fit_layout(natural: impl Fn(gtk::Orientation, i32) -> i32 + 'static) -> ClosureLayout {
    ClosureLayout::new(
        move |widget, orientation, for_size| {
            let Some(child) = widget.first_child() else {
                return (0, 0);
            };
            let (min, nat, _, _) = child.measure(orientation, for_size);
            (min, natural(orientation, nat).max(min))
        },
        allocate_child,
    )
}

/// The widths of a row's title and keys, each a `(minimum, natural)`, in
/// `width`: both natural sizes where they fit (the title takes the rest),
/// else the title keeps its natural width up to half the spare room and the
/// keys wrap in what is left.
fn split_row(title: (i32, i32), keys: (i32, i32), width: i32) -> (i32, i32) {
    let spare = (width - title.0 - keys.0).max(0);
    let title_width = title
        .1
        .min(title.0 + spare / 2)
        .max(width - keys.1)
        .max(title.0);
    (title_width, (width - title_width).max(keys.0))
}

/// Lay out an `AdwActionRow`'s header: its title, then its keys. `GtkBox`
/// measures wrapping children at other widths than it then gives them, and
/// underestimates their minimum height, which is all `GtkListBox` gives a
/// row: wrapped keys would overlap the next row.
fn row_layout(spacing: i32) -> ClosureLayout {
    fn title_and_keys(header: &gtk::Widget) -> Option<(gtk::Widget, gtk::Widget)> {
        let mut shown = std::iter::successors(header.first_child(), |w| w.next_sibling())
            .filter(|w| w.should_layout());
        Some((shown.next()?, shown.last()?))
    }
    fn width_of(widget: &gtk::Widget) -> (i32, i32) {
        let (min, nat, _, _) = widget.measure(gtk::Orientation::Horizontal, -1);
        (min, nat)
    }
    ClosureLayout::new(
        move |header, orientation, for_size| {
            let Some((title, keys)) = title_and_keys(header) else {
                return (0, 0);
            };
            let (t, k) = (width_of(&title), width_of(&keys));
            if orientation == gtk::Orientation::Horizontal {
                return (t.0 + spacing + k.0, t.1 + spacing + k.1);
            }
            let width = if for_size < 0 {
                t.1 + k.1
            } else {
                for_size - spacing
            };
            let (title_width, keys_width) = split_row(t, k, width);
            let height = title
                .measure(orientation, title_width)
                .1
                .max(keys.measure(orientation, keys_width).1);
            (height, height)
        },
        move |header, width, height| {
            let Some((title, keys)) = title_and_keys(header) else {
                return;
            };
            let (title_width, keys_width) =
                split_row(width_of(&title), width_of(&keys), width - spacing);
            let (title_x, keys_x) = if header.direction() == gtk::TextDirection::Rtl {
                (keys_width + spacing, 0)
            } else {
                (0, title_width + spacing)
            };
            title.size_allocate(&gtk::Allocation::new(title_x, 0, title_width, height), -1);
            keys.size_allocate(&gtk::Allocation::new(keys_x, 0, keys_width, height), -1);
        },
    )
}

fn allocate_child(widget: &gtk::Widget, width: i32, height: i32) {
    if let Some(child) = widget.first_child() {
        child.allocate(width, height, -1, None);
    }
}

/// Split items of these widths into lines no wider than `width` (an item
/// wider than that has its own line).
fn wrap_lines(widths: &[i32], spacing: i32, width: i32) -> Vec<std::ops::Range<usize>> {
    let mut lines = Vec::new();
    let (mut start, mut used) = (0, 0);
    for (i, item) in widths.iter().enumerate() {
        if i > start && used + spacing + item > width {
            lines.push(start..i);
            start = i;
        }
        used = if i == start {
            *item
        } else {
            used + spacing + item
        };
    }
    if start < widths.len() {
        lines.push(start..widths.len());
    }
    lines
}

/// A row's chords, gestures and tags: one line where it fits, else
/// wrapped, each line at the row's end. (`AdwWrapBox` needs libadwaita 1.7.)
fn keys_box() -> gtk::Box {
    fn children(widget: &gtk::Widget) -> Vec<gtk::Widget> {
        std::iter::successors(widget.first_child(), |w| w.next_sibling())
            .filter(|w| w.should_layout())
            .collect()
    }
    fn widths(items: &[gtk::Widget]) -> Vec<i32> {
        items
            .iter()
            .map(|w| w.measure(gtk::Orientation::Horizontal, -1).1)
            .collect()
    }
    fn line_height(line: &[gtk::Widget]) -> i32 {
        line.iter()
            .map(|w| w.measure(gtk::Orientation::Vertical, -1).1)
            .max()
            .unwrap_or(0)
    }
    let keys = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    keys.set_valign(gtk::Align::Center);
    keys.set_margin_top(KEYS_SPACING);
    keys.set_margin_bottom(KEYS_SPACING);
    keys.set_layout_manager(Some(ClosureLayout::new(
        |widget, orientation, for_size| {
            let items = children(widget);
            let widths = widths(&items);
            let gaps = |n: usize| KEYS_SPACING * n.saturating_sub(1) as i32;
            if orientation == gtk::Orientation::Horizontal {
                let min = widths.iter().copied().max().unwrap_or(0);
                return (min, widths.iter().sum::<i32>() + gaps(items.len()));
            }
            let width = if for_size < 0 { i32::MAX } else { for_size };
            let lines = wrap_lines(&widths, KEYS_SPACING, width);
            let height = lines
                .iter()
                .map(|line| line_height(&items[line.clone()]))
                .sum::<i32>()
                + gaps(lines.len());
            (height, height)
        },
        |widget, width, _| {
            let items = children(widget);
            let widths = widths(&items);
            let rtl = widget.direction() == gtk::TextDirection::Rtl;
            let mut y = 0;
            for line in wrap_lines(&widths, KEYS_SPACING, width) {
                let height = line_height(&items[line.clone()]);
                let used = widths[line.clone()].iter().sum::<i32>()
                    + KEYS_SPACING * (line.len() as i32 - 1);
                let mut x = width - used;
                for i in line {
                    let at = if rtl { width - x - widths[i] } else { x };
                    items[i].size_allocate(&gtk::Allocation::new(at, y, widths[i], height), -1);
                    x += widths[i] + KEYS_SPACING;
                }
                y += height + KEYS_SPACING;
            }
        },
    )));
    keys
}

/// How much wider than its minimum the result list is with every row's
/// keys on one line: the width the card asks for.
fn unwrapped_extra(rows: &[(adw::ActionRow, gtk::Box)]) -> i32 {
    let mut wrapped = 0;
    let mut unwrapped = 0;
    for (row, keys) in rows {
        let row_min = row.measure(gtk::Orientation::Horizontal, -1).0;
        let (min, nat, _, _) = keys.measure(gtk::Orientation::Horizontal, -1);
        wrapped = wrapped.max(row_min);
        unwrapped = unwrapped.max(row_min - min + nat);
    }
    unwrapped - wrapped
}

const MODIFIERS: [(u32, &str); 4] = [
    (MOD_LOGO, "Super"),
    (MOD_CTRL, "Ctrl"),
    (MOD_ALT, "Alt"),
    (MOD_SHIFT, "Shift"),
];

fn mods_from_state(state: gtk::gdk::ModifierType) -> u32 {
    use gtk::gdk::ModifierType as M;
    let mut bits = 0;
    if state.contains(M::SUPER_MASK) {
        bits |= MOD_LOGO;
    }
    if state.contains(M::CONTROL_MASK) {
        bits |= MOD_CTRL;
    }
    if state.contains(M::ALT_MASK) {
        bits |= MOD_ALT;
    }
    if state.contains(M::SHIFT_MASK) {
        bits |= MOD_SHIFT;
    }
    bits
}

/// Starts a layout's tour.
type StartTour = Rc<dyn Fn(Layout)>;

/// The overlay.
pub struct ShortcutsOverlay {
    window: gtk::Window,
    fade: crate::transient::ModalFade,
    search: gtk::SearchEntry,
    sidebar: gtk::ListBox,
    results: gtk::Box,
    modifier_caps: Vec<(u32, gtk::ToggleButton)>,
    watched: Watched,
    entries: RefCell<Vec<Entry>>,
    rows: RefCell<Vec<(adw::ActionRow, Entry)>>,
    /// Each row with its keys, for the result list's preferred width.
    row_keys: Rc<RefCell<Vec<(adw::ActionRow, gtk::Box)>>>,
    category: Cell<Category>,
    /// Modifiers physically held in the overlay.
    held: Cell<u32>,
    /// The footer with the tours' controls, hidden until [`Self::set_tour`].
    footer: gtk::Box,
    take_tour: [(Layout, gtk::Button); 3],
    /// Starts a layout's tour.
    tour: RefCell<Option<StartTour>>,
    /// A tour was asked for, and starts once the overlay is gone.
    tour_due: Cell<Option<Layout>>,
}

impl ShortcutsOverlay {
    pub fn new(app: &gtk::Application) -> Rc<Self> {
        if let Some(display) = gtk::gdk::Display::default() {
            let provider = gtk::CssProvider::new();
            provider.load_from_string(CSS);
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
            );
        }
        let window = gtk::Window::new();
        window.set_application(Some(app));
        window.set_title(Some(TITLE));
        // The ModalDialog vignette behind it, as the run dialog has.
        window.add_css_class("tuna-end-session");
        window.add_css_class("tuna-shortcuts-window");
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some(NAMESPACE));
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::Exclusive);

        let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
        card.add_css_class("tuna-shortcuts");
        card.set_overflow(gtk::Overflow::Hidden);
        card.set_accessible_role(gtk::AccessibleRole::Dialog);
        card.update_property(&[gtk::accessible::Property::Label(TITLE)]);

        let header = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        header.add_css_class("tuna-shortcuts-header");
        let title = gtk::Label::new(Some(TITLE));
        title.add_css_class("title-2");
        title.set_hexpand(true);
        title.set_xalign(0.0);
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let search = gtk::SearchEntry::new();
        search.set_placeholder_text(Some("Search shortcuts"));
        search.set_width_chars(12);
        search.set_max_width_chars(28);
        search.update_property(&[gtk::accessible::Property::Label("Search shortcuts")]);
        let close = gtk::Button::from_icon_name("window-close-symbolic");
        close.add_css_class("circular");
        close.add_css_class("flat");
        close.set_valign(gtk::Align::Center);
        close.set_tooltip_text(Some("Close"));
        close.update_property(&[gtk::accessible::Property::Label("Close")]);
        header.append(&title);
        header.append(&search);
        header.append(&close);
        card.append(&header);

        // ChromeOS's keyboard view, reduced to the modifiers: held or
        // toggled, a cap lights the shortcuts that use it.
        let modifiers = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        modifiers.add_css_class("tuna-shortcuts-modifiers");
        let hint = gtk::Label::new(Some("Hold or select a modifier to see its shortcuts"));
        hint.add_css_class("dimmed");
        hint.set_xalign(0.0);
        hint.set_hexpand(true);
        hint.set_wrap(true);
        modifiers.append(&hint);
        let mut modifier_caps = Vec::new();
        for (bit, name) in MODIFIERS {
            let cap = gtk::Label::new(Some(name));
            cap.add_css_class("tuna-keycap");
            let toggle = gtk::ToggleButton::new();
            toggle.set_child(Some(&cap));
            toggle.add_css_class("flat");
            toggle.add_css_class("tuna-modifier-cap");
            toggle.update_property(&[gtk::accessible::Property::Label(&format!(
                "Show shortcuts using {name}"
            ))]);
            modifiers.append(&toggle);
            modifier_caps.push((bit, toggle));
        }
        card.append(&modifiers);
        card.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

        let body = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        body.set_vexpand(true);
        let sidebar = gtk::ListBox::new();
        sidebar.add_css_class("navigation-sidebar");
        sidebar.add_css_class("tuna-shortcuts-sidebar");
        sidebar.set_selection_mode(gtk::SelectionMode::Browse);
        sidebar.update_property(&[gtk::accessible::Property::Label("Categories")]);
        for category in Category::ALL {
            let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            row_box.set_margin_top(6);
            row_box.set_margin_bottom(6);
            row_box.set_margin_start(6);
            row_box.set_margin_end(6);
            row_box.append(&gtk::Image::from_icon_name(category.icon()));
            let label = gtk::Label::new(Some(category.title()));
            label.set_xalign(0.0);
            row_box.append(&label);
            let row = gtk::ListBoxRow::new();
            row.set_child(Some(&row_box));
            row.update_property(&[gtk::accessible::Property::Label(category.title())]);
            sidebar.append(&row);
        }
        let sidebar_scroll = gtk::ScrolledWindow::new();
        sidebar_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        sidebar_scroll.set_child(Some(&sidebar));
        sidebar_scroll.set_size_request(230, -1);
        body.append(&sidebar_scroll);
        body.append(&gtk::Separator::new(gtk::Orientation::Vertical));
        let results = gtk::Box::new(gtk::Orientation::Vertical, 12);
        results.add_css_class("tuna-shortcuts-results");
        let results_scroll = gtk::ScrolledWindow::new();
        results_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        results_scroll.set_hexpand(true);
        // The card is as wide as unwrapped keys need, where that fits.
        let row_keys = Rc::new(RefCell::new(Vec::new()));
        let results_fit = gtk::Box::new(gtk::Orientation::Vertical, 0);
        {
            let row_keys = row_keys.clone();
            let results = results.downgrade();
            results_fit.set_layout_manager(Some(fit_layout(move |orientation, nat| match results
                .upgrade()
            {
                Some(results) if orientation == gtk::Orientation::Horizontal => {
                    results.measure(orientation, -1).0 + unwrapped_extra(&row_keys.borrow())
                }
                _ => nat,
            })));
        }
        results_fit.append(&results);
        results_scroll.set_propagate_natural_width(true);
        results_scroll.set_child(Some(&results_fit));
        body.append(&results_scroll);
        card.append(&body);
        let footer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        footer.set_visible(false);
        footer.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let footer_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        footer_row.add_css_class("tuna-shortcuts-footer");
        let take_tour = TOURS.map(|(layout, title, _)| {
            let button = gtk::Button::with_label(title);
            button.update_property(&[gtk::accessible::Property::Label(title)]);
            button.add_css_class("tuna-shortcuts-tour");
            button.set_halign(gtk::Align::End);
            footer_row.append(&button);
            (layout, button)
        });
        // All at the end of the row.
        take_tour[0].1.set_hexpand(true);
        footer.append(&footer_row);
        card.append(&footer);
        let fit = gtk::Box::new(gtk::Orientation::Vertical, 0);
        fit.set_halign(gtk::Align::Center);
        fit.set_valign(gtk::Align::Center);
        fit.set_margin_top(CARD_MARGIN);
        fit.set_margin_bottom(CARD_MARGIN);
        fit.set_margin_start(CARD_MARGIN);
        fit.set_margin_end(CARD_MARGIN);
        fit.set_layout_manager(Some(fit_layout(|orientation, nat| {
            nat.max(if orientation == gtk::Orientation::Horizontal {
                CARD_SIZE.0
            } else {
                CARD_SIZE.1
            })
        })));
        fit.append(&card);
        window.set_child(Some(&fit));

        let ui = Rc::new(Self {
            fade: crate::transient::ModalFade::new(&window),
            window,
            search,
            sidebar,
            results,
            modifier_caps,
            watched: Watched::new(),
            entries: RefCell::new(Vec::new()),
            rows: RefCell::new(Vec::new()),
            row_keys,
            category: Cell::new(Category::Popular),
            held: Cell::new(0),
            footer,
            take_tour,
            tour: RefCell::default(),
            tour_due: Cell::default(),
        });
        ui.connect();
        ui
    }

    fn connect(self: &Rc<Self>) {
        // Typing anywhere searches (GtkShortcutsWindow's key capture).
        self.search.set_key_capture_widget(Some(&self.window));
        {
            let weak = Rc::downgrade(self);
            self.search.connect_search_changed(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.render();
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.sidebar.connect_row_selected(move |_, row| {
                let (Some(ui), Some(row)) = (weak.upgrade(), row) else {
                    return;
                };
                if let Some(category) = usize::try_from(row.index())
                    .ok()
                    .and_then(|i| Category::ALL.get(i))
                {
                    if ui.category.replace(*category) != *category {
                        ui.render();
                    }
                }
            });
        }
        for (_, toggle) in &self.modifier_caps {
            let weak = Rc::downgrade(self);
            toggle.connect_toggled(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.highlight();
                }
            });
        }
        if let Some(close) = self
            .window
            .child()
            .and_then(|fit| fit.first_child())
            .and_then(|card| card.first_child())
            .and_then(|header| header.last_child())
            .and_downcast::<gtk::Button>()
        {
            let weak = Rc::downgrade(self);
            close.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.close();
                }
            });
        }
        // Escape and the overlay's own key close it; held modifiers
        // light their shortcuts.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        {
            let weak = Rc::downgrade(self);
            keys.connect_key_pressed(move |_, key, _, state| {
                let Some(ui) = weak.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                if key == gtk::gdk::Key::Escape || ui.is_own_key(key, state) {
                    ui.close();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
        }
        {
            let weak = Rc::downgrade(self);
            keys.connect_modifiers(move |_, state| {
                if let Some(ui) = weak.upgrade() {
                    let held = mods_from_state(state);
                    if ui.held.replace(held) != held {
                        ui.highlight();
                    }
                }
                glib::Propagation::Proceed
            });
        }
        self.window.add_controller(keys);
        {
            let weak = Rc::downgrade(self);
            self.window.connect_close_request(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.close();
                }
                glib::Propagation::Stop
            });
        }
        for (layout, button) in &self.take_tour {
            let (weak, layout) = (Rc::downgrade(self), *layout);
            button.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.tour_due.set(Some(layout));
                    ui.close();
                }
            });
        }
        // The tour starts only once the faded-out overlay is unmapped, and
        // the compositor knows it: until then it holds the keyboard.
        {
            let weak = Rc::downgrade(self);
            self.window.connect_unmap(move |window| {
                let Some(ui) = weak.upgrade() else {
                    return;
                };
                let Some(layout) = ui.tour_due.take() else {
                    return;
                };
                let Some(start) = ui.tour.borrow().clone() else {
                    return;
                };
                let display = gtk::prelude::WidgetExt::display(window);
                glib::idle_add_local_once(move || {
                    display.sync();
                    start(layout);
                });
            });
        }
        // Live: a rebinding while open shows at once.
        for settings in self.watched.all() {
            let weak = Rc::downgrade(self);
            settings.connect_changed(None, move |_, _| {
                if let Some(ui) = weak.upgrade() {
                    if ui.window.is_visible() {
                        ui.reload();
                    }
                }
            });
        }
    }

    /// Whether this press is one of the overlay's own chords (its key,
    /// Shift aside: `<Super>question` is typed with Shift).
    fn is_own_key(&self, key: gtk::gdk::Key, state: gtk::gdk::ModifierType) -> bool {
        let pressed = mods_from_state(state) & !MOD_SHIFT;
        let keyval = gtk::glib::translate::IntoGlib::into_glib(key.to_lower());
        own_bindings(self.watched.own.as_ref()).iter().any(|b| {
            crate::shell_dbus::parse_accelerator(&b.accelerator)
                .is_some_and(|(sym, mods)| sym == keyval && mods & !MOD_SHIFT == pressed)
        })
    }

    /// The card, taken out of the layer window for a test's own window.
    #[cfg(test)]
    pub(crate) fn take_content(&self) -> gtk::Widget {
        let content = self.window.child().expect("the card");
        self.window.set_child(None::<&gtk::Widget>);
        content
    }

    /// Offer the layout tours in the footer; `start` starts one. Not called
    /// where they cannot run, so the controls stay hidden.
    pub fn set_tour(&self, start: impl Fn(Layout) + 'static) {
        self.tour.replace(Some(Rc::new(start)));
        self.footer.set_visible(true);
    }

    pub fn is_open(&self) -> bool {
        self.window.is_visible()
    }

    /// Open, or close when open (the overlay's key toggles it).
    pub fn toggle(&self) {
        if self.is_open() {
            self.close();
        } else {
            self.open();
        }
    }

    pub fn open(&self) {
        self.search.set_text("");
        self.held.set(0);
        self.tour_due.set(None);
        for (_, toggle) in &self.modifier_caps {
            toggle.set_active(false);
        }
        self.category.set(Category::Popular);
        if let Some(row) = self.sidebar.row_at_index(0) {
            self.sidebar.select_row(Some(&row));
        }
        self.reload();
        self.fade.present();
        self.search.grab_focus();
        eprintln!(
            "tuna-shell-gtk: keyboard shortcuts overlay open: {} shortcuts, tour footer visible: {}",
            self.entries.borrow().len(),
            self.footer.get_visible()
        );
    }

    pub fn close(&self) {
        self.fade.hide();
    }

    pub(crate) fn reload(&self) {
        *self.entries.borrow_mut() = entries(&self.watched.read());
        self.render();
    }

    /// Rebuild the result list for the category or search.
    fn render(&self) {
        while let Some(child) = self.results.first_child() {
            self.results.remove(&child);
        }
        let query = self.search.text().to_string();
        let entries = self.entries.borrow();
        let shown = visible(&entries, self.category.get(), &query);
        let mut rows = Vec::new();
        let mut row_keys = Vec::new();
        if shown.is_empty() {
            let (title, description) = empty_state(&query, self.tour.borrow().is_some());
            let empty = adw::StatusPage::builder()
                .icon_name("edit-find-symbolic")
                .title(title)
                .description(description)
                .vexpand(true)
                .build();
            self.results.append(&empty);
        }
        let searching = !query.trim().is_empty();
        let mut groups: Vec<(Category, gtk::ListBox)> = Vec::new();
        for entry in shown {
            // A search groups its finds by category; a category is one list.
            let heading = if searching {
                entry.category
            } else {
                self.category.get()
            };
            let list = match groups.iter().find(|(c, _)| *c == heading) {
                Some((_, list)) => list.clone(),
                None => {
                    let title = gtk::Label::new(Some(heading.title()));
                    title.add_css_class("heading");
                    title.set_xalign(0.0);
                    if groups.is_empty() {
                        title.set_margin_top(0);
                    } else {
                        title.set_margin_top(12);
                    }
                    self.results.append(&title);
                    if heading == Category::Tiling {
                        let note = gtk::Label::new(Some(
                            "Super+Shift+T switches the session between its layout and \
                             scroll mode's strip of columns; the marked shortcuts work only \
                             in scroll mode, or only in the Mosaic layout.",
                        ));
                        note.add_css_class("dimmed");
                        note.set_wrap(true);
                        note.set_xalign(0.0);
                        self.results.append(&note);
                    }
                    let list = gtk::ListBox::new();
                    list.add_css_class("boxed-list");
                    list.set_selection_mode(gtk::SelectionMode::None);
                    list.update_property(&[gtk::accessible::Property::Label(heading.title())]);
                    self.results.append(&list);
                    groups.push((heading, list.clone()));
                    list
                }
            };
            // Titles are markup: custom shortcut names may hold `&` or `<`.
            let row = adw::ActionRow::builder()
                .title(gtk::glib::markup_escape_text(&entry.title).as_str())
                .build();
            row.add_css_class("tuna-shortcut-row");
            let keys = keys_box();
            let tags = [(entry.scroll_mode, "Scroll mode"), (entry.mosaic, "Mosaic")];
            for (_, title) in tags.into_iter().filter(|(only, _)| *only) {
                let tag = gtk::Label::new(Some(title));
                tag.add_css_class("tuna-scroll-tag");
                tag.set_valign(gtk::Align::Center);
                keys.append(&tag);
            }
            for gesture in &entry.gestures {
                let chip = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                chip.add_css_class("tuna-gesture-chip");
                chip.set_valign(gtk::Align::Center);
                chip.append(&gtk::Image::from_icon_name("input-touchpad-symbolic"));
                chip.append(&gtk::Label::new(Some(gesture)));
                keys.append(&chip);
            }
            let chords = entry.accels.iter().filter_map(|a| chord_widget(a));
            for (i, chord) in chords.enumerate() {
                if i > 0 {
                    // "or" stays with its chord when the chords wrap.
                    let or = gtk::Label::new(Some("or"));
                    or.add_css_class("dimmed");
                    let alternative = gtk::Box::new(gtk::Orientation::Horizontal, KEYS_SPACING);
                    alternative.append(&or);
                    alternative.append(&chord);
                    keys.append(&alternative);
                } else {
                    keys.append(&chord);
                }
            }
            row.add_suffix(&keys);
            if let Some(header) = row.first_child().and_downcast::<gtk::Box>() {
                header.set_layout_manager(Some(row_layout(KEYS_SPACING)));
            }
            // AdwActionRow is described by its (empty) subtitle label, and
            // GTK prefers that relation over the description property.
            let widget = row.upcast_ref::<gtk::Widget>();
            widget.reset_relation(gtk::AccessibleRelation::DescribedBy);
            widget.update_property(&[
                gtk::accessible::Property::Label(&entry.title),
                gtk::accessible::Property::Description(&entry.spoken()),
            ]);
            list.append(&row);
            row_keys.push((row.clone(), keys));
            rows.push((row, entry.clone()));
        }
        *self.rows.borrow_mut() = rows;
        *self.row_keys.borrow_mut() = row_keys;
        self.highlight();
    }

    /// Light the rows that use the held or selected modifiers, dim the rest.
    fn highlight(&self) {
        let mut mods = self.held.get();
        for (bit, toggle) in &self.modifier_caps {
            if toggle.is_active() {
                mods |= bit;
            }
            if self.held.get() & bit != 0 {
                toggle.add_css_class("held");
            } else {
                toggle.remove_css_class("held");
            }
        }
        for (row, entry) in self.rows.borrow().iter() {
            let uses = entry.uses(mods);
            if uses {
                row.add_css_class("uses-held");
            } else {
                row.remove_css_class("uses-held");
            }
            if mods != 0 && !uses {
                row.add_css_class("held-dimmed");
            } else {
                row.remove_css_class("held-dimmed");
            }
        }
    }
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
    fn a_rows_keys_wrap_only_when_they_do_not_fit() {
        let widths = [100, 50, 80];
        // One line where all fit, exactly included.
        assert_eq!(wrap_lines(&widths, 6, 242).len(), 1);
        assert_eq!(wrap_lines(&widths, 6, 241), [0..2, 2..3]);
        assert_eq!(wrap_lines(&widths, 6, 100), [0..1, 1..2, 2..3]);
        // Too narrow for any: still one item a line, none dropped.
        assert_eq!(wrap_lines(&widths, 6, 10), [0..1, 1..2, 2..3]);
        assert_eq!(wrap_lines(&widths, 6, i32::MAX).len(), 1);
        assert!(wrap_lines(&[], 6, 100).is_empty());
    }

    #[test]
    fn a_rows_title_is_not_squeezed_by_its_keys() {
        let (title, keys) = ((20, 200), (190, 735));
        // Room for both: the title takes the rest.
        assert_eq!(split_row(title, keys, 1000), (265, 735));
        // Tight: the keys wrap, the title stays on one line.
        assert_eq!(split_row(title, keys, 700), (200, 500));
        // Tighter: they share the spare room above their minimums.
        assert_eq!(split_row(title, keys, 410), (120, 290));
        assert_eq!(split_row(title, keys, 210), (20, 190));
        // Keys that need little leave the title the rest.
        assert_eq!(split_row((20, 600), (50, 60), 400), (340, 60));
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
        let own = own_bindings(None);
        assert_eq!(own.len(), 1);
        assert_eq!(own[0].accelerator, "<Super>question");
        assert_eq!(own[0].action, Action::ShowKeyboardShortcuts);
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

#[cfg(test)]
mod gtk_layout_tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn pump_until(done: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            while gtk::glib::MainContext::default().iteration(false) {}
            if done() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    fn descendants(root: &gtk::Widget, out: &mut Vec<gtk::Widget>) {
        let mut child = root.first_child();
        while let Some(widget) = child {
            out.push(widget.clone());
            descendants(&widget, out);
            child = widget.next_sibling();
        }
    }

    /// The card's bounds, and each result row's title and chord bounds, on
    /// a `width`x`height` output at a text scale. X11 has no layer shell, so
    /// an undecorated window of the output's size stands in for the surface.
    /// Returns the height of the card's heading, which follows the text scale.
    fn check(
        ui: &ShortcutsOverlay,
        content: &gtk::Widget,
        (width, height): (i32, i32),
        scale: f64,
        failures: &mut Vec<String>,
    ) -> i32 {
        let context = format!("{width}x{height} text {scale}");
        gtk::Settings::default()
            .unwrap()
            .set_gtk_xft_dpi((96.0 * 1024.0 * scale) as i32);
        let card = content.first_child().unwrap();
        let output = gtk::Window::new();
        output.set_decorated(false);
        output.set_default_size(width, height);
        output.set_child(Some(content));
        output.present();
        for category in Category::ALL {
            ui.category.set(category);
            ui.render();
            // One turn for the new rows to be laid out.
            let settled = Instant::now() + Duration::from_millis(150);
            assert!(pump_until(|| Instant::now() > settled && card.width() > 0));
            // GTK clamps a window to its screen, which would check the card
            // at another size than the one named here.
            assert_eq!(
                (output.width(), output.height()),
                (width, height),
                "{context}: the X screen must be at least 1920x1080 (xvfb-run -s '-screen 0 1920x1080x24')"
            );
            let at = card.compute_bounds(&output).unwrap();
            eprintln!(
                "shortcuts layout {context} {category:?}: card {},{} {}x{} window {}x{}",
                at.x(),
                at.y(),
                at.width(),
                at.height(),
                output.width(),
                output.height()
            );
            if at.x() < 0.0
                || at.y() < 0.0
                || at.x() + at.width() > width as f32
                || at.y() + at.height() > height as f32
            {
                failures.push(format!(
                    "{context} {category:?}: the card leaves the output"
                ));
            }
            if width == 1920 {
                // The card's size from before it could shrink: 860x580, or
                // as wide as its widest row with the keys on one line.
                let rows = ui.row_keys.borrow();
                let spare = rows
                    .iter()
                    .map(|(row, keys)| {
                        let (min, nat, _, _) = keys.measure(gtk::Orientation::Horizontal, -1);
                        let unwrapped = row.measure(gtk::Orientation::Horizontal, -1).0 - min + nat;
                        // The list's content width, as `measure` counts the
                        // row's CSS margins and `width` does not.
                        row.parent().unwrap().width() - unwrapped
                    })
                    .min();
                // An empty category (Custom without shortcuts) needs 860.
                let full_width = if at.width() == 860.0 {
                    spare.is_none_or(|spare| spare >= 0)
                } else {
                    spare == Some(0)
                };
                if at.height() != 580.0 || !full_width {
                    failures.push(format!(
                        "{context} {category:?}: the card is {}x{}, its rows {spare:?} px wider than their unwrapped keys need",
                        at.width(),
                        at.height()
                    ));
                }
            }
            for (row, keys) in ui.row_keys.borrow().iter() {
                let header = keys.parent().and_then(|s| s.parent()).unwrap();
                let natural = header.measure(gtk::Orientation::Horizontal, -1).1;
                let one_line = keys.measure(gtk::Orientation::Horizontal, -1).1;
                if row.width() >= natural && keys.width() < one_line {
                    failures.push(format!(
                        "{context}: the keys of {:?} wrap although they fit",
                        row.title()
                    ));
                }
            }
            for (layout, tour) in &ui.take_tour {
                let button = tour.compute_bounds(&card).unwrap();
                if !tour.is_mapped() || button.y() + button.height() > at.height() {
                    failures.push(format!(
                        "{context} {category:?}: {layout:?}'s tour button is cut off at {button:?}"
                    ));
                }
            }
            let mut widgets = Vec::new();
            descendants(&card, &mut widgets);
            for widget in widgets.iter().filter(|w| w.is_mapped()) {
                let is_control = widget.is::<gtk::Button>() || widget.has_css_class("tuna-keycap");
                if !is_control {
                    continue;
                }
                let bounds = widget.compute_bounds(&card).unwrap();
                if bounds.x() < 0.0 || bounds.x() + bounds.width() > at.width() {
                    failures.push(format!(
                        "{context} {category:?}: a control is cut off at {bounds:?}"
                    ));
                }
            }
            for (row, entry) in ui.rows.borrow().iter() {
                let mut parts = Vec::new();
                descendants(row.upcast_ref(), &mut parts);
                let title = parts
                    .iter()
                    .filter_map(|w| w.downcast_ref::<gtk::Label>())
                    .find(|l| l.has_css_class("title"))
                    .expect("a row title");
                for cap in parts.iter().filter(|w| w.has_css_class("tuna-keycap")) {
                    let bounds = cap.compute_bounds(row).unwrap();
                    if bounds.y() < 0.0 || bounds.y() + bounds.height() > row.height() as f32 {
                        failures.push(format!(
                            "{context}: a key of {:?} leaves its row",
                            entry.title
                        ));
                    }
                }
                let lines = title.layout().line_count();
                if lines > 3 {
                    failures.push(format!(
                        "{context}: {:?} is squeezed into {lines} lines",
                        entry.title
                    ));
                }
            }
        }
        let heading = card.first_child().and_then(|h| h.first_child()).unwrap();
        let text_height = heading.measure(gtk::Orientation::Vertical, -1).1;
        output.set_child(None::<&gtk::Widget>);
        output.destroy();
        text_height
    }

    /// The card stays on screen on small outputs and with Large Text, its
    /// accelerators wrap before they squeeze a label (#2245), and a large
    /// output keeps its layout. The gtk-shell job runs this under a private
    /// 1920x1080 Xvfb with `TUNA_REQUIRE_SHORTCUTS_LAYOUT=1` and requires its
    /// pass marker; anywhere else it skips.
    #[test]
    fn actual_gtk_card_fits_small_outputs_and_large_text() {
        if std::env::var("TUNA_REQUIRE_SHORTCUTS_LAYOUT").as_deref() != Ok("1") {
            eprintln!("skipping actual_gtk_card_fits_small_outputs_and_large_text: needs TUNA_REQUIRE_SHORTCUTS_LAYOUT=1");
            return;
        }
        assert!(std::env::var_os("WAYLAND_DISPLAY").is_none());
        adw::init().expect("actual GTK display required");
        let app = gtk::Application::builder()
            .application_id("org.tuna.ShortcutsLayoutProof")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let ui = ShortcutsOverlay::new(&app);
        let started = Rc::new(Cell::new(None));
        ui.set_tour({
            let (started, ui) = (started.clone(), Rc::downgrade(&ui));
            // The overlay is gone by the time the tour starts.
            move |layout| {
                let closed = ui.upgrade().is_some_and(|ui| !ui.is_open());
                started.set(closed.then_some(layout));
            }
        });
        ui.reload();
        let content = ui.window.child().unwrap();
        ui.window.set_child(None::<&gtk::Widget>);
        let mut failures = Vec::new();
        check(&ui, &content, (1920, 1080), 1.0, &mut failures);
        check(&ui, &content, (1280, 800), 1.0, &mut failures);
        let default_text = check(&ui, &content, (1024, 768), 1.0, &mut failures);
        for size in [(1280, 800), (1024, 768)] {
            let large_text = check(&ui, &content, size, 1.5, &mut failures);
            assert!(
                large_text > default_text,
                "text scale 1.5 did not apply: heading {default_text} then {large_text} px"
            );
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
        ui.window.set_child(Some(&content));
        // Shift+Tab from the search entry goes to Scrolling's button, then
        // Mosaic's and the whole tour's: the proofs' keyboard route.
        ui.open();
        assert!(pump_until(|| ui.take_tour[0].1.is_mapped()));
        for (_, tour) in ui.take_tour.iter().rev() {
            ui.window.child_focus(gtk::DirectionType::TabBackward);
            let focused = gtk::prelude::GtkWindowExt::focus(&ui.window);
            assert_eq!(focused.as_ref(), Some(tour.upcast_ref()));
        }
        ui.close();
        for (layout, tour) in &ui.take_tour {
            ui.open();
            assert!(pump_until(|| tour.is_mapped()));
            started.set(None);
            tour.emit_clicked();
            assert!(
                pump_until(|| started.get() == Some(*layout)),
                "{layout:?}'s tour did not start"
            );
        }
        println!(
            "SHORTCUTS-LAYOUT pass the shortcuts card, its controls and chords fit 1024x768 and 1280x800 at text scale 1.5 without squeezing a label, and at 1920x1080 the card keeps its full width"
        );
    }
}
