//! Settings GNOME Shell extensions that Tuna Desktop replaces left
//! changed behind them.
//!
//! Some extensions take GNOME's own keys over while they run and keep the
//! originals to put back when they are disabled: Tiling Shell clears
//! `maximize`, `unmaximize`, `toggle-tiled-left`/`right` and turns
//! `edge-tiling` off, saving them in its `overridden-settings`; PaperWM
//! clears conflicting keybindings into `restore-keybinds` and turns
//! mutter's `edge-tiling`, `attach-modal-dialogs` and
//! `workspaces-only-on-primary` off into `restore-<key>`. GNOME Shell
//! never runs those extensions under Tuna Desktop, so they never get to
//! put the keys back, and Super+Up, Super+Left/Right and edge tiling stay
//! dead after moving from GNOME (Bluefin, Dakota) to Tuna.
//!
//! At session start the shell puts each saved original back, once: only
//! keys whose current value is still the one the extension left (`[]`
//! or `false`) are restored, every key it has looked at is recorded in
//! `$XDG_STATE_HOME/tuna-desktop/restored-extension-settings`, and a
//! recorded key is never touched again, so a key the user clears later
//! stays cleared. A key it cannot read yet (its schema and `dconf` both
//! missing) is not recorded and is tried again next session.
//!
//! Keys are read and written through GSettings when the schema is
//! installed, else straight in dconf with the `dconf` tool, at the path
//! GNOME's schema id names: Tuna Desktop does not need GNOME Shell's,
//! Mutter's or the extension's schemas to be installed.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;

/// One saved original: what to put back where.
#[derive(Debug, Clone, PartialEq)]
pub struct Saved {
    /// The extension that saved it.
    pub extension: &'static str,
    /// GNOME's schema id the key lives in.
    pub schema: String,
    /// The key.
    pub key: String,
    /// The value it had before the extension changed it.
    pub original: glib::Variant,
}

impl Saved {
    /// The line that records it as handled.
    fn record(&self) -> String {
        format!("{} {} {}", self.extension, self.schema, self.key)
    }
}

/// What happened to one saved original.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Still the extension's value: put the original back.
    Restored,
    /// The user (or GNOME) changed it since: left alone.
    Kept,
    /// Recorded on an earlier run: not looked at.
    AlreadyDone,
    /// Not readable or writable this session: tried again next time.
    Unavailable,
}

/// A key as read.
#[derive(Debug, Clone, PartialEq)]
pub enum Read {
    /// Its current value (the user's, else the schema default).
    Value(glib::Variant),
    /// Readable, never set: it holds GNOME's default.
    Unset,
    /// Cannot be read this session.
    Unavailable,
}

/// Reads and writes GNOME's keys by schema id.
pub trait Store {
    /// The key's current value.
    fn read(&self, schema: &str, key: &str) -> Read;
    /// Set the key. Whether it was written.
    fn write(&self, schema: &str, key: &str, value: &glib::Variant) -> bool;
}

/// GNOME's dconf path for a schema id and key: GNOME's schemas put
/// `org.gnome.a.b` at `/org/gnome/a/b/`.
pub fn dconf_path(schema: &str, key: &str) -> String {
    format!("/{}/{key}", schema.replace('.', "/"))
}

/// Whether `value` is what these extensions leave a key at: an empty
/// accelerator list or `false`.
pub fn is_cleared(value: &glib::Variant) -> bool {
    match value.type_().as_str() {
        "as" => value.n_children() == 0,
        "b" => value.get::<bool>() == Some(false),
        _ => false,
    }
}

/// Tiling Shell's `overridden-settings`: `{schema: {key: "gvariant"}}`,
/// each value GVariant text (tilingshell `settingsOverride.ts`).
pub fn parse_tiling_shell(json: &str) -> Vec<Saved> {
    let Ok(serde_json::Value::Object(schemas)) = serde_json::from_str(json) else {
        return Vec::new();
    };
    let mut saved = Vec::new();
    for (schema, keys) in schemas {
        let serde_json::Value::Object(keys) = keys else {
            continue;
        };
        for (key, text) in keys {
            let Some(text) = text.as_str() else { continue };
            let Ok(original) = glib::Variant::parse(None, text) else {
                continue;
            };
            saved.push(Saved {
                extension: "tilingshell",
                schema: schema.clone(),
                key,
                original,
            });
        }
    }
    saved
}

