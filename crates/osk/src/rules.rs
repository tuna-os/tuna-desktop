//! What the keyboard does and how it is laid out, without a toolkit in it:
//! for the GTK view and for a shell drawn with something else.

use tuna_shell_control::OskInput;

use crate::layout::{Action, EmojiSection, Key};
use crate::model::Effect;

/// `KeyContainer`: a 1:1 key takes this many grid cells.
pub const KEY_SIZE: f64 = 2.0;
/// `KEYBOARD_ANIMATION_TIME`.
pub const KEYBOARD_ANIMATION_TIME_MS: u32 = 150;
pub const KEYVAL_RETURN: u32 = 0xff0d;
pub const KEYVAL_KP_ENTER: u32 = 0xff8d;
pub const KEYVAL_BACKSPACE: u32 = 0xff08;
/// `zwp_text_input_v3` hints a password field carries.
pub const PASSWORD_HINTS: u32 = 0x40 | 0x80;

/// `Keyboard._relayout`: a third of a landscape monitor's height, a
/// quarter of a portrait one's, never below the keys' own minimum nor
/// above half the monitor.
pub fn keyboard_height(width: i32, height: i32, min: i32) -> i32 {
    let base = if width > height {
        height / 3
    } else {
        height / 4
    };
    base.max(min).min(height / 2)
}

/// A key's accessible name: its label, its string, or what its icon means.
pub fn key_name(key: &Key, latched: bool) -> String {
    if let Some(label) = &key.label {
        return label.clone();
    }
    if let Some(text) = key.commit_string() {
        return match text {
            " " => "Space".to_owned(),
            text => text.to_owned(),
        };
    }
    let name = match key.icon_name.as_deref() {
        Some("osk-shift-symbolic") if latched => "Caps Lock",
        Some("osk-shift-symbolic") => "Shift",
        Some("osk-caps-lock-symbolic") => "Caps Lock",
        Some("osk-delete-symbolic") => "Backspace",
        Some("osk-enter-symbolic") => "Enter",
        Some("osk-hide-symbolic") => "Hide Keyboard",
        Some("osk-emoji-picker-symbolic") => "Emoji",
        Some("osk-layout-symbolic") => "Language",
        Some("go-up-symbolic") => "Up",
        Some("go-down-symbolic") => "Down",
        Some("go-previous-symbolic") => "Left",
        Some("go-next-symbolic") => "Right",
        Some(other) => other,
        None => "Key",
    };
    name.to_owned()
}

pub fn is_shift_key(key: &Key) -> bool {
    key.action == Some(Action::LevelSwitch)
        && key.icon_name.as_deref() == Some("osk-shift-symbolic")
}

/// The grid cell where `units` keys start on `KeyContainer`'s grid:
/// Clutter's integer attach truncates, as GJS passes the product.
pub fn cell(units: f64) -> i32 {
    (units * KEY_SIZE) as i32
}

/// The cell span of `units` keys, at least one cell.
pub fn cells(units: f64) -> i32 {
    cell(units).max(1)
}

/// One emoji page: `EmojiPager._initPagingInfo`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmojiPage {
    pub section: usize,
    pub page: usize,
    pub pages: usize,
    pub start: usize,
    pub end: usize,
}

pub fn emoji_pages(sections: &[EmojiSection], per_page: usize) -> Vec<EmojiPage> {
    let per_page = per_page.max(1);
    let mut pages = Vec::new();
    for (section, s) in sections.iter().enumerate() {
        let count = s.keys.len().div_ceil(per_page);
        for page in 0..count {
            pages.push(EmojiPage {
                section,
                page,
                pages: count,
                start: page * per_page,
                end: ((page + 1) * per_page).min(s.keys.len()),
            });
        }
    }
    pages
}

/// `org.gnome.desktop.a11y.applications`, whose [`SHOW_KEYBOARD`] key
/// enables the keyboard (keyboard.js `A11Y_APPLICATIONS_SCHEMA`).
pub const A11Y_APPLICATIONS_SCHEMA: &str = "org.gnome.desktop.a11y.applications";
/// keyboard.js `SHOW_KEYBOARD`.
pub const SHOW_KEYBOARD: &str = "screen-keyboard-enabled";

