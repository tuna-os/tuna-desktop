//! Clipboard history (#1556, `docs/design/clipboard-history.md`), after
//! GNOME's "Clipboard Feedback & History" concept (os-mockups
//! `25e84f26`). GNOME Shell 51 has none, so it is off until the shell
//! sends `SetClipboardHistory` from `org.tuna.shell.clipboard`.
//!
//! The history never reads the clipboard itself: it keeps the copy the
//! [`ClipboardManager`](crate::clipboard_manager::ClipboardManager)
//! already makes of each client selection to retain it (P-SY-11), and
//! only text. It lives in memory only. The shell is sent redacted
//! [`ClipItem`] previews, never a sensitive selection's bytes.
//!
//! Not recorded: anything while the history is off or the lock screen is
//! up; a selection whose source offers a password manager's hint type
//! ([`SENSITIVE_TYPES`]); the compositor's own selections (a retained
//! copy, a history entry, a RemoteDesktop session's); empty or
//! whitespace-only text; text over [`MAX_ENTRY_BYTES`] (a truncated copy
//! must never be pasted back as if it were whole). Copying text already
//! in the history moves that entry to the top.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use tuna_shell_control::{ClipItem, ClipKind, MAX_CLIP_ITEMS, MAX_CLIP_PREVIEW};

/// Offered types that mark a selection as sensitive: KDE's password
/// manager hint (KeePassXC, KDE apps; Klipper skips such items) and the
/// nspasteboard.org concealed type (macOS conventions, also offered by
/// cross-platform password managers). Offering the type is enough; its
/// value is never read.
pub(crate) const SENSITIVE_TYPES: [&str; 3] = [
    "x-kde-passwordManagerHint",
    "application/x-nspasteboard-concealed-type",
    "org.nspasteboard.ConcealedType",
];

/// Text types the history keeps (the retention list's text types).
const TEXT_TYPES: [&str; 2] = ["text/plain;charset=utf-8", "text/plain"];

/// The types a history entry offers when it is the clipboard again.
pub(crate) const OFFERED_TEXT_TYPES: [&str; 2] = TEXT_TYPES;

/// The largest text the history keeps.
pub(crate) const MAX_ENTRY_BYTES: usize = 1024 * 1024;

/// The most memory all entries together hold; the oldest go first.
pub(crate) const MAX_TOTAL_BYTES: usize = 64 * 1024 * 1024;

/// Whether any offered type marks the selection sensitive.
pub(crate) fn is_sensitive(mime_types: &[String]) -> bool {
    mime_types
        .iter()
        .any(|offered| SENSITIVE_TYPES.contains(&offered.as_str()))
}

/// The settings the shell sends (`org.tuna.shell.clipboard`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Settings {
    pub enabled: bool,
    pub max_items: usize,
    /// `None`: entries stay until pushed out.
    pub max_age: Option<Duration>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            max_items: 25,
            max_age: Some(Duration::from_secs(3 * 3600)),
        }
    }
}

impl Settings {
    pub(crate) fn from_wire(enabled: bool, max_items: u32, max_age_secs: u32) -> Self {
        Self {
            enabled,
            max_items: (max_items as usize).clamp(1, MAX_CLIP_ITEMS),
            max_age: (max_age_secs > 0).then(|| Duration::from_secs(u64::from(max_age_secs))),
        }
    }
}

struct Entry {
    id: u64,
    data: Arc<[u8]>,
    copied_at: SystemTime,
    recorded: Instant,
}

impl Entry {
    fn item(&self) -> ClipItem {
        ClipItem {
            id: self.id,
            kind: ClipKind::Text,
            preview: preview(&self.data),
            copied_at: unix_secs(self.copied_at),
        }
    }
}

/// What the clipboard holds now, as the shell may see it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Current {
    Empty,
    /// A client selection whose copy has not finished (or will not be
    /// made: no supported type).
    Offered {
        kind: ClipKind,
        copied_at: SystemTime,
    },
    /// A text the history knows: its entry.
    Entry(u64),
    /// Text outside the history (the history is off, or it was too big,
    /// or copied while locked): its preview.
    Text {
        preview: String,
        copied_at: SystemTime,
    },
}

/// A client selection's copy waiting to be recorded.
struct Pending {
    generation: u64,
    sensitive: bool,
    locked: bool,
    copied_at: SystemTime,
}

