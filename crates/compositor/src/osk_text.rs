//! What GNOME's on-screen keyboard reads from the focused field's
//! surrounding text (#1201): the Shift latch at the start of a sentence
//! and the held Backspace that deletes word by word.
//!
//! gnome-shell 51.0 `js/ui/keyboard.js` asks the input method for the
//! field's text in two places. `Keyboard._updateLevelFromHints` reads it
//! for an `AUTO_CAPITALIZATION` or `TITLECASE` field and shows the shift
//! level at a sentence (or word) start. `KeyboardController.toggleDelete`
//! deletes through `delete_surrounding`, one character at a time and,
//! after `BACKSPACE_WORD_DELETE_THRESHOLD` deletions, one word at a time.
//!
//! Both run here, in the compositor, which already holds the text from
//! text-input-v3 `set_surrounding_text`. The shell receives only the
//! Shift decision (`Message::OskAutoShift`) and sends only "delete held"
//! (`OskInput::Delete`): the field's text never leaves the compositor.
//!
//! Offsets follow mutter: text-input-v3 counts bytes, GNOME's keyboard
//! counts characters (`meta-wayland-text-input.c` converts with
//! `g_utf8_strlen` and `g_utf8_offset_to_pointer`).

use std::time::{Duration, Instant};

/// keyboard.js `BACKSPACE_WORD_DELETE_THRESHOLD`: single-character
/// deletions before a held Backspace deletes whole words.
pub const BACKSPACE_WORD_DELETE_THRESHOLD: u32 = 50;

/// keyboard.js `KEY_RELEASE_TIMEOUT`: the pause after each surrounding
/// text update before a held Backspace deletes again.
pub const KEY_RELEASE_TIMEOUT: Duration = Duration::from_millis(50);

/// The seat's key repeat, as `wl_keyboard`'s `repeat_info` advertises
/// it: a held key first repeats after `delay`, then every `interval`.
/// The fallback's held BackSpace is a key like any other, so it repeats
/// on this clock — the one the shell's input settings already gave the
/// seat — and not on a second, private one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyRepeat {
    pub delay: Duration,
    pub interval: Duration,
}

/// `zwp_text_input_v3` content hints.
pub mod hints {
    pub const AUTO_CAPITALIZATION: u32 = 0x4;
    pub const TITLECASE: u32 = 0x20;
    pub const HIDDEN_TEXT: u32 = 0x40;
    pub const SENSITIVE_DATA: u32 = 0x80;
}

/// `zwp_text_input_v3` content purposes.
pub mod purpose {
    pub const URL: u32 = 5;
    pub const EMAIL: u32 = 6;
    pub const PASSWORD: u32 = 8;
    pub const PIN: u32 = 9;
    pub const TERMINAL: u32 = 13;
}

/// The longest surrounding text kept: text-input-v3 allows 4000 bytes.
pub const MAX_SURROUNDING_BYTES: usize = 4000;

/// JavaScript's `\s` and `String.prototype.trimEnd` set (ECMA-262
/// WhiteSpace and LineTerminator). It differs from Rust's
/// `char::is_whitespace`: it has U+FEFF and not U+0085.
pub fn js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'
            | '\u{000A}'
            | '\u{000B}'
            | '\u{000C}'
            | '\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// Whether a field's text may be read for the Shift decision at all.
/// GNOME reads it for every `AUTO_CAPITALIZATION` or `TITLECASE` field;
/// Tuna also never reads password, PIN, email, URL or terminal fields,
/// nor fields marked hidden or sensitive.
pub fn auto_shift_allowed(purpose: u32, hints: u32) -> bool {
    hints & (hints::AUTO_CAPITALIZATION | hints::TITLECASE) != 0
        && hints & (hints::HIDDEN_TEXT | hints::SENSITIVE_DATA) == 0
        && !matches!(
            purpose,
            purpose::PASSWORD | purpose::PIN | purpose::EMAIL | purpose::URL | purpose::TERMINAL
        )
}

