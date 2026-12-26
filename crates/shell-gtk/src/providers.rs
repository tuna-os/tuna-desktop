//! Overview search providers (#57): GNOME Shell's remote search.
//!
//! Apps install `gnome-shell/search-providers/*.ini` under a data dir
//! and serve `org.gnome.Shell.SearchProvider2` on the session bus.
//! Discovery and ordering follow GNOME 51:
//!
//! - a provider counts only when its `DesktopId` app is installed;
//! - `org.gnome.desktop.search-providers`: `disable-external` turns all
//!   off, `disabled` drops one, `enabled` opts in a `DefaultDisabled`
//!   one, and `sort-order` ranks them (unlisted ones follow, by name);
//! - every query is asynchronous with a deadline, and a newer query
//!   cancels the older one, so a slow provider never delays app results;
//! - the list is loaded again when a key of
//!   `org.gnome.desktop.search-providers` changes or an app is installed
//!   or removed (`remoteSearch.js` `_reloadRemoteProviders`, run on the
//!   settings' `changed` and the app system's `installed-changed`), so a
//!   store installed after login (Bazaar's provider comes with its
//!   Flatpak) or switched on in Settings answers at once.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gio::prelude::*;

/// Provider D-Bus interface (version 2, the only one GNOME 51 calls).
pub const IFACE: &str = "org.gnome.Shell.SearchProvider2";
/// GNOME's per-provider budget before results are dropped.
pub const CALL_TIMEOUT_MS: i32 = 5000;
/// Rows a list provider shows (GNOME 51's list results).
pub const MAX_ROWS: usize = 3;
const SETTINGS_SCHEMA: &str = "org.gnome.desktop.search-providers";

/// One provider from its `.ini` file.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderInfo {
    pub desktop_id: String,
    pub bus_name: String,
    pub object_path: String,
    pub default_disabled: bool,
}

/// Parse one provider file; `None` unless it is a complete version-2
/// provider.
pub fn parse_ini(text: &str) -> Option<ProviderInfo> {
    let key_file = glib::KeyFile::new();
    key_file
        .load_from_data(text, glib::KeyFileFlags::NONE)
        .ok()?;
    let group = "Shell Search Provider";
    let get = |k: &str| key_file.string(group, k).ok().map(|s| s.to_string());
    if key_file.integer(group, "Version").ok()? != 2 {
        return None;
    }
    Some(ProviderInfo {
        desktop_id: get("DesktopId")?,
        bus_name: get("BusName")?,
        object_path: get("ObjectPath")?,
        default_disabled: key_file.boolean(group, "DefaultDisabled").unwrap_or(false),
    })
}

/// The user's provider settings (GNOME's keys, defaults when absent).
#[derive(Debug, Default, Clone)]
pub struct ProviderSettings {
    pub disable_external: bool,
    pub disabled: Vec<String>,
    pub enabled: Vec<String>,
    pub sort_order: Vec<String>,
}

impl ProviderSettings {
    /// Read GNOME's keys; defaults when the schema is not installed.
    pub fn load() -> Self {
        let Some(source) = gio::SettingsSchemaSource::default() else {
            return Self::default();
        };
        if source.lookup(SETTINGS_SCHEMA, true).is_none() {
            return Self::default();
        }
        let s = gio::Settings::new(SETTINGS_SCHEMA);
        let list = |k: &str| s.strv(k).iter().map(|v| v.to_string()).collect();
        Self {
            disable_external: s.boolean("disable-external"),
            disabled: list("disabled"),
            enabled: list("enabled"),
            sort_order: list("sort-order"),
        }
    }
}

/// Call `changed` whenever a key of `org.gnome.desktop.search-providers`
/// changes. The settings object must be kept for the signal to fire;
/// `None` when the schema is not installed.
pub fn watch_settings(changed: impl Fn() + 'static) -> Option<gio::Settings> {
    let source = gio::SettingsSchemaSource::default()?;
    source.lookup(SETTINGS_SCHEMA, true)?;
    let settings = gio::Settings::new(SETTINGS_SCHEMA);
    settings.connect_changed(None, move |_, _| changed());
    Some(settings)
}

