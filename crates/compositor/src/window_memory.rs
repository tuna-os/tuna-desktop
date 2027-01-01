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
//! On by default: `org.tuna.desktop.session restore-windows` or GNOME's
//! `org.gnome.desktop.session save-restore` turns it off. The list is
//! `$XDG_STATE_HOME/tuna/windows.json`.
//!
//! An app that takes the session down must not do so at every login:
//! `windows.opening` stands beside the list from the moment the apps are
//! started until they have been up for [`SETTLE`] or the session ends in
//! order, and a login that finds it starts none of them.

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

pub(crate) fn ending() -> bool {
    ENDING.load(Ordering::Relaxed)
}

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

/// `TUNA_RESTORE_WINDOWS=1` turns it on for tests, nested too, with
/// `XDG_STATE_HOME` to spare the real list.
pub(crate) fn forced() -> bool {
    std::env::var_os("TUNA_RESTORE_WINDOWS").is_some_and(|v| v == "1")
}

/// Whether both switches are on.
fn enabled() -> bool {
    forced()
        || (read(crate::app_restore::SCHEMA, KEY)
            && read(
                crate::app_restore::DESKTOP_SESSION_SCHEMA,
                crate::app_restore::KEY_SAVE_RESTORE,
            ))
}

/// The apps to start at login.
pub(crate) fn saved_apps() -> Vec<String> {
    let text = path().and_then(|p| std::fs::read_to_string(p).ok());
    apps_of(&parse(&text.unwrap_or_default()))
}

/// `windows.opening` beside the list at `path`.
fn opening_mark(path: &Path) -> PathBuf {
    path.with_file_name("windows.opening")
}

/// Whether to start the saved apps at this login. Not when the last login
/// that did ended before they had settled; the one after this tries again.
pub(crate) fn may_open() -> bool {
    path().is_some_and(|path| may_open_at(&path))
}

fn may_open_at(list: &Path) -> bool {
    let mark = opening_mark(list);
    match std::fs::remove_file(&mark) {
        Ok(()) => false,
        // Unable to leave the mark: a crash could not be told next time.
        Err(_) => write(&mark, "").is_ok(),
    }
}

/// Whether `app_id`'s desktop file is one to start: not one that menus
/// hide, such as a prompt or a portal's dialog.
pub(crate) fn openable(app_id: &str) -> bool {
    crate::app_restore::desktop_file(app_id)
        .and_then(|file| std::fs::read_to_string(file).ok())
        .is_some_and(|entry| shown(&entry))
}

fn shown(entry: &str) -> bool {
    entry_value(entry, "NoDisplay") != Some("true") && entry_value(entry, "Hidden") != Some("true")
}

/// A key of a desktop file's main group.
fn entry_value<'a>(entry: &'a str, key: &str) -> Option<&'a str> {
    entry
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "[Desktop Entry]")
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .filter_map(|line| line.split_once('='))
        .find(|(k, _)| k.trim_end() == key)
        .map(|(_, v)| v.trim_start())
}

/// Whether the session's autostart starts `app_id` anyway: starting it here
/// too would open it twice. Its windows are put back all the same.
pub(crate) fn autostarted(app_id: &str) -> bool {
    let desktops = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let desktops: Vec<&str> = desktops.split(':').collect();
    autostarted_in(&config_dirs(), app_id, &desktops)
}

/// The user's configuration directory, then the system's.
fn config_dirs() -> Vec<PathBuf> {
    let absolute = |dir: PathBuf| dir.is_absolute().then_some(dir);
    let user = std::env::var_os("XDG_CONFIG_HOME")
        .and_then(|dir| absolute(dir.into()))
        .or_else(|| Some(absolute(std::env::var_os("HOME")?.into())?.join(".config")));
    let system = std::env::var("XDG_CONFIG_DIRS")
        .ok()
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| "/etc/xdg".to_owned());
    user.into_iter()
        .chain(system.split(':').filter_map(|dir| absolute(dir.into())))
        .collect()
}