/// The level `_updateLevelFromHints`' `surrounding-text-set` handler
/// picks: `Some(true)` for shift, `Some(false)` for default, `None` when
/// the field does not ask for it. `text` is the committed surrounding
/// text (`None` when the client never sent any) and `cursor` its byte
/// offset.
///
/// keyboard.js 51.0 lines 1213-1231: no text or the cursor at 0 is the
/// first character; `TITLECASE` shifts after a space; otherwise
/// `AUTO_CAPITALIZATION` shifts when the last character before the
/// cursor, trailing whitespace trimmed, is a full stop.
pub fn auto_shift(purpose: u32, hints: u32, text: Option<&str>, cursor: usize) -> Option<bool> {
    if !auto_shift_allowed(purpose, hints) {
        return None;
    }
    // `if (!text || cursor === 0)`: the empty string is falsy too.
    let Some(text) = text.filter(|text| !text.is_empty() && cursor > 0) else {
        return Some(true);
    };
    let before = text.get(..cursor.min(text.len()))?;
    if hints & hints::TITLECASE != 0 {
        // `beforeCursor.charAt(beforeCursor.length - 1) === ' '`.
        return Some(before.ends_with(' '));
    }
    // `beforeCursor.charAt(beforeCursor.trimEnd().length - 1) === '.'`.
    Some(before.trim_end_matches(js_whitespace).ends_with('.'))
}

/// `KeyboardController._previousWordPosition`: the character offset of
/// `upToCursor.search(/\s+\S+\s*$/)`, or 0 without a match. The last
/// word goes with the whitespace before and after it.
pub fn previous_word_position(before: &str) -> usize {
    let chars: Vec<char> = before.chars().collect();
    let mut end = chars.len();
    while end > 0 && js_whitespace(chars[end - 1]) {
        end -= 1;
    }
    let mut word = end;
    while word > 0 && !js_whitespace(chars[word - 1]) {
        word -= 1;
    }
    if word == end || word == 0 {
        return 0;
    }
    let mut start = word;
    while start > 0 && js_whitespace(chars[start - 1]) {
        start -= 1;
    }
    start
}

/// One `toggleDelete` deletion (its inner `func`, keyboard.js 51.0 lines
/// 2034-2057): `(offset, len)` in characters for `delete_surrounding`,
/// or `None` with the cursor and anchor at 0. `before` is the text up to
/// the cursor, `cursor` and `anchor` character offsets, `times` the
/// deletions made since the key went down.
pub fn delete_range(before: &str, cursor: usize, anchor: usize, times: u32) -> Option<(i64, u64)> {
    if cursor == 0 && anchor == 0 {
        return None;
    }
    let (cursor, anchor) = (cursor as i64, anchor as i64);
    Some(if cursor > anchor {
        (anchor - cursor, (cursor - anchor) as u64)
    } else if cursor < anchor {
        (0, (anchor - cursor) as u64)
    } else if times < BACKSPACE_WORD_DELETE_THRESHOLD {
        (-1, 1)
    } else {
        let word = cursor - previous_word_position(before) as i64;
        (-word, word as u64)
    })
}

/// mutter's `meta_wayland_text_input_focus_delete_surrounding`: a
/// character `offset` and `len` around the byte `cursor` of `text` as
/// text-input-v3 `delete_surrounding_text` byte lengths before and after
/// the cursor. `None` where mutter's `g_return_if_fail` gives up.
pub fn delete_lengths(text: &str, cursor: usize, offset: i64, len: u64) -> Option<(u32, u32)> {
    let offset = offset.min(0);
    let before = text.get(..cursor)?;
    let after = text.get(cursor..)?;
    let back = usize::try_from(-offset).ok()?;
    let before_length: usize = before.chars().rev().take(back).map(char::len_utf8).sum();
    if before.chars().rev().take(back).count() < back {
        return None;
    }
    // offset + len: the characters past the cursor (never negative for
    // `delete_range`, which deletes back to or across the cursor).
    let forward = i64::try_from(len).ok()?.checked_add(offset)?;
    let forward = usize::try_from(forward).ok()?;
    if after.chars().take(forward).count() < forward {
        return None;
    }
    let after_length: usize = after.chars().take(forward).map(char::len_utf8).sum();
    Some((
        u32::try_from(before_length).ok()?,
        u32::try_from(after_length).ok()?,
    ))
}

/// The focused field as `toggleDelete` sees it.
#[derive(Debug, Clone, Copy)]
pub struct DeleteField<'a> {
    /// Committed surrounding text with byte cursor and anchor, or `None`
    /// when the client never sent any.
    pub surrounding: Option<(&'a str, usize, usize)>,
    /// `Main.inputMethod.hasPreedit()`.
    pub preedit: bool,
    /// The input method's commits so far: one more is its answer to a
    /// key it composed with.
    pub im_commits: u64,
    /// `Clutter.InputContentPurpose.TERMINAL`.
    pub terminal: bool,
}

