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
//! A selection whose source offers a password manager's hint type
//! ([`SENSITIVE_TYPES`]) is kept as the mockup draws it: masked (its
//! preview is never sent), shown once on request
//! ([`ClipboardHistory::reveal`]), and dropped after
//! `sensitive-max-age` (5 minutes) or when the screen locks. The owner
//! chose this over never keeping it (2026-12-09). It is never exposed to
//! other clients (the planned D-Bus API, #1651, leaves it out).
//!
//! Not recorded: anything while the history is off or the lock screen is
//! up; the compositor's own selections (a retained copy, a history entry,
//! a RemoteDesktop session's); empty or whitespace-only text; text over
//! [`MAX_ENTRY_BYTES`] (a truncated copy must never be pasted back as if
//! it were whole). Copying text already in the history moves that entry
//! to the top.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use tuna_shell_control::{ClipItem, ClipKind, MAX_CLIP_ITEMS, MAX_CLIP_PREVIEW, MAX_CLIP_REVEAL};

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

/// What a sensitive entry also offers when it is the clipboard again, so
/// other clipboard managers keep treating it as a secret: KDE's hint,
/// whose value is `secret`.
pub(crate) const SENSITIVE_HINT: (&str, &[u8]) = ("x-kde-passwordManagerHint", b"secret");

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
    /// How long a sensitive entry stays.
    pub sensitive_max_age: Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            max_items: 25,
            max_age: Some(Duration::from_secs(3 * 3600)),
            sensitive_max_age: Duration::from_secs(5 * 60),
        }
    }
}

impl Settings {
    pub(crate) fn from_wire(
        enabled: bool,
        max_items: u32,
        max_age_secs: u32,
        sensitive_max_age_secs: u32,
    ) -> Self {
        let max_age = (max_age_secs > 0).then(|| Duration::from_secs(u64::from(max_age_secs)));
        // Never longer than ordinary entries stay.
        let sensitive = Duration::from_secs(u64::from(sensitive_max_age_secs.max(1)));
        Self {
            enabled,
            max_items: (max_items as usize).clamp(1, MAX_CLIP_ITEMS),
            max_age,
            sensitive_max_age: max_age.map_or(sensitive, |max| sensitive.min(max)),
        }
    }

    /// How long an entry stays.
    fn age_limit(&self, sensitive: bool) -> Option<Duration> {
        if sensitive {
            Some(self.sensitive_max_age)
        } else {
            self.max_age
        }
    }
}

/// One public history item as `org.tuna.Shell.ClipboardHistory1.List`
/// returns it (never sensitive).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DbusClipItem {
    pub id: u64,
    pub kind: &'static str,
    pub copied_at: i64,
    pub preview: String,
    pub mime_type: String,
    pub size: u64,
}

struct Entry {
    id: u64,
    mime_type: String,
    data: Arc<[u8]>,
    copied_at: SystemTime,
    recorded: Instant,
    sensitive: bool,
}

impl Entry {
    fn item(&self) -> ClipItem {
        ClipItem {
            id: self.id,
            kind: if self.sensitive {
                ClipKind::Sensitive
            } else {
                ClipKind::Text
            },
            preview: if self.sensitive {
                String::new()
            } else {
                preview(&self.data)
            },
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
    /// Bumped whenever non-sensitive history items change (#1651).
    dbus_generation: u64,
    dbus_dirty: bool,
    /// Sensitive texts the shell asked to show, not yet sent.
    reveals: Vec<(u64, String)>,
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
            dbus_generation: 0,
            dbus_dirty: false,
            reveals: Vec::new(),
        }
    }
}

impl ClipboardHistory {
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
    /// it is up, and locking drops every sensitive entry.
    pub(crate) fn set_locked(&mut self, locked: bool) {
        if locked && !self.locked {
            self.reveals.clear();
            let mut index = 0;
            while index < self.entries.len() {
                if self.entries[index].sensitive {
                    let entry = self.entries.remove(index).expect("index in range");
                    self.forget_entry(entry);
                } else {
                    index += 1;
                }
            }
        }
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
        if !TEXT_TYPES.contains(&mime_type) {
            return;
        }
        let blank = data.iter().all(u8::is_ascii_whitespace);
        if blank {
            return;
        }
        let keep = self.settings.enabled && !pending.locked && data.len() <= MAX_ENTRY_BYTES;
        if !keep {
            // A sensitive copy stays shown as `Offered` (masked).
            if !pending.sensitive {
                self.current = Current::Text {
                    preview: preview(data),
                    copied_at: pending.copied_at,
                };
            }
            return;
        }
        let id = self.insert(
            mime_type.to_owned(),
            data.clone(),
            pending.copied_at,
            now,
            pending.sensitive,
        );
        self.current = Current::Entry(id);
    }

