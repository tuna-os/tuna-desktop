//! `tuna-ext-power-status`: a restart-due indicator replacing Power
//! Status Color (`tuna_extension_ports::power_status`,
//! docs/extension-ports.md).

use std::io;
use std::sync::mpsc;
use std::time::{Instant, SystemTime};

use gio::prelude::*;
use tuna_extension::protocol::{Event, Request, FEATURE_TONE};
use tuna_extension::sdk::Extension;
use tuna_extension::system_status::Topic;
use tuna_extension_ports::power_status::{requests, Readings, ID, POWER_BUTTON, RESTART, SCHEMA};

/// How soon a day gone by shows; settings and the shell wake the loop.
const CHECK_SECONDS: u32 = 60;

/// Ask the session manager to reboot: the shell shows its confirmation.
fn restart() {
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
        return;
    };
    if let Err(e) = bus.call_sync(
        Some("org.gnome.SessionManager"),
        "/org/gnome/SessionManager",
        "org.gnome.SessionManager",
        "Reboot",
        None,
        None,
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
    ) {
        eprintln!("tuna-ext-power-status: Reboot: {e}");
    }
}

fn main() -> io::Result<()> {
    let ext = Extension::connect(ID)?;
    for topic in Topic::ALL {
        ext.send(&Request::Subscribe {
            topic: topic.as_str().to_owned(),
        })?;
    }
    let tones = ext.supports(FEATURE_TONE);
    let settings = tuna_extension_ports::settings(SCHEMA);
    let context = glib::MainContext::default();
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
    // A source on the default context, so it also ends the sleep below.
    glib::timeout_add_seconds_local(CHECK_SECONDS, || glib::ControlFlow::Continue);
    let mut readings = Readings::default();
    let mut shown = None;
    loop {
        // Pick up the settings' change notifications before reading.
        while context.pending() {
            context.iteration(false);
        }
        let power_button = settings.as_ref().is_some_and(|s| s.boolean(POWER_BUTTON));
        let now = (
            readings.status(Instant::now(), SystemTime::now()),
            power_button,
        );
        if shown != Some(now) {
            for request in requests(now.0, now.1, tones) {
                sender.send(&request)?;
            }
            shown = Some(now);
        }
        let event = match events.try_recv() {
            Ok(event) => match event? {
                None => return Ok(()),
                Some(event) => event,
            },
            Err(mpsc::TryRecvError::Empty) => {
                // Until a setting, the coarse timer or the shell.
                context.iteration(true);
                continue;
            }
            Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
        };
        match event {
            Event::MenuItem { item, .. } if item == RESTART => restart(),
            event => readings.observe(&event, Instant::now()),
        }
    }
}
