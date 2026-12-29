//! Windows back where they were after logout and reboot, for apps that have
//! no session support of their own.
//!
//! Apps that do (`xdg_session_manager_v1`, [`crate::xdg_session`]) restore
//! their own windows, and this stands aside for them. For the rest the
//! compositor keeps a list of what is open: app, title, place, state and
//! stacking order. At login it starts those apps again, and places each
//! window that appears as the entry it matches says. What was inside a
//! window is the app's business.
//!
//! `org.tuna.desktop.session restore-windows` turns it on, along with
//! GNOME's `org.gnome.desktop.session save-restore`. The list is
//! `$XDG_STATE_HOME/tuna/windows.json`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::xdg_session::{toplevel_from, toplevel_value, ToplevelState};

const KEY: &str = "restore-windows";
/// How long after login a new window may still be one of the saved ones.
/// Nothing is written meanwhile, so that a slow login loses nothing.
const SETTLE: Duration = Duration::from_secs(60);
/// How often the list is brought up to date.
const INTERVAL: Duration = Duration::from_secs(5);
/// Windows remembered at most.
const MOST: usize = 64;

/// Set from the moment the end of the session is asked for: apps closing
/// from then on were open, and stay in the list.
static ENDING: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_ending(ending: bool) {
    ENDING.store(ending, Ordering::Relaxed);
}

/// One window of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remembered {
    /// Its Wayland app ID.
    pub app_id: String,
    /// Its title, to tell an app's windows apart.
    pub title: String,
    /// Where it was and how.
    pub state: ToplevelState,
    /// Its place in the stacking order, which is the scrolling layout's
    /// order too.
    pub order: usize,
}

fn to_json(windows: &[Remembered]) -> String {
    let windows: Vec<Value> = windows
        .iter()
        .map(|w| {
            json!({
                "app-id": w.app_id,
                "title": w.title,
                "order": w.order,
                "window": toplevel_value(&w.state),
            })
        })
        .collect();
    json!({ "version": 1, "windows": windows }).to_string()
}

fn parse(text: &str) -> Vec<Remembered> {
    let value: Value = serde_json::from_str(text).unwrap_or_default();
    let Some(windows) = value["windows"].as_array() else {
        return Vec::new();
    };
    windows
        .iter()
        .take(MOST)
        .filter_map(|w| {
            Some(Remembered {
                app_id: w["app-id"].as_str()?.to_owned(),
                title: w["title"].as_str().unwrap_or_default().to_owned(),
                order: usize::try_from(w["order"].as_u64()?).ok()?,
                state: toplevel_from(&w["window"]),
            })
        })
        .collect()
}

/// The apps of `windows`, each once, in the windows' order.
fn apps_of(windows: &[Remembered]) -> Vec<String> {
    let mut apps: Vec<String> = Vec::new();
    for window in windows {
        if !apps.contains(&window.app_id) {
            apps.push(window.app_id.clone());
        }
    }
    apps
}

fn path() -> Option<PathBuf> {
    crate::app_restore::default_store_path().map(|p| p.with_file_name("windows.json"))
}

fn read(key_schema: &str, key: &str) -> bool {
    crate::lockdown::read_bool_via_command(
        "gsettings",
        &["get", key_schema, key],
        crate::lockdown::LOCKDOWN_READ_TIMEOUT,
    )
    .unwrap_or(false)
}

/// Whether this compositor keeps and restores windows: the hardware session
/// with both switches on. A nested run would overwrite the real list.
/// `TUNA_RESTORE_WINDOWS=1` forces it for tests, with `XDG_STATE_HOME`.
pub(crate) fn enabled() -> bool {
    if std::env::var_os("TUNA_RESTORE_WINDOWS").is_some_and(|v| v == "1") {
        return true;
    }
    crate::session_manager::logind_session_is_ours()
        && read(crate::app_restore::SCHEMA, KEY)
        && read(
            crate::app_restore::DESKTOP_SESSION_SCHEMA,
            crate::app_restore::KEY_SAVE_RESTORE,
        )
}

/// The apps to start at login.
pub(crate) fn saved_apps() -> Vec<String> {
    let text = path().and_then(|p| std::fs::read_to_string(p).ok());
    apps_of(&parse(&text.unwrap_or_default()))
}