/// The session keyboard's typing: GNOME's `KeyboardController` through
/// the compositor.
pub fn compositor_input(effect: Effect) -> Vec<OskInput> {
    match effect {
        Effect::Commit { text, modifiers } => vec![OskInput::Commit { text, modifiers }],
        Effect::Keyval(keysym) => vec![
            OskInput::Keyval {
                keysym,
                pressed: true,
            },
            OskInput::Keyval {
                keysym,
                pressed: false,
            },
        ],
        Effect::KeyvalPress(keysym) => vec![OskInput::Keyval {
            keysym,
            pressed: true,
        }],
        Effect::KeyvalRelease(keysym) => vec![OskInput::Keyval {
            keysym,
            pressed: false,
        }],
        Effect::ToggleDelete(enabled) => vec![OskInput::Delete { enabled }],
        Effect::Hide | Effect::LanguageMenu | Effect::ToggleEmoji => Vec::new(),
    }
}

/// `Keyboard.gestureProgress`: how far a bottom-edge drag of `distance`
/// pixels reveals a keyboard `height` pixels tall, `min(delta, height) /
/// height` (never negative).
pub fn gesture_fraction(distance: f64, height: i32) -> f64 {
    if height <= 0 {
        return 0.0;
    }
    let height = f64::from(height);
    distance.clamp(0.0, height) / height
}

/// Whether a bottom-edge drag drives the session keyboard: only while
/// `KeyboardManager._keyboard` exists (enabled, and not under the lock
/// screen) and it is hidden (`_bottomDragGesture.enabled = !visible`).
pub fn gesture_allowed(enabled: bool, locked: bool, visible: bool) -> bool {
    enabled && !locked && !visible
}

/// `KeyboardManager._syncEnabled`: `screen-keyboard-enabled`, or the
/// seat's touch mode while the keyboard shows on touch.
pub fn keyboard_enabled(setting: bool, touch_auto: bool) -> bool {
    setting || touch_auto
}

/// An edit of the prompt from its keyboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptEdit {
    Insert(String),
    Backspace,
    Activate,
}

