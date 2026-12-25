//! The compositor's half of the control socket, for a shell that runs under another compositor.
//!
//! Usage: lock-says SOCKET, with a line `lock` or `unlock` for each change, and `osd CONNECTOR` for
//! the on-screen display on one monitor. It tells the shell so, and nothing else, and does nothing
//! the shell asks for. runa/lock-monitors and runa/monitors run it.

use std::io::{BufRead, Read, Write};
use std::os::unix::net::UnixListener;

use tuna_shell_control::{CURRENT_VERSION, Message, encode_frame};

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
    for (revision, line) in (1..).zip(says) {
        let line = line?;
        if let Some(connector) = line.strip_prefix("osd ") {
            shell.write_all(&encode_frame(&Message::ShowOsd {
                connector: Some(connector.to_owned()),
                icon: "input-tablet-symbolic".into(),
                label: connector.to_owned(),
            }))?;
            continue;
        }
        shell.write_all(&encode_frame(&Message::Snapshot {
            revision,
            windows: Vec::new(),
            workspaces: Vec::new(),
            locked: line == "lock",
        }))?;
    }
    Ok(())
}
