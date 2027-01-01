use gio::glib;
use gio::prelude::*;
use std::process::{Command, Stdio};

pub const SCHEMA: &str = "org.tuna.dictation";
pub const ENABLED_KEY: &str = "enabled";
pub const ENGINE_PROGRAM: &str = "/usr/libexec/tuna-dictation-engine";
pub const ENGINE_PROGRAM_ENV: &str = "TUNA_DICTATION_ENGINE";
pub const TOGGLE_ARGUMENT: &str = "--toggle";
pub const PREPARE_ARGUMENT: &str = "--prepare";

pub fn settings() -> Option<gio::Settings> {
    let schema = gio::SettingsSchemaSource::default()?.lookup(SCHEMA, true)?;
    schema
        .has_key(ENABLED_KEY)
        .then(|| gio::Settings::new(SCHEMA))
}

pub fn enabled() -> bool {
    settings().is_some_and(|s| s.boolean(ENABLED_KEY))
}

/// Start or stop dictation in the focused text field, if dictation is on.
pub fn toggle() {
    spawn(TOGGLE_ARGUMENT);
}

/// Get dictation ready (Hex running, its speech model downloaded) before the
/// first key press, if dictation is on.
pub fn prepare() {
    spawn(PREPARE_ARGUMENT);
}

fn spawn(argument: &'static str) {
    if !enabled() {
        return;
    }
    let program = std::env::var(ENGINE_PROGRAM_ENV).unwrap_or_else(|_| ENGINE_PROGRAM.to_owned());
    match Command::new(&program)
        .arg(argument)
        .stdin(Stdio::null())
        .spawn()
    {
        Ok(mut child) => {
            glib::spawn_future_local(async move {
                let _ = gio::spawn_blocking(move || child.wait()).await;
            });
        }
        Err(e) => eprintln!("tuna-ibus: dictation: {program}: {e}"),
    }
}
