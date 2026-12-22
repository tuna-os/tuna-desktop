//! The order the user gave Mosaic's windows, kept across relaunches
//! (#2033): the app ids of the windows arranged by hand, in layout order,
//! once per window. A window of a remembered app takes its place in that
//! order when it opens; every other window joins at the end, in open order.
//!
//! The store is `$XDG_STATE_HOME/tuna/mosaic-order.json`, private and
//! written atomically, at most [`MAX_APPS`] entries.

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

/// The remembered order, and where it is kept.
#[derive(Debug, Default)]
pub(super) struct SavedOrder {
    apps: Vec<String>,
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
        Self {
            apps,
            path: Some(path),
            saving: None,
        }
    }

    /// Where the `nth` window (from 0) of `app` goes, if remembered.
    pub(super) fn rank(&self, app: &str, nth: usize) -> Option<usize> {
        self.apps
            .iter()
            .enumerate()
            .filter(|(_, saved)| *saved == app)
            .nth(nth)
            .map(|(rank, _)| rank)
    }

    /// Remember `arranged`, the apps of the windows just arranged in their
    /// order, ahead of the apps that were not part of it.
    pub(super) fn remember(&mut self, arranged: Vec<String>) {
        let mut rest = std::mem::take(&mut self.apps);
        self.apps = arranged;
        self.apps.retain(|app| valid(app));
        for app in &self.apps {
            if let Some(at) = rest.iter().position(|old| old == app) {
                rest.remove(at);
            }
        }
        self.apps.append(&mut rest);
        self.apps.truncate(MAX_APPS);
        self.save();
    }

    fn save(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        // One write at a time, so the newest order is the one left.
        self.finish();
        let text = format!(
            "{}\n",
            json!({"version": FORMAT_VERSION, "apps": self.apps})
        );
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

    #[test]
    fn mosaic_order_ranks_each_window_of_an_app() {
        let mut order = SavedOrder::default();
        order.remember(apps(&["term", "edit", "term"]));
        assert_eq!(order.rank("term", 0), Some(0));
        assert_eq!(order.rank("term", 1), Some(2));
        assert_eq!(order.rank("term", 2), None);
        assert_eq!(order.rank("web", 0), None);

        // The newest arrangement leads; apps outside it are kept.
        order.remember(apps(&["web", "edit"]));
        assert_eq!(order.apps, apps(&["web", "edit", "term", "term"]));
        order.remember((0..100).map(|n| n.to_string()).collect());
        assert_eq!(order.apps.len(), MAX_APPS);
    }

    #[test]
    fn mosaic_order_store_survives_reload_and_rejects_bad_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tuna/mosaic-order.json");
        let mut order = SavedOrder::attach(path.clone());
        order.remember(apps(&["old"]));
        order.remember(apps(&["b", "", "a"]));
        drop(order);
        assert_eq!(
            SavedOrder::attach(path.clone()).apps,
            apps(&["b", "a", "old"])
        );
        for bad in [
            "",
            "[]",
            r#"{"version":2,"apps":["a"]}"#,
            r#"{"version":1}"#,
        ] {
            std::fs::write(&path, bad).unwrap();
            assert!(SavedOrder::attach(path.clone()).apps.is_empty(), "{bad}");
        }
    }
}
