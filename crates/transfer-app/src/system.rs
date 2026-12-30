//! This computer: its Flatpak apps and remotes, its settings, and the changes
//! a person confirmed.

use std::collections::BTreeSet;
use std::ffi::OsStr;

use gio::prelude::*;
use glib::variant::ToVariant;
use serde_json::{json, Value as Json};
use tuna_transfer_list::{App, Installed, Key, Setting, Source, Value, Why, Xkb, KEYS};

/// Where xkeyboard-config keeps its registry.
const XKB_RULES: &str = "/usr/share/X11/xkb/rules";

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
        if let Ok(xml) = std::fs::read_to_string(format!("{XKB_RULES}/{file}")) {
            xkb.add(&xml);
        }
    }
    let ibus = lines(&["ibus", "list-engine", "--name-only"]).await;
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
    let schema = gio::SettingsSchemaSource::default()?.lookup(key.schema, true)?;
    schema.has_key(key.name).then(|| {
        let found = schema.key(key.name);
        (
            gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None),
            found,
        )
    })
}

/// The settings the person changed on this computer, and the titles of those
/// that can't be carried.
pub fn settings(installed: &Installed) -> (Vec<Setting>, Vec<(&'static str, Why)>) {
    let (mut settings, mut left_out) = (Vec::new(), Vec::new());
    for key in &KEYS {
        let value = find(key).and_then(|(settings, _)| settings.user_value(key.name));
        let Some(value) = value else { continue };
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
