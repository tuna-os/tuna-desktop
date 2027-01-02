//! Scroll mode's key bindings (`org.tuna.shell.strip.keybindings`,
//! #2002): which strip action a key press makes.
//!
//! The bindings live here, owned by [`super::WindowManager`], which reads
//! the press's keysyms off the live keymap and carries the action out.

use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

use smithay::input::keyboard::xkb;
use tuna_shell_control::{Direction, MOD_ALT, MOD_CTRL, MOD_LOGO, MOD_SHIFT};

use super::accelerators::accelerator_matches;
use crate::tablet_actions::{
    parse_accelerator, CONTROL_MASK, KEY_ABOVE_TAB, MOD1_MASK, MOD4_MASK, SHIFT_MASK, SUPER_MASK,
};

/// What a strip binding does. `i32` steps are -1 (left, up, smaller,
/// backward) or 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StripAction {
    FocusColumn(i32),
    FocusColumnEnd(i32),
    FocusWindow(i32),
    MoveColumn(i32),
    MoveColumnEnd(i32),
    MoveColumnToMonitor(Direction),
    /// Only with another output on that axis; without one the chord keeps
    /// the action bound to it next ([`StripKeys::action_below`]).
    FocusMonitor(Direction),
    MoveColumnToWorkspace(i32),
    MoveColumnToPreviousWorkspace,
    /// The workspace at this index, from 0; past the end, the last one.
    MoveColumnToNthWorkspace(usize),
    /// A new workspace right above or below the active one.
    MoveColumnToNewWorkspace(i32),
    FocusPreviousWorkspace,
    MoveWorkspace(i32),
    MoveWindow(i32),
    Drift(i32),
    ConsumeOrExpel(i32),
    ConsumeIntoColumn,
    ExpelFromColumn,
    ExpelFocused,
    ResizeColumn(i32),
    ResizeWindow(i32),
    CycleColumnWidth(i32),
    CycleWindowHeight(i32),
    ResetWindowHeight,
    ToggleFullWidth,
    ExpandColumn,
    ToggleFullscreen,
    ToggleWindowedFullscreen,
    ToggleFloating,
    SwitchLayer,
    CenterColumn,
    CenterVisibleColumns,
    SwitchFocusMode,
    SwitchOpenPosition,
    ToggleTabbed,
    ToggleTopBar,
    TakeWindow,
    TakeAnotherWindow,
    CloseWindow,
    FocusWindowOrWorkspace(i32),
    SwapWindow(i32),
    /// As `FocusColumn` and `FocusWindow`, wrapping at either end.
    FocusColumnLoop(i32),
    FocusWindowLoop(i32),
    /// The column at this index, from 0 at the left.
    FocusNthColumn(usize),
}

impl StripAction {
    /// Whether the action, on a chord of Super alone, only moves the
    /// selection until Super's release.
    pub(super) fn navigates(self) -> bool {
        matches!(
            self,
            Self::FocusColumn(_)
                | Self::FocusColumnEnd(_)
                | Self::FocusWindow(_)
                | Self::FocusWindowOrWorkspace(_)
                | Self::FocusColumnLoop(_)
                | Self::FocusWindowLoop(_)
                | Self::FocusNthColumn(_)
        )
    }
}

