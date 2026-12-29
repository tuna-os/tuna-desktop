//! `tuna-ext-command-menu`: Custom Command Menu as a Tuna extension
//! (`tuna_extension_ports::command_menu`, docs/extension-ports.md).

use std::io;
use std::sync::mpsc;
use std::time::Duration;

use gio::prelude::*;
use tuna_extension::protocol::{Event, Request};
use tuna_extension::sdk::{Extension, Sender};
use tuna_extension_ports::command;
use tuna_extension_ports::command_menu::{Config, ID, KEY, SCHEMA, SHOW_APPLICATIONS};

fn substitute(cmd: &str) -> String {
    command::run("bash", &["-c", cmd], Duration::from_secs(2))
        .map(|out| out.stdout.trim().to_owned())
        .unwrap_or_default()
}

fn read(settings: Option<&gio::Settings>) -> Config {
    settings.map(Config::read).unwrap_or_default()
}

fn publish(ext: &Sender, config: &Config) -> io::Result<()> {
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
    let context = glib::MainContext::default();
    let ext = Extension::connect(ID)?;
    let sender = ext.sender();
    // The shell's events wake the context, so the loop sleeps in it.
    let (events_tx, events) = mpsc::channel();
    let waker = context.clone();
    tuna_extension_ports::forward_events(ext, move |event| {
        let sent = events_tx.send(event).is_ok();
        waker.wakeup();
        sent
    });
    // Before the first read: GSettings reports only keys read while a
    // handler is connected.
    if let Some(settings) = &settings {
        let waker = context.clone();
        settings.connect_changed(None, move |_, _| waker.wakeup());
    }
    let mut config = read(settings.as_ref());
    publish(&sender, &config)?;
    loop {
        // Dispatch dconf's change notifications before reading.
        while context.pending() {
            context.iteration(false);
        }
        let next = read(settings.as_ref());
        if next != config {
            config = next;
            publish(&sender, &config)?;
        }
        let event = match events.try_recv() {
            Ok(event) => match event? {
                None => return Ok(()),
                Some(event) => event,
            },
            Err(mpsc::TryRecvError::Empty) => {
                // Until a setting changes or the shell speaks.
                context.iteration(true);
                continue;
            }
            Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
        };
        if let Event::MenuItem { item, .. } = event {
            match config.command(&item) {
                // The shell shows the grid itself (the row says so).
                Some(SHOW_APPLICATIONS) => {}
                Some(cmd) if !cmd.is_empty() => {
                    if let Err(e) = command::spawn_shell(cmd) {
                        eprintln!("tuna-ext-command-menu: {cmd}: {e}");
                    }
                }
                _ => {}
            }
        }
    }
}