    /// Put `data` at the top: an entry with the same bytes moves there.
    fn insert(
        &mut self,
        mime_type: String,
        data: Arc<[u8]>,
        copied_at: SystemTime,
        now: Instant,
        sensitive: bool,
    ) -> u64 {
        if let Some(index) = self.entries.iter().position(|e| e.data == data) {
            let mut entry = self.entries.remove(index).expect("index from position");
            let was_sensitive = entry.sensitive;
            entry.mime_type = mime_type;
            entry.copied_at = copied_at;
            entry.recorded = now;
            // Once marked sensitive, the same text stays masked.
            entry.sensitive |= sensitive;
            if !was_sensitive || !entry.sensitive {
                self.dbus_dirty = true;
            }
            let id = entry.id;
            self.entries.push_front(entry);
            return id;
        }
        let id = self.next_id;
        self.next_id += 1;
        if !sensitive {
            self.dbus_dirty = true;
        }
        self.entries.push_front(Entry {
            id,
            mime_type,
            data,
            copied_at,
            recorded: now,
            sensitive,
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
            // outside the history, masked when sensitive.
            self.current = if entry.sensitive {
                Current::Offered {
                    kind: ClipKind::Sensitive,
                    copied_at: entry.copied_at,
                }
            } else {
                Current::Text {
                    preview: preview(&entry.data),
                    copied_at: entry.copied_at,
                }
            };
        }
        if !entry.sensitive {
            self.dbus_dirty = true;
        }
        self.reveals.retain(|(id, _)| *id != entry.id);
        self.dirty = true;
    }

    /// Drop entries past `max-age` (`sensitive-max-age` for sensitive
    /// ones).
    pub(crate) fn expire(&mut self, now: Instant) {
        let mut index = 0;
        while index < self.entries.len() {
            let entry = &self.entries[index];
            let due = self
                .settings
                .age_limit(entry.sensitive)
                .is_some_and(|limit| now.saturating_duration_since(entry.recorded) >= limit);
            if due {
                let entry = self.entries.remove(index).expect("index in range");
                self.forget_entry(entry);
            } else {
                index += 1;
            }
        }
    }

    /// When the next entry expires.
    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        self.entries
            .iter()
            .filter_map(|e| Some(e.recorded + self.settings.age_limit(e.sensitive)?))
            .min()
    }

    /// Whether entry `id` is sensitive.
    pub(crate) fn is_sensitive_entry(&self, id: u64) -> bool {
        self.entries.iter().any(|e| e.id == id && e.sensitive)
    }

    /// Queue sensitive entry `id`'s text for the shell, once: at most
    /// `MAX_CLIP_REVEAL` bytes, cut at a character boundary. Nothing for
    /// an ordinary entry (its preview is already shown) or while locked.
    pub(crate) fn reveal(&mut self, id: u64) {
        if self.locked {
            return;
        }
        let Some(entry) = self.entries.iter().find(|e| e.id == id && e.sensitive) else {
            return;
        };
        let head = &entry.data[..entry.data.len().min(MAX_CLIP_REVEAL)];
        let mut text = String::from_utf8_lossy(head).into_owned();
        while text.len() > MAX_CLIP_REVEAL {
            text.pop();
        }
        self.reveals.push((id, text));
    }

    /// Revealed texts to send the shell.
    pub(crate) fn take_reveals(&mut self) -> Vec<(u64, String)> {
        std::mem::take(&mut self.reveals)
    }

    /// The entry `id`'s bytes, to make it the clipboard again; it moves
    /// to the top.
    pub(crate) fn activate(&mut self, id: u64, now: Instant) -> Option<Arc<[u8]>> {
        let entry = self.entries.iter().find(|e| e.id == id)?;
        let (mime_type, data, sensitive) =
            (entry.mime_type.clone(), entry.data.clone(), entry.sensitive);
        self.insert(mime_type, data.clone(), SystemTime::now(), now, sensitive);
        self.pending = None;
        self.current = Current::Entry(id);
        self.dirty = true;
        Some(data)
    }

    /// Whether a non-sensitive entry with `id` exists for D-Bus clients.
    pub(crate) fn contains_public(&self, id: u64) -> bool {
        self.entries.iter().any(|e| e.id == id && !e.sensitive)
    }

