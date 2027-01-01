//! Hex records and recognises; the engine types. Hex is the FlatPark Flatpak
//! `io.github.anomalyco.Hex`, or a `hex` on PATH, driven by its command line:
//! `dictation start`, then `dictation stop --print`, which answers with the
//! text and never pastes it. So Hex needs no portal or virtual keyboard.
//!
//! Commands run on one thread in the order they were asked for, so a cancel
//! asked while a recording is still starting lands after it started. A cancel
//! also [`abandon`]s the start or stop still waiting, so it is not held up.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub const APP_ID: &str = "io.github.anomalyco.Hex";
/// `stop --print` exits with this when it heard no speech.
const NO_SPEECH: i32 = 4;
/// How long a freshly launched Hex gets to start listening.
const LAUNCH_WAIT: Duration = Duration::from_secs(30);
/// How long Hex gets while it says it is enabling or preparing a model.
const LOAD_WAIT: Duration = Duration::from_secs(180);
const POLL: Duration = Duration::from_millis(250);
const DOWNLOAD_POLL: Duration = Duration::from_secs(2);
/// A Hex command that takes longer than this is killed.
const COMMAND_WAIT: Duration = Duration::from_secs(30);
/// `stop --print` answers only once the speech is transcribed.
const TRANSCRIBE_WAIT: Duration = Duration::from_secs(120);
/// Counts the times [`abandon`] was asked.
static ABANDONED: AtomicU64 = AtomicU64::new(0);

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
            // It may be on its way: an image can install it at first login.
            Error::NotInstalled => write!(
                f,
                "Dictation needs Hex: install {APP_ID} from FlatPark, \
                 or wait if it is still installing"
            ),
            Error::NoModel => f.write_str(
                "Getting dictation ready: downloading the speech model. \
                 This happens once",
            ),
            Error::Failed(reason) => write!(f, "Dictation failed: {reason}"),
        }
    }
}

/// What `status --json` says about a running Hex.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    /// Hex has a listener, which may still be starting or stopping.
    pub running: bool,
    /// The listener's state in Hex's words, such as "Disabled", possibly
    /// followed by a warning in parentheses.
    pub listener: String,
    pub model_installed: bool,
    /// Hex is downloading or loading a model.
    pub preparing: bool,
    /// Why Hex's last download or load failed.
    pub error: Option<String>,
}

pub fn parse_status(json: &str) -> Option<Status> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let text = |pointer| value.pointer(pointer).and_then(|v| v.as_str());
    Some(Status {
        running: value.pointer("/listener/running")?.as_bool()?,
        listener: text("/listener/status").unwrap_or_default().to_owned(),
        model_installed: value.pointer("/model/installed")?.as_bool()?,
        preparing: text("/model/preparing").is_some(),
        error: text("/model/error").map(str::to_owned),
    })
}

impl Status {
    fn says(&self, states: &[&str]) -> bool {
        states.iter().any(|state| self.listener.starts_with(state))
    }

    /// Hex accepts `dictation start` and has a microphone to record from.
    /// `running` alone does not say so: it is set while Hex is enabling.
    fn ready(&self) -> bool {
        self.running && !self.says(&["Enabling", "Disabling", "No microphone"])
    }

    /// Hex will not get ready without the person.
    fn stuck(&self) -> bool {
        !self.running && self.says(&["Disabled", "Couldn't enable"])
    }
}

/// Why a Hex that has its model is not ready.
fn not_listening(listener: &str) -> Error {
    let reasons = [
        (
            "Disabled",
            "listening is off in Hex. Open Hex and turn it on",
        ),
        (
            "Couldn't enable",
            "Hex could not start listening. Open Hex to see why",
        ),
        ("No microphone", "Hex found no microphone"),
    ];
    let reason = reasons
        .iter()
        .find(|(state, _)| listener.starts_with(state));
    Error::Failed(
        reason
            .map_or("Hex did not start listening", |&(_, reason)| reason)
            .into(),
    )
}

fn drain(pipe: Option<impl Read + Send + 'static>) -> mpsc::Receiver<Vec<u8>> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        let _ = sender.send(bytes);
    });
    receiver
}

