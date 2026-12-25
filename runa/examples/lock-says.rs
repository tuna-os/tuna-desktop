//! The compositor's half of the control socket, for a shell that runs under another compositor.
//!
//! Usage: lock-says SOCKET, with a line for each thing it tells the shell:
//!   lock, unlock
//!   osd CONNECTOR                       the on-screen display on one monitor
//!   outputs CONNECTOR:WIDTH:HEIGHT ...  the monitors, the primary one first
//!   overlap CONNECTOR any|none          whether windows are where the dock is
//!   push CONNECTOR                      the pointer pushes against the edge of the dock
//!   overview open|closed
//! It does nothing the shell asks for. `mouse` gives a compositor without any pointer one.
//! runa/lock-monitors, runa/monitors and runa/docks run it.

use std::io::{BufRead, Read, Write};
use std::os::unix::net::UnixListener;

use tuna_shell_control::{CURRENT_VERSION, Message, OutputInfo, encode_frame};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
    zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

fn main() -> std::io::Result<()> {
    let path = std::env::args().nth(1).expect("a path for the socket");
    let (mut shell, _) = UnixListener::bind(path)?.accept()?;
    let mut hears = shell.try_clone()?;
    std::thread::spawn(move || while hears.read(&mut [0; 4096]).is_ok_and(|n| n > 0) {});
    shell.write_all(&encode_frame(&Message::Hello {
        version: CURRENT_VERSION,
    }))?;
    let lines = std::io::stdin().lock().lines();
    let says = std::iter::once(Ok("unlock".to_owned())).chain(lines);
    let mut mice = Vec::new();
    for (revision, line) in (1..).zip(says) {
        let line = line?;
        if line == "mouse" {
            mice.push(mouse().expect("a pointer"));
            continue;
        }
        shell.write_all(&encode_frame(&message(&line, revision)))?;
    }
    Ok(())
}

fn message(line: &str, revision: u64) -> Message {
    let words: Vec<&str> = line.split_whitespace().collect();
    match words[..] {
        ["osd", connector] => Message::ShowOsd {
            connector: Some(connector.to_owned()),
            icon: "input-tablet-symbolic".into(),
            label: connector.to_owned(),
        },
        ["outputs", ref all @ ..] => Message::Outputs {
            outputs: all.iter().enumerate().map(output).collect(),
        },
        ["overlap", output, what] => Message::DockOverlap {
            output: output.to_owned(),
            any: what == "any",
            focused_app: what == "any",
            maximized: false,
            fullscreen: false,
        },
        ["push", output] => Message::DockPressure {
            output: output.to_owned(),
        },
        ["overview", what] => Message::Overview {
            open: what == "open",
        },
        _ => Message::Snapshot {
            revision,
            windows: Vec::new(),
            workspaces: Vec::new(),
            locked: line == "lock",
        },
    }
}

fn output((i, text): (usize, &&str)) -> OutputInfo {
    let mut parts = text.split(':');
    let mut part = || parts.next().expect("CONNECTOR:WIDTH:HEIGHT");
    OutputInfo {
        name: part().to_owned(),
        width: part().parse().expect("a width"),
        height: part().parse().expect("a height"),
        primary: i == 0,
    }
}

struct Mouse;

/// A pointer that is there as long as its connection.
fn mouse() -> Result<(Connection, ZwlrVirtualPointerV1), Box<dyn std::error::Error>> {
    let wayland = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init::<Mouse>(&wayland)?;
    let manager: ZwlrVirtualPointerManagerV1 = globals.bind(&queue.handle(), 1..=1, ())?;
    let pointer = manager.create_virtual_pointer(None, &queue.handle(), ());
    queue.roundtrip(&mut Mouse)?;
    Ok((wayland, pointer))
}

impl Dispatch<WlRegistry, GlobalListContents> for Mouse {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(Mouse: ZwlrVirtualPointerManagerV1);
delegate_noop!(Mouse: ZwlrVirtualPointerV1);
