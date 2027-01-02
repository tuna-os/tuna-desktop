//! The keys the shell answers, which the compositor passes on. Which keys those are is the GTK
//! shell's [`keybindings`]; here is what each does.

use gio::prelude::*;
use tuna_read_aloud::command::Command;
use tuna_shell_control::features::shell_action::ShellAction;
use tuna_shell_control::{MAX_SWITCHER_KEYS, WindowAction, dynamic_workspace_count};
use tuna_shell_host::control::{ControlClient, ControlError};

use crate::clipboard;
use crate::core::has;
use crate::keybindings::{self, Action, Binding, Target};
use crate::light::BrightnessStep;
use crate::session::{Cmd, OpenMenu};
use crate::shell_dbus::parse_accelerator;

/// What a key does.
#[derive(Clone, Debug, PartialEq)]
pub enum Does {
    Send(Cmd),
    AppGrid,
    /// From the windows to the overview and on to the app grid, or back.
    Shift(bool),
    /// The list of all the keys.
    ShowAll,
    Run,
    Menu(OpenMenu),
    /// Lets the user choose the part of the shell that gets the keyboard.
    Parts {
        backward: bool,
        mods: u32,
    },
    /// Gives it to the notification that is on screen.
    Banner,
    /// To the focused window.
    Window(WindowAction),
    CloseWindow,
    Workspace(Target),
    MoveToWorkspace(Target),
    /// Focuses an app of the dash, or opens it a new window.
    App(usize, bool),
    /// Of the focused app.
    NewWindow,
    /// By this much of the usual step, or of a percent when precise. `None` mutes.
    /// The second says to make no sound.
    Volume(Option<Change>, bool),
    /// Of all monitors, or (true) the one with the pointer.
    Brightness(BrightnessStep, bool),
    /// Super+P, with these modifiers held.
    SwitchMonitor {
        mods: u32,
    },
    MuteMicrophone,
    /// Turns a setting of the accessibility schema on or off.
    Accessibility(&'static str),
    /// The magnifier one step closer, or back.
    Zoom(bool),
    RotateMonitor,
    PowerOffMonitors,
    ScreenshotWindow,
    /// To the next input source, or the one before, with these modifiers held.
    InputSource {
        backward: bool,
        mods: u32,
    },
    /// The coding agent the user chose.
    Agent,
    ReadAloud(tuna_read_aloud::command::Command),
    Dictate,
    /// GNOME takes the key and does nothing with it.
    Nothing,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Change {
    pub up: bool,
    pub precise: bool,
}

fn does(action: Action) -> Does {
    use WindowAction as W;
    let source = |backward| Does::InputSource { backward, mods: 0 };
    let volume = |up, precise, quiet| Does::Volume(Some(Change { up, precise }), quiet);
    use BrightnessStep as Step;
    match action {
        Action::ToggleOverview => Does::Send(Cmd::ToggleOverview),
        Action::LockScreen => Does::Send(Cmd::Lock),
        Action::RunDialog => Does::Run,
        Action::ToggleApplicationView => Does::AppGrid,
        Action::ShiftOverviewUp => Does::Shift(true),
        Action::ShiftOverviewDown => Does::Shift(false),
        Action::ShowKeyboardShortcuts => Does::ShowAll,
        Action::ToggleMessageTray => Does::Menu(OpenMenu::Date),
        Action::ToggleClipboardHistory => Does::Menu(OpenMenu::Clipboard),
        Action::ToggleQuickSettings => Does::Menu(OpenMenu::System),
        Action::FocusPanel { backward } => Does::Parts { backward, mods: 0 },
        Action::FocusActiveNotification => Does::Banner,
        Action::SwitchToApplication(n) => Does::App(usize::from(n), false),
        Action::NewWindowOfFocusedApp => Does::NewWindow,
        Action::OpenNewWindow(n) => Does::App(usize::from(n), true),
        Action::Screenshot => Does::Send(Cmd::Screenshot(None)),
        Action::ShowScreenshotUi => Does::Send(Cmd::OpenScreenshot),
        Action::ShowScreenRecordingUi => Does::Send(Cmd::OpenRecording),
        Action::ScreenshotWindow => Does::ScreenshotWindow,
        Action::VolumeUp { precise } => volume(true, precise, false),
        Action::VolumeDown { precise } => volume(false, precise, false),
        Action::VolumeUpQuiet => volume(true, false, true),
        Action::VolumeDownQuiet => volume(false, false, true),
        Action::VolumeMute => Does::Volume(None, false),
        Action::VolumeMuteQuiet => Does::Volume(None, true),
        Action::MicrophoneMute => Does::MuteMicrophone,
        Action::BrightnessUp => Does::Brightness(Step::Up, false),
        Action::BrightnessUpMonitor => Does::Brightness(Step::Up, true),
        Action::BrightnessDown => Does::Brightness(Step::Down, false),
        Action::BrightnessDownMonitor => Does::Brightness(Step::Down, true),
        Action::BrightnessCycle => Does::Brightness(Step::Cycle, false),
        Action::BrightnessCycleMonitor => Does::Brightness(Step::Cycle, true),
        Action::SwitchMonitor => Does::SwitchMonitor { mods: 0 },
        Action::ToggleMagnifier => Does::Accessibility("screen-magnifier-enabled"),
        Action::MagnifierZoom { zoom_in } => Does::Zoom(zoom_in),
        Action::ToggleScreenReader => Does::Accessibility("screen-reader-enabled"),
        Action::WindowMenu => Does::Window(W::ShowMenu),
        Action::ToggleMaximized => Does::Window(W::ToggleMaximize),
        Action::Unmaximize => Does::Window(W::Unmaximize),
        Action::Maximize => Does::Window(W::Maximize),
        Action::Minimize => Does::Window(W::Minimize),
        Action::ToggleAbove => Does::Window(W::ToggleAbove),
        Action::ToggleSticky => Does::Window(W::ToggleSticky),
        Action::TileLeft => Does::Window(W::ToggleTiledLeft),
        Action::TileRight => Does::Window(W::ToggleTiledRight),
        Action::BeginMove => Does::Window(W::Move),
        Action::BeginResize => Does::Window(W::Resize),
        Action::Window(what) => Does::Window(what),
        Action::Close => Does::CloseWindow,
        Action::Workspace(target) => Does::Workspace(target),
        Action::MoveToWorkspace(target) => Does::MoveToWorkspace(target),
        Action::RotateMonitor => Does::RotateMonitor,
        Action::PowerOffMonitors => Does::PowerOffMonitors,
        Action::NextInputSource => source(false),
        Action::PreviousInputSource => source(true),
        Action::FloatingLayer(toggle) => Does::Send(Cmd::FloatingLayer(toggle)),
        Action::OpenAgent => Does::Agent,
        Action::SpeakSelection => Does::ReadAloud(Command::SpeakSelection),
        Action::ReadWindow => Does::ReadAloud(Command::ReadWindow),
        Action::Dictate => Does::Dictate,
        // `resolve_layout_actions` leaves no InColumn action.
        Action::Swallow | Action::WorkspaceInColumn(_) | Action::MoveToWorkspaceInColumn(_) => {
            Does::Nothing
        }
    }
}

/// What the shell does when the compositor runs a shell key by name
/// (`org.tuna.Shell.Strip1.RunAction`).
pub fn does_shell_action(action: ShellAction) -> Does {
    match action {
        ShellAction::ShowKeyboardShortcuts => Does::ShowAll,
        ShellAction::SpeakSelection => Does::ReadAloud(Command::SpeakSelection),
        ShellAction::ReadWindow => Does::ReadAloud(Command::ReadWindow),
        ShellAction::Dictate => Does::Dictate,
        ShellAction::OpenAgent => Does::Agent,
        ShellAction::ToggleClipboardHistory => Does::Menu(OpenMenu::Clipboard),
    }
}

/// The keys to ask the compositor for, and what each does. Those of GNOME's settings daemon are
/// left to it while it runs. `opens` keeps the scrolling layout's key for a new window in others.
pub fn keys(daemon: bool, own: &[Binding], opens: bool) -> (Vec<(String, u32, u32)>, Vec<Does>) {
    let mut all = keybindings::bindings(
        keybindings::settings().as_ref(),
        keybindings::wm_settings().as_ref(),
        keybindings::mutter_settings().as_ref(),
        keybindings::media_settings().as_ref(),
        daemon,
        &clipboard::accelerators(clipboard::settings().as_ref()),
    );
    all.extend_from_slice(own);
    let scrolling = layout().is_some_and(|s| s.string(LAYOUT) == "scrolling");
    keybindings::add_scroll_bindings(&mut all, scrolling || opens);
    keybindings::resolve_layout_actions(&mut all, scrolling);
    all.into_iter()
        .filter_map(|b| {
            let mut does = does(b.action);
            if let Does::InputSource { mods, .. }
            | Does::Parts { mods, .. }
            | Does::SwitchMonitor { mods } = &mut does
            {
                *mods = parse_accelerator(&b.accelerator)?.1;
            }
            Some(((b.accelerator, b.modes, b.flags), does))
        })
        .unzip()
}

const LAYOUT: &str = "layout-mode";

/// The settings that say how windows are laid out, on which some keys depend.
pub fn layout() -> Option<gio::Settings> {
    tuna_shell_control::gsettings::settings("org.tuna.shell.wm").filter(|s| has(s, LAYOUT))
}

/// Tells the compositor which keys go through the windows, which it answers itself.
pub fn set_switcher_keys(control: &mut ControlClient) -> Result<(), ControlError> {
    let keys = keybindings::switcher_keys(keybindings::wm_settings().as_ref());
    let keys = keys
        .iter()
        .filter_map(|(key, kind)| keybindings::parse_switcher_key(key, *kind))
        .take(MAX_SWITCHER_KEYS);
    control.set_switcher_keys(keys.collect()).map(drop)
}

/// Goes to a workspace, with the focused window or without. Says which one it is now, and of how
/// many, for the popup.
pub fn go(
    control: &mut ControlClient,
    target: Target,
    with_window: bool,
) -> Result<Option<(u32, u32)>, ControlError> {
    let model = control.model();
    let windows = model.windows();
    let occupied: Vec<u32> = windows
        .iter()
        .filter(|w| !w.on_all_workspaces)
        .map(|w| w.workspace)
        .collect();
    let (active, all) = (model.active_workspace(), model.workspaces().to_vec());
    let fixed = model.fixed_workspace_count();
    let to = target.destination(active, &all, &occupied, fixed);
    let focused = windows.iter().find(|w| w.active).map(|w| w.id);
    if with_window {
        let Some(window) = focused else {
            return Ok(None);
        };
        if keybindings::prepends_on_move(target, active, &all, fixed) {
            // The compositor makes the workspace, and follows the window there.
            control.window_action(window, WindowAction::MoveToWorkspaceLeft)?;
            let last = occupied.iter().max().map(|w| w + 1);
            return Ok(Some((0, fixed.unwrap_or(dynamic_workspace_count(last, 0)))));
        }
        if to != active {
            control.window_action(window, WindowAction::MoveToWorkspace { workspace: to })?;
        }
    } else if let Some(direction) = keybindings::edge_direction(target, active, to) {
        control.workspace_edge(direction)?;
    }
    if to != active {
        control.focus_workspace(to)?;
    }
    let last = occupied
        .iter()
        .copied()
        .chain(with_window.then_some(to))
        .max();
    Ok(Some((
        to,
        fixed.unwrap_or(dynamic_workspace_count(last, to)),
    )))
}

/// Flips a switch of GNOME's accessibility settings.
pub fn flip(key: &str) {
    let schema = "org.gnome.desktop.a11y.applications";
    if let Some(s) = tuna_shell_control::gsettings::settings(schema).filter(|s| has(s, key)) {
        let _ = s.set_boolean(key, !s.boolean(key));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without any settings installed, GNOME's defaults.
    fn key(accelerator: &str) -> Option<Does> {
        let all = keybindings::bindings(None, None, None, None, false, &[]);
        let found = all.iter().find(|b| b.accelerator == accelerator);
        Some(does(found.expect("GNOME has this key").action))
    }

    #[test]
    fn gnomes_keys_do_what_they_say() {
        assert_eq!(key("<Alt>F2"), Some(Does::Run));
        assert_eq!(key("<Super>s"), Some(Does::Menu(OpenMenu::System)));
        let parts = |backward| Some(Does::Parts { backward, mods: 0 });
        assert_eq!(key("<Control><Alt>Tab"), parts(false));
        assert_eq!(key("<Shift><Control><Alt>Tab"), parts(true));
        assert_eq!(key("<Super>n"), Some(Does::Banner));
        assert_eq!(key("<Super>l"), Some(Does::Send(Cmd::Lock)));
        assert_eq!(key("<Alt>F4"), Some(Does::CloseWindow));
        assert_eq!(key("<Super>1"), Some(Does::App(1, false)));
        assert_eq!(
            key("<Alt>space"),
            Some(Does::Window(WindowAction::ShowMenu))
        );
        let louder = Change {
            up: true,
            precise: false,
        };
        assert_eq!(
            key("XF86AudioRaiseVolume"),
            Some(Does::Volume(Some(louder), false))
        );
    }

    #[test]
    fn the_magnifier_has_its_keys() {
        let switch = Does::Accessibility("screen-magnifier-enabled");
        assert_eq!(does(Action::ToggleMagnifier), switch);
        for zoom_in in [true, false] {
            let zoom = does(Action::MagnifierZoom { zoom_in });
            assert_eq!(zoom, Does::Zoom(zoom_in));
        }
    }

    /// Nobody has a key for it before they choose one.
    #[test]
    fn a_key_opens_the_coding_agent() {
        let agent = |own: &[Binding]| {
            let (keys, does) = keys(true, own, false);
            let at = does.iter().position(|d| *d == Does::Agent);
            at.map(|i| keys[i].0.clone())
        };
        assert_eq!(agent(&[]), None);
        let own = Binding {
            accelerator: "<Super>c".into(),
            action: Action::OpenAgent,
            modes: 1,
            flags: 0,
        };
        assert_eq!(agent(&[own]).as_deref(), Some("<Super>c"));
    }

    #[test]
    fn a_shell_action_named_over_d_bus_does_what_its_key_does() {
        for (action, does) in [
            (ShellAction::ShowKeyboardShortcuts, Does::ShowAll),
            (
                ShellAction::SpeakSelection,
                Does::ReadAloud(Command::SpeakSelection),
            ),
            (
                ShellAction::ReadWindow,
                Does::ReadAloud(Command::ReadWindow),
            ),
            (ShellAction::Dictate, Does::Dictate),
            (ShellAction::OpenAgent, Does::Agent),
            (
                ShellAction::ToggleClipboardHistory,
                Does::Menu(OpenMenu::Clipboard),
            ),
        ] {
            assert_eq!(does_shell_action(action), does, "{action:?}");
        }
    }

    #[test]
    fn the_default_chords_read_aloud() {
        let own = crate::shortcuts_overlay::own_bindings(None);
        let (keys, does) = keys(true, &own, false);
        let chord = |command| {
            let at = does.iter().position(|d| *d == Does::ReadAloud(command));
            at.map(|i| keys[i].0.clone())
        };
        assert_eq!(
            chord(Command::SpeakSelection).as_deref(),
            Some("<Super><Alt>v")
        );
        assert_eq!(chord(Command::ReadWindow).as_deref(), Some("<Super><Alt>w"));
    }

    #[test]
    fn dictation_takes_f9_and_the_dictate_key_only_while_on() {
        let keys_for = |on| {
            let own = crate::shortcuts_overlay::dictation_bindings(None, on);
            let (keys, does) = keys(true, &own, false);
            keys.into_iter()
                .zip(does)
                .filter(|(_, d)| *d == Does::Dictate)
                .map(|(k, _)| k.0)
                .collect::<Vec<_>>()
        };
        assert!(keys_for(false).is_empty());
        assert_eq!(keys_for(true), ["F9", "XF86Dictate"]);
    }

    /// Without any settings the layout is not the scrolling one.
    #[test]
    fn mosaics_tour_has_the_key_for_a_new_window() {
        let opens = |tour| keys(true, &[], tour).1.contains(&Does::NewWindow);
        assert!(!opens(false));
        assert!(opens(true));
    }

    /// The daemon's own keys show their level once: by the daemon.
    #[test]
    fn the_settings_daemon_keeps_its_keys() {
        let volume = |daemon| {
            let (keys, does) = keys(daemon, &[], false);
            assert_eq!(keys.len(), does.len());
            does.iter().any(|d| matches!(d, Does::Volume(..)))
        };
        assert!(volume(false));
        assert!(!volume(true));
    }
}
