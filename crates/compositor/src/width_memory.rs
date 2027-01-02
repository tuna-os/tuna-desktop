//! The last column width the user gave an app in the scrolling layout, so
//! that its next window opens at it rather than at `default-column-width`.
//!
//! Tuna goes beyond niri here, which only has static window rules. An
//! explicit `window-rules` width still wins over this, which wins over the
//! default. Widths are work-area proportions, so they survive an output
//! change; the layout clamps them to the client's size hints as it does any
//! width. The store is `$XDG_STATE_HOME/tuna/column-widths.json`, the most
//! recently set [`MOST`] apps.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

/// Apps remembered at most; the least recently set go first.
const MOST: usize = 64;

/// App id to proportion, least recently set first.
#[derive(Debug, Default)]
pub(crate) struct WidthMemory {
    widths: Vec<(String, f64)>,
    path: Option<PathBuf>,
}

impl WidthMemory {
    /// The store at `path`, kept there from now on.
    pub(crate) fn load(path: PathBuf) -> Self {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        Self {
            widths: parse(&text),
            path: Some(path),
        }
    }

    /// The store in the user's state directory.
    pub(crate) fn load_default() -> Self {
        crate::app_restore::default_store_path()
            .map(|p| p.with_file_name("column-widths.json"))
            .map_or_else(Self::default, Self::load)
    }

    pub(crate) fn get(&self, app_id: &str) -> Option<f64> {
        self.widths
            .iter()
            .find(|(app, _)| app == app_id)
            .map(|(_, width)| *width)
    }

    /// Remember `proportion` for `app_id`, at most the full width. Nothing
    /// is written when it is already the one remembered.
    pub(crate) fn set(&mut self, app_id: &str, proportion: f64) {
        if app_id.is_empty() || !proportion.is_finite() || proportion <= 0.0 {
            return;
        }
        let proportion = proportion.min(1.0);
        if self
            .get(app_id)
            .is_some_and(|w| (w - proportion).abs() < 1e-3)
        {
            return;
        }
        self.widths.retain(|(app, _)| app != app_id);
        self.widths.push((app_id.to_owned(), proportion));
        if self.widths.len() > MOST {
            self.widths.remove(0);
        }
        self.save();
    }

    fn save(&self) {
        let Some(path) = &self.path else {
            return;
        };
        if let Err(error) = write(path, &to_json(&self.widths)) {
            eprintln!("tuna-compositor: cannot keep column widths: {error}");
        }
    }
}

fn to_json(widths: &[(String, f64)]) -> String {
    let widths: Vec<Value> = widths
        .iter()
        .map(|(app, width)| json!({ "app-id": app, "width": width }))
        .collect();
    json!({ "version": 1, "widths": widths }).to_string()
}

fn parse(text: &str) -> Vec<(String, f64)> {
    let value: Value = serde_json::from_str(text).unwrap_or_default();
    let mut widths: Vec<(String, f64)> = value["widths"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|w| {
                    let width = w["width"].as_f64()?;
                    (width.is_finite() && width > 0.0 && width <= 1.0)
                        .then(|| Some((w["app-id"].as_str()?.to_owned(), width)))
                        .flatten()
                })
                .collect()
        })
        .unwrap_or_default();
    let extra = widths.len().saturating_sub(MOST);
    widths.drain(..extra);
    widths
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

    #[test]
    fn round_trips_through_the_file() {
        let dir = std::env::temp_dir().join(format!("tuna-widths-{}", std::process::id()));
        let path = dir.join("column-widths.json");
        let mut memory = WidthMemory::load(path.clone());
        assert_eq!(memory.get("opencode"), None);
        memory.set("opencode", 0.6);
        assert_eq!(WidthMemory::load(path).get("opencode"), Some(0.6));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn keeps_the_most_recent_apps_only() {
        let mut memory = WidthMemory::default();
        for n in 0..=MOST {
            memory.set(&format!("app{n}"), 0.4);
        }
        assert_eq!(memory.widths.len(), MOST);
        assert_eq!(memory.get("app0"), None);
        assert_eq!(memory.get("app1"), Some(0.4));
        memory.set("app1", 0.7);
        assert_eq!(memory.widths.last(), Some(&("app1".to_owned(), 0.7)));
    }

    #[test]
    fn a_column_dragged_wider_than_the_work_area_keeps_the_full_width() {
        let mut memory = WidthMemory::default();
        memory.set("a", 0.4);
        memory.set("a", 2.5);
        assert_eq!(memory.get("a"), Some(1.0));
    }

    #[test]
    fn refuses_what_is_no_width() {
        let mut memory = WidthMemory::default();
        memory.set("", 0.5);
        memory.set("a", 0.0);
        memory.set("a", f64::NAN);
        assert!(memory.widths.is_empty());
        assert!(parse("not json").is_empty());
        assert_eq!(
            parse(r#"{"widths":[{"app-id":"a","width":2.0},{"app-id":"b","width":0.3}]}"#),
            vec![("b".to_owned(), 0.3)]
        );
    }
}