/// What a step of the held Backspace asks of the compositor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteOp {
    /// `keyvalPress(Clutter.KEY_BackSpace)`.
    PressBackspace,
    /// One repeat of the held BackSpace on the seat's repeat clock: the
    /// key stays down and is pressed again, as a held physical key is
    /// delivered again. The input method sees another key event; with
    /// no repeat clock of its own it would otherwise see only the one
    /// press, and a composition under it would never clear.
    RepeatBackspace,
    /// `keyvalRelease(Clutter.KEY_BackSpace)`.
    ReleaseBackspace,
    /// `delete_surrounding`, as text-input-v3 byte lengths.
    DeleteSurrounding { before: u32, after: u32 },
}

/// `KeyboardController.toggleDelete` and its `surrounding-text-set`
/// loop: while the delete key is held, each update of the field's text
/// is followed, after `KEY_RELEASE_TIMEOUT`, by the next deletion.
/// In the fallback the loop holds BackSpace instead, and the held key
/// repeats on the seat's repeat clock: GNOME's key stays down in the
/// seat, whose clock delivers it again and again, while here the one
/// press would reach the input method exactly once.
#[derive(Debug, Default)]
pub struct DeleteLoop {
    /// `_deleteEnabled`.
    enabled: bool,
    /// `_timesDeleted`.
    times: u32,
    /// `_backspacePressed`.
    backspace: bool,
    /// `_surroundingUpdateTimeoutId`'s due time; in the fallback, the
    /// next repeat of the held BackSpace.
    due: Option<Instant>,
    /// The seat's repeat timing, taken when the fallback engaged;
    /// `None` with key repeat off, when the press stands alone.
    repeat: Option<KeyRepeat>,
    /// The fallback engaged for a composition: its repeats are for the
    /// input method and end with the preedit.
    composing: bool,
    /// While composing, the input method's commit count when the last
    /// BackSpace went out: the next waits for its answer.
    sent_at: Option<u64>,
}

impl DeleteLoop {
    /// `toggleDelete(enabled)`. `field` is `None` without input-method
    /// focus. `repeat` is the seat's advertised repeat timing, or
    /// `None` with key repeat off.
    ///
    /// GNOME falls back to a held BackSpace key without input-method
    /// focus, during preedit and in a terminal. Tuna also falls back for
    /// a field that never sent surrounding text, where GNOME deletes
    /// nothing.
    pub fn toggle(
        &mut self,
        enabled: bool,
        now: Instant,
        repeat: Option<KeyRepeat>,
        field: Option<DeleteField<'_>>,
    ) -> Option<DeleteOp> {
        if self.enabled == enabled {
            return None;
        }
        self.enabled = enabled;
        self.times = 0;
        self.due = None;
        self.repeat = None;
        self.composing = false;
        self.sent_at = None;
        if enabled {
            let surrounding = field
                .filter(|field| !field.preedit && !field.terminal)
                .and_then(|field| field.surrounding);
            let Some((text, cursor, anchor)) = surrounding else {
                self.backspace = true;
                // The key stays down, so it repeats: the first repeat
                // is due after the repeat delay, the rest follow on
                // the interval (see `fire`).
                self.repeat = repeat;
                self.due = repeat.map(|repeat| now + repeat.delay);
                self.composing = field.is_some_and(|field| field.preedit);
                self.sent_at = field
                    .filter(|_| self.composing)
                    .map(|field| field.im_commits);
                return Some(DeleteOp::PressBackspace);
            };
            return self.step(text, cursor, anchor);
        }
        if std::mem::take(&mut self.backspace) {
            return Some(DeleteOp::ReleaseBackspace);
        }
        None
    }

    /// The focused field committed new surrounding text
    /// (`surrounding-text-set`): the first deletion runs at once, later
    /// ones after `KEY_RELEASE_TIMEOUT`.
    pub fn surrounding_changed(
        &mut self,
        now: Instant,
        field: Option<DeleteField<'_>>,
    ) -> Option<DeleteOp> {
        if !self.enabled || self.backspace {
            return None;
        }
        if self.times == 0 {
            let (text, cursor, anchor) = field?.surrounding?;
            return self.step(text, cursor, anchor);
        }
        self.due = Some(now + KEY_RELEASE_TIMEOUT);
        None
    }