/// Whether `systemd-xdg-autostart-generator`, which runs autostart, starts
/// the first `autostart/<app_id>.desktop` of `dirs` in a GNOME session on
/// `desktops`. It does not read `X-GNOME-Autostart-enabled` or
/// `X-GNOME-HiddenUnderSystemd`. Not evaluated here: whether the program of
/// `Exec` exists, `AutostartCondition` and `X-KDE-autostart-condition`.
fn autostarted_in(dirs: &[PathBuf], app_id: &str, desktops: &[&str]) -> bool {
    if !crate::app_restore::valid_app_id(app_id) {
        return false;
    }
    let name = format!("{app_id}.desktop");
    let Some(entry) = dirs
        .iter()
        .find_map(|dir| std::fs::read_to_string(dir.join("autostart").join(&name)).ok())
    else {
        return false;
    };
    let value = |key: &str| entry_value(&entry, key);
    let names_us = |list: &str| list.split(';').any(|name| desktops.contains(&name));
    value("Type") == Some("Application")
        && value("Exec").is_some_and(|exec| !exec.is_empty())
        && value("TryExec").is_none_or(program_exists)
        && value("Hidden") != Some("true")
        && value("X-systemd-skip") != Some("true")
        // The generator keeps an entry with a phase out of GNOME sessions.
        && value("X-GNOME-Autostart-Phase").is_none()
        && value("OnlyShowIn").is_none_or(names_us)
        && !value("NotShowIn").is_some_and(names_us)
}

/// Whether `program`, a path or a name in `PATH`, is an executable file.
fn program_exists(program: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let executable = |path: PathBuf| {
        path.metadata()
            .is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
    };
    if program.contains('/') {
        return executable(program.into());
    }
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| executable(dir.join(program))))
}