/// Runs a reload once per burst of requests: a package manager writes
/// many files, and every one marks the app list changed.
pub struct Coalesce {
    pending: std::cell::Cell<bool>,
    run: Box<dyn Fn()>,
}

impl Coalesce {
    pub fn new(run: impl Fn() + 'static) -> Rc<Self> {
        Rc::new(Self {
            pending: std::cell::Cell::new(false),
            run: Box::new(run),
        })
    }

    /// Ask for a reload; it runs on the next idle, once however often it
    /// was asked meanwhile.
    pub fn request(self: &Rc<Self>) {
        if self.pending.replace(true) {
            return;
        }
        let me = self.clone();
        glib::MainContext::ref_thread_default().spawn_local(async move {
            me.pending.set(false);
            (me.run)();
        });
    }
}

/// Filter and order providers as GNOME does. `installed` says whether
/// a desktop id names an installed app.
pub fn select(
    mut found: Vec<ProviderInfo>,
    settings: &ProviderSettings,
    installed: impl Fn(&str) -> bool,
) -> Vec<ProviderInfo> {
    if settings.disable_external {
        return Vec::new();
    }
    found.retain(|p| {
        installed(&p.desktop_id)
            && if p.default_disabled {
                settings.enabled.contains(&p.desktop_id)
            } else {
                !settings.disabled.contains(&p.desktop_id)
            }
    });
    // One provider per desktop id: the first data dir wins.
    let mut seen = std::collections::HashSet::new();
    found.retain(|p| seen.insert(p.desktop_id.clone()));
    let rank = |p: &ProviderInfo| {
        settings
            .sort_order
            .iter()
            .position(|id| *id == p.desktop_id)
            .unwrap_or(usize::MAX)
    };
    found.sort_by(|a, b| rank(a).cmp(&rank(b)).then(a.desktop_id.cmp(&b.desktop_id)));
    found
}

/// Data dirs to scan, user first, then the system ones.
pub fn data_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![glib::user_data_dir()];
    dirs.extend(glib::system_data_dirs());
    dirs
}

/// Every parseable provider file under `dirs`, in dir then name order.
pub fn discover(dirs: &[PathBuf]) -> Vec<ProviderInfo> {
    let mut out = Vec::new();
    for dir in dirs {
        let dir: &Path = &dir.join("gnome-shell/search-providers");
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "ini"))
            .collect();
        files.sort();
        for file in files {
            if let Some(info) = std::fs::read_to_string(&file)
                .ok()
                .and_then(|t| parse_ini(&t))
            {
                out.push(info);
            }
        }
    }
    out
}

/// One displayable result.
#[derive(Debug, Clone, PartialEq)]
pub struct ResultMeta {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub icon: Option<gio::Icon>,
}

/// Decode one `GetResultMetas` entry (`a{sv}`); `None` without id/name.
pub fn parse_meta(dict: &glib::VariantDict) -> Option<ResultMeta> {
    let string = |k: &str| dict.lookup_value(k, None).and_then(|v| v.get::<String>());
    let icon = dict
        .lookup_value("icon", None)
        .and_then(|v| gio::Icon::deserialize(&v))
        .or_else(|| string("gicon").and_then(|s| gio::Icon::for_string(&s).ok()));
    Some(ResultMeta {
        id: string("id")?,
        name: string("name")?,
        description: string("description").filter(|d| !d.is_empty()),
        icon,
    })
}

/// A provider bound to the session bus.
#[derive(Clone)]
pub struct Remote {
    pub info: ProviderInfo,
    conn: gio::DBusConnection,
}

impl Remote {
    pub fn new(info: ProviderInfo, conn: &gio::DBusConnection) -> Self {
        Self {
            info,
            conn: conn.clone(),
        }
    }