/// `command`'s output; it is killed after `limit`, or once `abandoned`.
fn output_within(
    mut command: Command,
    limit: Duration,
    abandoned: impl Fn() -> bool,
) -> Result<Output, Error> {
    let failed = |e: std::io::Error| Error::Failed(format!("could not run Hex: {e}"));
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(failed)?;
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let deadline = Instant::now() + limit;
    let status = loop {
        if let Some(status) = child.try_wait().map_err(failed)? {
            break status;
        }
        let given_up = abandoned();
        if given_up || Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(if given_up {
                cancelled()
            } else {
                Error::Failed("Hex did not answer".into())
            });
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    // Not joined: a process Hex left behind may hold a pipe open.
    let read = |pipe: mpsc::Receiver<Vec<u8>>| {
        pipe.recv_timeout(Duration::from_secs(1))
            .unwrap_or_default()
    };
    Ok(Output {
        status,
        stdout: read(stdout),
        stderr: read(stderr),
    })
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|dir| Path::new(&dir).join(program).is_file())
    })
}

/// How to run Hex, if it is installed, and how long to wait for it.
struct Hex {
    command: Vec<String>,
    command_wait: Duration,
    launch_wait: Duration,
    load_wait: Duration,
}

impl Hex {
    fn new(command: &[&str]) -> Self {
        Self {
            command: command.iter().map(|&part| part.to_owned()).collect(),
            command_wait: COMMAND_WAIT,
            launch_wait: LAUNCH_WAIT,
            load_wait: LOAD_WAIT,
        }
    }