/// Every key of `org.tuna.shell.strip.keybindings`, with the schema's
/// default for a session without it.
const KEYS: [(&str, StripAction, &[&str]); 86] = {
    use StripAction as A;
    [
        (
            "focus-column-left",
            A::FocusColumn(-1),
            &["<Super>Left", "<Super>comma"],
        ),
        (
            "focus-column-right",
            A::FocusColumn(1),
            &["<Super>Right", "<Super>period"],
        ),
        (
            "focus-column-first",
            A::FocusColumnEnd(-1),
            &["<Super>Home"],
        ),
        ("focus-column-last", A::FocusColumnEnd(1), &["<Super>End"]),
        (
            "focus-window-up",
            A::FocusWindow(-1),
            &["<Super>Up", "<Super><Alt>Up", "<Super><Control><Alt>Up"],
        ),
        (
            "focus-window-down",
            A::FocusWindow(1),
            &[
                "<Super>Down",
                "<Super><Alt>Down",
                "<Super><Control><Alt>Down",
            ],
        ),
        // Before the move actions, whose chords these share.
        (
            "focus-monitor-left",
            A::FocusMonitor(Direction::Left),
            &["<Super><Shift>Left"],
        ),
        (
            "focus-monitor-right",
            A::FocusMonitor(Direction::Right),
            &["<Super><Shift>Right"],
        ),
        (
            "focus-monitor-up",
            A::FocusMonitor(Direction::Up),
            &["<Super><Shift>Up"],
        ),
        (
            "focus-monitor-down",
            A::FocusMonitor(Direction::Down),
            &["<Super><Shift>Down"],
        ),
        (
            "move-column-left",
            A::MoveColumn(-1),
            &[
                "<Super><Shift>Left",
                "<Super><Control>Left",
                "<Super><Shift>comma",
                "<Super><Control>comma",
                "<Super><Control><Shift>comma",
            ],
        ),
        (
            "move-column-right",
            A::MoveColumn(1),
            &[
                "<Super><Shift>Right",
                "<Super><Control>Right",
                "<Super><Shift>period",
                "<Super><Control>period",
                "<Super><Control><Shift>period",
            ],
        ),
        (
            "move-column-to-first",
            A::MoveColumnEnd(-1),
            &["<Super><Control>Home"],
        ),
        (
            "move-column-to-last",
            A::MoveColumnEnd(1),
            &["<Super><Control>End"],
        ),
        (
            "move-column-to-monitor-left",
            A::MoveColumnToMonitor(Direction::Left),
            &["<Super><Control><Shift>Left"],
        ),
        (
            "move-column-to-monitor-right",
            A::MoveColumnToMonitor(Direction::Right),
            &["<Super><Control><Shift>Right"],
        ),
        (
            "move-column-to-monitor-up",
            A::MoveColumnToMonitor(Direction::Up),
            &["<Super><Control><Shift>Up"],
        ),
        (
            "move-column-to-monitor-down",
            A::MoveColumnToMonitor(Direction::Down),
            &["<Super><Control><Shift>Down"],
        ),
        (
            "move-column-to-workspace-up",
            A::MoveColumnToWorkspace(-1),
            &["<Super><Control>Page_Up"],
        ),
        (
            "move-column-to-workspace-down",
            A::MoveColumnToWorkspace(1),
            &["<Super><Control>Page_Down"],
        ),
        (
            "move-workspace-up",
            A::MoveWorkspace(-1),
            &["<Super><Shift>Page_Up"],
        ),
        (
            "move-workspace-down",
            A::MoveWorkspace(1),
            &["<Super><Shift>Page_Down"],
        ),
        (
            "move-window-up",
            A::MoveWindow(-1),
            &[
                "<Super><Shift>Up",
                "<Super><Control>Up",
                "<Super><Shift><Alt>Up",
                "<Super><Control><Shift><Alt>Up",
            ],
        ),
        (
            "move-window-down",
            A::MoveWindow(1),
            &[
                "<Super><Shift>Down",
                "<Super><Control>Down",
                "<Super><Shift><Alt>Down",
                "<Super><Control><Shift><Alt>Down",
            ],
        ),
        ("drift-left", A::Drift(-1), &["<Super>bracketleft"]),
        ("drift-right", A::Drift(1), &["<Super>bracketright"]),
        (
            "consume-or-expel-window-left",
            A::ConsumeOrExpel(-1),
            &["<Super><Shift>bracketleft"],
        ),
        (
            "consume-or-expel-window-right",
            A::ConsumeOrExpel(1),
            &["<Super><Shift>bracketright"],
        ),
        (
            "consume-window-into-column",
            A::ConsumeIntoColumn,
            &["<Super>i"],
        ),
        (
            "expel-window-from-column",
            A::ExpelFromColumn,
            &["<Super>o"],
        ),
        (
            "expel-focused-window",
            A::ExpelFocused,
            &["<Super><Shift>o"],
        ),
        (
            "decrease-column-width",
            A::ResizeColumn(-1),
            &["<Super>minus"],
        ),
        (
            "increase-column-width",
            A::ResizeColumn(1),
            &["<Super>equal"],
        ),
        (
            "decrease-window-height",
            A::ResizeWindow(-1),
            &["<Super><Shift>minus"],
        ),
        (
            "increase-window-height",
            A::ResizeWindow(1),
            &["<Super><Shift>equal"],
        ),
        ("cycle-column-width", A::CycleColumnWidth(1), &["<Super>r"]),
        (
            "cycle-column-width-backward",
            A::CycleColumnWidth(-1),
            &["<Super><Alt>r"],
        ),
        (
            "cycle-window-height",
            A::CycleWindowHeight(1),
            &["<Super><Shift>r", "<Super><Control><Shift>r"],
        ),
        (
            "cycle-window-height-backward",
            A::CycleWindowHeight(-1),
            &["<Super><Shift><Alt>r", "<Super><Control><Shift><Alt>r"],
        ),
        (
            "reset-window-height",
            A::ResetWindowHeight,
            &["<Super><Control>r"],
        ),
        ("toggle-full-width", A::ToggleFullWidth, &["<Super>f"]),
        (
            "expand-column-to-available-width",
            A::ExpandColumn,
            &["<Super><Control>f"],
        ),
        (
            "toggle-fullscreen",
            A::ToggleFullscreen,
            &["<Super><Shift>f"],
        ),
        (
            "toggle-windowed-fullscreen",
            A::ToggleWindowedFullscreen,
            &["<Super><Control><Shift>f"],
        ),
        (
            "toggle-window-floating",
            A::ToggleFloating,
            &["<Super><Control>v"],
        ),
        (
            "switch-focus-between-floating-and-tiling",
            A::SwitchLayer,
            &["<Super><Control><Shift>v"],
        ),
        ("center-column", A::CenterColumn, &["<Super>c"]),
        (
            "center-visible-columns",
            A::CenterVisibleColumns,
            &["<Super><Control>c"],
        ),
        (
            "switch-focus-mode",
            A::SwitchFocusMode,
            &["<Super><Shift>c"],
        ),
        (
            "switch-open-window-position",
            A::SwitchOpenPosition,
            &["<Super><Shift>w"],
        ),
        ("toggle-column-tabbed", A::ToggleTabbed, &["<Super>w"]),
        ("toggle-top-bar", A::ToggleTopBar, &["<Super><Control>b"]),
        ("take-window", A::TakeWindow, &["<Super>t"]),
        (
            "take-another-window",
            A::TakeAnotherWindow,
            &["<Super><Control>t"],
        ),
        ("close-window", A::CloseWindow, &["<Super>BackSpace"]),
        // niri's and PaperWM's further actions, without a chord.
        (
            "focus-window-or-workspace-up",
            A::FocusWindowOrWorkspace(-1),
            &[],
        ),
        (
            "focus-window-or-workspace-down",
            A::FocusWindowOrWorkspace(1),
            &[],
        ),
        ("swap-window-left", A::SwapWindow(-1), &[]),
        ("swap-window-right", A::SwapWindow(1), &[]),
        ("focus-column-left-or-last", A::FocusColumnLoop(-1), &[]),
        ("focus-column-right-or-first", A::FocusColumnLoop(1), &[]),
        ("focus-window-up-or-bottom", A::FocusWindowLoop(-1), &[]),
        ("focus-window-down-or-top", A::FocusWindowLoop(1), &[]),
        ("focus-column-second", A::FocusNthColumn(1), &[]),
        ("focus-column-third", A::FocusNthColumn(2), &[]),
        ("focus-column-fourth", A::FocusNthColumn(3), &[]),
        ("focus-column-fifth", A::FocusNthColumn(4), &[]),
        ("focus-column-sixth", A::FocusNthColumn(5), &[]),
        ("focus-column-seventh", A::FocusNthColumn(6), &[]),
        ("focus-column-eighth", A::FocusNthColumn(7), &[]),
        ("focus-column-ninth", A::FocusNthColumn(8), &[]),
        ("focus-column-tenth", A::FocusNthColumn(9), &[]),
        ("focus-column-eleventh", A::FocusNthColumn(10), &[]),
        ("focus-workspace-previous", A::FocusPreviousWorkspace, &[]),
        (
            "move-column-to-workspace-previous",
            A::MoveColumnToPreviousWorkspace,
            &[],
        ),
        (
            "move-column-to-workspace-1",
            A::MoveColumnToNthWorkspace(0),
            &[],
        ),
        (
            "move-column-to-workspace-2",
            A::MoveColumnToNthWorkspace(1),
            &[],
        ),
        (
            "move-column-to-workspace-3",
            A::MoveColumnToNthWorkspace(2),
            &[],
        ),
        (
            "move-column-to-workspace-4",
            A::MoveColumnToNthWorkspace(3),
            &[],
        ),
        (
            "move-column-to-workspace-5",
            A::MoveColumnToNthWorkspace(4),
            &[],
        ),
        (
            "move-column-to-workspace-6",
            A::MoveColumnToNthWorkspace(5),
            &[],
        ),
        (
            "move-column-to-workspace-7",
            A::MoveColumnToNthWorkspace(6),
            &[],
        ),
        (
            "move-column-to-workspace-8",
            A::MoveColumnToNthWorkspace(7),
            &[],
        ),
        (
            "move-column-to-workspace-9",
            A::MoveColumnToNthWorkspace(8),
            &[],
        ),
        (
            "move-column-to-new-workspace-below",
            A::MoveColumnToNewWorkspace(1),
            &[],
        ),
        (
            "move-column-to-new-workspace-above",
            A::MoveColumnToNewWorkspace(-1),
            &[],
        ),
    ]
};

