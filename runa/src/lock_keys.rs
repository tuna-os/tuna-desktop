//! The on-screen keyboard of the lock screen. It is drawn by the lock screen itself and edits its
//! field and nothing else: neither the compositor nor IBus hears of what is typed on it, and there
//! are no words to choose from. Its keys and what they do are the GTK shell's (`tuna_osk`).
//!
//! While a parent is asked for more time, it edits the field of that question instead.

use std::fmt;

use adw::shell;
use rune::*;
use tuna_osk::layout::{Purpose, hints};
use tuna_osk::model::{Effect, KeyRef, Keyboard};
use tuna_osk::rules::{PASSWORD_HINTS, PromptEdit, prompt_edit};

use crate::input::{Board, Request};
use crate::keyboard::{self, Rect4};
use crate::lock::{LockScreen, Menu};
use crate::session::Cmd;
use crate::words::tr_or;

#[derive(Default)]
pub struct Keys {
    model: Option<Keyboard>,
    /// Put away, until the next question or a click on the field, which `elsewhere` lets pass once.
    hidden: bool,
    elsewhere: bool,
    /// The key that is held on.
    held: Option<KeyRef>,
    /// The layout, level and latch the keys were last drawn for.
    drawn: Option<(String, String, bool)>,
    /// Other characters of a key, and where it is.
    more: Option<(Vec<String>, Rect4)>,
}

/// What is typed on it belongs to a password.
impl fmt::Debug for Keys {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("Keys(..)")
    }
}

impl Keys {
    /// Follows the layout in use, and starts over for a question that wasn't there.
    pub fn follow(&mut self, board: &Board, opened: bool, asks: bool) {
        if opened || !asks {
            *self = Self::default();
        }
        if !board.wanted || !asks {
            self.model = None;
            return;
        }
        match &mut self.model {
            Some(keys) => _ = keys.set_group(&board.group),
            None => {
                tuna_osk::register_layouts();
                // Where the emoji would be, there is nothing here.
                let hints = PASSWORD_HINTS | hints::NO_EMOJI;
                let new = |group: &str| Keyboard::new(group, Purpose::Password, hints);
                self.model = new(&board.group).or_else(|| new("us"));
                self.model.iter_mut().for_each(Keyboard::opened);
            }
        }
        self.redrawn();
    }

    /// Forgets what belonged to keys that are no longer there.
    fn redrawn(&mut self) {
        let Some(keys) = &mut self.model else { return };
        let layout = keys.layout().name.clone();
        let drawn = (layout, keys.level_name().to_owned(), keys.latched());
        if self.drawn.as_ref() != Some(&drawn) {
            self.drawn = Some(drawn);
            keys.keys_rebuilt();
            self.more = None;
        }
    }

    pub fn shown(&self) -> bool {
        self.model.is_some() && !self.hidden
    }

    /// A key of another keyboard gives the field the keys: this one stays hidden.
    pub fn typing_elsewhere(&mut self) {
        self.elsewhere = self.hidden;
    }

    pub fn show(&mut self) {
        self.hidden = false;
    }

    /// Comes back when somebody goes to the field.
    pub fn come_back(&mut self) {
        self.hidden = std::mem::take(&mut self.elsewhere);
    }
}

impl LockScreen {
    fn typed(&mut self, effects: Vec<Effect>, tx: &mut Tx) {
        let parent = self.approval.shown;
        for effect in effects {
            match effect {
                // The question keeps the keys, and a press on its field brings this back.
                Effect::Hide if parent => {
                    self.keys.hidden = true;
                    tx.animated();
                }
                // The menu is out of reach.
                Effect::LanguageMenu if parent => self.next_source(),
                Effect::Hide => {
                    self.keys.hidden = true;
                    // The field has it back when it is clicked.
                    tx.blur();
                    tx.animated();
                }
                Effect::LanguageMenu if self.session().input.current().is_some() => {
                    self.toggle(Menu::Input, tx);
                }
                effect if parent => match prompt_edit(&effect) {
                    Some(PromptEdit::Insert(text)) => self.approval.edit(|e| e.insert(&text)),
                    Some(PromptEdit::Backspace) => self.approval.edit(|e| e.backspace()),
                    Some(PromptEdit::Activate) => self.approval.submit(),
                    None => {}
                },
                effect => match prompt_edit(&effect) {
                    Some(PromptEdit::Insert(text)) => self.edit(|e| e.insert(&text)),
                    Some(PromptEdit::Backspace) => self.edit(|e| e.backspace()),
                    Some(PromptEdit::Activate) => self.submit(),
                    None => {}
                },
            }
        }
        self.keys.redrawn();
    }

