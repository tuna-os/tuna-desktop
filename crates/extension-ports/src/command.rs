//! Running helper programs from an extension: a timeout, bounded
//! output, and no inherited standard input.

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Largest captured standard output.
pub const MAX_OUTPUT: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    pub success: bool,
    pub stdout: String,
}

/// Run `program args…`, killing it after `timeout`. `None` when it could
/// not start or timed out.
pub fn run(program: &str, args: &[&str], timeout: Duration) -> Option<Output> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = (&mut stdout).take(MAX_OUTPUT as u64).read_to_end(&mut out);
        out
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let out = reader.join().ok()?;
    Some(Output {
        success: status.success(),
        stdout: String::from_utf8_lossy(&out).into_owned(),
    })
}

/// Start `bash -c command` detached (a menu's command), with no
/// standard input.
pub fn spawn_shell(command: &str) -> std::io::Result<()> {
    let mut child = Command::new("/usr/bin/env")
        .args(["bash", "-c", command])
        .stdin(Stdio::null())
        .spawn()?;
    // Reap it in the background so it never lingers as a zombie.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_output_and_times_out() {
        let out = run("echo", &["hi"], Duration::from_secs(5)).unwrap();
        assert!(out.success);
        assert_eq!(out.stdout, "hi\n");
        assert!(run("sleep", &["5"], Duration::from_millis(100)).is_none());
        assert!(run("/nonexistent/program", &[], Duration::from_secs(1)).is_none());
    }
}
