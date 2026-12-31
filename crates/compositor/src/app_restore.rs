//! App relaunch after logout and reboot (#1634): gnome-session 51's
//! private `RegisterRestore` family and its relaunch store, behind Tuna's
//! off-by-default switch.
//!
//! GNOME 51 ships this code hidden: gnome-session 51 implements
//! `RegisterRestore`, `UnregisterRestore` and `DeletedInstanceIds`
//! (`gnome-session/org.gnome.SessionManager.xml`, `gsm-session-save.c`) but
//! reports `RestoreSupported` false ("For GNOME 50, we've disabled the
//! save/restore feature"), so GNOME Settings hides "Reopen Windows After
//! Login". GTK 4.23.0 to 4.23.2, and GTK 4.26 when it ships, call
//! `RegisterRestore(app_id, "")` at startup when the app sets
//! `support-save`, keep their state in `$XDG_STATE_HOME/<app-id>@<instance-id>.state`,
//! delete the state files of the ids they are handed back to clean up
//! (then `DeletedInstanceIds`), and call `UnregisterRestore` when they quit.
//!
//! The switch is `org.tuna.desktop.session app-restore` (default false,
//! docs/design/session-restore.md, decision 2). While it is off the
//! `RegisterRestore` family answers `UnknownMethod`, as Tuna always did,
//! and GTK carries on with reason `launch` and instance `fallback`: what a
//! GNOME 51 user sees. With it on, `RestoreSupported` is true (GNOME
//! Settings 51 then shows its row, bound to `org.gnome.desktop.session
//! save-restore`) and:
//!
//! - `RegisterRestore` refuses an app with no `<app-id>.desktop` (it could
//!   never be relaunched), and otherwise hands out, in order: an instance
//!   this login relaunched (reason `restore`), an instance that crashed
//!   (`recover`), the id the app last quit cleanly with (`launch`, so its
//!   windows come back on a normal launch, gnome-session's
//!   `saved_app_discard_instance`), or a new `tuna-<hex>` id (`launch`).
//!   The caller's bus name is watched: leaving the bus without
//!   `UnregisterRestore` marks the instance crashed.
//! - `UnregisterRestore` is a clean quit: the instance is forgotten and its
//!   id kept as the app's next one.
//! - The store is sealed when the end of the session is asked for, so
//!   apps quitting during logout stay saved as running; a cancelled
//!   request unseals it. A confirmed end with `save-restore` false discards
//!   every instance (their ids go to the apps' clean-up lists).
//! - At login a sealed store relaunches its running instances through
//!   their desktop files; crashed ones are not relaunched. A store that was
//!   never sealed (the session itself crashed) turns its running instances
//!   into crashed ones, so their next launch gets `recover`.
//!
//! Unlike gnome-session, Tuna does not skip XDG autostart when it
//! relaunched something (decision 3): autostart is how the tray, Valent
//! and the agents start. The store is `$XDG_STATE_HOME/tuna/app-sessions.json`,
//! private and written atomically, at most [`MAX_APPS`] apps of
//! [`MAX_INSTANCES`] instances.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

/// The switch's schema and key.
pub const SCHEMA: &str = "org.tuna.desktop.session";
pub const KEY_APP_RESTORE: &str = "app-restore";
/// GNOME's own setting, bound to Settings' "Reopen Windows After Login".
pub const DESKTOP_SESSION_SCHEMA: &str = "org.gnome.desktop.session";
pub const KEY_SAVE_RESTORE: &str = "save-restore";

/// `GtkRestoreReason` / gnome-session's `GsmRestoreReason`.
pub const REASON_PRISTINE: u32 = 0;
pub const REASON_LAUNCH: u32 = 1;
pub const REASON_RECOVER: u32 = 2;
pub const REASON_RESTORE: u32 = 3;

/// Apps remembered; the least recently used goes first.
pub const MAX_APPS: usize = 64;
/// Instances remembered per app.
pub const MAX_INSTANCES: usize = 16;
/// Ids an app is asked to clean up; the oldest go first.
pub const MAX_DISCARDED: usize = 64;
/// Store format.
const FORMAT_VERSION: i64 = 1;
/// Largest store read back.
const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// Where an instance stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstanceState {
    /// Registered and running (or running when the store was sealed).
    Running,
    /// Relaunched at this login, not yet registered again.
    Relaunching,
    /// Left the bus without `UnregisterRestore`.
    Crashed,
}