/// The keys of `org.tuna.shell.strip.keybindings` and their defaults.
pub(crate) fn strip_keybinding_defaults(
) -> impl Iterator<Item = (&'static str, &'static [&'static str])> {
    KEYS.into_iter().map(|(name, _, defaults)| (name, defaults))
}

/// The action the key `name` of `org.tuna.shell.strip.keybindings` makes,
/// whatever it is bound to.
pub(super) fn action_named(name: &str) -> Option<StripAction> {
    KEYS.iter()
        .find(|(key, ..)| *key == name)
        .map(|(_, action, _)| *action)
}

/// Whether `name` is a key of `org.tuna.shell.strip.keybindings`.
#[cfg(test)]
pub(crate) fn is_strip_key(name: &str) -> bool {
    action_named(name).is_some()
}

/// The keysyms one key press gives.
pub(super) struct PressedKey {
    /// The unmodified ones.
    pub(super) raw: Vec<u32>,
    /// The one under the held modifiers.
    pub(super) modified: u32,
    /// The Latin one the same key gives, when the active layout has no
    /// Latin letters (Cyrillic, Greek): Mutter resolves accelerators
    /// through such a second layout too.
    pub(super) latin: Option<u32>,
}

/// One accelerator, resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Bound {
    keysym: u32,
    mods: u32,
    action: StripAction,
}