    fn call(
        &self,
        method: &str,
        args: glib::Variant,
        reply: Option<&str>,
        cancel: &gio::Cancellable,
        done: impl FnOnce(Option<glib::Variant>) + 'static,
    ) {
        let reply = reply.and_then(|r| glib::VariantTy::new(r).ok());
        self.conn.call(
            Some(&self.info.bus_name),
            &self.info.object_path,
            IFACE,
            method,
            Some(&args),
            reply,
            gio::DBusCallFlags::NONE,
            CALL_TIMEOUT_MS,
            Some(cancel),
            move |r| done(r.ok()),
        );
    }

    /// Result ids and their metas for `terms`; `done` gets an empty list
    /// on any failure, cancellation, or timeout.
    pub fn search(
        &self,
        terms: Vec<String>,
        cancel: &gio::Cancellable,
        done: impl FnOnce(Vec<ResultMeta>) + 'static,
    ) {
        let me = self.clone();
        let cancel2 = cancel.clone();
        let done = Rc::new(RefCell::new(Some(done)));
        let finish = {
            let done = done.clone();
            move |metas: Vec<ResultMeta>| {
                if let Some(f) = done.borrow_mut().take() {
                    f(metas);
                }
            }
        };
        let finish = Rc::new(finish);
        let f1 = finish.clone();
        self.call(
            "GetInitialResultSet",
            (terms,).to_variant(),
            Some("(as)"),
            cancel,
            move |reply| {
                let ids: Vec<String> = reply
                    .and_then(|v| v.child_value(0).get::<Vec<String>>())
                    .unwrap_or_default();
                let ids: Vec<String> = ids.into_iter().take(MAX_ROWS).collect();
                if ids.is_empty() {
                    return f1(Vec::new());
                }
                let f2 = f1.clone();
                me.call(
                    "GetResultMetas",
                    (ids,).to_variant(),
                    Some("(aa{sv})"),
                    &cancel2,
                    move |reply| {
                        let metas = reply
                            .map(|v| {
                                v.child_value(0)
                                    .iter()
                                    .filter_map(|d| parse_meta(&glib::VariantDict::new(Some(&d))))
                                    .collect()
                            })
                            .unwrap_or_default();
                        f2(metas);
                    },
                );
            },
        );
    }

    /// Open one result (the provider's app decides how).
    pub fn activate(&self, id: &str, terms: Vec<String>) {
        let args = (id, terms, timestamp()).to_variant();
        self.call(
            "ActivateResult",
            args,
            None,
            &gio::Cancellable::new(),
            |_| {},
        );
    }

    /// Open the provider's app on these terms (its icon in the list).
    pub fn launch_search(&self, terms: Vec<String>) {
        let args = (terms, timestamp()).to_variant();
        self.call("LaunchSearch", args, None, &gio::Cancellable::new(), |_| {});
    }
}

fn timestamp() -> u32 {
    (glib::monotonic_time() / 1000) as u32
}

/// The installed app behind a provider's `DesktopId` (app ids are
/// stored without the `.desktop` suffix).
pub fn provider_app<'a>(
    apps: &'a tuna_shell_host::apps::AppProvider,
    desktop_id: &str,
) -> Option<&'a tuna_shell_host::apps::AppEntry> {
    apps.entry(desktop_id.trim_end_matches(".desktop"))
        .or_else(|| apps.entry(desktop_id))
}

/// The app behind a window's app id as
/// [`ShellModel::window_app`](tuna_shell_host::model::ShellModel::window_app)
/// gives it, apps the overview leaves out included.
pub fn window_entry<'a>(
    apps: &'a tuna_shell_host::apps::AppProvider,
    app_id: &str,
) -> Option<&'a tuna_shell_host::apps::AppEntry> {
    apps.installed(app_id.trim_end_matches(".desktop"))
        .or_else(|| apps.installed(app_id))
}