/// The list, and what of the last session's is still to be placed.
#[derive(Debug)]
pub(crate) struct Memory {
    path: PathBuf,
    pending: Vec<Remembered>,
    settled: Instant,
    due: Instant,
    written: String,
}

impl Memory {
    /// `None` where windows are not to be restored.
    pub(crate) fn start(now: Instant) -> Option<Self> {
        if !enabled() {
            return None;
        }
        Some(Self::load(path()?, now))
    }

    fn load(path: PathBuf, now: Instant) -> Self {
        let written = std::fs::read_to_string(&path).unwrap_or_default();
        let pending = parse(&written);
        let settled = now
            + if pending.is_empty() {
                Duration::ZERO
            } else {
                SETTLE
            };
        Self {
            path,
            pending,
            settled,
            due: now,
            written,
        }
    }

    /// The saved window that a new one of `app_id` is: the one of the same
    /// title, else the app's first.
    pub(crate) fn take(&mut self, app_id: &str, title: &str, now: Instant) -> Option<Remembered> {
        if now >= self.settled {
            self.pending.clear();
            return None;
        }
        let of_app = |w: &Remembered| w.app_id == app_id;
        let at = self
            .pending
            .iter()
            .position(|w| of_app(w) && w.title == title)
            .or_else(|| self.pending.iter().position(of_app))?;
        Some(self.pending.remove(at))
    }

    /// The app restores itself: leave its windows to it.
    pub(crate) fn forget(&mut self, app_id: &str) {
        self.pending.retain(|w| w.app_id != app_id);
    }

    /// When the list is next to be looked at.
    pub(crate) fn deadline(&self) -> Instant {
        self.due
    }

    /// Whether the open windows are to be gathered now.
    pub(crate) fn due(&mut self, now: Instant) -> bool {
        self.due_unless(now, ENDING.load(Ordering::Relaxed))
    }

    fn due_unless(&mut self, now: Instant, ending: bool) -> bool {
        if now < self.due {
            return false;
        }
        self.due = now + INTERVAL;
        !ending && (now >= self.settled || self.pending.is_empty())
    }

    pub(crate) fn write(&mut self, windows: &[Remembered]) {
        let json = to_json(&windows[windows.len().saturating_sub(MOST)..]);
        if json == self.written {
            return;
        }
        if let Err(e) = write(&self.path, &json) {
            eprintln!("tuna-compositor: windows: {}: {e}", self.path.display());
            return;
        }
        self.written = json;
    }
}

fn write(path: &Path, json: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    crate::xdg_session::write_atomic(path, json.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xdg_session::WindowState;

    fn window(app_id: &str, title: &str, order: usize) -> Remembered {
        Remembered {
            app_id: app_id.into(),
            title: title.into(),
            state: ToplevelState {
                state: WindowState::Maximized,
                workspace: 2,
                ..ToplevelState::default()
            },
            order,
        }
    }

    #[test]
    fn the_list_survives_its_file_and_names_each_app_once() {
        let windows = vec![
            window("a", "one", 0),
            window("b", "", 1),
            window("a", "two", 2),
        ];
        assert_eq!(parse(&to_json(&windows)), windows);
        assert_eq!(apps_of(&windows), ["a", "b"]);
        assert!(parse("junk").is_empty());
    }

    #[test]
    fn a_new_window_takes_its_title_first_then_the_apps_first_and_only_at_login() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("windows.json");
        let now = Instant::now();
        let mut memory = Memory::load(path.clone(), now);
        memory.write(&[window("a", "one", 0), window("a", "two", 1)]);
        let mut memory = Memory::load(path, now);
        // Nothing is rewritten while windows are still awaited.
        assert!(!memory.due_unless(now, false));
        assert_eq!(memory.take("a", "two", now).unwrap().order, 1);
        assert_eq!(memory.take("a", "renamed", now).unwrap().order, 0);
        assert_eq!(memory.take("a", "one", now), None);
        assert!(memory.due_unless(now + INTERVAL, false));
        // A logout under way freezes the list.
        assert!(!memory.due_unless(now + INTERVAL * 2, true));
        let mut late = Memory::load(dir.path().join("windows.json"), now);
        assert_eq!(late.take("a", "one", now + SETTLE), None);
    }
}