/// What a prompt's keyboard does to its prompt: insert committed text,
/// delete on BackSpace, submit on Enter; every other key (and the
/// modifiers, which a password ignores) does nothing.
pub fn prompt_edit(effect: &Effect) -> Option<PromptEdit> {
    match effect {
        Effect::Commit { text, .. } => Some(PromptEdit::Insert(text.clone())),
        Effect::Keyval(KEYVAL_BACKSPACE)
        | Effect::KeyvalPress(KEYVAL_BACKSPACE)
        | Effect::ToggleDelete(true) => Some(PromptEdit::Backspace),
        Effect::Keyval(KEYVAL_RETURN | KEYVAL_KP_ENTER) => Some(PromptEdit::Activate),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout;

    #[test]
    fn keyboard_takes_a_third_or_a_quarter_of_the_monitor() {
        assert_eq!(keyboard_height(1280, 800, 100), 266);
        assert_eq!(keyboard_height(800, 1280, 100), 320);
        // Never below the keys' minimum, never above half the monitor.
        assert_eq!(keyboard_height(1280, 800, 300), 300);
        assert_eq!(keyboard_height(1280, 800, 500), 400);
    }

    #[test]
    fn keys_are_named_for_assistive_technologies() {
        let layout = layout::parse(include_str!("../osk-layouts/us.json")).unwrap();
        let default = layout.level("default").unwrap();
        assert_eq!(key_name(&default.rows[0][0], false), "q");
        let shift = default.rows[2]
            .iter()
            .find(|k| is_shift_key(k))
            .expect("shift key");
        assert_eq!(key_name(shift, false), "Shift");
        assert_eq!(key_name(shift, true), "Caps Lock");
        let names: Vec<String> = default.rows[3].iter().map(|k| key_name(k, false)).collect();
        assert!(names.contains(&"?123".to_owned()), "{names:?}");
        assert!(names.contains(&"Space".to_owned()), "{names:?}");
        assert!(names.contains(&"Hide Keyboard".to_owned()), "{names:?}");
        assert_eq!(
            key_name(default.rows[0].last().unwrap(), false),
            "Backspace"
        );
        assert_eq!(key_name(default.rows[1].last().unwrap(), false), "Enter");
    }

    #[test]
    fn emoji_pages_split_each_section_like_the_pager() {
        let sections = layout::parse_emoji_sections(include_str!("../osk-layouts/emoji.json"))
            .expect("emoji.json");
        let pages = emoji_pages(&sections, 30);
        assert_eq!(pages[0].section, 0);
        assert_eq!(pages[0].page, 0);
        assert_eq!(pages[0].start, 0);
        for page in &pages {
            assert!(page.end - page.start <= 30);
            assert!(page.end > page.start);
            assert!(page.page < page.pages);
        }
        // Every key of every section is on exactly one page.
        for (i, section) in sections.iter().enumerate() {
            let covered: usize = pages
                .iter()
                .filter(|p| p.section == i)
                .map(|p| p.end - p.start)
                .sum();
            assert_eq!(covered, section.keys.len());
        }
    }

    #[test]
    fn key_cells_truncate_like_clutter_attach() {
        assert_eq!(cells(1.0), 2);
        assert_eq!(cells(1.5), 3);
        assert_eq!(cells(0.5), 1);
        assert_eq!(cells(6.5), 13);
        assert_eq!(cells(1.25), 2);
        assert_eq!(cell(0.0), 0);
        assert_eq!(cell(0.5), 1);
    }

    #[test]
    fn gesture_reveals_by_clamped_fraction_of_height() {
        assert_eq!(gesture_fraction(0.0, 300), 0.0);
        assert_eq!(gesture_fraction(150.0, 300), 0.5);
        assert_eq!(gesture_fraction(450.0, 300), 1.0);
        assert_eq!(gesture_fraction(-20.0, 300), 0.0);
        assert_eq!(gesture_fraction(80.0, 0), 0.0);
    }

    #[test]
    fn gesture_only_drives_an_enabled_hidden_unlocked_keyboard() {
        assert!(gesture_allowed(true, false, false));
        assert!(!gesture_allowed(false, false, false));
        assert!(!gesture_allowed(true, true, false));
        assert!(!gesture_allowed(true, false, true));
    }

    #[test]
    fn the_setting_or_touch_mode_enables_the_keyboard() {
        assert!(!keyboard_enabled(false, false));
        assert!(keyboard_enabled(true, false));
        assert!(keyboard_enabled(false, true));
        assert!(keyboard_enabled(true, true));
        assert_eq!(SHOW_KEYBOARD, "screen-keyboard-enabled");
        assert_eq!(
            A11Y_APPLICATIONS_SCHEMA,
            "org.gnome.desktop.a11y.applications"
        );
    }

    #[test]
    fn effects_become_compositor_input_like_keyboard_controller() {
        assert_eq!(
            compositor_input(Effect::Commit {
                text: "Q".into(),
                modifiers: vec![0xffe3],
            }),
            vec![OskInput::Commit {
                text: "Q".into(),
                modifiers: vec![0xffe3],
            }]
        );
        assert_eq!(
            compositor_input(Effect::Keyval(KEYVAL_RETURN)),
            vec![
                OskInput::Keyval {
                    keysym: KEYVAL_RETURN,
                    pressed: true,
                },
                OskInput::Keyval {
                    keysym: KEYVAL_RETURN,
                    pressed: false,
                },
            ]
        );
        assert_eq!(
            compositor_input(Effect::KeyvalPress(KEYVAL_BACKSPACE)),
            vec![OskInput::Keyval {
                keysym: KEYVAL_BACKSPACE,
                pressed: true,
            }]
        );
        // `toggleDelete` runs in the compositor, next to the text.
        for enabled in [true, false] {
            assert_eq!(
                compositor_input(Effect::ToggleDelete(enabled)),
                vec![OskInput::Delete { enabled }]
            );
        }
        for local in [Effect::Hide, Effect::LanguageMenu, Effect::ToggleEmoji] {
            assert!(compositor_input(local).is_empty());
        }
    }

    #[test]
    fn the_prompt_keyboard_only_edits_its_prompt() {
        assert_eq!(
            prompt_edit(&Effect::Commit {
                text: "a".into(),
                modifiers: vec![0xffe3],
            }),
            Some(PromptEdit::Insert("a".into()))
        );
        assert_eq!(
            prompt_edit(&Effect::Keyval(KEYVAL_BACKSPACE)),
            Some(PromptEdit::Backspace)
        );
        assert_eq!(
            prompt_edit(&Effect::KeyvalPress(KEYVAL_BACKSPACE)),
            Some(PromptEdit::Backspace)
        );
        assert_eq!(prompt_edit(&Effect::KeyvalRelease(KEYVAL_BACKSPACE)), None);
        // The delete key: one character when it goes down, none on release.
        assert_eq!(
            prompt_edit(&Effect::ToggleDelete(true)),
            Some(PromptEdit::Backspace)
        );
        assert_eq!(prompt_edit(&Effect::ToggleDelete(false)), None);
        assert_eq!(
            prompt_edit(&Effect::Keyval(KEYVAL_RETURN)),
            Some(PromptEdit::Activate)
        );
        // Arrows, Tab and the rest never leave the prompt.
        assert_eq!(prompt_edit(&Effect::Keyval(0xff51)), None);
        assert_eq!(prompt_edit(&Effect::Keyval(0xff09)), None);
    }
}