/// Split a query into terms as GNOME does (whitespace, lowercase).
pub fn terms(query: &str) -> Vec<String> {
    query.split_whitespace().map(|t| t.to_lowercase()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILES: &str = "[Shell Search Provider]\nDesktopId=org.gnome.Nautilus.desktop\nBusName=org.gnome.Nautilus\nObjectPath=/org/gnome/Nautilus/SearchProvider\nVersion=2\n";

    fn info(id: &str, default_disabled: bool) -> ProviderInfo {
        ProviderInfo {
            desktop_id: id.into(),
            bus_name: format!("bus.{id}"),
            object_path: "/p".into(),
            default_disabled,
        }
    }

    #[test]
    fn ini_needs_version_2_and_every_key() {
        let p = parse_ini(FILES).unwrap();
        assert_eq!(p.desktop_id, "org.gnome.Nautilus.desktop");
        assert!(!p.default_disabled);
        assert!(parse_ini(&FILES.replace("Version=2", "Version=1")).is_none());
        assert!(parse_ini(&FILES.replace("BusName=org.gnome.Nautilus\n", "")).is_none());
        assert!(parse_ini("not an ini").is_none());
        let off = parse_ini(&format!("{FILES}DefaultDisabled=true\n")).unwrap();
        assert!(off.default_disabled);
    }

    #[test]
    fn selection_follows_gnome_settings() {
        let found = vec![
            info("b.desktop", false),
            info("a.desktop", false),
            info("c.desktop", true),
            info("gone.desktop", false),
            info("a.desktop", false),
        ];
        let installed = |id: &str| id != "gone.desktop";
        let ids = |v: Vec<ProviderInfo>| v.into_iter().map(|p| p.desktop_id).collect::<Vec<_>>();

        let defaults = ProviderSettings::default();
        assert_eq!(
            ids(select(found.clone(), &defaults, installed)),
            ["a.desktop", "b.desktop"]
        );

        let tuned = ProviderSettings {
            disabled: vec!["a.desktop".into()],
            enabled: vec!["c.desktop".into()],
            sort_order: vec!["c.desktop".into()],
            ..Default::default()
        };
        assert_eq!(
            ids(select(found.clone(), &tuned, installed)),
            ["c.desktop", "b.desktop"]
        );

        let off = ProviderSettings {
            disable_external: true,
            ..Default::default()
        };
        assert!(select(found, &off, installed).is_empty());
    }

    #[test]
    fn metas_need_id_and_name() {
        let d = glib::VariantDict::new(None);
        d.insert("id", "doc-1");
        d.insert("name", "Report.odt");
        d.insert("description", "");
        let m = parse_meta(&d).unwrap();
        assert_eq!(m.name, "Report.odt");
        assert_eq!(m.description, None);
        let bare = glib::VariantDict::new(None);
        bare.insert("id", "x");
        assert!(parse_meta(&bare).is_none());
    }

    #[test]
    fn desktop_ids_match_with_or_without_the_suffix() {
        let entry = tuna_shell_host::apps::AppEntry {
            app_id: "org.gnome.Nautilus".to_owned(),
            name: "Files".to_owned(),
            generic_name: None,
            keywords: Vec::new(),
            argv: Vec::new(),
            icon: None,
            categories: Vec::new(),
            new_window: Default::default(),
            terminal: false,
            startup_wm_class: None,
        };
        let apps = tuna_shell_host::apps::AppProvider::new(vec![entry]);
        // GNOME's favorite-apps and DesktopId keys carry ".desktop".
        assert!(provider_app(&apps, "org.gnome.Nautilus.desktop").is_some());
        assert!(provider_app(&apps, "org.gnome.Nautilus").is_some());
        assert!(provider_app(&apps, "org.gnome.Other.desktop").is_none());
    }

    #[test]
    fn a_provider_installed_later_is_found_on_the_next_discovery() {
        let dir = std::env::temp_dir().join(format!("tuna-providers-{}", std::process::id()));
        let providers = dir.join("gnome-shell/search-providers");
        std::fs::create_dir_all(&providers).unwrap();
        let dirs = [dir.clone()];
        assert!(discover(&dirs).is_empty());
        // Bazaar's own file, as its Flatpak exports it (DefaultDisabled).
        std::fs::write(
            providers.join("io.github.kolunmi.Bazaar.search-provider.ini"),
            "[Shell Search Provider]\nDesktopId=io.github.kolunmi.Bazaar.desktop\nBusName=io.github.kolunmi.Bazaar.SearchProvider\nObjectPath=/io/github/kolunmi/Bazaar/SearchProvider\nVersion=2\nDefaultDisabled=true\n",
        )
        .unwrap();
        let found = discover(&dirs);
        assert_eq!(found.len(), 1);
        let on = ProviderSettings {
            enabled: vec!["io.github.kolunmi.Bazaar.desktop".into()],
            ..ProviderSettings::default()
        };
        assert_eq!(select(found.clone(), &on, |_| true).len(), 1);
        // Not yet enabled, or its app not yet installed: left out.
        assert!(select(found.clone(), &ProviderSettings::default(), |_| true).is_empty());
        assert!(select(found, &on, |_| false).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The provider and desktop files the packages ship for the cloud
    /// drive service (#1978). The shell cannot link the service's crate,
    /// so what the service serves is read from its source.
    #[test]
    fn the_shipped_cloud_drive_provider_is_selected_and_matches_the_service() {
        // Runa builds this file too, from another folder of the repository.
        let repository = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .find(|root| root.join("share/gnome-shell/search-providers").is_dir())
            .expect("the repository");
        let share = |path: &str| std::fs::read_to_string(repository.join("share").join(path));
        let info = parse_ini(
            &share("gnome-shell/search-providers/org.tuna.CloudDrive.search-provider.ini").unwrap(),
        )
        .unwrap();

        let service = include_str!("../../clouddrive/src/service.rs");
        let search = include_str!("../../clouddrive/src/service/search.rs");
        assert!(service.contains(&format!("pub const NAME: &str = \"{}\";", info.bus_name)));
        assert!(search.contains(&format!(
            "pub(super) const PATH: &str = \"{}\";",
            info.object_path
        )));
        assert!(!info.default_disabled);

        // GNOME Shell drops a provider whose app should not show
        // (`remoteSearch.js`), and so does this shell. So the entry has no
        // `NoDisplay`, and only the Tuna session shows it.
        let entry = share(&format!("applications/{}", info.desktop_id)).unwrap();
        assert!(entry.lines().any(|line| line == "OnlyShowIn=Tuna;"));
        // Without that line, as the test's own desktop is not Tuna.
        let dir = std::env::temp_dir().join(format!("tuna-cloud-provider-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(&info.desktop_id),
            entry.replace("OnlyShowIn=Tuna;\n", ""),
        )
        .unwrap();
        let apps = tuna_shell_host::apps::AppProvider::in_dirs(std::slice::from_ref(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
        let chosen = select(vec![info.clone()], &ProviderSettings::default(), |id| {
            provider_app(&apps, id).is_some()
        });
        assert_eq!(chosen, [info]);
    }

    #[test]
    fn coalesce_runs_once_per_burst() {
        let _dispatch = crate::test_dispatch_guard();
        let ctx = glib::MainContext::new();
        ctx.with_thread_default(|| {
            let runs = Rc::new(std::cell::Cell::new(0));
            let counter = runs.clone();
            let reload = Coalesce::new(move || counter.set(counter.get() + 1));
            reload.request();
            reload.request();
            reload.request();
            while ctx.iteration(false) {}
            assert_eq!(runs.get(), 1);
            reload.request();
            while ctx.iteration(false) {}
            assert_eq!(runs.get(), 2);
        })
        .unwrap();
    }

    #[test]
    fn terms_split_and_lowercase() {
        assert_eq!(terms("  Quarterly  REPORT "), ["quarterly", "report"]);
        assert!(terms("   ").is_empty());
    }
}