    /// The pause ended: `func(text, cursor, cursor)`. In the fallback
    /// the repeat clock ended instead: the held BackSpace is pressed
    /// again and the next repeat is due one interval later. The field
    /// is not consulted — the key repeats wherever it is held, as a
    /// physical key does.
    pub fn fire(&mut self, now: Instant, field: Option<DeleteField<'_>>) -> Option<DeleteOp> {
        if self.due.is_none_or(|due| due > now) {
            return None;
        }
        self.due = None;
        if self.backspace {
            // Held through a composition, the repeats clear the preedit
            // and stop with it: the input method declines a BackSpace
            // with nothing to compose, and a declined synthetic repeat
            // would reach the client and delete committed text, which
            // keeps its own wl_keyboard repeat clock for the held key.
            let repeat = self.repeat?;
            if self.composing {
                // One BackSpace at a time: the next goes only after the
                // input method answered the last with a commit, and none
                // once that left no preedit. A repeat sent before the
                // answer of the one emptying the composition would be
                // declined and edit the committed text.
                let Some(field) = field else {
                    self.repeat = None;
                    return None;
                };
                if self.sent_at == Some(field.im_commits) {
                    self.due = Some(now + repeat.interval);
                    return None;
                }
                if !field.preedit {
                    self.repeat = None;
                    return None;
                }
                self.sent_at = Some(field.im_commits);
            }
            self.due = Some(now + repeat.interval);
            return Some(DeleteOp::RepeatBackspace);
        }
        let (text, cursor, _) = field?.surrounding?;
        self.step(text, cursor, cursor)
    }

    /// When the pending deletion is due.
    pub fn deadline(&self) -> Option<Instant> {
        self.due
    }

    /// Input-method focus moved to another field: a held delete stops
    /// deleting text there (GNOME's loop would go on in the new field).
    /// A held BackSpace key stays down until its release, like a
    /// physical key.
    pub fn focus_changed(&mut self) {
        if !self.backspace {
            self.enabled = false;
            self.due = None;
        }
    }

    /// The session locked or the shell went away: forget everything; the
    /// caller lifts a held BackSpace with the keyboard's other keys.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    fn step(&mut self, text: &str, cursor: usize, anchor: usize) -> Option<DeleteOp> {
        let before = text.get(..cursor)?;
        let chars = |bytes: usize| text.get(..bytes).map(|s| s.chars().count());
        let (cursor_chars, anchor_chars) = (chars(cursor)?, chars(anchor)?);
        let (offset, len) = delete_range(before, cursor_chars, anchor_chars, self.times)?;
        self.times = self.times.saturating_add(1);
        let (before, after) = delete_lengths(text, cursor, offset, len)?;
        Some(DeleteOp::DeleteSurrounding { before, after })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AUTO: u32 = hints::AUTO_CAPITALIZATION;
    const NORMAL: u32 = 0;

    fn shift(hints: u32, text: &str) -> Option<bool> {
        auto_shift(NORMAL, hints, Some(text), text.len())
    }

    #[test]
    fn sentence_start_follows_gnome_51() {
        // The first character: no text, empty text, cursor at 0.
        assert_eq!(auto_shift(NORMAL, AUTO, None, 0), Some(true));
        assert_eq!(shift(AUTO, ""), Some(true));
        assert_eq!(auto_shift(NORMAL, AUTO, Some("Hello"), 0), Some(true));
        // A full stop, with or without the whitespace after it.
        assert_eq!(shift(AUTO, "Hello."), Some(true));
        assert_eq!(shift(AUTO, "Hello. "), Some(true));
        assert_eq!(shift(AUTO, "Hello.\n\t "), Some(true));
        // Inside a sentence, after a word or a space.
        assert_eq!(shift(AUTO, "Hello"), Some(false));
        assert_eq!(shift(AUTO, "Hello "), Some(false));
        // GNOME 51 checks only for '.': not '!', '?', '…' or '。'.
        for end in ["Hi!", "Hi? ", "Hi… ", "你好。", "Hi;"] {
            assert_eq!(shift(AUTO, end), Some(false), "{end:?}");
        }
        // Only whitespace: `charAt(-1)` is '', not a full stop.
        assert_eq!(shift(AUTO, "   "), Some(false));
        // Only the text before the cursor counts.
        assert_eq!(auto_shift(NORMAL, AUTO, Some("One. two"), 5), Some(true));
        assert_eq!(auto_shift(NORMAL, AUTO, Some("One. two"), 3), Some(false));
    }