impl InstanceState {
    fn name(self) -> &'static str {
        match self {
            InstanceState::Running => "running",
            InstanceState::Relaunching => "relaunching",
            InstanceState::Crashed => "crashed",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "running" => InstanceState::Running,
            "relaunching" => InstanceState::Relaunching,
            "crashed" => InstanceState::Crashed,
            _ => return None,
        })
    }
}

/// One instance of an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instance {
    pub id: String,
    pub state: InstanceState,
    /// The bus name it registered from (this login only, never stored).
    pub bus_name: Option<String>,
}

/// What the store keeps of one app.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppRecord {
    pub instances: Vec<Instance>,
    /// The id it last quit cleanly with: its next normal launch gets it.
    pub next_id: Option<String>,
    /// Ids whose state the app should delete (`cleanup_ids`).
    pub discarded: Vec<String>,
    /// Microseconds since the epoch.
    pub last_used: i64,
}

/// Why `RegisterRestore` is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// No `<app-id>.desktop`: it could never be relaunched.
    NoDesktopFile,
    /// Not a plausible application id.
    BadAppId,
}

/// The relaunch store.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppStore {
    /// The end of the session was asked for (and not cancelled).
    pub sealed: bool,
    pub apps: BTreeMap<String, AppRecord>,
}

pub(crate) fn valid_app_id(app_id: &str) -> bool {
    !app_id.is_empty()
        && app_id.len() <= 255
        && !app_id.starts_with('.')
        && app_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && !id.starts_with('.')
}

fn push_bounded(list: &mut Vec<String>, id: String) {
    if !list.contains(&id) {
        list.push(id);
    }
    while list.len() > MAX_DISCARDED {
        list.remove(0);
    }
}

impl AppStore {
    /// Read a store; anything that is not a version-1 store is refused.
    pub fn parse(text: &str) -> Result<Self, String> {
        let root: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        match root.get("version").and_then(Value::as_i64) {
            Some(FORMAT_VERSION) => {}
            other => return Err(format!("unsupported store version {other:?}")),
        }
        let mut store = AppStore {
            sealed: root.get("sealed").and_then(Value::as_bool).unwrap_or(false),
            apps: BTreeMap::new(),
        };
        let Some(apps) = root.get("apps").and_then(Value::as_object) else {
            return Ok(store);
        };
        for (app_id, data) in apps {
            if !valid_app_id(app_id) {
                continue;
            }
            let ids = |key: &str| -> Vec<String> {
                data.get(key)
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(Value::as_str)
                            .filter(|id| valid_id(id))
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let mut record = AppRecord {
                next_id: data
                    .get("next-id")
                    .and_then(Value::as_str)
                    .filter(|id| valid_id(id))
                    .map(str::to_owned),
                last_used: data.get("last-used").and_then(Value::as_i64).unwrap_or(0),
                ..AppRecord::default()
            };
            for id in ids("discarded") {
                push_bounded(&mut record.discarded, id);
            }
            if let Some(instances) = data.get("instances").and_then(Value::as_array) {
                for instance in instances.iter().take(MAX_INSTANCES) {
                    let (Some(id), Some(state)) = (
                        instance
                            .get("id")
                            .and_then(Value::as_str)
                            .filter(|id| valid_id(id)),
                        instance
                            .get("state")
                            .and_then(Value::as_str)
                            .and_then(InstanceState::from_name),
                    ) else {
                        continue;
                    };
                    if record.instances.iter().all(|i| i.id != id) {
                        record.instances.push(Instance {
                            id: id.to_owned(),
                            state,
                            bus_name: None,
                        });
                    }
                }
            }
            store.apps.insert(app_id.clone(), record);
        }
        store.evict(None);
        Ok(store)
    }

    /// The store as the file holds it.
    pub fn to_json(&self) -> String {
        let mut apps = Map::new();
        for (app_id, record) in &self.apps {
            let instances: Vec<Value> = record
                .instances
                .iter()
                .map(|i| json!({"id": i.id, "state": i.state.name()}))
                .collect();
            let mut app = Map::new();
            app.insert("instances".into(), Value::Array(instances));
            if let Some(next) = &record.next_id {
                app.insert("next-id".into(), json!(next));
            }
            app.insert("discarded".into(), json!(record.discarded));
            app.insert("last-used".into(), json!(record.last_used));
            apps.insert(app_id.clone(), Value::Object(app));
        }
        let mut text = serde_json::to_string_pretty(&json!({
            "version": FORMAT_VERSION,
            "sealed": self.sealed,
            "apps": apps,
        }))
        .unwrap_or_default();
        text.push('\n');
        text
    }

    /// Read the store at `path`; missing, oversized or unreadable starts
    /// empty (and the next write replaces it).
    pub fn load(path: &Path) -> Self {
        match std::fs::metadata(path) {
            Ok(meta) if meta.len() > MAX_FILE_BYTES => {
                eprintln!(
                    "tuna-compositor: app sessions in {} too large; ignored",
                    path.display()
                );
                Self::default()
            }
            Ok(_) => std::fs::read_to_string(path)
                .map_err(|e| e.to_string())
                .and_then(|text| Self::parse(&text))
                .unwrap_or_else(|error| {
                    eprintln!(
                        "tuna-compositor: app sessions in {} ignored: {error}",
                        path.display()
                    );
                    Self::default()
                }),
            Err(_) => Self::default(),
        }
    }

    /// Write the store atomically and privately.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        crate::xdg_session::write_atomic(path, self.to_json().as_bytes())
    }

