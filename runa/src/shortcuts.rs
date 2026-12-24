//! The keys the shell answers, which the compositor passes on. Which keys those are is the GTK
//! shell's [`keybindings`]; here is what each does.

use tuna_shell_control::{
    Accelerator, AcceleratorGrab, MAX_SWITCHER_KEYS, WindowAction, dynamic_workspace_count,
};
use tuna_shell_host::control::{ControlClient, ControlError};

use crate::core::has;
use crate::keybindings::{self, Action, Target};
use crate::session::{Cmd, OpenMenu};
use crate::shell_dbus::parse_accelerator;

/// What a key does.
#[derive(Clone, Debug, PartialEq)]
pub enum Does {
    Send(Cmd),
    AppGrid,
    Run,
    Menu(OpenMenu),
    /// Gives the keyboard to the top bar.
    Bar,
    /// Gives it to the notification that is on screen.
    Banner,
    /// To the focused window.
    Window(WindowAction),
    CloseWindow,
    Workspace(Target),
    MoveToWorkspace(Target),
    /// Focuses an app of the dash, or opens it a new window.
    App(usize, bool),
    /// By this much of the usual step, or of a percent when precise. `None` mutes.
    Volume(Option<Change>),
    Brightness(f64),
    MuteMicrophone,
    /// Turns a setting of the accessibility schema on or off.
    Accessibility(&'static str),
    RotateMonitor,
    PowerOffMonitors,
    ScreenshotWindow,
    /// GNOME takes the key and does nothing with it.
    Nothing,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Change {
    pub up: bool,
    pub precise: bool,
}

/// `None` for what this shell can't do, whose keys go to the focused app.
fn does(action: Action) -> Option<Does> {
    use WindowAction as W;
    let volume = |up, precise| Does::Volume(Some(Change { up, precise }));
    Some(match action {
        Action::ToggleOverview => Does::Send(Cmd::ToggleOverview),
        Action::LockScreen => Does::Send(Cmd::Lock),
        Action::RunDialog => Does::Run,
        Action::ToggleApplicationView => Does::AppGrid,
        Action::ToggleMessageTray => Does::Menu(OpenMenu::Date),
        Action::ToggleQuickSettings => Does::Menu(OpenMenu::System),
        // GNOME lets the user pick a part of the shell first. The top bar is its first choice.
        Action::FocusPanel { .. } => Does::Bar,
        Action::FocusActiveNotification => Does::Banner,
        Action::SwitchToApplication(n) => Does::App(usize::from(n), false),
        Action::OpenNewWindow(n) => Does::App(usize::from(n), true),
        // There is no screenshot UI yet: this takes the whole screen.
        Action::Screenshot | Action::ShowScreenshotUi => Does::Send(Cmd::Screenshot(None)),
        Action::ScreenshotWindow => Does::ScreenshotWindow,
        Action::VolumeUp { precise } => volume(true, precise),
        Action::VolumeDown { precise } => volume(false, precise),
        Action::VolumeUpQuiet => volume(true, false),
        Action::VolumeDownQuiet => volume(false, false),
        Action::VolumeMute | Action::VolumeMuteQuiet => Does::Volume(None),
        Action::MicrophoneMute => Does::MuteMicrophone,
        Action::BrightnessUp | Action::BrightnessUpMonitor => Does::Brightness(5.0),
        Action::BrightnessDown | Action::BrightnessDownMonitor => Does::Brightness(-5.0),
        Action::ToggleMagnifier => Does::Accessibility("screen-magnifier-enabled"),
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
        Action::Swallow => Does::Nothing,
        _ => return None,
    })
}

/// The keys there are, by the number the compositor calls them, from 1.
#[derive(Default)]
pub struct Shortcuts(Vec<Does>);

impl Shortcuts {
    /// Asks the compositor for all of them, in place of the ones before.
    pub fn grab(control: &mut ControlClient) -> Result<Self, ControlError> {
        let wm = keybindings::wm_settings();
        let switcher = keybindings::switcher_keys(wm.as_ref());
        let switcher = switcher
            .iter()
            .filter_map(|(key, kind)| keybindings::parse_switcher_key(key, *kind))
            .take(MAX_SWITCHER_KEYS);
        control.set_switcher_keys(switcher.collect())?;

        let mut all = keybindings::bindings(
            keybindings::settings().as_ref(),
            wm.as_ref(),
            keybindings::mutter_settings().as_ref(),
            keybindings::media_settings().as_ref(),
            false,
            &[],
        );
        keybindings::resolve_layout_actions(&mut all, false);
        let mut keys = Self::default();
        let mut grabs = Vec::new();
        for binding in all {
            let Some(does) = does(binding.action) else {
                continue;
            };
            let Some((keysym, mods)) = parse_accelerator(&binding.accelerator) else {
                eprintln!("runa-tuna: not a key: {}", binding.accelerator);
                continue;
            };
            keys.0.push(does);
            grabs.push(AcceleratorGrab {
                accelerator: Accelerator {
                    action: keys.0.len() as u32,
                    keysym,
                    mods,
                    modes: binding.modes,
                },
                flags: binding.flags,
            });
        }
        control.set_accelerator_grabs(grabs)?;
        Ok(keys)
    }

    pub fn get(&self, action: u32) -> Option<&Does> {
        self.0.get((action as usize).checked_sub(1)?)
    }
}

/// The settings the keys are in, to watch.
pub fn schemas() -> impl Iterator<Item = gio::Settings> {
    [
        keybindings::settings(),
        keybindings::wm_settings(),
        keybindings::mutter_settings(),
        keybindings::media_settings(),
    ]
    .into_iter()
    .flatten()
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
    use gio::prelude::*;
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
        does(found.expect("GNOME has this key").action)
    }

    #[test]
    fn gnomes_keys_do_what_they_say() {
        assert_eq!(key("<Alt>F2"), Some(Does::Run));
        assert_eq!(key("<Super>s"), Some(Does::Menu(OpenMenu::System)));
        assert_eq!(key("<Control><Alt>Tab"), Some(Does::Bar));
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
            Some(Does::Volume(Some(louder)))
        );
    }

    #[test]
    fn keys_for_what_is_missing_stay_with_the_app() {
        assert_eq!(does(Action::ShowScreenRecordingUi), None);
        assert_eq!(does(Action::SwitchMonitor), None);
    }

    #[test]
    fn numbers_start_at_one() {
        let keys = Shortcuts(vec![Does::Run, Does::AppGrid]);
        assert_eq!(keys.get(0), None);
        assert_eq!(keys.get(1), Some(&Does::Run));
        assert_eq!(keys.get(2), Some(&Does::AppGrid));
        assert_eq!(keys.get(3), None);
    }
}
