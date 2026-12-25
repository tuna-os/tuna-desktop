//! `tuna-ext-power-status`: a restart-due indicator replacing Power
//! Status Color (`tuna_extension_ports::power_status`,
//! docs/extension-ports.md).

use std::io;
use std::time::{Duration, Instant, SystemTime};

use gio::prelude::*;
use tuna_extension::protocol::{Event, Request, FEATURE_TONE};
use tuna_extension::sdk::Extension;
use tuna_extension::system_status::Topic;
use tuna_extension_ports::power_status::{requests, Readings, ID, POWER_BUTTON, RESTART, SCHEMA};

/// How soon a changed setting, or a day gone by, shows.
const CHECK: Duration = Duration::from_secs(1);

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
    let mut ext = Extension::connect(ID)?;
    for topic in Topic::ALL {
        ext.send(&Request::Subscribe {
            topic: topic.as_str().to_owned(),
        })?;
    }
    let tones = ext.supports(FEATURE_TONE);
    let settings = tuna_extension_ports::settings(SCHEMA);
    let context = glib::MainContext::default();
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
                ext.send(&request)?;
            }
            shown = Some(now);
        }
        match ext.next_event_timeout(CHECK)? {
            None => return Ok(()),
            Some(Some(Event::MenuItem { item, .. })) if item == RESTART => restart(),
            Some(Some(event)) => readings.observe(&event, Instant::now()),
            Some(None) => {}
        }
    }
}