    /// Non-sensitive entries newest first for `org.tuna.Shell.ClipboardHistory1.List`.
    pub(crate) fn dbus_list(&self, offset: u32, limit: u32) -> Vec<DbusClipItem> {
        let limit = (limit as usize).min(MAX_CLIP_ITEMS);
        self.entries
            .iter()
            .filter(|e| !e.sensitive)
            .skip(offset as usize)
            .take(limit)
            .map(|e| DbusClipItem {
                id: e.id,
                kind: if is_url_bytes(&e.data) { "url" } else { "text" },
                copied_at: unix_secs(e.copied_at),
                preview: preview(&e.data),
                mime_type: e.mime_type.clone(),
                size: e.data.len() as u64,
            })
            .collect()
    }

    /// One non-sensitive entry's bytes in `mime_type`, for D-Bus `Get`.
    pub(crate) fn dbus_get(&self, id: u64, mime_type: &str) -> Option<Arc<[u8]>> {
        let entry = self.entries.iter().find(|e| e.id == id && !e.sensitive)?;
        if entry.mime_type == mime_type || OFFERED_TEXT_TYPES.contains(&mime_type) {
            (entry.data.len() <= MAX_ENTRY_BYTES).then(|| entry.data.clone())
        } else {
            None
        }
    }

    /// Delete one non-sensitive entry for D-Bus `Delete`.
    pub(crate) fn dbus_delete(&mut self, id: u64) -> bool {
        let Some(index) = self.entries.iter().position(|e| e.id == id && !e.sensitive) else {
            return false;
        };
        let entry = self.entries.remove(index).expect("index from position");
        self.forget_entry(entry);
        true
    }

    /// Next D-Bus `Changed` generation if non-sensitive items changed.
    pub(crate) fn take_dbus_changed(&mut self) -> Option<u64> {
        if !std::mem::take(&mut self.dbus_dirty) {
            return None;
        }
        self.dbus_generation += 1;
        Some(self.dbus_generation)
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

/// One line of text that is a web, FTP or mail address.
pub(crate) fn is_url(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() || text.contains(char::is_whitespace) {
        return false;
    }
    ["http://", "https://", "ftp://", "mailto:"]
        .iter()
        .any(|scheme| {
            text.len() > scheme.len() && text[..scheme.len()].eq_ignore_ascii_case(scheme)
        })
}

fn is_url_bytes(data: &[u8]) -> bool {
    std::str::from_utf8(data).is_ok_and(is_url)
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
                let mut mime_types: Vec<String> =
                    OFFERED_TEXT_TYPES.iter().map(|t| (*t).to_owned()).collect();
                if self.clipboard_history.is_sensitive_entry(id) {
                    mime_types.push(SENSITIVE_HINT.0.to_owned());
                }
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
            A::Reveal { id } => self.clipboard_history.reveal(id),
        }
    }

