//! Each extension's own lines in the journal (#1924).
//!
//! The shell connects an extension's standard output and error to
//! journald's stream socket under `SYSLOG_IDENTIFIER=<extension id>`, as
//! `systemd-cat -t <id>` would, and writes its own fault lines for that
//! extension under the same identifier. The Extensions window's Show
//! Logs page then reads exactly one extension's story with
//! `journalctl -b _UID=<uid> SYSLOG_IDENTIFIER=<id>`. Without journald (no
//! socket) the extension inherits the shell's output, as before.
//!
//! This grants nothing new: any process of the user's can already write
//! to the journal under any identifier.

use std::io::{self, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;

/// journald's stream socket (`sd_journal_stream_fd`).
pub const STREAM_SOCKET: &str = "/run/systemd/journal/stdout";

/// syslog priorities used here.
pub const INFO: u8 = 6;
pub const WARNING: u8 = 4;

/// The stream header journald reads before the first line: identifier,
/// unit, priority, level prefix, then syslog, kmsg and console
/// forwarding (all off). Level prefixes are off, so an extension cannot
/// raise its own lines' priority with `<0>`.
pub fn header(identifier: &str, priority: u8) -> String {
    let identifier: String = identifier
        .chars()
        .filter(|c| !c.is_control())
        .take(64)
        .collect();
    format!("{identifier}\n\n{}\n0\n0\n0\n0\n", priority.min(7))
}

/// A write-only journal stream for `identifier` at `priority`, ready to
/// be a child's standard output or error.
pub fn stream(identifier: &str, priority: u8) -> io::Result<OwnedFd> {
    stream_at(Path::new(STREAM_SOCKET), identifier, priority)
}

fn stream_at(socket: &Path, identifier: &str, priority: u8) -> io::Result<OwnedFd> {
    let mut s = UnixStream::connect(socket)?;
    s.write_all(header(identifier, priority).as_bytes())?;
    s.shutdown(std::net::Shutdown::Read)?;
    Ok(OwnedFd::from(s))
}

/// Write one line under `identifier`; errors are the caller's to ignore.
pub fn line(identifier: &str, priority: u8, text: &str) -> io::Result<()> {
    line_at(Path::new(STREAM_SOCKET), identifier, priority, text)
}

fn line_at(socket: &Path, identifier: &str, priority: u8, text: &str) -> io::Result<()> {
    let mut s = std::fs::File::from(stream_at(socket, identifier, priority)?);
    let text: String = text
        .chars()
        .map(|c| if c == '\n' { ' ' } else { c })
        .collect();
    writeln!(s, "{text}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::os::unix::net::UnixListener;

    #[test]
    fn header_names_the_extension_and_turns_level_prefixes_off() {
        assert_eq!(
            header("org.tuna.extensions.Tailscale", WARNING),
            "org.tuna.extensions.Tailscale\n\n4\n0\n0\n0\n0\n"
        );
        // An identifier never breaks the header's lines.
        assert_eq!(header("a\nb", 9), "ab\n\n7\n0\n0\n0\n0\n");
    }

    #[test]
    fn a_line_goes_to_the_stream_after_the_header() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stdout");
        let listener = UnixListener::bind(&path).unwrap();
        line_at(
            &path,
            "org.example.Hello",
            WARNING,
            "stopped responding\nagain",
        )
        .unwrap();
        let (mut conn, _) = listener.accept().unwrap();
        let mut got = String::new();
        conn.read_to_string(&mut got).unwrap();
        assert_eq!(
            got,
            "org.example.Hello\n\n4\n0\n0\n0\n0\nstopped responding again\n"
        );
    }
}