pub(crate) struct ClipboardHistory {
    settings: Settings,
    entries: VecDeque<Entry>,
    next_id: u64,
    current: Current,
    pending: Option<Pending>,
    locked: bool,
    /// Whether the shell has to be told.
    dirty: bool,
}

impl Default for ClipboardHistory {
    fn default() -> Self {
        Self {
            settings: Settings::default(),
            entries: VecDeque::new(),
            next_id: 1,
            current: Current::Empty,
            pending: None,
            locked: false,
            dirty: true,
        }
    }
}

impl ClipboardHistory {
    #[cfg(test)]
    pub(crate) fn settings(&self) -> Settings {
        self.settings
    }

    pub(crate) fn set_settings(&mut self, settings: Settings, now: Instant) {
        if settings == self.settings {
            return;
        }
        self.settings = settings;
        if !settings.enabled {
            self.clear();
        }
        self.trim();
        self.expire(now);
        self.dirty = true;
    }

    /// The lock screen came up or went away. Nothing is recorded while
    /// it is up.
    pub(crate) fn set_locked(&mut self, locked: bool) {
        self.locked = locked;
    }

    /// A client took the clipboard with `mime_types`, as selection
    /// `generation` (`None`: it cleared it).
    pub(crate) fn client_selection(&mut self, generation: u64, mime_types: Option<&[String]>) {
        self.dirty = true;
        let Some(mime_types) = mime_types else {
            self.pending = None;
            return;
        };
        let sensitive = is_sensitive(mime_types);
        let kind = if sensitive {
            ClipKind::Sensitive
        } else if mime_types.iter().any(|t| TEXT_TYPES.contains(&t.as_str())) {
            ClipKind::Text
        } else if mime_types.iter().any(|t| t.starts_with("image/")) {
            ClipKind::Image
        } else {
            ClipKind::Other
        };
        let copied_at = SystemTime::now();
        self.current = Current::Offered { kind, copied_at };
        self.pending = Some(Pending {
            generation,
            sensitive,
            locked: self.locked,
            copied_at,
        });
    }

    /// The clipboard went empty (its owner left with nothing retained,
    /// or the user cleared it).
    pub(crate) fn cleared(&mut self) {
        self.pending = None;
        self.current = Current::Empty;
        self.dirty = true;
    }

    /// A RemoteDesktop session took the clipboard: shown, never kept.
    pub(crate) fn remote_selection(&mut self) {
        self.pending = None;
        self.current = Current::Offered {
            kind: ClipKind::Other,
            copied_at: SystemTime::now(),
        };
        self.dirty = true;
    }

    /// The copy of selection `generation` finished: record it.
    pub(crate) fn copied(
        &mut self,
        generation: u64,
        mime_type: &str,
        data: &Arc<[u8]>,
        now: Instant,
    ) {
        let Some(pending) = self.pending.take_if(|p| p.generation == generation) else {
            return;
        };
        self.dirty = true;
        if pending.sensitive || !TEXT_TYPES.contains(&mime_type) {
            return;
        }
        let blank = data.iter().all(u8::is_ascii_whitespace);
        if blank {
            return;
        }
        let keep = self.settings.enabled && !pending.locked && data.len() <= MAX_ENTRY_BYTES;
        if !keep {
            self.current = Current::Text {
                preview: preview(data),
                copied_at: pending.copied_at,
            };
            return;
        }
        let id = self.insert(data.clone(), pending.copied_at, now);
        self.current = Current::Entry(id);
    }

    /// Put `data` at the top: an entry with the same bytes moves there.
    fn insert(&mut self, data: Arc<[u8]>, copied_at: SystemTime, now: Instant) -> u64 {
        if let Some(index) = self.entries.iter().position(|e| e.data == data) {
            let mut entry = self.entries.remove(index).expect("index from position");
            entry.copied_at = copied_at;
            entry.recorded = now;
            let id = entry.id;
            self.entries.push_front(entry);
            return id;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.entries.push_front(Entry {
            id,
            data,
            copied_at,
            recorded: now,
        });
        self.trim();
        id
    }

    /// Drop the oldest entries past `max-items` or the memory budget.
    fn trim(&mut self) {
        while self.entries.len() > self.settings.max_items
            || self.entries.iter().map(|e| e.data.len()).sum::<usize>() > MAX_TOTAL_BYTES
        {
            if let Some(entry) = self.entries.pop_back() {
                self.forget_entry(entry);
            }
        }
    }

    fn forget_entry(&mut self, entry: Entry) {
        if self.current == Current::Entry(entry.id) {
            // Still the clipboard (the compositor serves it): show it,
            // outside the history.
            self.current = Current::Text {
                preview: preview(&entry.data),
                copied_at: entry.copied_at,
            };
        }
        self.dirty = true;
    }

    /// Drop entries older than `max-age`.
    pub(crate) fn expire(&mut self, now: Instant) {
        let Some(max_age) = self.settings.max_age else {
            return;
        };
        while self
            .entries
            .back()
            .is_some_and(|e| now.saturating_duration_since(e.recorded) >= max_age)
        {
            if let Some(entry) = self.entries.pop_back() {
                self.forget_entry(entry);
            }
        }
        // Entries move to the front when copied again, so the back is
        // always the oldest; nothing else can be due.
    }

    /// When the oldest entry expires.
    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        let max_age = self.settings.max_age?;
        self.entries.back().map(|e| e.recorded + max_age)
    }