    fn evict(&mut self, keep: Option<&str>) {
        while self.apps.len() > MAX_APPS {
            let Some(oldest) = self
                .apps
                .iter()
                .filter(|(id, _)| Some(id.as_str()) != keep)
                .min_by(|(a_id, a), (b_id, b)| {
                    a.last_used.cmp(&b.last_used).then_with(|| a_id.cmp(b_id))
                })
                .map(|(id, _)| id.clone())
            else {
                return;
            };
            self.apps.remove(&oldest);
        }
    }

    /// Login. A sealed store (the last session ended cleanly) gives its
    /// running instances to relaunch when `relaunch` (the switch is on);
    /// otherwise, and for a store never sealed (the session crashed),
    /// they are handled as a clean quit or a crash. Instances a previous
    /// login relaunched but never saw register again are dropped. Returns
    /// the instances to relaunch, app by app.
    /// Whether a login relaunches `app_id` from this store.
    pub(crate) fn relaunches(&self, app_id: &str) -> bool {
        self.apps.get(app_id).is_some_and(|record| {
            record.instances.iter().any(|instance| {
                matches!(
                    instance.state,
                    InstanceState::Running | InstanceState::Relaunching
                )
            })
        })
    }

    pub fn login(&mut self, relaunch: bool) -> Vec<(String, String)> {
        let clean = self.sealed;
        self.sealed = false;
        let mut out = Vec::new();
        for (app_id, record) in &mut self.apps {
            let mut kept = Vec::new();
            for mut instance in std::mem::take(&mut record.instances) {
                instance.bus_name = None;
                match instance.state {
                    InstanceState::Relaunching => {
                        push_bounded(&mut record.discarded, instance.id);
                    }
                    InstanceState::Running if clean && relaunch => {
                        instance.state = InstanceState::Relaunching;
                        out.push((app_id.clone(), instance.id.clone()));
                        kept.push(instance);
                    }
                    InstanceState::Running if clean => {
                        // Switched off since: a clean quit.
                        if let Some(old) = record.next_id.replace(instance.id) {
                            push_bounded(&mut record.discarded, old);
                        }
                    }
                    InstanceState::Running => {
                        instance.state = InstanceState::Crashed;
                        kept.push(instance);
                    }
                    InstanceState::Crashed => kept.push(instance),
                }
            }
            record.instances = kept;
        }
        out
    }

