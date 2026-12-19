//! Microphone capture through PipeWire's `pw-record`, as a 16 kHz mono
//! s16 WAV in a private temporary file under `$XDG_RUNTIME_DIR`.
//!
//! `pw-record` is a child process rather than a libpipewire stream so the
//! engine links no media stack (the crate-boundaries `media` family) and a
//! wedged capture can be killed without touching the engine's main loop.
//! Stopping waits for the child, so [`Recording::finish`] and
//! [`Recording::discard`] run on a blocking thread.

use std::io::{self, Read};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// The recorder and its arguments; the file path follows.
pub const PROGRAM: &str = "pw-record";
pub const ARGS: [&str; 6] = ["--format", "s16", "--rate", "16000", "--channels", "1"];

/// A WAV header with no samples.
const WAV_HEADER: usize = 44;
/// How long `pw-record` gets to finish the file after SIGINT.
const STOP_GRACE: Duration = Duration::from_secs(3);

pub struct Recording {
    child: Child,
    file: tempfile::NamedTempFile,
}

fn temp_dir() -> std::path::PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|dir| !dir.is_empty())
        .map(Into::into)
        .unwrap_or_else(std::env::temp_dir)
}

impl Recording {
    /// Start `pw-record` on the default source.
    pub fn start() -> io::Result<Self> {
        // NamedTempFile is created 0600, so only this user can read it.
        let file = tempfile::Builder::new()
            .prefix("tuna-dictation-")
            .suffix(".wav")
            .tempfile_in(temp_dir())?;
        let child = Command::new(PROGRAM)
            .args(ARGS)
            .arg(file.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| io::Error::new(e.kind(), format!("could not start {PROGRAM}: {e}")))?;
        Ok(Self { child, file })
    }

    /// Why the recorder stopped on its own, if it has.
    pub fn failed(&mut self) -> Option<String> {
        let status = self.child.try_wait().ok()??;
        let mut stderr = String::new();
        if let Some(mut pipe) = self.child.stderr.take() {
            let _ = pipe.read_to_string(&mut stderr);
        }
        let detail = stderr.lines().rev().find(|l| !l.trim().is_empty());
        Some(match detail {
            Some(line) => format!("{PROGRAM} stopped ({status}): {}", line.trim()),
            None => format!("{PROGRAM} stopped ({status})"),
        })
    }

    /// Stop recording (SIGINT, so `pw-record` completes the WAV header)
    /// and return the audio. `None` when nothing was captured.
    pub fn finish(mut self) -> io::Result<Option<Vec<u8>>> {
        self.stop();
        let mut audio = Vec::new();
        std::fs::File::open(self.file.path())?.read_to_end(&mut audio)?;
        Ok((audio.len() > WAV_HEADER).then_some(audio))
    }

    /// Stop recording and delete the audio unread.
    pub fn discard(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            if let Ok(pid) = i32::try_from(self.child.id()) {
                if let Some(pid) = rustix::process::Pid::from_raw(pid) {
                    let _ = rustix::process::kill_process(pid, rustix::process::Signal::INT);
                }
            }
            let deadline = Instant::now() + STOP_GRACE;
            while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        // The temp file deletes itself; never leave a recorder running.
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
