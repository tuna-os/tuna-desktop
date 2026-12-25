//! `tuna-ext-power-status`: a restart-due indicator replacing Power
//! Status Color (`tuna_extension_ports::power_status`,
//! docs/extension-ports.md).

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use tuna_extension::protocol::{Event, Request};
use tuna_extension::sdk::Extension;
use tuna_extension_ports::command;
use tuna_extension_ports::power_status::{
    bootc_staged, decide, decoration, parse_uptime, request, waiting_days, Status, ID, KEY,
    POWER_KEY, RESTART,
};

/// Cheap checks (files, uptime).
const CHECK: Duration = Duration::from_secs(30);
/// `bootc status` is slow: at most this often.
const BOOTC_EVERY: Duration = Duration::from_secs(300);

fn bootc() -> bool {
    command::run(
        "bootc",
        &["status", "--format=json"],
        Duration::from_secs(10),
    )
    .filter(|out| out.success)
    .is_some_and(|out| bootc_staged(&out.stdout))
}

fn uptime(root: &Path) -> f64 {
    std::fs::read_to_string(root.join("proc/uptime"))
        .ok()
        .and_then(|t| parse_uptime(&t))
        .unwrap_or(0.0)
}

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
    // Where the restart markers and /proc/uptime are; tests set a fixture.
    let root = std::env::var_os("TUNA_POWER_STATUS_ROOT").map_or("/".into(), PathBuf::from);
    let mut staged = bootc();
    let mut bootc_checked = Instant::now();
    let mut shown: Option<Status> = None;
    loop {
        if bootc_checked.elapsed() >= BOOTC_EVERY {
            staged = bootc();
            bootc_checked = Instant::now();
        }
        let status = decide(
            uptime(&root),
            waiting_days(&root, SystemTime::now()),
            staged,
        );
        if shown != Some(status) {
            match request(status) {
                Some(r) => ext.send(&r)?,
                None => ext.send(&Request::Remove {
                    key: KEY.to_owned(),
                })?,
            }
            match decoration(status) {
                Some(r) => ext.send(&r)?,
                None => ext.send(&Request::Remove {
                    key: POWER_KEY.to_owned(),
                })?,
            }
            shown = Some(status);
        }
        match ext.next_event_timeout(CHECK)? {
            None => return Ok(()),
            Some(Some(Event::MenuItem { item, .. })) if item == RESTART => restart(),
            Some(_) => {}
        }
    }
}