    /// `RegisterRestore(app_id, bus_name)` at `now`: `(reason, instance id,
    /// clean-up ids)`. `has_desktop_file` is whether `<app_id>.desktop`
    /// exists; `fresh_id` makes a new id when one is needed.
    pub fn register(
        &mut self,
        app_id: &str,
        bus_name: &str,
        has_desktop_file: bool,
        now: i64,
        fresh_id: &mut dyn FnMut() -> String,
    ) -> Result<(u32, String, Vec<String>), Refusal> {
        if !valid_app_id(app_id) {
            return Err(Refusal::BadAppId);
        }
        if !has_desktop_file {
            return Err(Refusal::NoDesktopFile);
        }
        let record = self.apps.entry(app_id.to_owned()).or_default();
        record.last_used = now;
        let pick = |state: InstanceState| {
            record
                .instances
                .iter()
                .position(|i| i.state == state && i.bus_name.is_none())
        };
        let (reason, at) = if let Some(at) = pick(InstanceState::Relaunching) {
            (REASON_RESTORE, at)
        } else if let Some(at) = pick(InstanceState::Crashed) {
            (REASON_RECOVER, at)
        } else {
            let id = match record.next_id.take() {
                Some(id) => id,
                None => loop {
                    let id = fresh_id();
                    if record.instances.iter().all(|i| i.id != id)
                        && !record.discarded.contains(&id)
                    {
                        break id;
                    }
                },
            };
            // Room for it: crashed instances go before running ones.
            while record.instances.len() >= MAX_INSTANCES {
                let victim = record
                    .instances
                    .iter()
                    .position(|i| i.state == InstanceState::Crashed)
                    .unwrap_or(0);
                let gone = record.instances.remove(victim);
                push_bounded(&mut record.discarded, gone.id);
            }
            record.instances.push(Instance {
                id,
                state: InstanceState::Running,
                bus_name: None,
            });
            (REASON_LAUNCH, record.instances.len() - 1)
        };
        let instance = &mut record.instances[at];
        instance.state = InstanceState::Running;
        instance.bus_name = Some(bus_name.to_owned());
        let id = instance.id.clone();
        let cleanup = record.discarded.clone();
        self.evict(Some(app_id));
        Ok((reason, id, cleanup))
    }

    /// `UnregisterRestore`: a clean quit. Ignored while sealed (the app
    /// quits because the session ends, and comes back at login).
    pub fn unregister(&mut self, app_id: &str, instance_id: &str) -> bool {
        if self.sealed {
            return false;
        }
        let Some(record) = self.apps.get_mut(app_id) else {
            return false;
        };
        let Some(at) = record.instances.iter().position(|i| i.id == instance_id) else {
            return false;
        };
        let gone = record.instances.remove(at);
        if let Some(old) = record.next_id.replace(gone.id) {
            push_bounded(&mut record.discarded, old);
        }
        true
    }

    /// `DeletedInstanceIds`: the app deleted these ids' state.
    pub fn deleted(&mut self, app_id: &str, ids: &[String]) -> bool {
        let Some(record) = self.apps.get_mut(app_id) else {
            return false;
        };
        let before = record.discarded.len();
        record.discarded.retain(|id| !ids.contains(id));
        before != record.discarded.len()
    }

    /// A bus name left: an instance it registered without unregistering
    /// crashed, unless the store is sealed (it is quitting with the
    /// session). Whether anything changed.
    pub fn vanished(&mut self, bus_name: &str) -> bool {
        let sealed = self.sealed;
        let mut changed = false;
        for record in self.apps.values_mut() {
            for instance in &mut record.instances {
                if instance.bus_name.as_deref() == Some(bus_name) {
                    instance.bus_name = None;
                    if !sealed && instance.state == InstanceState::Running {
                        instance.state = InstanceState::Crashed;
                    }
                    changed = true;
                }
            }
        }
        changed
    }

    /// Whether `bus_name` registered an instance.
    pub fn holds(&self, bus_name: &str) -> bool {
        self.apps.values().any(|record| {
            record
                .instances
                .iter()
                .any(|i| i.bus_name.as_deref() == Some(bus_name))
        })
    }

    /// The end of the session was asked for.
    pub fn seal(&mut self) {
        self.sealed = true;
    }