    /// The entry `id`'s bytes, to make it the clipboard again; it moves
    /// to the top.
    pub(crate) fn activate(&mut self, id: u64, now: Instant) -> Option<Arc<[u8]>> {
        let data = self.entries.iter().find(|e| e.id == id)?.data.clone();
        self.insert(data.clone(), SystemTime::now(), now);
        self.pending = None;
        self.current = Current::Entry(id);
        self.dirty = true;
        Some(data)
    }

    /// The bytes of entry `id`, while it exists.
    pub(crate) fn data(&self, id: u64) -> Option<Arc<[u8]>> {
        self.entries
            .iter()
            .find(|e| e.id == id)
            .map(|e| e.data.clone())
    }

    pub(crate) fn remove(&mut self, id: u64) {
        if let Some(index) = self.entries.iter().position(|e| e.id == id) {
            let entry = self.entries.remove(index).expect("index from position");
            self.forget_entry(entry);
        }
    }

    /// Drop every entry; the clipboard is kept.
    pub(crate) fn clear(&mut self) {
        while let Some(entry) = self.entries.pop_back() {
            self.forget_entry(entry);
        }
    }

    /// What to send the shell, once per change.
    pub(crate) fn take_update(&mut self) -> Option<(Option<ClipItem>, Vec<ClipItem>)> {
        if !std::mem::take(&mut self.dirty) {
            return None;
        }
        Some((self.current_item(), self.items()))
    }

    pub(crate) fn items(&self) -> Vec<ClipItem> {
        self.entries.iter().map(Entry::item).collect()
    }

    pub(crate) fn current_item(&self) -> Option<ClipItem> {
        match &self.current {
            Current::Empty => None,
            Current::Offered { kind, copied_at } => Some(ClipItem {
                id: 0,
                kind: *kind,
                preview: String::new(),
                copied_at: unix_secs(*copied_at),
            }),
            Current::Entry(id) => self.entries.iter().find(|e| e.id == *id).map(Entry::item),
            Current::Text { preview, copied_at } => Some(ClipItem {
                id: 0,
                kind: ClipKind::Text,
                preview: preview.clone(),
                copied_at: unix_secs(*copied_at),
            }),
        }
    }
}

