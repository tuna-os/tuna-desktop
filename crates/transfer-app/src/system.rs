//! This computer: its Flatpak apps and remotes, its settings, and the changes
//! a person confirmed.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::Path;

use crate::sandbox;
use gio::prelude::*;
use glib::variant::ToVariant;
use serde_json::{json, Value as Json};
use tuna_transfer_list::{
    App, Extension, Installed, Key, On, Setting, Source, Value, Why, Xkb, EQUIVALENTS, KEYS,
};

/// This app's own Flatpak.
const OWN_ID: &str = "org.tunaos.TransferApp";

/// Where xkeyboard-config keeps its registry, below `/usr`.
const XKB_RULES: &str = "share/X11/xkb/rules";

/// The Flatpak installation a remote belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    System,
    User,
}

impl Scope {
    fn option(self) -> &'static str {
        match self {
            Self::System => "--system",
            Self::User => "--user",
        }
    }
}

/// The Flatpak apps and remotes this computer has.
#[derive(Clone, Debug, Default)]
pub struct Flatpaks {
    pub apps: Vec<App>,
    /// Installed apps whose ID, remote or branch can't be carried.
    pub left_out: usize,
    system: BTreeSet<String>,
    user: BTreeSet<String>,
}

impl Flatpaks {
    pub async fn read() -> Self {
        if sandbox::sandboxed() {
            return Self::read_folders();
        }
        let mut found = Self {
            system: remotes(Scope::System).await,
            user: remotes(Scope::User).await,
            ..Self::default()
        };
        let list = [
            "flatpak",
            "list",
            "--app",
            "--columns=application,origin,branch",
        ];
        for line in lines(&list).await {
            let mut fields = line.split('\t');
            let mut field = || fields.next().unwrap_or_default().trim();
            match App::new(field(), field(), field()) {
                // Installed for the system and for this user: one is enough.
                Ok(app) if found.has(&app) => {}
                Ok(app) => found.apps.push(app),
                Err(_) => found.left_out += 1,
            }
        }
        found
    }

    /// The installed apps, from the installations' own folders. Nothing is
    /// installed from a sandbox, so the remotes are not listed.
    fn read_folders() -> Self {
        let mut found = Self::default();
        let user = glib::home_dir().join(".local/share/flatpak");
        for root in [Path::new("/var/lib/flatpak"), user.as_path()] {
            let (apps, left_out) = sandbox::apps(root);
            found.left_out += left_out;
            for app in apps {
                // The person installed this one only to make the list.
                if app.id() != OWN_ID && !found.has(&app) {
                    found.apps.push(app);
                }
            }
        }
        found
    }

    /// Whether this computer has the app, in any version.
    pub fn has(&self, app: &App) -> bool {
        self.apps.iter().any(|have| have.id() == app.id())
    }

    /// Where the app can be installed: only a remote that is already here.
    pub fn scope(&self, app: &App) -> Option<Scope> {
        if self.system.contains(app.remote()) {
            Some(Scope::System)
        } else if self.user.contains(app.remote()) {
            Some(Scope::User)
        } else {
            None
        }
    }
}

async fn remotes(scope: Scope) -> BTreeSet<String> {
    lines(&["flatpak", "remotes", scope.option(), "--columns=name"])
        .await
        .into_iter()
        .map(|line| line.trim().to_owned())
        .collect()
}

/// The lines a command prints; none if it is missing or fails.
async fn lines(command: &[&str]) -> Vec<String> {
    let arguments: Vec<&OsStr> = command.iter().map(OsStr::new).collect();
    let flags = gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE;
    let Ok(process) = gio::Subprocess::newv(&arguments, flags) else {
        return Vec::new();
    };
    match process.communicate_utf8_future(None).await {
        Ok((Some(output), _)) if process.is_successful() => {
            output.lines().map(str::to_owned).collect()
        }
        _ => Vec::new(),
    }
}

/// Installs `app`, and says so if its remote gave something else: Flatpak
/// follows a remote that says an app now has another name, and calls that done.
pub async fn install(app: &App, scope: Scope) -> Result<(), String> {
    let before = Flatpaks::read().await;
    run_install(app, scope).await?;
    let after = Flatpaks::read().await;
    if after.has(app) {
        return Ok(());
    }
    let new: Vec<&str> = after
        .apps
        .iter()
        .filter(|app| !before.has(app))
        .map(App::id)
        .collect();
    Err(if new.is_empty() {
        "its app source did not install it, and may have renamed it".to_owned()
    } else {
        format!("its app source installed {} instead", new.join(", "))
    })
}

