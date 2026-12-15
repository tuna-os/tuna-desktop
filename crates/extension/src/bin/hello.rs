//! `tuna-extension-hello`: the sample extension (docs/extensions.md).
//!
//! As `org.tuna.extensions.Hello` it shows a top-bar cell that counts
//! presses and a Quick Settings toggle with a small menu, and posts a
//! notification when the toggle turns on. Each press also posts (or
//! replaces) a notification with a Reset Counter button, whose press
//! comes back as `notification-action`. To try it, build it and put
//! a manifest in `~/.local/share/tuna/extensions/` (the proof
//! `G-EXTENSIONS` in `scripts/tuna-gtk-shell-proof` writes one), then
//! enable `org.tuna.extensions.Hello` in Extensions.
//!
//! Launched under other ids it misbehaves on purpose, for the
//! process-level containment tests (`crates/extension/tests/process.rs`):
//! the id's last component picks the behaviour.

use std::io;
use std::time::Duration;

use tuna_extension::protocol::{Event, MenuItem, NotificationAction, Request};
use tuna_extension::sdk::Extension;

fn main() -> io::Result<()> {
    let id =
        std::env::var("TUNA_EXTENSION_ID").unwrap_or_else(|_| "org.tuna.extensions.Hello".into());
    match id.rsplit('.').next().unwrap_or("") {
        "Crash" => {
            let _ext = Extension::connect(&id)?;
            std::process::abort();
        }
        "Hang" => {
            let _ext = Extension::connect(&id)?;
            // Never reads again: misses the heartbeat.
            loop {
                std::thread::sleep(Duration::from_secs(3600));
            }
        }
        "Spoof" => {
            let _ = Extension::connect("org.tuna.extensions.Tailscale");
            Ok(())
        }
        "Undeclared" => {
            let ext = Extension::connect(&id)?;
            ext.send(&cell(0))?;
            drain(ext)
        }
        "Flood" => {
            let ext = Extension::connect(&id)?;
            loop {
                if ext.send(&cell(1)).is_err() {
                    return Ok(());
                }
            }
        }
        "Orphan" => {
            // Leaves a child running and exits: the shell must still
            // see the connection close.
            let _ext = Extension::connect(&id)?;
            std::process::Command::new("sleep").arg("5").spawn()?;
            Ok(())
        }
        _ => hello(&id),
    }
}

fn cell(presses: u32) -> Request {
    Request::SetIndicator {
        key: "cell".into(),
        icon: "face-smile-symbolic".into(),
        label: if presses == 0 {
            "Hello".into()
        } else {
            format!("Hello ×{presses}")
        },
        tooltip: "Tuna extension sample".into(),
        area: Default::default(),
    }
}

fn toggle(on: bool) -> Request {
    Request::SetToggle {
        key: "toggle".into(),
        title: "Hello".into(),
        subtitle: if on { "On".into() } else { String::new() },
        icon: "face-smile-symbolic".into(),
        active: on,
        menu_title: "Hello".into(),
        items: vec![
            MenuItem::header("Say"),
            MenuItem::check("loud", "Loudly", false),
            MenuItem::separator(),
            MenuItem::action("reset", "Reset counter"),
        ],
    }
}

/// The notification for `presses`, replaced in place by its id.
fn pressed(presses: u32) -> Request {
    Request::NotifyWithActions {
        title: "Hello".into(),
        body: format!("The sample's cell was pressed {presses} times."),
        icon: "face-smile-symbolic".into(),
        id: "presses".into(),
        actions: vec![NotificationAction::new("reset", "Reset Counter")],
    }
}

fn hello(id: &str) -> io::Result<()> {
    let mut ext = Extension::connect(id)?;
    let (mut presses, mut on) = (0, false);
    ext.send(&cell(presses))?;
    ext.send(&toggle(on))?;
    while let Some(event) = ext.next_event()? {
        match event {
            Event::Activate { key, active } if key == "toggle" => {
                on = active;
                ext.send(&toggle(on))?;
                if on {
                    ext.send(&Request::Notify {
                        title: "Hello".into(),
                        body: "The sample extension's toggle is on.".into(),
                        icon: "face-smile-symbolic".into(),
                    })?;
                }
            }
            Event::Activate { .. } => {
                presses += 1;
                ext.send(&cell(presses))?;
                ext.send(&pressed(presses))?;
            }
            Event::MenuItem { item, .. } if item == "reset" => {
                presses = 0;
                ext.send(&cell(presses))?;
            }
            Event::NotificationAction { id, action } if id == "presses" && action == "reset" => {
                presses = 0;
                ext.send(&cell(presses))?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn drain(mut ext: Extension) -> io::Result<()> {
    while ext.next_event()?.is_some() {}
    Ok(())
}
