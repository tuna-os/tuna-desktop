//! The order the user gave Mosaic's windows, kept across relaunches
//! (#2033): the app ids of the windows arranged by hand, in layout order,
//! one entry per window. A window of a remembered app takes a free entry,
//! and its place in that order, when it opens; every other window joins at
//! the end, in open order. An entry is free again once its window closes.
//!
//! The store is `$XDG_STATE_HOME/tuna/mosaic-order.json`, private and
//! written atomically, at most [`MAX_APPS`] entries.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;

use serde_json::{json, Value};

/// Entries remembered; those arranged longest ago go first.
const MAX_APPS: usize = 64;
/// Longest app id remembered: clients choose them.
const MAX_APP_ID: usize = 256;
/// Largest store read back.
const MAX_FILE_BYTES: u64 = 64 * 1024;
/// Store format.
const FORMAT_VERSION: i64 = 1;

/// One window's place in the order.
#[derive(Debug, Clone)]
struct Entry {
    /// Names the entry while the order around it changes.
    key: u64,
    app: String,
}

/// The remembered order, and where it is kept.
#[derive(Debug, Default)]
pub(super) struct SavedOrder {
    entries: Vec<Entry>,
    /// The key of the next new entry.
    next_key: u64,
    /// The entry each open window has, by window id. Windows of one app on
    /// different workspaces may share an entry.
    held: HashMap<u64, u64>,
    path: Option<PathBuf>,
    /// The write under way: it syncs the disk, so not on the event loop.
    saving: Option<JoinHandle<()>>,
}

impl SavedOrder {
    /// Read the order at `path` and keep it there from now on. A missing or
    /// unreadable store starts empty.
    pub(super) fn attach(path: PathBuf) -> Self {
        let apps = load(&path).unwrap_or_else(|error| {
            eprintln!(
                "tuna-compositor: mosaic order in {} ignored: {error}",
                path.display()
            );
            Vec::new()
        });
        let mut order = Self::default();
        order.entries = apps.into_iter().map(|app| order.entry(app)).collect();
        order.path = Some(path);
        order
    }

    /// A copy to try changes on: it is kept nowhere.
    pub(super) fn detached(&self) -> Self {
        Self {
            entries: self.entries.clone(),
            next_key: self.next_key,
            held: self.held.clone(),
            path: None,
            saving: None,
        }
    }

    fn entry(&mut self, app: String) -> Entry {
        self.next_key += 1;
        Entry {
            key: self.next_key,
            app,
        }
    }

    /// Give the newly opened `window` of `app` the first entry of its app
    /// that no open window has, else the first that none of the windows
    /// arranged with it (`beside`) has. Without one it has no place.
    pub(super) fn take(&mut self, window: u64, app: &str, beside: impl Fn(u64) -> bool) {
        let free = |among: &dyn Fn(u64) -> bool| {
            self.entries
                .iter()
                .filter(|entry| entry.app == app)
                .map(|entry| entry.key)
                .find(|key| !self.held.iter().any(|(id, held)| held == key && among(*id)))
        };
        if let Some(key) = free(&|_| true).or_else(|| free(&beside)) {
            self.held.insert(window, key);
        }
    }

    /// The place of `window` in the order, if it has one.
    pub(super) fn rank(&self, window: u64) -> Option<usize> {
        let key = self.held.get(&window)?;
        self.entries.iter().position(|entry| entry.key == *key)
    }

    /// Free the entries of the windows that are not `open` any more.
    pub(super) fn retain_windows(&mut self, open: impl Fn(u64) -> bool) {
        self.held.retain(|window, _| open(*window));
    }

    /// Remember `arranged`, the windows of the workspace just arranged and
    /// their apps, in their order, ahead of the other entries. Each keeps
    /// its own entry, else takes a free one of its app, else gets a new
    /// one; an entry a window elsewhere has too stays that window's.
    pub(super) fn remember(&mut self, arranged: Vec<(u64, String)>) {
        let mut rest = std::mem::take(&mut self.entries);
        for (window, app) in arranged {
            let own = self.held.remove(&window);
            if !valid(&app) {
                continue;
            }
            let free = |entry: &Entry| {
                entry.app == app && !self.held.values().any(|held| *held == entry.key)
            };
            let at = rest
                .iter()
                .position(|entry| Some(entry.key) == own && free(entry))
                .or_else(|| rest.iter().position(free));
            let entry = match at {
                Some(at) => rest.remove(at),
                None => self.entry(app),
            };
            self.held.insert(window, entry.key);
            self.entries.push(entry);
        }
        self.entries.append(&mut rest);
        self.entries.truncate(MAX_APPS);
        self.save();
    }

    fn save(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        // One write at a time, so the newest order is the one left.
        self.finish();
        let apps: Vec<&str> = self.entries.iter().map(|e| e.app.as_str()).collect();
        let text = format!("{}\n", json!({"version": FORMAT_VERSION, "apps": apps}));
        let write = move || {
            if let Err(error) = crate::xdg_session::write_atomic(&path, text.as_bytes()) {
                eprintln!(
                    "tuna-compositor: could not save the mosaic order to {}: {error}",
                    path.display()
                );
            }
        };
        match std::thread::Builder::new()
            .name("tuna-mosaic-order".into())
            .spawn(write)
        {
            Ok(saving) => self.saving = Some(saving),
            Err(error) => eprintln!("tuna-compositor: could not save the mosaic order: {error}"),
        }
    }