/// Asks Flatpak for `app` from a remote that is already here. No shell is involved,
/// `--` ends the options, and the remote's name comes first, so nothing in the
/// app can be read as an option or a file.
async fn run_install(app: &App, scope: Scope) -> Result<(), String> {
    let name = format!("{}//{}", app.id(), app.branch());
    let command = [
        "flatpak",
        "install",
        "--assumeyes",
        "--app",
        scope.option(),
        "--",
        app.remote(),
        &name,
    ]
    .map(OsStr::new);
    let flags = gio::SubprocessFlags::STDOUT_SILENCE | gio::SubprocessFlags::STDERR_PIPE;
    let process = gio::Subprocess::newv(&command, flags)
        .map_err(|_| "Flatpak is not installed".to_owned())?;
    let (_, errors) = process
        .communicate_utf8_future(None)
        .await
        .map_err(|error| error.to_string())?;
    if process.is_successful() {
        return Ok(());
    }
    let errors = errors.unwrap_or_default();
    let last = errors.lines().rev().find(|line| !line.trim().is_empty());
    Err(last.map_or_else(
        || "Flatpak could not install it".to_owned(),
        |line| {
            line.trim_start_matches("error: ")
                .chars()
                .take(200)
                .collect()
        },
    ))
}

/// The keyboard layouts, options and input methods that are installed.
pub async fn installed() -> Installed {
    let mut xkb = Xkb::default();
    for file in ["evdev.xml", "evdev.extras.xml"] {
        if let Ok(xml) = std::fs::read_to_string(sandbox::host_usr(XKB_RULES).join(file)) {
            xkb.add(&xml);
        }
    }
    let ibus = if sandbox::sandboxed() {
        sandbox::ibus_engines(&sandbox::host_usr("share/ibus/component"))
    } else {
        lines(&["ibus", "list-engine", "--name-only"]).await
    };
    Installed {
        xkb,
        ibus: ibus
            .into_iter()
            .map(|name| name.trim().to_owned())
            .collect(),
    }
}

/// `key` in GSettings, if this computer has its schema.
fn find(key: &Key) -> Option<(gio::Settings, gio::SettingsSchemaKey)> {
    find_in(key.schema, key.name)
}

fn find_in(schema: &str, key: &str) -> Option<(gio::Settings, gio::SettingsSchemaKey)> {
    let schema = gio::SettingsSchemaSource::default()?.lookup(schema, true)?;
    schema.has_key(key).then(|| {
        let found = schema.key(key);
        (
            gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None),
            found,
        )
    })
}

/// The strings of `key`, if this computer has it.
fn texts(schema: &str, key: &str) -> Vec<String> {
    let Some((settings, found)) = find_in(schema, key) else {
        return Vec::new();
    };
    match found.value_type().as_str() {
        "as" => settings.strv(key).iter().map(ToString::to_string).collect(),
        _ => Vec::new(),
    }
}

/// Whether the person turned this switch of Tuna's on.
fn switched_on(schema: &str, key: &str) -> bool {
    find_in(schema, key)
        .and_then(|(settings, _)| settings.user_value(key))
        .and_then(|value| value.get::<bool>())
        == Some(true)
}

/// The extensions that are on: GNOME's own list, and on a Tuna computer the
/// features and extensions of Tuna's that stand for them.
pub fn extensions() -> Vec<Extension> {
    let off = texts("org.gnome.shell", "disabled-extensions");
    let all_off = find_in("org.gnome.shell", "disable-user-extensions")
        .is_some_and(|(settings, _)| settings.boolean("disable-user-extensions"));
    let mut names = if all_off {
        Vec::new()
    } else {
        texts("org.gnome.shell", "enabled-extensions")
    };
    names.retain(|name| !off.contains(name));
    let ports = texts("org.tuna.shell.extensions", "enabled-extensions");
    for equivalent in &EQUIVALENTS {
        let on = match equivalent.on {
            On::Switch(schema, key) => switched_on(schema, key),
            On::Port(id) => ports.iter().any(|port| port == id),
            On::Already => false,
        };
        if on
            && !names
                .iter()
                .any(|name| equivalent.uuids.contains(&name.as_str()))
        {
            names.push(equivalent.uuids[0].to_owned());
        }
    }
    let mut found: Vec<Extension> = Vec::new();
    for name in names {
        match Extension::new(&name) {
            Ok(extension) if !found.contains(&extension) => found.push(extension),
            _ => {}
        }
    }
    found
}

/// A GNOME extension's own settings. Its schema is in its own directory,
/// the person's copy before the system's.
fn extension_settings(uuid: &str, schema: &str) -> Option<gio::Settings> {
    // A sandbox has its own data folder: the person's extensions are in the real one.
    let user = if sandbox::sandboxed() {
        glib::home_dir().join(".local/share")
    } else {
        glib::user_data_dir()
    };
    let dirs = [user, sandbox::host_usr("share")]
        .into_iter()
        .chain(glib::system_data_dirs());
    let parent = gio::SettingsSchemaSource::default();
    for dir in dirs {
        let dir = dir
            .join("gnome-shell/extensions")
            .join(uuid)
            .join("schemas");
        let Ok(source) = gio::SettingsSchemaSource::from_directory(&dir, parent.as_ref(), false)
        else {
            continue;
        };
        if let Some(found) = source.lookup(schema, false) {
            return Some(gio::Settings::new_full(
                &found,
                None::<&gio::SettingsBackend>,
                None,
            ));
        }
    }
    // Some distributions install the schema with the system's.
    let found = parent?.lookup(schema, true)?;
    Some(gio::Settings::new_full(
        &found,
        None::<&gio::SettingsBackend>,
        None,
    ))
}

