//! `tuna-extension-hello`: the sample extension (docs/extensions.md).
//!
//! As `org.tuna.extensions.Hello` it shows a top-bar cell that counts
//! presses and a Quick Settings toggle with a small menu (a switch that
//! moves a progress bar among its rows), and posts a notification when the toggle turns on. To try it, build it and put
//! a manifest in `~/.local/share/tuna/extensions/` (the proof
//! `G-EXTENSIONS` in `scripts/tuna-gtk-shell-proof` writes one), then
//! enable `org.tuna.extensions.Hello` in Extensions.
//!
//! Launched under other ids it misbehaves on purpose, for the
//! process-level containment tests (`crates/extension/tests/process.rs`):
//! the id's last component picks the behaviour.

use std::io;
use std::time::Duration;

use tuna_extension::limits::{MAX_CONTRIBUTIONS, MAX_MENU_ITEMS};
use tuna_extension::protocol::{
    Event, IconTone, MenuItem, NotifyAction, Request, SearchResult, SecretText,
};
use tuna_extension::sdk::Extension;
use tuna_extension::system_status::{RestartPending, Topic};
use tuna_extension::Capability;

fn main() -> io::Result<()> {
    let id =
        std::env::var("TUNA_EXTENSION_ID").unwrap_or_else(|_| "org.tuna.extensions.Hello".into());
    match id.rsplit('.').next().unwrap_or("") {
        "BrokerNotify" => {
            let mut ext = Extension::connect(&id)?;
            ext.send(&Request::Notify {
                title: "Broker notification".into(),
                body: "Notification delivered through the broker.".into(),
                icon: "face-smile-symbolic".into(),
                id: "broker-test".into(),
                actions: vec![NotifyAction {
                    id: "open".into(),
                    label: "Open".into(),
                }],
            })?;
            while let Some(event) = ext.next_event()? {
                if let Event::NotificationAction { id, action } = event {
                    ext.send(&Request::SetIndicator {
                        key: "notification-action".into(),
                        icon: "face-smile-symbolic".into(),
                        label: format!("{id}:{action}"),
                        tooltip: String::new(),
                        area: Default::default(),
                        tone: Default::default(),
                    })?;
                    return drain(ext);
                }
            }
            Ok(())
        }
        "BrokerBurst" => {
            // On a press, redraws one large menu 40 times at once: over
            // 1 MiB, yet inside the request burst allowance.
            let mut ext = Extension::connect(&id)?;
            ext.send(&cell(0))?;
            while let Some(event) = ext.next_event()? {
                if matches!(event, Event::Activate { .. }) {
                    for n in 1..=40 {
                        ext.send(&Request::SetPanelMenu {
                            key: "burst".into(),
                            icon: "face-smile-symbolic".into(),
                            label: n.to_string(),
                            tooltip: String::new(),
                            items: (0..140)
                                .map(|row| MenuItem::action(&row.to_string(), &"x".repeat(200)))
                                .collect(),
                            placement: None,
                            tone: Default::default(),
                        })?;
                    }
                    return drain(ext);
                }
            }
            Ok(())
        }
        "BrokerFull" => {
            // Uses its whole contribution allowance with large menus.
            let ext = Extension::connect(&id)?;
            fill(&ext)?;
            drain(ext)
        }
        "BrokerFullExit" => {
            let ext = Extension::connect(&id)?;
            fill(&ext)
        }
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
        "Decorate" => {
            // Marks the power button (G-DECORATE-SHELL), then idles.
            let ext = Extension::connect(&id)?;
            ext.send(&Request::SetDecoration {
                key: "power".into(),
                anchor: "quick-settings-power".into(),
                tone: "warning".into(),
                badge: Some(serde_json::json!(3)),
            })?;
            drain(ext)
        }
        "Tone" => {
            // An indicator, a panel menu and a toggle in one tone. Each
            // press of the indicator asks for more attention
            // (G-EXTENSIONS), then starts over; the toggle just toggles.
            let mut ext = Extension::connect(&id)?;
            let tones = [
                IconTone::Normal,
                IconTone::Accent,
                IconTone::Warning,
                IconTone::Error,
            ];
            let mut tones = tones.into_iter().cycle();
            let (mut tone, mut on) = (tones.next().unwrap_or_default(), false);
            loop {
                for request in [labelled_cell("Tone".into()), tone_menu(), tone_toggle(on)] {
                    ext.send(&request.with_tone(tone))?;
                }
                loop {
                    match ext.next_event()? {
                        None => return Ok(()),
                        Some(Event::Activate { key, active }) if key == "toggle" => on = active,
                        Some(Event::Activate { .. }) => tone = tones.next().unwrap_or_default(),
                        Some(_) => continue,
                    }
                    break;
                }
            }
        }
        "SystemStatus" => {
            // Shows the restart-pending topic (G-SYSTEM-STATUS). The
            // unknown topic's refusal shows that probing is harmless.
            let mut ext = Extension::connect(&id)?;
            for topic in ["no-such-topic", Topic::RestartPending.as_str()] {
                ext.send(&Request::Subscribe {
                    topic: topic.into(),
                })?;
            }
            let mut refused = 0;
            while let Some(event) = ext.next_event()? {
                match event {
                    Event::Denied { request, .. } if request == "subscribe" => refused += 1,
                    Event::Status { topic, value } if topic == Topic::RestartPending.as_str() => {
                        let restart: RestartPending = serde_json::from_value(value)?;
                        ext.send(&Request::SetIndicator {
                            key: "status".into(),
                            icon: "system-reboot-symbolic".into(),
                            label: restart_label(&restart, refused),
                            tooltip: String::new(),
                            area: Default::default(),
                            tone: Default::default(),
                        })?;
                    }
                    _ => {}
                }
            }
            Ok(())
        }
        "Search" => {
            // Answers searches (G-EXTENSION-SEARCH). Its cell says how
            // many it was sent, the last one's terms and the row chosen,
            // so a proof sees exactly what reached it.
            let mut ext = Extension::connect(&id)?;
            let (mut searches, mut last, mut chosen) = (0, String::new(), String::new());
            loop {
                ext.send(&labelled_cell(format!(
                    "searches={searches} last={last} chosen={chosen}"
                )))?;
                match ext.next_event()? {
                    None => return Ok(()),
                    Some(Event::Search { serial, terms }) => {
                        searches += 1;
                        last = terms.join("+");
                        ext.send(&Request::SearchResults {
                            serial,
                            results: vec![SearchResult {
                                id: format!("greet:{searches}"),
                                label: format!("Greet {last}"),
                                subtitle: "Say hello".into(),
                                icon: "face-smile-symbolic".into(),
                            }],
                        })?;
                    }
                    Some(Event::ActivateResult { id }) => {
                        chosen = id.split(':').next().unwrap_or_default().to_owned();
                        // As a password manager does (G-EXTENSION-SECRET):
                        // one copy is taken, a second for the same choice
                        // is not.
                        if ext.granted(Capability::SetClipboard) {
                            for text in ["proof-secret", "second-secret"] {
                                let text = SecretText(text.into());
                                ext.send(&Request::CopySecret { text })?;
                            }
                        }
                    }
                    Some(_) => {}
                }
            }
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
        "Ticker" => {
            // Redraws its cell five times a second, inside the rate
            // limit: the shell is always showing fresh data from it, so a
            // shell crash names it in the breadcrumb (#1900).
            let mut ext = Extension::connect(&id)?;
            for n in 1u32.. {
                ext.send(&cell(n))?;
                // Keeps reading, so the heartbeat is answered.
                if ext
                    .next_event_timeout(Duration::from_millis(200))?
                    .is_none()
                {
                    return Ok(());
                }
            }
            Ok(())
        }
        "MemoryHog" => {
            // Shows its pid; a press makes it take 1 GiB. That is over its
            // scope's memory limit and under the address-space limit, so
            // only the cgroup can stop it (tests/memory_limit.rs).
            let mut ext = Extension::connect(&id)?;
            ext.send(&labelled_cell(std::process::id().to_string()))?;
            while let Some(event) = ext.next_event()? {
                if matches!(event, Event::Activate { .. }) {
                    let mut held = Vec::new();
                    for _ in 0..64 {
                        held.push(std::hint::black_box(vec![1u8; 16 * 1024 * 1024]));
                    }
                    ext.send(&labelled_cell("survived".into()))?;
                    return drain(ext);
                }
            }
            Ok(())
        }
        "Orphan" => {
            // Leaves a child running and exits: the shell must still
            // see the connection close.
            let _ext = Extension::connect(&id)?;
            std::process::Command::new("sleep").arg("5").spawn()?;
            Ok(())
        }
        // Sandbox probes: exit 0 when the action was allowed, 3 when
        // it was refused.
        "ReadHome" => {
            let home = std::env::var_os("HOME").unwrap_or_default();
            std::process::exit(if std::fs::read_dir(home).is_ok() {
                0
            } else {
                3
            });
        }
        "StatHome" => {
            let home = std::env::var_os("HOME").unwrap_or_default();
            std::process::exit(if std::path::Path::new(&home).exists() {
                0
            } else {
                3
            });
        }
        last if last.strip_prefix("Connect").is_some() => {
            let port: u16 = last
                .strip_prefix("Connect")
                .and_then(|p| p.parse().ok())
                .unwrap_or(0);
            let ok = std::net::TcpStream::connect(("127.0.0.1", port)).is_ok();
            std::process::exit(if ok { 0 } else { 3 });
        }
        _ => hello(&id),
    }
}

/// `restart pending=true since=1700000000 source=reboot-required refused=1`.
fn restart_label(restart: &RestartPending, refused: u32) -> String {
    let mut label = format!("restart pending={}", restart.pending);
    if let Some(since) = restart.since {
        label += &format!(" since={since}");
    }
    if let Some(source) = restart.source.and_then(|s| serde_json::to_value(s).ok()) {
        label += &format!(" source={}", source.as_str().unwrap_or_default());
    }
    label + &format!(" refused={refused}")
}

/// As many menus as an extension may draw, each near the frame limit.
fn fill(ext: &Extension) -> io::Result<()> {
    for menu in 0..MAX_CONTRIBUTIONS {
        ext.send(&Request::SetPanelMenu {
            key: format!("menu-{menu}"),
            icon: "face-smile-symbolic".into(),
            label: String::new(),
            tooltip: String::new(),
            items: (0..MAX_MENU_ITEMS)
                .map(|row| MenuItem::action(&row.to_string(), &"x".repeat(120)))
                .collect(),
            placement: None,
            tone: Default::default(),
        })?;
    }
    Ok(())
}

fn cell(presses: u32) -> Request {
    labelled_cell(if presses == 0 {
        "Hello".into()
    } else {
        format!("Hello ×{presses}")
    })
}

fn labelled_cell(label: String) -> Request {
    Request::SetIndicator {
        key: "cell".into(),
        icon: "face-smile-symbolic".into(),
        label,
        tooltip: "Tuna extension sample".into(),
        area: Default::default(),
        tone: Default::default(),
    }
}

fn tone_menu() -> Request {
    Request::SetPanelMenu {
        key: "menu".into(),
        icon: "face-smile-symbolic".into(),
        label: "Tone menu".into(),
        tooltip: String::new(),
        items: vec![MenuItem::action("row", "Tone row")],
        placement: None,
        tone: Default::default(),
    }
}

fn tone_toggle(on: bool) -> Request {
    Request::SetToggle {
        key: "toggle".into(),
        title: "Tone toggle".into(),
        subtitle: String::new(),
        icon: "face-smile-symbolic".into(),
        active: on,
        menu_title: String::new(),
        items: Vec::new(),
        tone: Default::default(),
    }
}

fn toggle(on: bool, loud: bool) -> Request {
    Request::SetToggle {
        key: "toggle".into(),
        title: "Hello".into(),
        subtitle: if on { "On".into() } else { String::new() },
        icon: "face-smile-symbolic".into(),
        active: on,
        menu_title: "Hello".into(),
        items: vec![
            MenuItem::header("Say"),
            MenuItem::switch("loud", "Loudly", loud).with_subtitle(if loud {
                "Everyone hears"
            } else {
                "Only you hear"
            }),
            MenuItem::progress("loudness", "Loudness", Some(if loud { 1.0 } else { 0.25 })),
            MenuItem::separator(),
            MenuItem::action("reset", "Reset counter"),
        ],
        tone: Default::default(),
    }
}

fn hello(id: &str) -> io::Result<()> {
    let mut ext = Extension::connect(id)?;
    let (mut presses, mut on, mut loud) = (0, false, false);
    ext.send(&cell(presses))?;
    ext.send(&toggle(on, loud))?;
    while let Some(event) = ext.next_event()? {
        match event {
            Event::Activate { key, active } if key == "toggle" => {
                on = active;
                ext.send(&toggle(on, loud))?;
                if on {
                    ext.send(&Request::Notify {
                        title: "Hello".into(),
                        body: "The sample extension's toggle is on.".into(),
                        icon: "face-smile-symbolic".into(),
                        id: String::new(),
                        actions: Vec::new(),
                    })?;
                }
            }
            Event::Activate { .. } => {
                presses += 1;
                ext.send(&cell(presses))?;
            }
            Event::MenuItem { item, .. } if item == "loud" => {
                loud = !loud;
                ext.send(&toggle(on, loud))?;
            }
            Event::MenuItem { item, .. } if item == "reset" => {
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
