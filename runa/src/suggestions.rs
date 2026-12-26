//! Words to pick from over the keys of the on-screen keyboard. As with GNOME they are the
//! candidates of the input method in use, and with a plain layout those of ibus-typing-booster,
//! where it is installed: it is IBus's engine for as long as the keyboard shows.
//!
//! That engine learns from what is typed, so it is never in use where a secret may be: in a field
//! for a password or a PIN, in one that hides its text or calls it sensitive, in a terminal, while
//! a password is asked for by the shell, or on the lock screen. Runa keeps no words itself.

use std::cell::Cell;

use adw::shell;
use rune::*;
use tuna_osk::rules::PASSWORD_HINTS;

use crate::direction;
use crate::ibus::Ibus;
use crate::input::Request;
use crate::input_source_policy::XKB_ENGINE;
use crate::keyboard::Osk;
use crate::session::Cmd;

/// The name of the engine that suggests words, which GNOME uses too.
pub const ENGINE: &str = "typing-booster";
/// `zwp_text_input_v3`'s purposes for which there are words: any text, letters, addresses of pages
/// and of mail, and names.
const WORDS: [u32; 5] = [0, 1, 5, 6, 7];
/// Around a word, between two of them, and how round and how narrow they are, as GNOME's.
const PADDING: f32 = 12.0;
const GAP: f32 = 12.0;
const ROUND: f32 = 4.0;
const NARROW: f32 = 32.0;

/// Where something would be typed.
#[derive(Clone, Copy, Debug, Default)]
pub struct Place {
    /// The keyboard is on screen, and not only being pulled up.
    pub visible: bool,
    /// The session is locked, or a password is asked for.
    pub secret: bool,
    /// The text field's.
    pub purpose: u32,
    pub hints: u32,
}

impl Place {
    /// Whether there may be suggestions here at all.
    pub fn allows(self) -> bool {
        self.visible
            && !self.secret
            && self.hints & PASSWORD_HINTS == 0
            && WORDS.contains(&self.purpose)
    }
}

/// Whether the engine that suggests words is in the layout's place.
#[derive(Default)]
pub struct Completion {
    /// IBus knows the engine.
    pub known: Cell<bool>,
    on: Cell<bool>,
    /// It is on its way out: what is typed now is not for it.
    leaving: Cell<bool>,
}

impl Completion {
    pub fn is_on(&self) -> bool {
        self.on.get()
    }

    /// Another engine was put in its place.
    pub fn replaced(&self) {
        self.leaving.set(self.leaving.get() || self.on.take());
    }

    /// Puts the engine in the layout's place, or the layout back. Says which engine to set.
    fn turn(&self, on: bool) -> Option<&'static str> {
        let on = on && self.known.get();
        if self.on.replace(on) == on {
            return None;
        }
        self.leaving.set(!on);
        Some(if on { ENGINE } else { XKB_ENGINE })
    }

    pub fn follow(&self, on: bool, ibus: Option<&Ibus>) {
        if let (Some(ibus), Some(engine)) = (ibus, self.turn(on && ibus.is_some())) {
            ibus.set_engine(engine);
            if engine == XKB_ENGINE {
                ibus.hide();
            }
        }
    }

    /// Whether what is typed has to wait until the engine is gone, for it would hear of it.
    pub fn holds(&self, ibus: Option<&Ibus>) -> bool {
        if self.leaving.get() && ibus.is_none_or(Ibus::settled) {
            self.leaving.set(false);
        }
        self.leaving.get()
    }
}

/// GNOME's `title_4`.
fn text() -> TextStyle {
    shell::type_scale(1.182, 700.0)
}

/// How high the row of words is.
pub fn height() -> f32 {
    text().line_height + 2.0 * PADDING + GAP
}

/// The words, in the middle over the keys.
pub fn view(words: &[String], width: f32) -> El {
    let words = words.iter().enumerate().map(|(i, word)| {
        let key = row()
            .key(format!("suggestion-{i}"))
            .role("button")
            .label(word.clone())
            .items_center()
            .justify_center()
            .min_w(NARROW)
            .px(PADDING)
            .py(PADDING)
            .radius(ROUND)
            .fill(Color::srgb(shell::pick(0x4d4d4d, 0x646464)))
            .hover_fill(Color::srgb(shell::pick(0x585858, 0x6e6e6e)))
            .press_fill(Color::srgb(shell::pick(0x636363, 0x777777)))
            .on_press(move |k: &mut Osk| {
                k.cmds.send(Cmd::Input(Request::Candidate(i as u32, 1, 0)));
            })
            .child(shell::line(word, text()).a11y_hidden());
        shell::outlined(key)
    });
    direction::read(
        row()
            .key("suggestions")
            .role("group")
            .label("Suggestions")
            .size(width, height())
            .absolute(0.0, 0.0)
            .items_center()
            .justify_center()
            .gap(GAP)
            .clip_soft(0.0)
            .children(words),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: Place = Place {
        visible: true,
        secret: false,
        purpose: 0,
        hints: 0,
    };

    #[test]
    fn there_are_words_only_where_words_are_typed() {
        for purpose in [0, 1, 5, 6, 7] {
            assert!(Place { purpose, ..TEXT }.allows(), "{purpose}");
        }
        // Digits, numbers, phones, passwords, PINs, dates, times, terminals and what comes later.
        for purpose in [2, 3, 4, 8, 9, 10, 11, 12, 13, 14, u32::MAX] {
            assert!(!Place { purpose, ..TEXT }.allows(), "{purpose}");
        }
    }

    #[test]
    fn there_are_none_where_a_secret_may_be_typed() {
        // Hidden text, sensitive data, and either among other hints.
        for hints in [0x40, 0x80, 0xc0, 0x41, 0x83] {
            assert!(!Place { hints, ..TEXT }.allows(), "{hints:#x}");
        }
        assert!(Place { hints: 0x3, ..TEXT }.allows());
        for purpose in [0, 7] {
            let secret = Place {
                secret: true,
                purpose,
                ..TEXT
            };
            assert!(!secret.allows());
        }
        let away = Place {
            visible: false,
            ..TEXT
        };
        assert!(!away.allows());
    }

    #[test]
    fn the_engine_comes_and_goes_and_keys_wait_for_it_to_go() {
        let c = Completion::default();
        assert_eq!(c.turn(true), None, "it isn't installed");
        c.known.set(true);
        assert_eq!(c.turn(true), Some(ENGINE));
        assert_eq!(c.turn(true), None);
        assert!(!c.leaving.get());
        assert_eq!(c.turn(false), Some(XKB_ENGINE));
        assert!(c.leaving.get(), "what is typed next waits");
        assert!(!c.holds(None), "without IBus nothing hears of it");
        assert_eq!(c.turn(true), Some(ENGINE));
        // The sources put another engine there.
        c.replaced();
        assert!(!c.is_on() && c.leaving.get());
        assert_eq!(c.turn(false), None);
        assert!(c.leaving.get());
    }
}