/// The start of `data` as text, at most [`MAX_CLIP_PREVIEW`] bytes cut
/// at a character boundary; invalid UTF-8 is replaced.
pub(crate) fn preview(data: &[u8]) -> String {
    let head = &data[..data.len().min(MAX_CLIP_PREVIEW)];
    let mut text = String::from_utf8_lossy(head).into_owned();
    if text.len() > MAX_CLIP_PREVIEW {
        let mut end = MAX_CLIP_PREVIEW;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    // A character cut at the byte limit decodes as U+FFFD: drop it.
    if data.len() > MAX_CLIP_PREVIEW && text.ends_with('\u{FFFD}') {
        text.pop();
    }
    text
}

fn unix_secs(at: SystemTime) -> i64 {
    at.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

impl crate::State {
    /// The clipboard manager finished the current selection's copy:
    /// offer it to the history (from `retain_clipboard`).
    pub(crate) fn record_clipboard_copy(&mut self) {
        let Some(saved) = self.clipboard_manager.finished() else {
            return;
        };
        self.clipboard_history.copied(
            saved.generation,
            &saved.mime_type,
            &saved.data,
            Instant::now(),
        );
    }

    /// The shell asked to act on the history.
    pub(crate) fn clipboard_history_action(
        &mut self,
        action: tuna_shell_control::ClipboardHistoryAction,
    ) {
        use smithay::wayland::selection::data_device::{
            clear_data_device_selection, set_data_device_selection,
        };
        use tuna_shell_control::ClipboardHistoryAction as A;
        let now = Instant::now();
        match action {
            A::Activate { id } => {
                if self.clipboard_history.activate(id, now).is_none() {
                    return;
                }
                // The entry replaces whatever owned the clipboard; any
                // copy of the old owner is dropped with it.
                self.clipboard_manager.forget();
                let mime_types: Vec<String> =
                    OFFERED_TEXT_TYPES.iter().map(|t| (*t).to_owned()).collect();
                set_data_device_selection(
                    &self.dh,
                    &self.seat,
                    mime_types.clone(),
                    crate::clipboard_manager::CompositorSelection::History(id),
                );
                self.remote_clipboard.client_selection(Some(mime_types));
                eprintln!("tuna-compositor: clipboard history entry {id} is the clipboard");
            }
            A::Remove { id } => self.clipboard_history.remove(id),
            A::Clear => self.clipboard_history.clear(),
            A::ClearCurrent => {
                self.clipboard_manager.forget();
                clear_data_device_selection(&self.dh, &self.seat);
                self.remote_clipboard.client_selection(None);
                self.clipboard_history.cleared();
            }
        }
    }

    /// A client pastes history entry `id`.
    pub(crate) fn serve_clipboard_history(
        &mut self,
        id: u64,
        mime_type: &str,
        fd: std::os::fd::OwnedFd,
    ) -> bool {
        if !OFFERED_TEXT_TYPES.contains(&mime_type) {
            return false;
        }
        match self.clipboard_history.data(id) {
            Some(data) => self.clipboard_manager.serve_bytes(data, fd),
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on() -> ClipboardHistory {
        let mut history = ClipboardHistory::default();
        history.set_settings(Settings::from_wire(true, 25, 3600), Instant::now());
        history
    }

    fn types(list: &[&str]) -> Vec<String> {
        list.iter().map(|t| (*t).to_owned()).collect()
    }

    fn copy(
        history: &mut ClipboardHistory,
        generation: u64,
        offered: &[&str],
        text: &str,
        now: Instant,
    ) {
        history.client_selection(generation, Some(&types(offered)));
        let data: Arc<[u8]> = text.as_bytes().into();
        history.copied(generation, "text/plain;charset=utf-8", &data, now);
    }

    const TEXT: &[&str] = &["text/plain;charset=utf-8", "text/plain"];

    fn previews(history: &ClipboardHistory) -> Vec<String> {
        history.items().into_iter().map(|i| i.preview).collect()
    }

    #[test]
    fn off_by_default_and_records_nothing() {
        let mut history = ClipboardHistory::default();
        assert!(!history.settings().enabled);
        copy(&mut history, 1, TEXT, "alpha", Instant::now());
        assert!(history.items().is_empty());
        // The current clipboard is still shown.
        let current = history.current_item().unwrap();
        assert_eq!(
            (current.id, current.kind, current.preview.as_str()),
            (0, ClipKind::Text, "alpha")
        );
    }

    #[test]
    fn records_newest_first_and_moves_repeats_to_the_top() {
        let mut history = on();
        let now = Instant::now();
        copy(&mut history, 1, TEXT, "alpha", now);
        copy(&mut history, 2, TEXT, "beta", now);
        copy(&mut history, 3, TEXT, "gamma", now);
        assert_eq!(previews(&history), ["gamma", "beta", "alpha"]);
        copy(&mut history, 4, TEXT, "alpha", now);
        assert_eq!(previews(&history), ["alpha", "gamma", "beta"]);
        assert_eq!(history.current_item().unwrap().preview, "alpha");
        assert_eq!(history.current_item().unwrap().id, history.items()[0].id);
    }

    #[test]
    fn a_stale_or_unknown_copy_is_not_recorded() {
        let mut history = on();
        history.client_selection(2, Some(&types(TEXT)));
        let data: Arc<[u8]> = b"old"[..].into();
        history.copied(1, "text/plain", &data, Instant::now());
        assert!(history.items().is_empty());
        // An image is shown as the clipboard but not kept.
        history.client_selection(3, Some(&types(&["image/png"])));
        history.copied(3, "image/png", &data, Instant::now());
        assert!(history.items().is_empty());
        assert_eq!(history.current_item().unwrap().kind, ClipKind::Image);
    }

    #[test]
    fn sensitive_hints_are_never_recorded_or_previewed() {
        for hint in SENSITIVE_TYPES {
            let mut history = on();
            copy(
                &mut history,
                1,
                &["text/plain;charset=utf-8", hint],
                "hunter2",
                Instant::now(),
            );
            assert!(history.items().is_empty(), "{hint}");
            let current = history.current_item().unwrap();
            assert_eq!(current.kind, ClipKind::Sensitive, "{hint}");
            assert!(current.preview.is_empty(), "{hint}");
        }
    }

    #[test]
    fn nothing_is_recorded_while_locked() {
        let mut history = on();
        history.set_locked(true);
        copy(&mut history, 1, TEXT, "alpha", Instant::now());
        assert!(history.items().is_empty());
        history.set_locked(false);
        copy(&mut history, 2, TEXT, "beta", Instant::now());
        assert_eq!(previews(&history), ["beta"]);
    }

    #[test]
    fn blank_and_oversize_text_is_not_recorded() {
        let mut history = on();
        copy(&mut history, 1, TEXT, " \n\t", Instant::now());
        assert!(history.items().is_empty());
        let big = "x".repeat(MAX_ENTRY_BYTES + 1);
        copy(&mut history, 2, TEXT, &big, Instant::now());
        assert!(history.items().is_empty());
        let current = history.current_item().unwrap();
        assert_eq!(current.preview.len(), MAX_CLIP_PREVIEW);
    }

    #[test]
    fn max_items_and_max_age_drop_the_oldest() {
        let mut history = ClipboardHistory::default();
        let start = Instant::now();
        history.set_settings(Settings::from_wire(true, 2, 60), start);
        copy(&mut history, 1, TEXT, "alpha", start);
        copy(
            &mut history,
            2,
            TEXT,
            "beta",
            start + Duration::from_secs(30),
        );
        copy(
            &mut history,
            3,
            TEXT,
            "gamma",
            start + Duration::from_secs(40),
        );
        assert_eq!(previews(&history), ["gamma", "beta"]);
        assert_eq!(
            history.next_deadline(),
            Some(start + Duration::from_secs(90))
        );
        history.expire(start + Duration::from_secs(90));
        assert_eq!(previews(&history), ["gamma"]);
        history.expire(start + Duration::from_secs(100));
        assert!(history.items().is_empty());
        assert_eq!(history.next_deadline(), None);
        // The clipboard itself is not expired: it is still shown.
        assert_eq!(history.current_item().unwrap().preview, "gamma");
    }

    #[test]
    fn turning_it_off_drops_everything() {
        let mut history = on();
        copy(&mut history, 1, TEXT, "alpha", Instant::now());
        history.set_settings(Settings::from_wire(false, 25, 3600), Instant::now());
        assert!(history.items().is_empty());
    }

    #[test]
    fn activate_clear_and_remove() {
        let mut history = on();
        let now = Instant::now();
        copy(&mut history, 1, TEXT, "alpha", now);
        copy(&mut history, 2, TEXT, "beta", now);
        let alpha = history.items()[1].id;
        assert_eq!(history.activate(alpha, now).as_deref(), Some(&b"alpha"[..]));
        assert_eq!(previews(&history), ["alpha", "beta"]);
        assert_eq!(history.current_item().unwrap().id, alpha);
        assert!(history.activate(999, now).is_none());
        let beta = history.items()[1].id;
        history.remove(beta);
        assert_eq!(previews(&history), ["alpha"]);
        history.clear();
        assert!(history.items().is_empty());
        // Clear All keeps the clipboard.
        assert_eq!(history.current_item().unwrap().preview, "alpha");
        history.cleared();
        assert!(history.current_item().is_none());
    }

    #[test]
    fn updates_are_sent_once_per_change() {
        let mut history = on();
        assert!(history.take_update().is_some());
        assert!(history.take_update().is_none());
        copy(&mut history, 1, TEXT, "alpha", Instant::now());
        let (current, items) = history.take_update().unwrap();
        assert_eq!(current.unwrap().preview, "alpha");
        assert_eq!(items.len(), 1);
        assert!(history.take_update().is_none());
    }

    #[test]
    fn preview_is_bounded_at_a_character_boundary() {
        let text = "é".repeat(MAX_CLIP_PREVIEW);
        let cut = preview(text.as_bytes());
        assert!(cut.len() <= MAX_CLIP_PREVIEW);
        assert!(cut.chars().all(|c| c == 'é'));
        assert_eq!(preview(b"short"), "short");
    }
}