    fn find() -> Result<Self, Error> {
        if on_path("hex") {
            return Ok(Self::new(&["hex"]));
        }
        let mut info = Command::new("flatpak");
        info.args(["info", APP_ID]).stdin(Stdio::null());
        let installed = on_path("flatpak")
            && output_within(info, COMMAND_WAIT, || false)?
                .status
                .success();
        if installed {
            Ok(Self::new(&["flatpak", "run", APP_ID]))
        } else {
            Err(Error::NotInstalled)
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(&self.command[0]);
        command
            .args(&self.command[1..])
            .args(args)
            .stdin(Stdio::null());
        command
    }

    fn output(&self, args: &[&str]) -> Result<Output, Error> {
        self.output_unless(args, || false)
    }

    fn output_unless(&self, args: &[&str], abandoned: impl Fn() -> bool) -> Result<Output, Error> {
        output_within(self.command(args), self.command_wait, abandoned)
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
    fn status(&self, abandoned: &dyn Fn() -> bool) -> Result<Option<Status>, Error> {
        let output = self.output_unless(&["status", "--json"], abandoned)?;
        Ok(parse_status(&String::from_utf8_lossy(&output.stdout)))
    }

    fn running_status(&self, abandoned: &dyn Fn() -> bool) -> Result<Status, Error> {
        self.status(abandoned)?
            .ok_or_else(|| Error::Failed("Hex quit".into()))
    }

    /// Start Hex without its window if it isn't running, and wait until it
    /// answers. It does not listen before it has a speech model.
    fn launch(&self, abandoned: &dyn Fn() -> bool) -> Result<Status, Error> {
        if let Some(status) = self.status(abandoned)? {
            return Ok(status);
        }
        // Its own process group, so it outlives the input method.
        let mut command = self.command(&["app", "--hidden"]);
        command.stdout(Stdio::null()).stderr(Stdio::null());
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command
            .spawn()
            .map_err(|e| Error::Failed(format!("could not start Hex: {e}")))?;
        std::thread::spawn(move || child.wait());
        let started = Instant::now();
        loop {
            if let Some(status) = self.status(abandoned)? {
                return Ok(status);
            }
            if abandoned() {
                return Err(cancelled());
            }
            if started.elapsed() >= self.launch_wait {
                return Err(Error::Failed("Hex did not start".into()));
            }
            std::thread::sleep(POLL);
        }
    }

    /// Wait for a Hex that has its model to be ready to record, longer while
    /// it is enabling or loading the model.
    fn listen(&self, mut status: Status, abandoned: &dyn Fn() -> bool) -> Result<(), Error> {
        let started = Instant::now();
        loop {
            if abandoned() {
                return Err(cancelled());
            }
            if status.ready() {
                return Ok(());
            }
            let wait = if status.preparing || status.says(&["Enabling"]) {
                self.load_wait
            } else {
                self.launch_wait
            };
            if status.stuck() || started.elapsed() >= wait {
                return Err(not_listening(&status.listener));
            }
            std::thread::sleep(POLL);
            status = self.running_status(abandoned)?;
        }
    }

    /// Record, unless `abandoned` before Hex is ready for it.
    fn start(&self, abandoned: &dyn Fn() -> bool) -> Result<(), Error> {
        let status = self.launch(abandoned)?;
        if !status.model_installed {
            return Err(Error::NoModel);
        }
        self.listen(status, abandoned)?;
        self.run(&["dictation", "start"]).inspect_err(|_| {
            // A start that timed out may still begin to record.
            let _ = self.run(&["dictation", "cancel"]);
        })
    }

    /// Download the speech model, unless Hex is already at it, and wait.
    fn download(&self) -> Result<(), Error> {
        let mut asked = false;
        let mut idle = 0;
        loop {
            let status = self.running_status(&|| false)?;
            if status.model_installed {
                return Ok(());
            }
            if status.preparing {
                idle = 0;
            } else if !asked {
                self.run(&["model", "install"])?;
                asked = true;
            } else {
                // Twice, in case Hex had not begun at the first look.
                idle += 1;
                if idle == 2 {
                    return Err(Error::Failed(
                        status
                            .error
                            .unwrap_or_else(|| "the speech model was not downloaded".into()),
                    ));
                }
            }
            std::thread::sleep(DOWNLOAD_POLL);
        }
    }

    fn prepare(&self) -> Result<bool, Error> {
        let never = || false;
        let downloaded = !self.launch(&never)?.model_installed;
        if downloaded {
            self.download()?;
        }
        self.listen(self.running_status(&never)?, &never)?;
        Ok(downloaded)
    }

    fn stop(&self, abandoned: impl Fn() -> bool) -> Result<String, Error> {
        let command = self.command(&["dictation", "stop", "--print"]);
        let output = output_within(command, TRANSCRIBE_WAIT, abandoned)?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
        } else if output.status.code() == Some(NO_SPEECH) {
            Ok(String::new())
        } else {
            Err(failure(&output))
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

fn cancelled() -> Error {
    Error::Failed("cancelled".into())
}

/// Whether [`abandon`] has been asked since this was called.
fn abandoned_from_now() -> impl Fn() -> bool {
    let before = ABANDONED.load(Ordering::Acquire);
    move || ABANDONED.load(Ordering::Acquire) != before
}

/// The job that starts recording. [`abandon`] makes it give up.
pub fn starter() -> impl FnOnce() -> Result<(), Error> {
    let abandoned = abandoned_from_now();
    move || Hex::find()?.start(&abandoned)
}

/// The job that stops the recording and returns what was said, empty for
/// silence. [`abandon`] makes it give up.
pub fn stopper() -> impl FnOnce() -> Result<String, Error> {
    let abandoned = abandoned_from_now();
    move || Hex::find()?.stop(abandoned)
}

/// Nobody wants the recording or transcript any more: don't keep later
/// commands waiting.
pub fn abandon() {
    ABANDONED.fetch_add(1, Ordering::AcqRel);
}

pub fn cancel() -> Result<(), Error> {
    Hex::find()?.run(&["dictation", "cancel"])
}

/// Everything dictation needs before the first key press: Hex running, its
/// speech model downloaded, and listening. `Ok(true)` when something had to
/// be downloaded.
pub fn prepare() -> Result<bool, Error> {
    Hex::find()?.prepare()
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

    /// The proofs' stand-in `hex` in a directory of its own, in the state the
    /// `flags` files there put it in.
    struct StandIn(std::path::PathBuf);

    impl StandIn {
        fn new(name: &str, flags: &[&str]) -> Self {
            let dir = std::env::temp_dir().join(format!("tuna-hex-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            // A link: running a file just written can fail with ETXTBSY.
            std::os::unix::fs::symlink(
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/lib/tuna-dictation-hex"),
                dir.join("hex"),
            )
            .unwrap();
            for flag in flags {
                std::fs::write(dir.join(flag), "").unwrap();
            }
            Self(dir)
        }

        fn hex(&self) -> Hex {
            Hex {
                // Generous: a loaded runner starts Python slowly.
                launch_wait: Duration::from_secs(10),
                load_wait: Duration::from_secs(10),
                ..Hex::new(&[self.0.join("hex").to_str().unwrap()])
            }
        }

        fn calls(&self) -> Vec<String> {
            std::fs::read_to_string(self.0.join("calls"))
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect()
        }
    }

    impl Drop for StandIn {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_fresh_hex_is_launched_and_gets_its_model() {
        let fresh = StandIn::new("fresh", &["not-running", "no-model"]);
        assert_eq!(fresh.hex().prepare(), Ok(true));
        assert_eq!(fresh.calls(), ["app --hidden", "model install"]);
        assert_eq!(fresh.hex().prepare(), Ok(false));
    }

    #[test]
    fn a_key_press_without_a_model_says_so_and_records_nothing() {
        let fresh = StandIn::new("press", &["no-model"]);
        assert_eq!(fresh.hex().start(&|| false), Err(Error::NoModel));
        assert!(fresh.calls().is_empty(), "{:?}", fresh.calls());
    }

    #[test]
    fn a_failed_download_is_an_error_and_can_be_tried_again() {
        let offline = StandIn::new("offline", &["no-model", "fail-download"]);
        let error = Err(Error::Failed("network is unreachable".into()));
        assert_eq!(offline.hex().prepare(), error);
        std::fs::remove_file(offline.0.join("fail-download")).unwrap();
        assert_eq!(offline.hex().prepare(), Ok(true));
    }

    #[test]
    fn a_hex_still_enabling_is_waited_for() {
        let enabling = StandIn::new("enabling", &["enabling"]);
        assert_eq!(enabling.hex().start(&|| false), Ok(()));
        assert_eq!(enabling.calls(), ["dictation start"]);
        let fresh = StandIn::new("ready", &["not-running", "no-model"]);
        assert_eq!(fresh.hex().prepare(), Ok(true));
        assert_eq!(fresh.hex().start(&|| false), Ok(()));
    }

    /// Both a key press and `--prepare` fail with `reason`.
    fn both_fail(hex: Hex, reason: &str) {
        for result in [hex.start(&|| false), hex.prepare().map(drop)] {
            let error = result.unwrap_err().to_string();
            assert!(error.contains(reason), "{error}");
        }
    }

    #[test]
    fn a_hex_with_listening_off_is_named_without_waiting() {
        let off = StandIn::new("off", &["not-listening"]);
        let started = Instant::now();
        both_fail(off.hex(), "listening is off in Hex");
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(off.calls().is_empty(), "{:?}", off.calls());
    }

    #[test]
    fn a_hex_without_a_microphone_says_so() {
        let mute = StandIn::new("mute", &["no-microphone"]);
        let hex = Hex {
            launch_wait: Duration::from_secs(1),
            ..mute.hex()
        };
        both_fail(hex, "Hex found no microphone");
        assert!(mute.calls().is_empty(), "{:?}", mute.calls());
    }

    #[test]
    fn an_abandoned_start_records_nothing() {
        let slow = StandIn::new("slow-start", &["slow-enable"]);
        let job = abandoned_from_now();
        let started = Instant::now();
        let given_up = || {
            if started.elapsed() > Duration::from_millis(300) {
                abandon();
            }
            job()
        };
        assert_eq!(slow.hex().start(&given_up), Err(cancelled()));
        assert!(started.elapsed() < Duration::from_secs(8));
        assert!(slow.calls().is_empty(), "{:?}", slow.calls());
    }

    #[test]
    fn a_command_that_hangs_is_killed() {
        let stuck = StandIn::new("stuck", &["hang"]);
        let hex = Hex {
            command_wait: Duration::from_millis(300),
            ..stuck.hex()
        };
        let error = Err(Error::Failed("Hex did not answer".into()));
        assert_eq!(hex.start(&|| false), error);
        assert_eq!(hex.run(&["dictation", "cancel"]), error);
    }

    #[test]
    fn an_abandoned_transcription_stops_waiting() {
        let slow = StandIn::new("slow", &["hold"]);
        let started = Instant::now();
        let given_up = || started.elapsed() > Duration::from_millis(300);
        assert!(slow.hex().stop(given_up).is_err());
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn status_reads_the_listener_and_the_model() {
        let json = r#"{"listener":{"running":true},"model":{"installed":false}}"#;
        assert_eq!(
            parse_status(json),
            Some(Status {
                running: true,
                listener: String::new(),
                model_installed: false,
                preparing: false,
                error: None,
            })
        );
        assert_eq!(parse_status(""), None);
    }

    #[test]
    fn a_missing_hex_says_how_to_get_it() {
        let message = Error::NotInstalled.to_string();
        let advice = format!("install {APP_ID} from FlatPark");
        assert!(message.contains(&advice), "{message}");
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