/// PaperWM's `restore-keybinds`: `{key: {bind: "[json array]",
/// schema_id}}` (PaperWM `settings.js` `overrideConflicts`).
pub fn parse_paperwm_keybinds(json: &str) -> Vec<Saved> {
    let Ok(serde_json::Value::Object(keys)) = serde_json::from_str(json) else {
        return Vec::new();
    };
    let mut saved = Vec::new();
    for (key, entry) in keys {
        let (Some(bind), Some(schema)) = (
            entry.get("bind").and_then(|b| b.as_str()),
            entry.get("schema_id").and_then(|s| s.as_str()),
        ) else {
            continue;
        };
        let Ok(accels) = serde_json::from_str::<Vec<String>>(bind) else {
            continue;
        };
        saved.push(Saved {
            extension: "paperwm",
            schema: schema.to_owned(),
            key,
            original: accels.to_variant(),
        });
    }
    saved
}

const TILING_SHELL: &str = "org.gnome.shell.extensions.tilingshell";
const PAPERWM: &str = "org.gnome.shell.extensions.paperwm";
/// Mutter's preferences PaperWM turns off while it runs
/// (`patches.js` `saveRuntimeDisable`).
const PAPERWM_MUTTER_KEYS: [&str; 3] = [
    "attach-modal-dialogs",
    "workspaces-only-on-primary",
    "edge-tiling",
];

/// Every original the replaced extensions saved, as `store` reads them.
pub fn saved_originals(store: &dyn Store) -> Vec<Saved> {
    let string = |schema: &str, key: &str| -> Option<String> {
        match store.read(schema, key) {
            Read::Value(v) => v.get::<String>().filter(|s| !s.is_empty()),
            _ => None,
        }
    };
    let mut saved = Vec::new();
    if let Some(json) = string(TILING_SHELL, "overridden-settings") {
        saved.extend(parse_tiling_shell(&json));
    }
    if let Some(json) = string(PAPERWM, "restore-keybinds") {
        saved.extend(parse_paperwm_keybinds(&json));
    }
    for key in PAPERWM_MUTTER_KEYS {
        if let Some(text) = string(PAPERWM, &format!("restore-{key}")) {
            saved.push(Saved {
                extension: "paperwm",
                schema: "org.gnome.mutter".into(),
                key: key.into(),
                original: (text == "true").to_variant(),
            });
        }
    }
    saved
}

/// Put back each original not yet recorded in `done` whose key still
/// holds the extension's value, recording every key it decided on.
pub fn restore(
    store: &dyn Store,
    saved: &[Saved],
    done: &mut BTreeSet<String>,
) -> Vec<(Saved, Outcome)> {
    saved
        .iter()
        .map(|entry| {
            let record = entry.record();
            let outcome = if done.contains(&record) {
                Outcome::AlreadyDone
            } else {
                match store.read(&entry.schema, &entry.key) {
                    Read::Unavailable => Outcome::Unavailable,
                    Read::Unset => Outcome::Kept,
                    Read::Value(current) if !is_cleared(&current) => Outcome::Kept,
                    Read::Value(_) if is_cleared(&entry.original) => Outcome::Kept,
                    Read::Value(current) if current.type_() != entry.original.type_() => {
                        Outcome::Kept
                    }
                    Read::Value(_) => {
                        if store.write(&entry.schema, &entry.key, &entry.original) {
                            Outcome::Restored
                        } else {
                            Outcome::Unavailable
                        }
                    }
                }
            };
            if matches!(outcome, Outcome::Restored | Outcome::Kept) {
                done.insert(record);
            }
            (entry.clone(), outcome)
        })
        .collect()
}

/// GSettings when the schema is installed, else dconf by path.
pub struct SessionStore;

impl SessionStore {
    fn settings(schema: &str, key: &str) -> Option<gio::Settings> {
        let source = gio::SettingsSchemaSource::default()?;
        let found = source.lookup(schema, true)?;
        found.has_key(key).then(|| gio::Settings::new(schema))
    }

    fn dconf(args: &[&str]) -> Option<String> {
        let output = std::process::Command::new("dconf")
            .args(args)
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }
}

impl Store for SessionStore {
    fn read(&self, schema: &str, key: &str) -> Read {
        if let Some(settings) = Self::settings(schema, key) {
            return Read::Value(settings.value(key));
        }
        // Without the schema only a dconf session can be read.
        let backend = std::env::var("GSETTINGS_BACKEND").unwrap_or_default();
        if !backend.is_empty() && backend != "dconf" {
            return Read::Unavailable;
        }
        match Self::dconf(&["read", &dconf_path(schema, key)]) {
            None => Read::Unavailable,
            Some(text) if text.is_empty() => Read::Unset,
            Some(text) => glib::Variant::parse(None, &text)
                .map(Read::Value)
                .unwrap_or(Read::Unavailable),
        }
    }

    fn write(&self, schema: &str, key: &str, value: &glib::Variant) -> bool {
        if let Some(settings) = Self::settings(schema, key) {
            let written = settings.set_value(key, value).is_ok();
            gio::Settings::sync();
            return written;
        }
        Self::dconf(&["write", &dconf_path(schema, key), &value.print(true)]).is_some()
    }
}