    /// Wait for the write under way.
    fn finish(&mut self) {
        if let Some(saving) = self.saving.take() {
            let _ = saving.join();
        }
    }
}

impl Drop for SavedOrder {
    fn drop(&mut self) {
        self.finish();
    }
}

/// Where the store lives: beside the app session store, under the user's
/// state directory.
pub(crate) fn default_store_path() -> Option<PathBuf> {
    crate::app_restore::default_store_path().map(|path| path.with_file_name("mosaic-order.json"))
}

fn valid(app: &str) -> bool {
    !app.is_empty() && app.len() <= MAX_APP_ID
}

fn load(path: &Path) -> Result<Vec<String>, String> {
    match std::fs::metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
        Ok(meta) if !meta.is_file() => return Err("not a file".into()),
        Ok(meta) if meta.len() > MAX_FILE_BYTES => return Err("too large".into()),
        Ok(_) => {}
    }
    parse(&std::fs::read_to_string(path).map_err(|error| error.to_string())?)
}

fn parse(text: &str) -> Result<Vec<String>, String> {
    let data: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    if data.get("version").and_then(Value::as_i64) != Some(FORMAT_VERSION) {
        return Err("unknown version".into());
    }
    let apps = data
        .get("apps")
        .and_then(Value::as_array)
        .ok_or("no apps")?;
    Ok(apps
        .iter()
        .filter_map(Value::as_str)
        .filter(|app| valid(app))
        .take(MAX_APPS)
        .map(str::to_owned)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apps(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    fn saved(order: &SavedOrder) -> Vec<String> {
        order.entries.iter().map(|e| e.app.clone()).collect()
    }

    fn arranged(windows: &[(u64, &str)]) -> Vec<(u64, String)> {
        windows
            .iter()
            .map(|(id, app)| (*id, (*app).to_owned()))
            .collect()
    }

    #[test]
    fn mosaic_order_ranks_each_window_of_an_app() {
        let mut order = SavedOrder::default();
        order.remember(arranged(&[(1, "term"), (2, "edit"), (3, "term")]));
        assert_eq!([1, 2, 3].map(|id| order.rank(id)), [0, 1, 2].map(Some));

        // The place a closed window left, whichever it is.
        for closed in [1, 3] {
            let place = order.rank(closed);
            order.retain_windows(|id| id != closed);
            assert_eq!(order.rank(closed), None);
            order.take(closed, "term", |_| true);
            assert_eq!(order.rank(closed), place);
        }
        // None is left for a third window, nor for another app's.
        order.take(4, "term", |_| true);
        order.take(5, "web", |_| true);
        assert_eq!((order.rank(4), order.rank(5)), (None, None));
        // On another workspace it shares one.
        order.take(4, "term", |_| false);
        assert_eq!(order.rank(4), Some(0));
    }

    #[test]
    fn mosaic_order_remembers_one_entry_per_window() {
        let mut order = SavedOrder::default();
        order.remember(arranged(&[(1, "term"), (2, "edit"), (3, "term")]));

        // The newest arrangement leads; windows outside it keep theirs.
        order.remember(arranged(&[(4, "web"), (3, "term")]));
        assert_eq!(saved(&order), apps(&["web", "term", "term", "edit"]));
        assert_eq!(
            [4, 3, 1, 2].map(|id| order.rank(id)),
            [0, 1, 2, 3].map(Some)
        );

        // A shared entry stays with the window elsewhere.
        order.take(5, "edit", |_| false);
        assert_eq!(order.rank(5), order.rank(2));
        order.remember(arranged(&[(5, "edit")]));
        assert_eq!((order.rank(5), order.rank(2)), (Some(0), Some(4)));

        // A free one is used again.
        order.retain_windows(|id| id != 5);
        order.remember(arranged(&[(6, "edit")]));
        assert_eq!(order.entries.len(), 5);

        order.remember((10..110).map(|id| (id, id.to_string())).collect());
        assert_eq!(order.entries.len(), MAX_APPS);
        assert_eq!((order.rank(10), order.rank(109)), (Some(0), None));
    }

    #[test]
    fn mosaic_order_store_survives_reload_and_rejects_bad_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tuna/mosaic-order.json");
        let mut order = SavedOrder::attach(path.clone());
        order.remember(arranged(&[(1, "old")]));
        order.remember(arranged(&[(2, "b"), (3, ""), (4, "a")]));
        drop(order);
        assert_eq!(
            saved(&SavedOrder::attach(path.clone())),
            apps(&["b", "a", "old"])
        );
        for bad in [
            "",
            "[]",
            r#"{"version":2,"apps":["a"]}"#,
            r#"{"version":1}"#,
        ] {
            std::fs::write(&path, bad).unwrap();
            let order = SavedOrder::attach(path.clone());
            assert!(order.entries.is_empty(), "{bad}");
        }
    }
}
