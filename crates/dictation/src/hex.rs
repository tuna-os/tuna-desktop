//! Hex records and recognises; the engine types. Hex is the FlatPark Flatpak
//! `io.github.anomalyco.Hex`, or a `hex` on PATH, driven by its command line:
//! `dictation start`, then `dictation stop --print`, which answers with the
//! text and never pastes it. So Hex needs no portal or virtual keyboard.
//!
//! Commands run on one thread in the order they were asked for, so a cancel
//! asked while a recording is still starting lands after it started.

use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub const APP_ID: &str = "io.github.anomalyco.Hex";
/// `stop --print` exits with this when it heard no speech.
const NO_SPEECH: i32 = 4;
/// How long a freshly launched Hex gets to start listening.
const LAUNCH_WAIT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(250);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    NotInstalled,
    /// The speech model is not downloaded yet.
    NoModel,
    Failed(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NotInstalled => {
                f.write_str("Dictation is not ready: Hex is still being installed")
            }
            Error::NoModel => f.write_str(
                "Getting dictation ready: downloading the speech model. \
                 This happens once",
            ),
            Error::Failed(reason) => write!(f, "Dictation failed: {reason}"),
        }
    }
}

/// What `status --json` says about a running Hex.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub listening: bool,
    pub model_installed: bool,
}

pub fn parse_status(json: &str) -> Option<Status> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    Some(Status {
        listening: value.pointer("/listener/running")?.as_bool()?,
        model_installed: value.pointer("/model/installed")?.as_bool()?,
    })
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|dir| Path::new(&dir).join(program).is_file())
    })
}

/// How to run Hex, if it is installed.
struct Hex(Vec<&'static str>);

impl Hex {
    fn find() -> Result<Self, Error> {
        if on_path("hex") {
            return Ok(Self(vec!["hex"]));
        }
        let installed = on_path("flatpak")
            && Command::new("flatpak")
                .args(["info", APP_ID])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
        if installed {
            Ok(Self(vec!["flatpak", "run", APP_ID]))
        } else {
            Err(Error::NotInstalled)
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(self.0[0]);
        command.args(&self.0[1..]).args(args).stdin(Stdio::null());
        command
    }

    fn output(&self, args: &[&str]) -> Result<Output, Error> {
        self.command(args)
            .output()
            .map_err(|e| Error::Failed(format!("could not run Hex: {e}")))
    }

    fn run(&self, args: &[&str]) -> Result<(), Error> {
        let output = self.output(args)?;
        if output.status.success() {
            Ok(())
        } else {
            Err(failure(&output))
        }
    }

    /// `None` while Hex is not running.
    fn status(&self) -> Result<Option<Status>, Error> {
        let output = self.output(&["status", "--json"])?;
        Ok(parse_status(&String::from_utf8_lossy(&output.stdout)))
    }

    /// Start Hex without its window if it isn't running, and wait until it
    /// listens.
    fn launch(&self) -> Result<Status, Error> {
        let mut status = self.status()?;
        if status.is_none() {
            // Its own process group, so it outlives the input method.
            let mut command = self.command(&["app", "--hidden"]);
            command.stdout(Stdio::null()).stderr(Stdio::null());
            std::os::unix::process::CommandExt::process_group(&mut command, 0);
            let mut child = command
                .spawn()
                .map_err(|e| Error::Failed(format!("could not start Hex: {e}")))?;
            std::thread::spawn(move || child.wait());
        }
        let started = Instant::now();
        loop {
            match status {
                Some(status) if status.listening => return Ok(status),
                _ if started.elapsed() >= LAUNCH_WAIT => {
                    return Err(Error::Failed("Hex did not start listening".into()))
                }
                _ => std::thread::sleep(POLL),
            }
            status = self.status()?;
        }
    }
}

fn failure(output: &Output) -> Error {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let line = stderr.lines().rev().find(|line| !line.trim().is_empty());
    Error::Failed(match line {
        Some(line) => line.trim().trim_start_matches("hex: ").to_owned(),
        None => format!("Hex exited with {}", output.status),
    })
}

/// Start recording.
pub fn start() -> Result<(), Error> {
    let hex = Hex::find()?;
    if !hex.launch()?.model_installed {
        return Err(Error::NoModel);
    }
    hex.run(&["dictation", "start"])
}

/// Stop recording and return what was said, empty for silence.
pub fn stop() -> Result<String, Error> {
    let output = Hex::find()?.output(&["dictation", "stop", "--print"])?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    } else if output.status.code() == Some(NO_SPEECH) {
        Ok(String::new())
    } else {
        Err(failure(&output))
    }
}

pub fn cancel() -> Result<(), Error> {
    Hex::find()?.run(&["dictation", "cancel"])
}

/// Everything dictation needs before the first key press: Hex running and its
/// speech model downloaded. `Ok(true)` when something had to be downloaded.
pub fn prepare() -> Result<bool, Error> {
    let hex = Hex::find()?;
    if hex.launch()?.model_installed {
        return Ok(false);
    }
    hex.run(&["model", "install"])?;
    loop {
        match hex.status()? {
            Some(status) if status.model_installed => return Ok(true),
            Some(_) => std::thread::sleep(Duration::from_secs(2)),
            None => return Err(Error::Failed("Hex quit while downloading".into())),
        }
    }
}

type Job = Box<dyn FnOnce() + Send>;

/// Run `job` after every job queued before it; the receiver gets its result.
pub fn queue<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static) -> mpsc::Receiver<T> {
    static WORKER: OnceLock<mpsc::Sender<Job>> = OnceLock::new();
    let worker = WORKER.get_or_init(|| {
        let (sender, receiver) = mpsc::channel::<Job>();
        std::thread::spawn(move || receiver.into_iter().for_each(|job| job()));
        sender
    });
    let (sender, receiver) = mpsc::channel();
    // The worker only ends with the process.
    let _ = worker.send(Box::new(move || {
        let _ = sender.send(job());
    }));
    receiver
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_reads_the_listener_and_the_model() {
        let json = r#"{"listener":{"running":true},"model":{"installed":false}}"#;
        assert_eq!(
            parse_status(json),
            Some(Status {
                listening: true,
                model_installed: false
            })
        );
        assert_eq!(parse_status(""), None);
    }

    #[test]
    fn queued_jobs_run_in_order() {
        let (sender, receiver) = mpsc::channel();
        let slow = sender.clone();
        queue(move || {
            std::thread::sleep(Duration::from_millis(50));
            slow.send(1)
        });
        queue(move || sender.send(2));
        assert_eq!([receiver.recv(), receiver.recv()], [Ok(1), Ok(2)]);
    }
}