/// The value the person set for `key`, where this computer keeps it.
fn user_value(key: &Key, on: &[Extension]) -> Option<glib::Variant> {
    let Some((uuid, schema)) = key.gnome else {
        return find(key)?.0.user_value(key.name);
    };
    // An extension that is off has nothing to carry.
    let equivalent = Extension::new(uuid).ok()?.equivalent()?;
    let uuid = on
        .iter()
        .find(|found| equivalent.uuids.contains(&found.uuid()))?
        .uuid();
    if let Some(settings) = extension_settings(uuid, schema) {
        if settings
            .settings_schema()
            .is_some_and(|s| s.has_key(key.name))
        {
            return settings.user_value(key.name);
        }
    }
    find(key)?.0.user_value(key.name)
}

/// The settings the person changed on this computer, and the titles of those
/// that can't be carried.
pub fn settings(
    installed: &Installed,
    on: &[Extension],
) -> (Vec<Setting>, Vec<(&'static str, Why)>) {
    let (mut settings, mut left_out) = (Vec::new(), Vec::new());
    for key in &KEYS {
        let Some(value) = user_value(key, on) else {
            continue;
        };
        match json_of(&value)
            .ok_or(Why::Malformed)
            .and_then(|value| Setting::new(key, &value, installed))
        {
            Ok(setting) => settings.push(setting),
            Err(why) => left_out.push((key.title, why)),
        }
    }
    (settings, left_out)
}

fn json_of(value: &glib::Variant) -> Option<Json> {
    if let Some(text) = value.str() {
        return Some(json!(text));
    }
    if let Some(switch) = value.get::<bool>() {
        return Some(json!(switch));
    }
    if let Some(whole) = value.get::<i32>() {
        return Some(json!(whole));
    }
    if let Some(real) = value.get::<f64>() {
        return Some(json!(real));
    }
    if let Some(texts) = value.get::<Vec<String>>() {
        return Some(json!(texts));
    }
    value
        .get::<Vec<(String, String)>>()
        .map(|sources| json!(sources))
}

/// Applies a checked setting.
pub fn apply(setting: &Setting) -> Result<(), String> {
    let key = setting.key();
    let (settings, schema_key) =
        find(key).ok_or_else(|| "this computer doesn't have this setting".to_owned())?;
    let value = match setting.value() {
        Value::Text(text) => text.to_variant(),
        Value::Real(real) => real.to_variant(),
        Value::Whole(whole) => whole.to_variant(),
        Value::Switch(on) => on.to_variant(),
        Value::Texts(texts) => texts.to_variant(),
        Value::Sources(sources) => sources
            .iter()
            .map(|source| match source {
                Source::Xkb(name) => ("xkb", name.as_str()),
                Source::Ibus(name) => ("ibus", name.as_str()),
            })
            .collect::<Vec<_>>()
            .to_variant(),
    };
    // GSettings aborts or only logs where these differ.
    if value.type_() != schema_key.value_type() || !schema_key.range_check(&value) {
        return Err("this computer doesn't take this value".to_owned());
    }
    if !settings.is_writable(key.name) {
        return Err("your administrator manages this setting".to_owned());
    }
    settings
        .set_value(key.name, &value)
        .map_err(|_| "it could not be changed".to_owned())?;
    gio::Settings::sync();
    Ok(())
}

/// Whether this computer has Tuna's extension `id`, as the system installs it.
fn has_port(id: &str) -> bool {
    glib::system_data_dirs()
        .iter()
        .any(|dir| dir.join(format!("tuna/extensions/{id}.toml")).is_file())
}

/// Turns on Tuna's equivalent of an extension. Only what [`EQUIVALENTS`] names
/// is written, never anything from the list.
pub fn turn_on(on: On) -> Result<(), String> {
    let missing = || "this computer doesn't have it".to_owned();
    let managed = || "your administrator manages this setting".to_owned();
    let failed = |_| "it could not be changed".to_owned();
    match on {
        On::Switch(schema, key) => {
            let (settings, found) = find_in(schema, key).ok_or_else(missing)?;
            if found.value_type().as_str() != "b" {
                return Err(missing());
            }
            if !settings.is_writable(key) {
                return Err(managed());
            }
            settings.set_boolean(key, true).map_err(failed)?;
        }
        On::Port(id) => {
            if !has_port(id) {
                return Err(missing());
            }
            let key = "enabled-extensions";
            let (settings, _) = find_in("org.tuna.shell.extensions", key).ok_or_else(missing)?;
            if !settings.is_writable(key) {
                return Err(managed());
            }
            let mut ports: Vec<String> = texts("org.tuna.shell.extensions", key);
            if !ports.iter().any(|port| port == id) {
                ports.push(id.to_owned());
                settings.set_strv(key, ports).map_err(failed)?;
            }
        }
        On::Already => {}
    }
    gio::Settings::sync();
    Ok(())
}