    #[test]
    fn titlecase_shifts_after_a_space_only() {
        let title = hints::TITLECASE;
        assert_eq!(shift(title, ""), Some(true));
        assert_eq!(shift(title, "Hello "), Some(true));
        assert_eq!(shift(title, "Hello"), Some(false));
        assert_eq!(shift(title, "Hello."), Some(false));
        // `=== ' '`: only U+0020, not a tab or a no-break space.
        assert_eq!(shift(title, "Hello\t"), Some(false));
        assert_eq!(shift(title, "Hello\u{a0}"), Some(false));
        // TITLECASE wins over AUTO_CAPITALIZATION, as in GNOME.
        assert_eq!(shift(title | AUTO, "Hello."), Some(false));
        assert_eq!(shift(title | AUTO, "Hello "), Some(true));
    }

    #[test]
    fn auto_shift_needs_the_hint_and_an_ordinary_field() {
        assert_eq!(shift(0, ""), None);
        assert_eq!(shift(0x2, "Hello."), None, "spellcheck alone");
        for purpose in [
            purpose::PASSWORD,
            purpose::PIN,
            purpose::EMAIL,
            purpose::URL,
            purpose::TERMINAL,
        ] {
            assert_eq!(auto_shift(purpose, AUTO, Some(""), 0), None, "{purpose}");
        }
        for private in [hints::HIDDEN_TEXT, hints::SENSITIVE_DATA] {
            assert_eq!(shift(AUTO | private, ""), None);
        }
        // Name (7) and alpha (1) fields keep it.
        assert_eq!(auto_shift(7, AUTO, Some(""), 0), Some(true));
        assert_eq!(auto_shift(1, AUTO, Some("a. "), 3), Some(true));
    }

    #[test]
    fn unicode_whitespace_is_javascripts() {
        // trimEnd drops NBSP, ideographic space, line separators and BOM.
        for space in ["\u{a0}", "\u{3000}", "\u{2028}", "\u{feff}", "\u{202f}"] {
            assert_eq!(shift(AUTO, &format!("Hi.{space}")), Some(true), "{space:?}");
        }
        // NEL (U+0085) is whitespace to Rust but not to JavaScript.
        assert!('\u{85}'.is_whitespace() && !js_whitespace('\u{85}'));
        assert_eq!(shift(AUTO, "Hi.\u{85}"), Some(false));
        // A zero-width space is not whitespace to either.
        assert_eq!(shift(AUTO, "Hi.\u{200b}"), Some(false));
        // Multi-byte text before the full stop.
        assert_eq!(shift(AUTO, "Ça va. "), Some(true));
        assert_eq!(shift(AUTO, "Ça va 😀"), Some(false));
        // A cursor inside a character is no reading at all.
        assert_eq!(auto_shift(NORMAL, AUTO, Some("é"), 1), None);
    }

    #[test]
    fn right_to_left_text_is_read_in_logical_order() {
        // Hebrew and Arabic are stored first letter first; the cursor's
        // logical "before" holds what was typed last.
        assert_eq!(shift(AUTO, "שלום. "), Some(true));
        assert_eq!(shift(AUTO, "مرحبا. "), Some(true));
        assert_eq!(shift(AUTO, "שלום "), Some(false));
        // The Arabic full stop and question mark are not '.' to GNOME.
        assert_eq!(shift(AUTO, "مرحبا\u{06d4} "), Some(false));
        assert_eq!(shift(AUTO, "مرحبا\u{061f} "), Some(false));
        // A right-to-left mark after the stop is no whitespace: no shift.
        assert_eq!(shift(AUTO, "שלום.\u{200f}"), Some(false));
    }