    /// It was cancelled. Instances whose app left while sealed are
    /// crashed now: they are gone and nobody quit them.
    pub fn unseal(&mut self) {
        self.sealed = false;
        for record in self.apps.values_mut() {
            for instance in &mut record.instances {
                if instance.state == InstanceState::Running && instance.bus_name.is_none() {
                    instance.state = InstanceState::Crashed;
                }
            }
        }
    }

    /// A confirmed end with `save-restore` false: nothing is relaunched,
    /// and every instance's state is the app's to clean up.
    pub fn discard(&mut self) {
        for record in self.apps.values_mut() {
            for instance in std::mem::take(&mut record.instances) {
                push_bounded(&mut record.discarded, instance.id);
            }
        }
    }
}

/// A random instance id, `tuna-` and 16 hex digits (gnome-session prefixes
/// its ids with the session name too).
pub fn fresh_instance_id() -> String {
    format!("tuna-{:016x}", rand::random::<u64>())
}

/// Where the store lives: `$XDG_STATE_HOME/tuna/app-sessions.json`.
pub fn default_store_path() -> Option<PathBuf> {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .map(|home| home.join(".local/state"))
        })
        .map(|state| state.join("tuna").join("app-sessions.json"))
}

/// The XDG data directories, most important first.
fn data_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .map(|h| h.join(".local/share"))
        })
    {
        dirs.push(home);
    }
    let system = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
    dirs.extend(
        system
            .split(':')
            .map(PathBuf::from)
            .filter(|p| p.is_absolute()),
    );
    dirs
}

/// `<app_id>.desktop` as GLib's desktop-file lookup finds it: in each
/// data directory's `applications/`, the first one wins.
pub fn desktop_file(app_id: &str) -> Option<PathBuf> {
    desktop_file_in(&data_dirs(), app_id)
}