/// The bindings in force.
#[derive(Debug)]
pub(super) struct StripKeys {
    bound: Vec<Bound>,
    /// The keys read from settings, as last applied.
    read: Vec<(String, Vec<String>)>,
}

impl Default for StripKeys {
    fn default() -> Self {
        Self {
            bound: resolve(&[]).0,
            read: Vec::new(),
        }
    }
}

impl StripKeys {
    /// Apply the accelerators read for each key; a key not among them
    /// keeps its default. An accelerator that does not parse binds
    /// nothing. Returns whether anything changed.
    pub(super) fn set(&mut self, read: &[(String, Vec<String>)]) -> bool {
        if self.read == read {
            return false;
        }
        let (bound, invalid) = resolve(read);
        for (key, accelerator) in invalid {
            eprintln!(
                "tuna-compositor: org.tuna.shell.strip.keybindings {key}: \
                 {accelerator:?} is not a valid accelerator"
            );
        }
        self.bound = bound;
        self.read = read.to_vec();
        true
    }

    /// The keys whose accelerators are not the defaults, with the
    /// accelerators they have, for the state file.
    pub(super) fn changed(&self) -> BTreeMap<String, Vec<String>> {
        self.read
            .iter()
            .filter(|(key, accels)| {
                KEYS.iter()
                    .any(|(name, _, defaults)| key == name && accels != defaults)
            })
            .cloned()
            .collect()
    }