    /// A client pastes history entry `id`.
    pub(crate) fn serve_clipboard_history(
        &mut self,
        id: u64,
        mime_type: &str,
        fd: std::os::fd::OwnedFd,
    ) -> bool {
        if mime_type == SENSITIVE_HINT.0 && self.clipboard_history.is_sensitive_entry(id) {
            return self
                .clipboard_manager
                .serve_bytes(Arc::from(SENSITIVE_HINT.1), fd);
        }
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
        history.set_settings(Settings::from_wire(true, 25, 3600, 300), Instant::now());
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

    const SECRET: &[&str] = &["text/plain", "x-kde-passwordManagerHint"];

    #[test]
    fn sensitive_copies_are_kept_masked_and_never_previewed() {
        for hint in SENSITIVE_TYPES {
            let mut history = on();
            let offered = ["text/plain;charset=utf-8", hint];
            copy(&mut history, 1, &offered, "hunter2", Instant::now());
            let items = history.items();
            assert_eq!(items.len(), 1, "{hint}");
            assert_eq!(items[0].kind, ClipKind::Sensitive, "{hint}");
            assert!(items[0].preview.is_empty(), "{hint}");
            let current = history.current_item().unwrap();
            assert_eq!(current.kind, ClipKind::Sensitive, "{hint}");
            assert_eq!(current.id, items[0].id, "{hint}");
            assert!(current.preview.is_empty(), "{hint}");
            assert!(!format!("{:?}", history.take_update()).contains("hunter2"));
        }
    }

    #[test]
    fn a_sensitive_entry_is_revealed_once_and_only_on_request() {
        let mut history = on();
        copy(&mut history, 1, TEXT, "plain", Instant::now());
        copy(&mut history, 2, SECRET, "hunter2", Instant::now());
        let (secret, plain) = (history.items()[0].id, history.items()[1].id);
        assert!(history.take_reveals().is_empty());
        history.reveal(plain);
        history.reveal(999);
        assert!(
            history.take_reveals().is_empty(),
            "only sensitive entries reveal"
        );
        history.reveal(secret);
        assert_eq!(history.take_reveals(), [(secret, "hunter2".to_owned())]);
        assert!(history.take_reveals().is_empty());
    }

    #[test]
    fn sensitive_entries_expire_sooner_and_go_on_lock() {
        let mut history = ClipboardHistory::default();
        let start = Instant::now();
        history.set_settings(Settings::from_wire(true, 25, 3600, 300), start);
        copy(&mut history, 1, TEXT, "plain", start);
        copy(&mut history, 2, SECRET, "hunter2", start);
        assert_eq!(
            history.next_deadline(),
            Some(start + Duration::from_secs(300))
        );
        history.expire(start + Duration::from_secs(300));
        assert_eq!(previews(&history), ["plain"]);
        // Still the clipboard, so still shown, masked.
        let current = history.current_item().unwrap();
        assert_eq!((current.id, current.kind), (0, ClipKind::Sensitive));
        assert_eq!(
            history.next_deadline(),
            Some(start + Duration::from_secs(3600))
        );

        copy(&mut history, 3, SECRET, "hunter3", start);
        let secret = history.items()[0].id;
        assert_eq!(history.items().len(), 2);
        history.set_locked(true);
        assert_eq!(previews(&history), ["plain"]);
        history.reveal(secret);
        assert!(history.take_reveals().is_empty());
        history.set_locked(false);
    }

    #[test]
    fn sensitive_max_age_never_outlasts_max_age() {
        let settings = Settings::from_wire(true, 25, 60, 300);
        assert_eq!(settings.sensitive_max_age, Duration::from_secs(60));
        let settings = Settings::from_wire(true, 25, 0, 0);
        assert_eq!(settings.sensitive_max_age, Duration::from_secs(1));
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
        history.set_settings(Settings::from_wire(true, 2, 60, 30), start);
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
        history.set_settings(Settings::from_wire(false, 25, 3600, 300), Instant::now());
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

    #[test]
    fn dbus_list_get_delete_and_changed_exclude_sensitive_and_non_history() {
        let mut history = on();
        let now = Instant::now();
        copy(&mut history, 1, TEXT, "alpha", now);
        copy(&mut history, 2, TEXT, "https://tunaos.org", now);
        let gen1 = history.take_dbus_changed().unwrap();
        assert_eq!(gen1, 1);

        // Sensitive entry never enters D-Bus view and never bumps generation.
        copy(&mut history, 3, SECRET, "hunter2", now);
        assert_eq!(history.take_dbus_changed(), None);

        let all = history.dbus_list(0, 10);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].kind, "url");
        assert_eq!(all[0].preview, "https://tunaos.org");
        assert_eq!(all[0].mime_type, "text/plain;charset=utf-8");
        assert_eq!(all[0].size, "https://tunaos.org".len() as u64);
        assert_eq!(all[1].kind, "text");
        assert_eq!(all[1].preview, "alpha");

        // Pagination.
        assert_eq!(history.dbus_list(1, 1).len(), 1);
        assert_eq!(history.dbus_list(1, 1)[0].preview, "alpha");
        assert!(history.dbus_list(5, 10).is_empty());

        // Sensitive id is invisible to Get, contains_public, and Delete.
        let secret_id = history.items()[0].id;
        assert_eq!(history.items()[0].kind, ClipKind::Sensitive);
        assert!(!history.contains_public(secret_id));
        assert!(history
            .dbus_get(secret_id, "text/plain;charset=utf-8")
            .is_none());
        assert!(!history.dbus_delete(secret_id));

        // Ordinary entry Get checks offered MIME types.
        let url_id = all[0].id;
        assert_eq!(
            history
                .dbus_get(url_id, "text/plain;charset=utf-8")
                .as_deref(),
            Some(&b"https://tunaos.org"[..])
        );
        assert_eq!(
            history.dbus_get(url_id, "text/plain").as_deref(),
            Some(&b"https://tunaos.org"[..])
        );
        assert!(history.dbus_get(url_id, "image/png").is_none());

        // Oversize copy is current clipboard outside history, never in dbus_list.
        let big = "x".repeat(MAX_ENTRY_BYTES + 1);
        copy(&mut history, 4, TEXT, &big, now);
        assert_eq!(history.dbus_list(0, 10).len(), 2);

        // Delete removes public entry and bumps generation.
        assert!(history.dbus_delete(url_id));
        assert!(history.take_dbus_changed().is_some());
        assert_eq!(history.dbus_list(0, 10).len(), 1);
    }
}