fn desktop_file_in(dirs: &[PathBuf], app_id: &str) -> Option<PathBuf> {
    if !valid_app_id(app_id) {
        return None;
    }
    dirs.iter()
        .map(|dir| dir.join("applications").join(format!("{app_id}.desktop")))
        .find(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fresh ids, unique across a test's calls.
    fn ids() -> impl FnMut() -> String {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
        || {
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            format!("tuna-{n}")
        }
    }

    fn register(store: &mut AppStore, app: &str, name: &str) -> (u32, String, Vec<String>) {
        store
            .register(app, name, true, 1, &mut ids())
            .expect("registered")
    }

    #[test]
    fn a_clean_logout_relaunches_running_apps_with_reason_restore() {
        let mut store = AppStore::default();
        let (reason, id, cleanup) = register(&mut store, "org.example.Notes", ":1.5");
        assert_eq!((reason, cleanup.len()), (REASON_LAUNCH, 0));
        // Logout: sealed first, the app quits with the session.
        store.seal();
        assert!(store.vanished(":1.5"));
        assert!(
            !store.unregister("org.example.Notes", &id),
            "ignored while sealed"
        );
        let text = store.to_json();
        let mut next = AppStore::parse(&text).unwrap();
        assert!(next.sealed);
        assert_eq!(
            next.login(true),
            vec![("org.example.Notes".to_owned(), id.clone())]
        );
        assert!(!next.sealed);
        // The relaunched instance registers again: restore, same id.
        let (reason, again, _) = register(&mut next, "org.example.Notes", ":1.9");
        assert_eq!((reason, again.as_str()), (REASON_RESTORE, id.as_str()));
        // A second window of the app opened by hand is a new instance.
        let (reason, other, _) = register(&mut next, "org.example.Notes", ":1.10");
        assert_eq!(reason, REASON_LAUNCH);
        assert_ne!(other, again);
    }

    #[test]
    fn a_crash_is_never_relaunched_and_the_next_launch_recovers() {
        let mut store = AppStore::default();
        let (_, id, _) = register(&mut store, "org.example.Notes", ":1.5");
        assert!(store.vanished(":1.5"), "left the bus without unregistering");
        assert_eq!(
            store.apps["org.example.Notes"].instances[0].state,
            InstanceState::Crashed
        );
        store.seal();
        let mut next = AppStore::parse(&store.to_json()).unwrap();
        assert!(
            next.login(true).is_empty(),
            "crashed apps are not relaunched"
        );
        let (reason, again, _) = register(&mut next, "org.example.Notes", ":1.7");
        assert_eq!((reason, again), (REASON_RECOVER, id));
    }

    #[test]
    fn a_session_that_crashed_relaunches_nothing_and_recovers() {
        let mut store = AppStore::default();
        let (_, id, _) = register(&mut store, "org.example.Notes", ":1.5");
        // Never sealed: the compositor died with the app running.
        let mut next = AppStore::parse(&store.to_json()).unwrap();
        assert!(next.login(true).is_empty());
        let (reason, again, _) = register(&mut next, "org.example.Notes", ":1.7");
        assert_eq!((reason, again), (REASON_RECOVER, id));
    }

    #[test]
    fn a_clean_quit_keeps_the_id_for_the_next_launch() {
        let mut store = AppStore::default();
        let (_, id, _) = register(&mut store, "org.example.Notes", ":1.5");
        assert!(store.unregister("org.example.Notes", &id));
        assert!(
            !store.vanished(":1.5"),
            "a quit app's departure is no crash"
        );
        store.seal();
        let mut next = AppStore::parse(&store.to_json()).unwrap();
        assert!(next.login(true).is_empty(), "a quit app is not relaunched");
        let (reason, again, _) = register(&mut next, "org.example.Notes", ":1.6");
        assert_eq!(
            (reason, again),
            (REASON_LAUNCH, id),
            "its windows come back"
        );
    }

    #[test]
    fn a_cancelled_logout_unseals_and_apps_gone_meanwhile_crashed() {
        let mut store = AppStore::default();
        let (_, stays, _) = register(&mut store, "org.example.Notes", ":1.5");
        let (_, leaves, _) = register(&mut store, "org.example.Mail", ":1.6");
        store.seal();
        store.vanished(":1.6");
        store.unseal();
        assert!(!store.sealed);
        let state = |app: &str| store.apps[app].instances[0].state;
        assert_eq!(state("org.example.Notes"), InstanceState::Running);
        assert_eq!(state("org.example.Mail"), InstanceState::Crashed);
        // After the cancel, a quit counts again.
        assert!(store.unregister("org.example.Notes", &stays));
        assert_ne!(stays, leaves);
    }

    #[test]
    fn save_restore_false_discards_everything_for_clean_up() {
        let mut store = AppStore::default();
        let (_, id, _) = register(&mut store, "org.example.Notes", ":1.5");
        store.seal();
        store.discard();
        let mut next = AppStore::parse(&store.to_json()).unwrap();
        assert!(next.login(true).is_empty());
        let (reason, fresh, cleanup) = register(&mut next, "org.example.Notes", ":1.8");
        assert_eq!(reason, REASON_LAUNCH);
        assert_ne!(fresh, id);
        assert_eq!(cleanup, vec![id.clone()]);
        // The app deleted that state: it is not handed out again.
        assert!(next.deleted("org.example.Notes", std::slice::from_ref(&id)));
        assert!(next.apps["org.example.Notes"].discarded.is_empty());
    }

    #[test]
    fn with_the_switch_off_a_saved_session_is_a_clean_quit() {
        let mut store = AppStore::default();
        let (_, id, _) = register(&mut store, "org.example.Notes", ":1.5");
        store.seal();
        let mut next = AppStore::parse(&store.to_json()).unwrap();
        assert!(next.login(false).is_empty());
        assert_eq!(
            next.apps["org.example.Notes"].next_id.as_deref(),
            Some(id.as_str())
        );
    }

    #[test]
    fn a_relaunch_that_never_registers_is_dropped_at_the_next_login() {
        let mut store = AppStore::default();
        register(&mut store, "org.example.Notes", ":1.5");
        store.seal();
        let mut next = AppStore::parse(&store.to_json()).unwrap();
        let relaunched = next.login(true);
        assert_eq!(relaunched.len(), 1);
        // The app failed to start: the next login does not try again.
        next.seal();
        let mut third = AppStore::parse(&next.to_json()).unwrap();
        assert!(third.login(true).is_empty());
        assert_eq!(
            third.apps["org.example.Notes"].discarded,
            vec![relaunched[0].1.clone()]
        );
    }

    #[test]
    fn apps_without_a_desktop_file_or_with_bad_ids_are_refused() {
        let mut store = AppStore::default();
        assert_eq!(
            store.register("org.example.Gone", ":1.1", false, 1, &mut ids()),
            Err(Refusal::NoDesktopFile)
        );
        for bad in ["", "../etc", ".hidden", "a b", "org/x"] {
            assert_eq!(
                store.register(bad, ":1.1", true, 1, &mut ids()),
                Err(Refusal::BadAppId),
                "{bad}"
            );
        }
        assert!(store.apps.is_empty());
        assert!(desktop_file("../../etc/passwd").is_none());
    }

    #[test]
    fn the_store_is_bounded() {
        let mut store = AppStore::default();
        for n in 0..MAX_APPS + 5 {
            store
                .register(
                    &format!("org.example.App{n}"),
                    ":1.1",
                    true,
                    n as i64,
                    &mut ids(),
                )
                .unwrap();
        }
        assert_eq!(store.apps.len(), MAX_APPS);
        assert!(
            !store.apps.contains_key("org.example.App0"),
            "least recently used went"
        );
        let mut many = AppStore::default();
        let mut fresh = ids();
        for n in 0..MAX_INSTANCES + 3 {
            many.register("org.example.Many", &format!(":1.{n}"), true, 1, &mut fresh)
                .unwrap();
        }
        let record = &many.apps["org.example.Many"];
        assert_eq!(record.instances.len(), MAX_INSTANCES);
        assert_eq!(record.discarded.len(), 3, "the oldest go to clean-up");
    }

    #[test]
    fn a_corrupt_store_starts_empty_and_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tuna/app-sessions.json");
        assert_eq!(AppStore::load(&path), AppStore::default());
        let mut store = AppStore::default();
        register(&mut store, "org.example.Notes", ":1.5");
        store.save(&path).unwrap();
        let mut loaded = AppStore::load(&path);
        // Bus names are never stored.
        assert!(loaded.apps["org.example.Notes"].instances[0]
            .bus_name
            .is_none());
        loaded.apps.get_mut("org.example.Notes").unwrap().instances[0].bus_name =
            Some(":1.5".into());
        assert_eq!(loaded, store);
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, &text[..text.len() / 2]).unwrap();
        assert_eq!(AppStore::load(&path), AppStore::default());
        for bad in [
            r#"{"version":2,"apps":{}}"#,
            "[]",
            r#"{"version":1,"apps":{"../x":{}}}"#,
        ] {
            std::fs::write(&path, bad).unwrap();
            assert!(AppStore::load(&path).apps.is_empty(), "{bad}");
        }
        store.save(&path).unwrap();
        assert_eq!(AppStore::load(&path).apps.len(), 1);
    }

    #[test]
    fn desktop_files_are_found_in_the_data_dirs_first_one_first() {
        let home = tempfile::tempdir().unwrap();
        let system = tempfile::tempdir().unwrap();
        for dir in [home.path(), system.path()] {
            std::fs::create_dir_all(dir.join("applications")).unwrap();
        }
        let write = |dir: &Path, name: &str| {
            std::fs::write(dir.join("applications").join(name), "[Desktop Entry]\n").unwrap()
        };
        write(system.path(), "org.example.Found.desktop");
        let dirs = [home.path().to_path_buf(), system.path().to_path_buf()];
        assert_eq!(
            desktop_file_in(&dirs, "org.example.Found"),
            Some(system.path().join("applications/org.example.Found.desktop"))
        );
        write(home.path(), "org.example.Found.desktop");
        assert_eq!(
            desktop_file_in(&dirs, "org.example.Found"),
            Some(home.path().join("applications/org.example.Found.desktop"))
        );
        assert_eq!(desktop_file_in(&dirs, "org.example.Missing"), None);
        assert_eq!(
            desktop_file_in(&dirs, "../applications/org.example.Found"),
            None
        );
    }
}