    /// The action a press of `key` with `mods` (`MOD_*` bits) held makes.
    pub(super) fn action(&self, key: &PressedKey, mods: u32) -> Option<StripAction> {
        self.action_among(key, mods, |_| true)
    }

    /// [`Self::action`] as if no chord focused a monitor.
    pub(super) fn action_below(&self, key: &PressedKey, mods: u32) -> Option<StripAction> {
        self.action_among(key, mods, |a| !matches!(a, StripAction::FocusMonitor(_)))
    }

    fn action_among(
        &self,
        key: &PressedKey,
        mods: u32,
        wanted: impl Fn(StripAction) -> bool,
    ) -> Option<StripAction> {
        let bound = || self.bound.iter().filter(|b| wanted(b.action));
        // A chord naming exactly these modifiers goes before one that
        // reaches its keysym through Shift.
        bound()
            .find(|b| b.mods == mods && key.raw.contains(&b.keysym))
            .or_else(|| {
                bound()
                    .find(|b| accelerator_matches(b.keysym, b.mods, &key.raw, key.modified, mods))
            })
            .or_else(|| {
                let latin = key.latin?;
                bound().find(|b| b.mods == mods && b.keysym == latin)
            })
            .map(|b| b.action)
    }
}

/// The bindings `read` makes, over the defaults, and the `(key,
/// accelerator)` pairs that are not valid. A chord the user gave one
/// action goes before another action's default for it.
fn resolve(read: &[(String, Vec<String>)]) -> (Vec<Bound>, Vec<(&'static str, String)>) {
    let (mut chosen, mut kept, mut invalid) = (Vec::new(), Vec::new(), Vec::new());
    for (name, action, defaults) in KEYS {
        let accels: Vec<&str> = match read.iter().find(|(key, _)| key == name) {
            Some((_, accels)) => accels.iter().map(String::as_str).collect(),
            None => defaults.to_vec(),
        };
        let bound = if accels == defaults {
            &mut kept
        } else {
            &mut chosen
        };
        for accel in accels {
            if accel.is_empty() || accel == "disabled" {
                continue;
            }
            match chord(accel) {
                Some((keysym, mods)) => bound.push(Bound {
                    keysym,
                    mods,
                    action,
                }),
                None => invalid.push((name, accel.to_owned())),
            }
        }
    }
    chosen.append(&mut kept);
    (chosen, invalid)
}

/// An accelerator as a keysym and `MOD_*` bits. `None` when it does not
/// parse, names no keysym, or uses a modifier the compositor does not
/// track (Hyper, Meta).
fn chord(accel: &str) -> Option<(u32, u32)> {
    let combo = parse_accelerator(accel)?;
    if combo.keysym == 0 || combo.keysym == KEY_ABOVE_TAB {
        return None;
    }
    let mut rest = combo.modifiers;
    let mut mods = 0;
    for (mask, bit) in [
        (SHIFT_MASK, MOD_SHIFT),
        (CONTROL_MASK, MOD_CTRL),
        (MOD1_MASK, MOD_ALT),
        (SUPER_MASK | MOD4_MASK, MOD_LOGO),
    ] {
        if rest & mask != 0 {
            mods |= bit;
            rest &= !mask;
        }
    }
    (rest == 0).then_some((combo.keysym, mods))
}

/// The keysym an evdev key gives on the US layout: Mutter's fallback when
/// no configured layout has Latin letters.
pub(super) fn us_keysym(keycode: u32) -> Option<u32> {
    static US: OnceLock<HashMap<u32, u32>> = OnceLock::new();
    US.get_or_init(|| {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let Some(keymap) = xkb::Keymap::new_from_names(
            &context,
            "",
            "",
            "us",
            "",
            None,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        ) else {
            return HashMap::new();
        };
        let (min, max) = (keymap.min_keycode().raw(), keymap.max_keycode().raw());
        (min.max(super::XKB_X11_OFFSET)..=max)
            .filter_map(|code| {
                let sym = keymap.key_get_syms_by_level(code.into(), 0, 0).first()?;
                Some((code - super::XKB_X11_OFFSET, sym.raw()))
            })
            .collect()
    })
    .get(&keycode)
    .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(key: &str, accels: &[&str]) -> Vec<(String, Vec<String>)> {
        vec![(
            key.to_owned(),
            accels.iter().map(|a| (*a).to_owned()).collect(),
        )]
    }

    fn typed(raw: char, modified: char) -> PressedKey {
        PressedKey {
            raw: vec![raw as u32],
            modified: modified as u32,
            latin: None,
        }
    }

    #[test]
    fn every_default_chord_is_valid_and_bound_once() {
        let (bound, invalid) = resolve(&[]);
        assert!(invalid.is_empty(), "{invalid:?}");
        for (i, b) in bound.iter().enumerate() {
            assert_ne!(b.mods & MOD_LOGO, 0, "{b:?} has no Super");
            // Only a monitor focus chord may lie over another action.
            let under: Vec<_> = bound[..i]
                .iter()
                .filter(|o| (o.keysym, o.mods) == (b.keysym, b.mods))
                .collect();
            assert!(
                matches!(
                    under[..],
                    [] | [Bound {
                        action: StripAction::FocusMonitor(_),
                        ..
                    }]
                ),
                "{b:?} is bound twice"
            );
        }
    }

    /// The key names of the shipped `org.tuna.shell.strip.keybindings`.
    fn shipped_strip_keys() -> Vec<String> {
        let xml = include_str!("../../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        let start = xml
            .find("<schema id=\"org.tuna.shell.strip.keybindings\"")
            .expect("the schema ships");
        let section = &xml[start..];
        let section = &section[..section.find("</schema>").unwrap()];
        section
            .split("<key name=\"")
            .skip(1)
            .map(|rest| rest[..rest.find('"').unwrap()].to_owned())
            .collect()
    }

    #[test]
    fn every_shipped_key_names_an_action() {
        let keys = shipped_strip_keys();
        assert_eq!(keys.len(), KEYS.len());
        for key in &keys {
            assert!(action_named(key).is_some(), "{key} names no action");
        }
        assert_eq!(
            action_named("focus-column-left"),
            Some(StripAction::FocusColumn(-1))
        );
        assert_eq!(action_named("close-window"), Some(StripAction::CloseWindow));
        assert_eq!(action_named("no-such-key"), None);
        // A binding's chord does not name it.
        assert_eq!(action_named("<Super>Left"), None);
    }

    #[test]
    fn the_nth_column_keys_count_from_the_second() {
        let nth: Vec<_> = KEYS
            .into_iter()
            .filter_map(|(name, action, _)| match action {
                StripAction::FocusNthColumn(index) => Some((name, index)),
                _ => None,
            })
            .collect();
        let ordinals = [
            "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth", "ninth", "tenth",
            "eleventh",
        ];
        assert_eq!(nth.len(), ordinals.len());
        for (i, ordinal) in ordinals.into_iter().enumerate() {
            assert_eq!(nth[i], (format!("focus-column-{ordinal}").as_str(), i + 1));
        }
    }

    #[test]
    fn the_numbered_workspace_keys_count_from_one() {
        let numbered: Vec<_> = KEYS
            .into_iter()
            .filter_map(|(name, action, _)| match action {
                StripAction::MoveColumnToNthWorkspace(index) => Some((name.to_owned(), index)),
                _ => None,
            })
            .collect();
        let want: Vec<_> = (0..9)
            .map(|index| (format!("move-column-to-workspace-{}", index + 1), index))
            .collect();
        assert_eq!(numbered, want);
    }

    #[test]
    fn a_read_key_replaces_its_default_and_an_invalid_one_binds_nothing() {
        let mut keys = StripKeys::default();
        let r = typed('r', 'r');
        assert_eq!(
            keys.action(&r, MOD_LOGO),
            Some(StripAction::CycleColumnWidth(1))
        );
        assert!(keys.set(&read(
            "cycle-column-width",
            &["<Alt>y", "<Hyper>r", "", "<Super"]
        )));
        assert!(!keys.set(&read(
            "cycle-column-width",
            &["<Alt>y", "<Hyper>r", "", "<Super"]
        )));
        assert_eq!(keys.action(&r, MOD_LOGO), None);
        assert_eq!(
            keys.action(&typed('y', 'y'), MOD_ALT),
            Some(StripAction::CycleColumnWidth(1))
        );
        assert_eq!(
            keys.changed(),
            read("cycle-column-width", &["<Alt>y", "<Hyper>r", "", "<Super"])
                .into_iter()
                .collect()
        );
        // Cleared reads differently from rebound.
        assert!(keys.set(&read("cycle-column-width", &[])));
        assert_eq!(
            keys.changed(),
            read("cycle-column-width", &[]).into_iter().collect()
        );
        assert!(keys.set(&[]));
        assert_eq!(
            keys.action(&r, MOD_LOGO),
            Some(StripAction::CycleColumnWidth(1))
        );
        assert!(keys.changed().is_empty());
    }

    #[test]
    fn a_chosen_chord_wins_over_another_actions_default() {
        let mut keys = StripKeys::default();
        keys.set(&read("toggle-top-bar", &["<Super>r"]));
        assert_eq!(
            keys.action(&typed('r', 'r'), MOD_LOGO),
            Some(StripAction::ToggleTopBar)
        );
    }

    #[test]
    fn a_keysym_on_another_level_matches_after_an_exact_chord() {
        let mut keys = StripKeys::default();
        // AltGr+8 on a German layout types `[`.
        assert_eq!(
            keys.action(&typed('8', '['), MOD_LOGO),
            Some(StripAction::Drift(-1))
        );
        // Shift+/ types `?`, but a chord on `/` itself comes first.
        let mut wanted = read("drift-left", &["<Super>question"]);
        assert!(keys.set(&wanted));
        let question = typed('/', '?');
        assert_eq!(
            keys.action(&question, MOD_LOGO | MOD_SHIFT),
            Some(StripAction::Drift(-1))
        );
        wanted.extend(read("drift-right", &["<Super><Shift>slash"]));
        assert!(keys.set(&wanted));
        assert_eq!(
            keys.action(&question, MOD_LOGO | MOD_SHIFT),
            Some(StripAction::Drift(1))
        );
    }

    #[test]
    fn a_layout_without_latin_letters_falls_back_to_us() {
        assert_eq!(us_keysym(super::super::R_KEYCODE), Some('r' as u32));
        let mut key = typed('к', 'к');
        assert_eq!(StripKeys::default().action(&key, MOD_LOGO), None);
        key.latin = us_keysym(super::super::R_KEYCODE);
        assert_eq!(
            StripKeys::default().action(&key, MOD_LOGO),
            Some(StripAction::CycleColumnWidth(1))
        );
    }
}