    fn next_source(&self) {
        let sources = &self.session().input.sources;
        if let Some(now) = sources.iter().position(|s| s.current) {
            let next = Request::Choose((now + 1) % sources.len());
            self.send(Cmd::Input(next));
        }
    }

    fn release(&mut self, key: KeyRef, tx: &mut Tx) {
        self.keys.held = None;
        self.keys.more = None;
        let effects = self.keys.model.as_mut().map(|k| k.release(key));
        self.typed(effects.unwrap_or_default(), tx);
    }

    fn hold(&mut self, key: KeyRef, at: Rect4, tx: &mut Tx) {
        let Some(keys) = &mut self.keys.model else {
            return;
        };
        let row = keys.level().rows.get(key.row);
        let more = row.and_then(|r| r.get(key.index));
        let more = more.map(|k| k.extended().to_vec()).unwrap_or_default();
        let effects = keys.long_press(key);
        if !effects.is_empty() {
            self.keys.held = Some(key);
        }
        self.keys.more = (!more.is_empty()).then_some((more, at));
        self.typed(effects, tx);
    }

    fn pick(&mut self, text: &str, tx: &mut Tx) {
        self.keys.more = None;
        let effects = self.keys.model.as_mut().map(|k| k.extended(text));
        self.typed(effects.unwrap_or_default(), tx);
    }
}

/// How much of a screen it takes at the bottom.
pub fn height(l: &LockScreen, screen: (f32, f32)) -> f32 {
    match l.keys.shown() {
        true => keyboard::height(screen),
        false => 0.0,
    }
}

pub fn view(l: &LockScreen, screen: (f32, f32)) -> Option<El> {
    let keys = l.keys.model.as_ref().filter(|_| l.keys.shown())?;
    let size = (screen.0, keyboard::height(screen));
    let accent = keyboard::accent(l.session());
    let name = keys.level_name();
    let caps = keyboard::level(keys, size).into_iter().map(|(key, at)| {
        let what = &keys.level().rows[key.row][key.index];
        let id = format!("{name}-{}-{}", key.row, key.index);
        keyboard::one(keys, what, id, accent)
            .size(at[2], at[3])
            .absolute(at[0], at[1])
            // The field keeps the keys of the real keyboard.
            .focusable(false)
            .on_press(move |l: &mut LockScreen, tx: &mut Tx| l.release(key, tx))
            .on_long_press_drag(
                move |l: &mut LockScreen, drag: &mut Drag, tx: &mut Tx| match drag.phase {
                    Phase::Down => l.hold(key, at, tx),
                    Phase::Up if l.keys.held == Some(key) => l.release(key, tx),
                    _ => {}
                },
            )
    });
    let more = l.keys.more.as_ref().map(|(all, at)| more(all, *at, size.0));
    let card = el()
        .key("lock-keys")
        .role("group")
        .label(tr_or("Screen Keyboard", "On-Screen Keyboard"))
        // Its keys are where they are on a real one, whatever the language.
        .dir(Direction::Ltr)
        .absolute(0.0, screen.1 - size.1)
        .size(size.0, size.1)
        .fill(Color::srgb(0x2e2e33))
        .hit()
        .children(caps)
        .children(more);
    let curve = shell::tween(keyboard::SLIDE, shell::EASE_OUT_QUAD);
    let still = shell::look().still || shell::look().fades_only;
    Some(match still {
        true => shell::fading(card),
        false => card
            .transition(Transition::move_edge(Edge::Bottom))
            .transition_motion(curve, curve),
    })
}

/// The other characters of a key, over it, or in its row where there is no room above.
fn more(all: &[String], at: Rect4, width: f32) -> El {
    let [x, y, w, h] = at;
    let whole = all.len() as f32 * (w + 8.0) + 18.0;
    let left = (x + w / 2.0 - whole / 2.0).clamp(0.0, (width - whole).max(0.0));
    let caps = all.iter().enumerate().map(|(i, text)| {
        let own = text.clone();
        keyboard::cap(format!("more-{i}"), text, false, false, Color::srgb(0))
            .size(w, h)
            .focusable(false)
            .on_press(move |l: &mut LockScreen, tx: &mut Tx| l.pick(&own, tx))
            .child(keyboard::letter(text))
    });
    row()
        .key("lock-more")
        .role("group")
        .label("More Characters")
        .absolute(left, (y - h - 26.0).max(0.0))
        .padding(9.0)
        .gap(8.0)
        .radius(18.0)
        .fill(Color::srgb(0x2e2e33))
        .border(1.0, Color::srgb(0x44444a))
        .hit()
        .children(caps)
}