    #[test]
    fn previous_word_matches_the_javascript_regex() {
        // `/\s+\S+\s*$/`: the last word with the whitespace around it.
        assert_eq!(previous_word_position("hello world"), 5);
        assert_eq!(previous_word_position("hello world  "), 5);
        assert_eq!(previous_word_position("one  two three"), 8);
        // No whitespace before the last word: no match, offset 0.
        assert_eq!(previous_word_position("hello"), 0);
        assert_eq!(previous_word_position("hello   "), 0);
        assert_eq!(previous_word_position("   "), 0);
        assert_eq!(previous_word_position(""), 0);
        // Leading whitespace is the match's own \s+.
        assert_eq!(previous_word_position("  hello"), 0);
        // Characters, not bytes; JavaScript whitespace only.
        assert_eq!(previous_word_position("été café"), 3);
        assert_eq!(previous_word_position("你好\u{3000}世界"), 2);
        assert_eq!(previous_word_position("a\u{85}b"), 0);
        // Right-to-left words in logical order.
        assert_eq!(previous_word_position("שלום עולם"), 4);
    }

    #[test]
    fn delete_range_is_char_then_word_after_the_threshold() {
        let text = "one two";
        assert_eq!(delete_range(text, 7, 7, 0), Some((-1, 1)));
        assert_eq!(delete_range(text, 7, 7, 49), Some((-1, 1)));
        assert_eq!(delete_range(text, 7, 7, 50), Some((-4, 4)));
        // A selection goes first, whichever way it was made.
        assert_eq!(delete_range(text, 7, 4, 0), Some((-3, 3)));
        assert_eq!(delete_range("", 0, 3, 0), Some((0, 3)));
        assert_eq!(delete_range("", 0, 0, 0), None);
        // Past the threshold with one word left: all of it.
        assert_eq!(delete_range("hello", 5, 5, 60), Some((-5, 5)));
    }

    #[test]
    fn delete_lengths_convert_characters_to_bytes_like_mutter() {
        // "é" is two bytes, "😀" four.
        let text = "aé😀b";
        let cursor = "aé😀".len();
        assert_eq!(delete_lengths(text, cursor, -1, 1), Some((4, 0)));
        assert_eq!(delete_lengths(text, cursor, -2, 2), Some((6, 0)));
        assert_eq!(delete_lengths(text, 1, 0, 2), Some((0, 6)));
        // Out of the text: mutter's g_return_if_fail.
        assert_eq!(delete_lengths(text, 1, -2, 2), None);
        assert_eq!(delete_lengths(text, cursor, 0, 2), None);
        // A positive offset clamps to 0, as MIN (offset, 0).
        assert_eq!(delete_lengths(text, 1, 1, 1), Some((0, 2)));
    }