/// Where the handled keys are recorded.
pub fn record_file() -> PathBuf {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| glib::home_dir().join(".local/state"));
    state.join("tuna-desktop/restored-extension-settings")
}

fn load(path: &Path) -> BTreeSet<String> {
    std::fs::read_to_string(path)
        .map(|text| text.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

fn save(path: &Path, done: &BTreeSet<String>) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text: String = done.iter().map(|line| format!("{line}\n")).collect();
    let partial = path.with_extension("partial");
    std::fs::write(&partial, text)?;
    std::fs::rename(partial, path)
}

/// Run once at session start, before the keybindings are grabbed.
pub fn run_at_session_start() {
    let path = record_file();
    let mut done = load(&path);
    let before = done.len();
    let store = SessionStore;
    let saved = saved_originals(&store);
    for (entry, outcome) in restore(&store, &saved, &mut done) {
        if outcome != Outcome::AlreadyDone {
            eprintln!(
                "tuna-shell-gtk: extension settings: {} {} {} {:?} ({})",
                entry.extension,
                entry.schema,
                entry.key,
                outcome,
                entry.original.print(false)
            );
        }
    }
    if done.len() != before {
        if let Err(e) = save(&path, &done) {
            eprintln!(
                "tuna-shell-gtk: extension settings: {}: {e}",
                path.display()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    /// dconf as a map from schema/key to value; keys absent are unset,
    /// `None` cannot be read.
    #[derive(Default)]
    struct Fake(RefCell<HashMap<(String, String), Option<glib::Variant>>>);

    impl Fake {
        fn set(&self, schema: &str, key: &str, value: glib::Variant) {
            self.0
                .borrow_mut()
                .insert((schema.into(), key.into()), Some(value));
        }
        fn unavailable(&self, schema: &str, key: &str) {
            self.0
                .borrow_mut()
                .insert((schema.into(), key.into()), None);
        }
        fn get(&self, schema: &str, key: &str) -> Option<glib::Variant> {
            self.0
                .borrow()
                .get(&(schema.to_owned(), key.to_owned()))
                .cloned()
                .flatten()
        }
    }

    impl Store for Fake {
        fn read(&self, schema: &str, key: &str) -> Read {
            match self.0.borrow().get(&(schema.to_owned(), key.to_owned())) {
                None => Read::Unset,
                Some(None) => Read::Unavailable,
                Some(Some(v)) => Read::Value(v.clone()),
            }
        }
        fn write(&self, schema: &str, key: &str, value: &glib::Variant) -> bool {
            self.set(schema, key, value.clone());
            true
        }
    }

    const WM: &str = "org.gnome.desktop.wm.keybindings";
    const MUTTER_KEYS: &str = "org.gnome.mutter.keybindings";
    /// himachal's backup, as Bluefin's Tiling Shell 77 left it.
    const HIMACHAL: &str = r#"{"org.gnome.mutter.keybindings":{"toggle-tiled-right":"['<Super>Right']","toggle-tiled-left":"['<Super>Left']"},"org.gnome.desktop.wm.keybindings":{"maximize":"['<Super>Up']","unmaximize":"['<Super>Down']"},"org.gnome.mutter":{"edge-tiling":"true"}}"#;

    fn empty() -> glib::Variant {
        Vec::<String>::new().to_variant()
    }
    fn accels(list: &[&str]) -> glib::Variant {
        list.iter()
            .map(|a| (*a).to_owned())
            .collect::<Vec<_>>()
            .to_variant()
    }

    fn himachal() -> Fake {
        let store = Fake::default();
        store.set(TILING_SHELL, "overridden-settings", HIMACHAL.to_variant());
        store.set(WM, "maximize", empty());
        store.set(WM, "unmaximize", empty());
        store.set(MUTTER_KEYS, "toggle-tiled-left", empty());
        store.set(MUTTER_KEYS, "toggle-tiled-right", empty());
        store.set("org.gnome.mutter", "edge-tiling", false.to_variant());
        store
    }

    #[test]
    fn tiling_shells_cleared_keys_come_back_once() {
        let store = himachal();
        let mut done = BTreeSet::new();
        let saved = saved_originals(&store);
        assert_eq!(saved.len(), 5);
        let outcomes = restore(&store, &saved, &mut done);
        assert!(outcomes.iter().all(|(_, o)| *o == Outcome::Restored));
        assert_eq!(store.get(WM, "maximize"), Some(accels(&["<Super>Up"])));
        assert_eq!(store.get(WM, "unmaximize"), Some(accels(&["<Super>Down"])));
        assert_eq!(
            store.get(MUTTER_KEYS, "toggle-tiled-left"),
            Some(accels(&["<Super>Left"]))
        );
        assert_eq!(
            store.get("org.gnome.mutter", "edge-tiling"),
            Some(true.to_variant())
        );
        assert_eq!(done.len(), 5);
        // The user clears maximize afterwards: the next session keeps it.
        store.set(WM, "maximize", empty());
        let again = restore(&store, &saved_originals(&store), &mut done);
        assert!(again.iter().all(|(_, o)| *o == Outcome::AlreadyDone));
        assert_eq!(store.get(WM, "maximize"), Some(empty()));
    }

    #[test]
    fn a_key_the_user_changed_is_left_alone_and_recorded() {
        let store = himachal();
        store.set(WM, "unmaximize", accels(&["<Super>F5"]));
        let mut done = BTreeSet::new();
        let outcomes = restore(&store, &saved_originals(&store), &mut done);
        let unmaximize = outcomes
            .iter()
            .find(|(s, _)| s.key == "unmaximize")
            .unwrap();
        assert_eq!(unmaximize.1, Outcome::Kept);
        assert_eq!(store.get(WM, "unmaximize"), Some(accels(&["<Super>F5"])));
        assert!(done.contains("tilingshell org.gnome.desktop.wm.keybindings unmaximize"));
    }

    #[test]
    fn unreadable_keys_wait_for_a_later_session() {
        let store = himachal();
        store.unavailable(MUTTER_KEYS, "toggle-tiled-left");
        let mut done = BTreeSet::new();
        let outcomes = restore(&store, &saved_originals(&store), &mut done);
        let left = outcomes
            .iter()
            .find(|(s, _)| s.key == "toggle-tiled-left")
            .unwrap();
        assert_eq!(left.1, Outcome::Unavailable);
        assert!(!done.contains("tilingshell org.gnome.mutter.keybindings toggle-tiled-left"));
        assert_eq!(done.len(), 4);
    }

    #[test]
    fn no_backup_means_nothing_changes() {
        let store = Fake::default();
        store.set(WM, "maximize", empty());
        let mut done = BTreeSet::new();
        assert!(restore(&store, &saved_originals(&store), &mut done).is_empty());
        assert_eq!(store.get(WM, "maximize"), Some(empty()));
        assert!(parse_tiling_shell("not json").is_empty());
        assert!(parse_tiling_shell(r#"{"org.gnome.mutter":{"edge-tiling":"???"}}"#).is_empty());
    }

    #[test]
    fn paperwm_keybinds_and_mutter_preferences_come_back() {
        let store = Fake::default();
        store.set(
            PAPERWM,
            "restore-keybinds",
            r#"{"switch-to-workspace-left":{"bind":"[\"<Super>Page_Up\",\"<Control><Alt>Left\"]","schema_id":"org.gnome.desktop.wm.keybindings"}}"#
                .to_variant(),
        );
        store.set(PAPERWM, "restore-edge-tiling", "true".to_variant());
        store.set(PAPERWM, "restore-attach-modal-dialogs", "true".to_variant());
        store.set(
            PAPERWM,
            "restore-workspaces-only-on-primary",
            "".to_variant(),
        );
        store.set(WM, "switch-to-workspace-left", empty());
        store.set("org.gnome.mutter", "edge-tiling", false.to_variant());
        // Never turned off (unset): nothing to put back.
        let mut done = BTreeSet::new();
        let outcomes = restore(&store, &saved_originals(&store), &mut done);
        assert_eq!(outcomes.len(), 3);
        assert_eq!(
            store.get(WM, "switch-to-workspace-left"),
            Some(accels(&["<Super>Page_Up", "<Control><Alt>Left"]))
        );
        assert_eq!(
            store.get("org.gnome.mutter", "edge-tiling"),
            Some(true.to_variant())
        );
        let modal = outcomes
            .iter()
            .find(|(s, _)| s.key == "attach-modal-dialogs")
            .unwrap();
        // Unset: it holds GNOME's default, nothing to put back.
        assert_eq!(modal.1, Outcome::Kept);
    }

    #[test]
    fn dconf_paths_follow_gnomes_schema_ids() {
        assert_eq!(
            dconf_path("org.gnome.mutter.keybindings", "toggle-tiled-left"),
            "/org/gnome/mutter/keybindings/toggle-tiled-left"
        );
        assert!(is_cleared(&empty()));
        assert!(is_cleared(&false.to_variant()));
        assert!(!is_cleared(&accels(&["<Super>Up"])));
        assert!(!is_cleared(&true.to_variant()));
    }

    #[test]
    fn the_record_file_round_trips() {
        let dir = std::env::temp_dir().join(format!("tuna-ext-restore-{}", std::process::id()));
        let path = dir.join("tuna-desktop/restored-extension-settings");
        let done: BTreeSet<String> = ["a b c".to_owned(), "d e f".to_owned()].into();
        save(&path, &done).unwrap();
        assert_eq!(load(&path), done);
        let _ = std::fs::remove_dir_all(dir);
    }
}