/// The list, and what of the last session's is still to be placed.
#[derive(Debug)]
pub(crate) struct Memory {
    path: PathBuf,
    pending: Vec<Remembered>,
    settled: Instant,
    due: Instant,
    written: String,
    /// The session is ending and the list holds how it stood.
    last: bool,
    /// The reopened apps are up: [`opening_mark`] is gone.
    opened: bool,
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
            last: false,
            opened: false,
        }
    }

    /// The apps reopened at login did no harm.
    fn note_opened(&mut self) {
        if !std::mem::replace(&mut self.opened, true) {
            let _ = std::fs::remove_file(opening_mark(&self.path));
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
        if now >= self.settled {
            self.note_opened();
        }
        if ending {
            return false;
        }
        self.last = false;
        self.complete(now)
    }

    /// Whether the open windows are all there are: none is still awaited.
    fn complete(&self, now: Instant) -> bool {
        now >= self.settled || self.pending.is_empty()
    }

    /// Whether the open windows are to be gathered for the last time, as the
    /// first one closes with the session or the compositor exits. Once only:
    /// what closes afterwards was open.
    pub(crate) fn finish(&mut self, now: Instant) -> bool {
        self.note_opened();
        !std::mem::replace(&mut self.last, true) && self.complete(now)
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
    fn an_app_that_autostart_starts_here_is_left_to_it() {
        let user = tempfile::tempdir().unwrap();
        let system = tempfile::tempdir().unwrap();
        let dirs = [user.path().to_owned(), system.path().to_owned()];
        let entry = |dir: &Path, keys: &str| {
            std::fs::create_dir_all(dir.join("autostart")).unwrap();
            let text = format!("[Desktop Entry]\n{keys}\n[Desktop Action x]\nHidden=true\n");
            std::fs::write(dir.join("autostart/org.a.App.desktop"), text).unwrap();
        };
        let starts = || autostarted_in(&dirs, "org.a.App", &["Tuna", "GNOME"]);
        let app = "Type=Application\nExec=a";
        assert!(!starts(), "no entry");
        entry(system.path(), app);
        assert!(starts());
        // The generator reads neither of the X-GNOME keys.
        for keys in [
            "OnlyShowIn=GNOME;",
            "NotShowIn=KDE;",
            "TryExec=sh",
            "TryExec=/bin/sh",
            "X-GNOME-Autostart-enabled=false",
            "X-GNOME-HiddenUnderSystemd=true",
        ] {
            entry(user.path(), &format!("{app}\n{keys}"));
            assert!(starts(), "{keys}");
        }
        // The user's entry overrides the system's.
        for keys in [
            "Hidden=true",
            "OnlyShowIn=KDE;",
            "NotShowIn=GNOME;",
            "X-systemd-skip=true",
            "X-GNOME-Autostart-Phase=Panel",
            "TryExec=tuna-no-such-program",
            "TryExec=/tuna/no/such/program",
        ] {
            entry(user.path(), &format!("{app}\n{keys}"));
            assert!(!starts(), "{keys}");
        }
        for keys in [
            "Exec=a",
            "Type=Link\nExec=a",
            "Type=Application",
            "Type=Application\nExec=",
        ] {
            entry(user.path(), keys);
            assert!(!starts(), "{keys}");
        }
        assert!(!autostarted_in(&dirs, "../org.a.App", &["Tuna", "GNOME"]));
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
        // What changed since the last look is kept too, once.
        assert!(memory.finish(now + INTERVAL * 2));
        assert!(!memory.finish(now + INTERVAL * 2));
        // The logout was cancelled: the list goes on, and can end again.
        assert!(memory.due_unless(now + INTERVAL * 3, false));
        assert!(memory.finish(now + INTERVAL * 3));
        let mut late = Memory::load(dir.path().join("windows.json"), now);
        assert!(!late.finish(now), "windows still awaited are not dropped");
        assert_eq!(late.take("a", "one", now + SETTLE), None);
    }

    #[test]
    fn apps_that_took_the_session_down_are_not_opened_at_the_next_login() {
        let dir = tempfile::tempdir().unwrap();
        let list = dir.path().join("tuna/windows.json");
        let now = Instant::now();
        // The first login opens them and the session dies at once.
        assert!(may_open_at(&list));
        assert!(!may_open_at(&list), "the login after a crash opens none");
        // That session lasted: the next login opens them again.
        assert!(may_open_at(&list));
        Memory::load(list.clone(), now).write(&[window("a", "one", 0)]);
        let mut memory = Memory::load(list.clone(), now);
        memory.due_unless(now, false);
        assert!(opening_mark(&list).exists(), "not settled yet");
        memory.due_unless(now + SETTLE, false);
        assert!(!opening_mark(&list).exists());
        // An early but orderly logout is no crash.
        assert!(may_open_at(&list));
        Memory::load(list.clone(), now).finish(now);
        assert!(may_open_at(&list));
    }

    #[test]
    fn prompts_and_other_hidden_entries_are_not_opened() {
        assert!(shown("[Desktop Entry]\nName=Files\n"));
        assert!(!shown("[Desktop Entry]\nName=Prompt\nNoDisplay=true\n"));
        assert!(!shown("[Desktop Entry]\nHidden=true\n"));
        assert!(shown(
            "[Desktop Entry]\nName=A\n[Desktop Action b]\nNoDisplay=true\n"
        ));
    }

    #[test]
    fn an_app_that_autostart_opens_is_not_opened_again() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = [dir.path().join("user"), dir.path().join("system")];
        for d in &dirs {
            std::fs::create_dir_all(d.join("autostart")).unwrap();
        }
        let write = |at: usize, body: &str| {
            std::fs::write(
                dirs[at].join("autostart/a.desktop"),
                format!(
                    "[Desktop Entry]\nType=Application\nExec=a\n{body}\n[Desktop Action x]\nHidden=true\n"
                ),
            )
            .unwrap();
        };
        let starts = || autostarted_in(&dirs, "a", &["Tuna", "GNOME"]);
        assert!(!starts());
        write(1, "");
        assert!(starts());
        assert!(!autostarted_in(&dirs, "b", &["Tuna"]));
        write(1, "OnlyShowIn=GNOME;");
        assert!(starts());
        write(1, "OnlyShowIn=KDE;");
        assert!(!starts());
        write(1, "NotShowIn=Tuna;");
        assert!(!starts());
        // The user's entry replaces the system's.
        write(0, "Hidden=true");
        write(1, "");
        assert!(!starts());
        write(0, "X-GNOME-Autostart-enabled=false");
        assert!(starts());
    }
}
