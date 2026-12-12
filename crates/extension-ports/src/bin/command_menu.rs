//! `tuna-ext-command-menu`: Custom Command Menu as a Tuna extension
//! (`tuna_extension_ports::command_menu`, docs/extension-ports.md).

use std::io;
use std::time::Duration;

use tuna_extension::protocol::{Event, Request};
use tuna_extension::sdk::Extension;
use tuna_extension_ports::command;
use tuna_extension_ports::command_menu::{Config, ID, KEY, SCHEMA, SHOW_APPLICATIONS};

/// How often the settings are compared for changes.
const POLL: Duration = Duration::from_secs(2);

fn substitute(cmd: &str) -> String {
    command::run("bash", &["-c", cmd], Duration::from_secs(2))
        .map(|out| out.stdout.trim().to_owned())
        .unwrap_or_default()
}

fn show_applications() {
    // Tuna's shell answers this for allowlisted callers only; a refusal
    // leaves the menu as it was (docs/extension-ports.md).
    let _ = command::run(
        "gdbus",
        &[
            "call",
            "--session",
            "--dest",
            "org.gnome.Shell",
            "--object-path",
            "/org/gnome/Shell",
            "--method",
            "org.gnome.Shell.ShowApplications",
        ],
        Duration::from_secs(2),
    );
}

fn read(settings: Option<&gio::Settings>) -> Config {
    // Pick up dconf's change notifications before reading.
    let context = glib::MainContext::default();
    while context.pending() {
        context.iteration(false);
    }
    settings.map(Config::read).unwrap_or_default()
}

fn publish(ext: &Extension, config: &Config) -> io::Result<()> {
    let request = config.request(&substitute);
    match &request {
        Request::SetPanelMenu { items, .. } if items.is_empty() => ext.send(&Request::Remove {
            key: KEY.to_owned(),
        }),
        _ => ext.send(&request),
    }
}

fn main() -> io::Result<()> {
    let settings = tuna_extension_ports::settings(SCHEMA);
    if settings.is_none() {
        eprintln!("tuna-ext-command-menu: schema {SCHEMA} is not installed; showing nothing");
    }
    let mut ext = Extension::connect(ID)?;
    let mut config = read(settings.as_ref());
    publish(&ext, &config)?;
    while let Some(event) = ext.next_event_timeout(POLL)? {
        match event {
            Some(Event::MenuItem { item, .. }) => match config.command(&item) {
                Some(SHOW_APPLICATIONS) => show_applications(),
                Some(cmd) if !cmd.is_empty() => {
                    if let Err(e) = command::spawn_shell(cmd) {
                        eprintln!("tuna-ext-command-menu: {cmd}: {e}");
                    }
                }
                _ => {}
            },
            Some(_) => {}
            None => {
                let next = read(settings.as_ref());
                if next != config {
                    config = next;
                    publish(&ext, &config)?;
                }
            }
        }
    }
    Ok(())
}