    fn field(text: &str) -> DeleteField<'_> {
        DeleteField {
            surrounding: Some((text, text.len(), text.len())),
            preedit: false,
            im_commits: 0,
            terminal: false,
        }
    }

    #[test]
    fn a_tap_deletes_one_character() {
        let mut held = DeleteLoop::default();
        let text = "Hi. To";
        assert_eq!(
            held.toggle(true, Instant::now(), None, Some(field(text))),
            Some(DeleteOp::DeleteSurrounding {
                before: 1,
                after: 0
            })
        );
        assert_eq!(
            held.toggle(false, Instant::now(), None, Some(field(text))),
            None
        );
        assert_eq!(held.deadline(), None);
    }

    #[test]
    fn holding_deletes_after_each_update_then_whole_words() {
        let start = Instant::now();
        let mut held = DeleteLoop::default();
        let mut text = String::from("alpha ");
        for _ in 0..12 {
            text.push_str("beta gamma ");
        }
        let op = |text: &mut String, op: Option<DeleteOp>| {
            let Some(DeleteOp::DeleteSurrounding { before, after: 0 }) = op else {
                panic!("expected a delete, got {op:?}");
            };
            text.truncate(text.len() - before as usize);
            before
        };
        let first = held.toggle(true, start, None, Some(field(&text)));
        assert_eq!(op(&mut text, first), 1);
        let mut now = start;
        let mut sizes = Vec::new();
        for _ in 0..60 {
            // The client answers; nothing happens before the pause ends.
            assert_eq!(held.surrounding_changed(now, Some(field(&text))), None);
            assert_eq!(held.deadline(), Some(now + KEY_RELEASE_TIMEOUT));
            assert_eq!(
                held.fire(now + Duration::from_millis(49), Some(field(&text))),
                None
            );
            now += KEY_RELEASE_TIMEOUT;
            let next = held.fire(now, Some(field(&text)));
            sizes.push(op(&mut text, next));
        }
        // Deletions 2 to 50 are single characters, 51 onwards words.
        assert!(sizes[..49].iter().all(|&n| n == 1), "{sizes:?}");
        assert!(sizes[49..].iter().all(|&n| n > 1), "{sizes:?}");
        // Each word goes with the whitespace before it, as the regex has.
        assert!(
            text.ends_with("beta") || text.ends_with("gamma"),
            "{text:?}"
        );
        assert_eq!(held.toggle(false, now, None, Some(field(&text))), None);
        assert_eq!(held.surrounding_changed(now, Some(field(&text))), None);
        assert_eq!(held.deadline(), None);
    }

    /// The seat's own repeat timing in these tests: GNOME's defaults,
    /// a 500 ms delay and a 30 ms interval.
    const SEAT_REPEAT: KeyRepeat = KeyRepeat {
        delay: Duration::from_millis(500),
        interval: Duration::from_millis(30),
    };

    #[test]
    fn falls_back_to_a_held_backspace_like_gnome() {
        // A held BackSpace in GNOME repeats — the seat's clock delivers
        // the key again and again — so the fallback arms that clock
        // with the press instead of pressing once and going quiet.
        let now = Instant::now();
        let mut held = DeleteLoop::default();
        assert_eq!(
            held.toggle(true, now, Some(SEAT_REPEAT), None),
            Some(DeleteOp::PressBackspace)
        );
        assert_eq!(held.deadline(), Some(now + SEAT_REPEAT.delay));
        assert_eq!(held.surrounding_changed(now, None), None);
        assert_eq!(
            held.toggle(false, now, Some(SEAT_REPEAT), None),
            Some(DeleteOp::ReleaseBackspace)
        );
        assert_eq!(held.deadline(), None);
        for fallback in [
            DeleteField {
                preedit: true,
                ..field("nihao")
            },
            DeleteField {
                terminal: true,
                ..field("ls -l")
            },
            DeleteField {
                surrounding: None,
                ..field("")
            },
        ] {
            assert_eq!(
                held.toggle(true, now, Some(SEAT_REPEAT), Some(fallback)),
                Some(DeleteOp::PressBackspace)
            );
            assert_eq!(
                held.toggle(false, now, Some(SEAT_REPEAT), Some(fallback)),
                Some(DeleteOp::ReleaseBackspace)
            );
        }
    }

    #[test]
    fn a_held_fallback_backspace_repeats_on_the_seat_clock() {
        let start = Instant::now();
        let mut held = DeleteLoop::default();
        // Preedit is the case the ibus gate holds the key through: the
        // composition only clears if the presses keep coming.
        let preedit = DeleteField {
            preedit: true,
            ..field("nihao")
        };
        assert_eq!(
            held.toggle(true, start, Some(SEAT_REPEAT), Some(preedit)),
            Some(DeleteOp::PressBackspace)
        );
        // Nothing before the delay ends, and the deadline is what
        // wakes the compositor for the first repeat.
        assert_eq!(held.deadline(), Some(start + SEAT_REPEAT.delay));
        assert_eq!(
            held.fire(
                start + SEAT_REPEAT.delay - Duration::from_millis(1),
                Some(preedit)
            ),
            None
        );
        // The first repeat at the delay, then one per interval, each
        // once the input method answered the last with a commit.
        let mut now = start + SEAT_REPEAT.delay;
        let mut answered = preedit;
        for _ in 0..8 {
            answered.im_commits += 1;
            assert_eq!(
                held.fire(now, Some(answered)),
                Some(DeleteOp::RepeatBackspace)
            );
            assert_eq!(held.deadline(), Some(now + SEAT_REPEAT.interval));
            now += SEAT_REPEAT.interval;
        }
        // Unanswered, the next repeat waits, polling on the interval.
        assert_eq!(held.fire(now, Some(answered)), None);
        assert_eq!(held.deadline(), Some(now + SEAT_REPEAT.interval));
        now += SEAT_REPEAT.interval;
        // A preedit update neither deletes nor disturbs the clock.
        answered.im_commits += 1;
        assert_eq!(held.surrounding_changed(now, Some(answered)), None);
        assert_eq!(held.deadline(), Some(now));
        assert_eq!(
            held.fire(now, Some(answered)),
            Some(DeleteOp::RepeatBackspace)
        );
        // The release lifts the key and stops the repeats.
        assert_eq!(
            held.toggle(false, now, Some(SEAT_REPEAT), Some(preedit)),
            Some(DeleteOp::ReleaseBackspace)
        );
        assert_eq!(held.deadline(), None);
        assert_eq!(
            held.fire(now + Duration::from_secs(10), Some(preedit)),
            None
        );
    }

    #[test]
    fn held_through_a_composition_the_repeats_end_with_the_preedit() {
        let start = Instant::now();
        let mut held = DeleteLoop::default();
        let preedit = DeleteField {
            preedit: true,
            ..field("TuNAs")
        };
        assert_eq!(
            held.toggle(true, start, Some(SEAT_REPEAT), Some(preedit)),
            Some(DeleteOp::PressBackspace)
        );
        let mut now = start + SEAT_REPEAT.delay;
        let answered = DeleteField {
            im_commits: 1,
            ..preedit
        };
        assert_eq!(
            held.fire(now, Some(answered)),
            Some(DeleteOp::RepeatBackspace)
        );
        // The answer to that repeat emptied the composition.
        let committed = DeleteField {
            im_commits: 2,
            ..field("TuNAs")
        };
        // The preedit is gone: no repeat reaches the committed text, and
        // nothing is due until the release, which lifts the key.
        now += SEAT_REPEAT.interval;
        assert_eq!(held.fire(now, Some(committed)), None);
        assert_eq!(held.deadline(), None);
        assert_eq!(
            held.fire(now + Duration::from_secs(1), Some(committed)),
            None
        );
        assert_eq!(
            held.toggle(false, now, Some(SEAT_REPEAT), Some(committed)),
            Some(DeleteOp::ReleaseBackspace)
        );
    }

    #[test]
    fn a_held_fallback_backspace_without_repeat_presses_once() {
        // Key repeat off in the seat's settings: the advertised rate is
        // 0, ordinary clients do not repeat, and neither does the
        // fallback — the single press is the whole behaviour.
        let start = Instant::now();
        let mut held = DeleteLoop::default();
        assert_eq!(
            held.toggle(true, start, None, None),
            Some(DeleteOp::PressBackspace)
        );
        assert_eq!(held.deadline(), None);
        assert_eq!(held.fire(start + Duration::from_secs(10), None), None);
        assert_eq!(
            held.toggle(false, start, None, None),
            Some(DeleteOp::ReleaseBackspace)
        );
    }

    #[test]
    fn an_empty_field_waits_for_text_and_focus_changes_stop_it() {
        let now = Instant::now();
        let mut held = DeleteLoop::default();
        assert_eq!(held.toggle(true, now, None, Some(field(""))), None);
        // `_timesDeleted === 0`: the first text update deletes at once.
        assert_eq!(
            held.surrounding_changed(now, Some(field("ab"))),
            Some(DeleteOp::DeleteSurrounding {
                before: 1,
                after: 0
            })
        );
        assert_eq!(held.surrounding_changed(now, Some(field("a"))), None);
        held.focus_changed();
        assert_eq!(held.deadline(), None);
        assert_eq!(held.fire(now + KEY_RELEASE_TIMEOUT, Some(field("a"))), None);
        assert_eq!(held.surrounding_changed(now, Some(field("x"))), None);
        // The release that follows changes nothing.
        assert_eq!(held.toggle(false, now, None, Some(field("x"))), None);
    }

    #[test]
    fn a_selection_goes_first_then_the_pause_ignores_the_anchor() {
        let now = Instant::now();
        let mut held = DeleteLoop::default();
        let text = "one two";
        let selected = DeleteField {
            surrounding: Some((text, 7, 4)),
            ..field(text)
        };
        assert_eq!(
            held.toggle(true, now, None, Some(selected)),
            Some(DeleteOp::DeleteSurrounding {
                before: 3,
                after: 0
            })
        );
        let left = DeleteField {
            surrounding: Some(("one ", 4, 0)),
            ..field(text)
        };
        assert_eq!(held.surrounding_changed(now, Some(left)), None);
        // `func(text, cursor, cursor)`: one character, not the selection.
        assert_eq!(
            held.fire(now + KEY_RELEASE_TIMEOUT, Some(left)),
            Some(DeleteOp::DeleteSurrounding {
                before: 1,
                after: 0
            })
        );
    }
}
