//! The extension side: connect, say hello, receive events.
//!
//! ```no_run
//! use tuna_extension::protocol::{Event, Request};
//! use tuna_extension::sdk::Extension;
//!
//! let mut ext = Extension::connect("org.example.Hello")?;
//! ext.send(&Request::SetIndicator {
//!     key: "cell".into(),
//!     icon: "face-smile-symbolic".into(),
//!     label: "Hi".into(),
//!     tooltip: String::new(),
//!     area: Default::default(),
//!     tone: Default::default(),
//! })?;
//! while let Some(event) = ext.next_event()? {
//!     if let Event::Activate { key, .. } = event {
//!         eprintln!("pressed {key}");
//!     }
//! }
//! # Ok::<(), std::io::Error>(())
//! ```
//!
//! The shell's heartbeat is answered inside [`Extension::next_event`]
//! and [`Extension::next_event_timeout`], so an extension that stops
//! reading its events is a hung extension and the shell restarts it.
//! When the shell goes away (or sends [`Event::Shutdown`]) these return
//! `Ok(None)` and the extension should exit.

use std::io::{self, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::capability::Capability;
use crate::protocol::{decode_event, write_frame, Event, FrameError, FrameReader, Request};
use crate::API_VERSION;

/// A cloneable handle for sending from other threads.
#[derive(Clone)]
pub struct Sender {
    stream: Arc<Mutex<UnixStream>>,
}

impl Sender {
    pub fn send(&self, request: &Request) -> io::Result<()> {
        let mut stream = self
            .stream
            .lock()
            .map_err(|_| io::Error::other("sender poisoned"))?;
        write_frame(&mut *stream, request)
    }
}

/// A connected extension.
pub struct Extension {
    reader: UnixStream,
    frames: FrameReader,
    sender: Sender,
    granted: Vec<Capability>,
    features: Vec<String>,
}

impl Extension {
    /// Connect over standard input, as the shell launches extensions,
    /// and say hello as `id` (the manifest's id).
    ///
    /// Standard input is then pointed at `/dev/null`, so programs the
    /// extension runs never inherit its connection (and a lingering
    /// child cannot keep a dead extension's socket open).
    pub fn connect(id: &str) -> io::Result<Self> {
        let fd = io::stdin().as_fd().try_clone_to_owned()?;
        let null = std::fs::File::open("/dev/null")?;
        rustix::stdio::dup2_stdin(&null)?;
        Self::over(UnixStream::from(fd), id)
    }

    /// Connect over an existing stream (tests, custom launchers).
    pub fn over(stream: UnixStream, id: &str) -> io::Result<Self> {
        let writer = stream.try_clone()?;
        let sender = Sender {
            stream: Arc::new(Mutex::new(writer)),
        };
        sender.send(&Request::Hello {
            api: API_VERSION,
            id: id.to_owned(),
        })?;
        let mut ext = Self {
            reader: stream,
            frames: FrameReader::new(),
            sender,
            granted: Vec::new(),
            features: Vec::new(),
        };
        ext.reader.set_read_timeout(Some(Duration::from_secs(10)))?;
        match ext.read_event()? {
            Some(Event::Welcome {
                granted, features, ..
            }) => {
                ext.granted = granted;
                ext.features = features;
            }
            Some(other) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("expected welcome, got {other:?}"),
                ))
            }
            None => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the shell did not answer hello",
                ))
            }
        }
        ext.reader.set_read_timeout(None)?;
        Ok(ext)
    }

    /// Whether `cap` is granted (the shell refuses the rest).
    pub fn granted(&self, cap: Capability) -> bool {
        self.granted.contains(&cap)
    }

    /// Whether the shell says it implements the API 1 addition `feature`,
    /// one of [`FEATURES`](crate::protocol::FEATURES).
    pub fn supports(&self, feature: &str) -> bool {
        self.features.iter().any(|f| f == feature)
    }

    pub fn send(&self, request: &Request) -> io::Result<()> {
        self.sender.send(request)
    }

    pub fn sender(&self) -> Sender {
        self.sender.clone()
    }

    /// Block for the next event. `Ok(None)`: the shell is gone or asked
    /// the extension to stop.
    pub fn next_event(&mut self) -> io::Result<Option<Event>> {
        loop {
            self.reader.set_read_timeout(None)?;
            match self.read_event()? {
                Some(Event::Shutdown) => return Ok(None),
                Some(event) => return Ok(Some(event)),
                None => continue,
            }
        }
    }

    /// Wait up to `timeout` for an event. `Ok(Some(None))` on timeout
    /// (do periodic work, then call again); `Ok(None)` when the shell is
    /// gone or asked the extension to stop.
    pub fn next_event_timeout(&mut self, timeout: Duration) -> io::Result<Option<Option<Event>>> {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(Some(None));
            }
            self.reader.set_read_timeout(Some(left))?;
            match self.read_event() {
                Ok(Some(Event::Shutdown)) => return Ok(None),
                Ok(Some(event)) => return Ok(Some(Some(event))),
                Ok(None) => {
                    if Instant::now() >= deadline {
                        return Ok(Some(None));
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
                Err(e) => return Err(e),
            }
        }
    }

    /// One event, or `Ok(None)` on timeout or after answering a ping, so
    /// [`Extension::next_event_timeout`] re-arms its read timeout: pings
    /// come every 5 s, and reading on with the old timeout after each one
    /// would postpone the deadline for as long as they keep coming.
    fn read_event(&mut self) -> io::Result<Option<Event>> {
        let frame = match self.frames.read_frame(&mut self.reader) {
            Ok(Some(frame)) => frame,
            Ok(None) => return Ok(None),
            Err(FrameError::Closed) => return Ok(Some(Event::Shutdown)),
            Err(FrameError::TooLarge(n)) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("frame of {n} bytes"),
                ))
            }
            Err(FrameError::Io(e)) => return Err(e),
        };
        let event = decode_event(&frame)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{e:?}")))?;
        match event {
            Event::Ping { serial } => {
                self.send(&Request::Pong { serial })?;
                Ok(None)
            }
            Event::Denied {
                ref request,
                ref reason,
            } => {
                let _ = writeln!(io::stderr(), "tuna-extension: {request} refused: {reason}");
                Ok(Some(event))
            }
            other => Ok(Some(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::broker::{Outcome, Session};
    use crate::manifest::Manifest;
    use crate::protocol::{FrameReader, FEATURE_MENU_ITEM_KINDS, FEATURE_NOTIFICATION_ACTIONS};
    use std::collections::BTreeSet;
    use std::path::Path;

    /// Every method the guides call on `ext` or name as `Extension::…` is
    /// a public one here.
    #[test]
    fn the_guides_only_call_methods_the_sdk_has() {
        let sdk = include_str!("sdk.rs").split("mod tests {").next().unwrap();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for guide in [
            "docs/extensions.md",
            ".agents/skills/tuna-extension/SKILL.md",
        ] {
            let text = std::fs::read_to_string(root.join(guide)).unwrap();
            let called: BTreeSet<&str> = ["ext.", "Extension::"]
                .into_iter()
                .flat_map(|before| text.split(before).skip(1).map(move |rest| (before, rest)))
                .filter_map(|(before, rest)| {
                    let end = rest.find(|c: char| !c.is_ascii_lowercase() && c != '_')?;
                    // `ext.` also ends sentences and starts file names.
                    let call = before == "Extension::" || rest[end..].starts_with('(');
                    (end > 0 && call).then(|| &rest[..end])
                })
                .collect();
            assert!(called.contains("supports"), "{guide}: {called:?}");
            for method in called {
                assert!(
                    sdk.contains(&format!("pub fn {method}(")),
                    "{guide} calls Extension::{method}, which does not exist"
                );
            }
        }
    }

    /// The SDK against a real broker session over a socket pair.
    #[test]
    fn sdk_handshake_ping_and_events_against_the_broker() {
        let manifest = Manifest::parse(
            "id = \"org.example.Sdk\"\nname = \"S\"\nexec = \"/bin/true\"\napi = 1\ncapabilities = [\"add-indicator\"]\n",
            Path::new("/x/org.example.Sdk.toml"),
            true,
        )
        .unwrap();
        let (shell, ext) = UnixStream::pair().unwrap();
        let shell_thread = std::thread::spawn(move || {
            let mut session = Session::new(&manifest, &BTreeSet::new(), Instant::now());
            let mut frames = FrameReader::new();
            let mut out = shell.try_clone().unwrap();
            let mut read = || frames.read_frame(&mut &shell).unwrap().unwrap();
            let welcome = session.handle_frame(&read(), Instant::now()).unwrap();
            let Outcome::Welcome(event) = welcome else {
                panic!("{welcome:?}")
            };
            write_frame(&mut out, &event).unwrap();
            assert!(matches!(
                session.handle_frame(&read(), Instant::now()).unwrap(),
                Outcome::Upsert(_)
            ));
            write_frame(&mut out, &session.ping().unwrap()).unwrap();
            write_frame(&mut out, &session.press("cell", false).unwrap()).unwrap();
            // The SDK answered the ping before delivering the press.
            session.handle_frame(&read(), Instant::now()).unwrap();
            assert!(session.ping().is_ok(), "pong cleared the heartbeat");
            write_frame(&mut out, &Event::Shutdown).unwrap();
        });
        let mut ext = Extension::over(ext, "org.example.Sdk").unwrap();
        assert!(ext.granted(Capability::AddIndicator));
        assert!(!ext.granted(Capability::SendNotification));
        assert!(ext.supports(FEATURE_MENU_ITEM_KINDS));
        assert!(ext.supports(FEATURE_NOTIFICATION_ACTIONS));
        assert!(!ext.supports("window-borders"));
        ext.send(&Request::SetIndicator {
            key: "cell".into(),
            icon: "face-smile-symbolic".into(),
            label: String::new(),
            tooltip: String::new(),
            area: Default::default(),
            tone: Default::default(),
        })
        .unwrap();
        assert_eq!(
            ext.next_event().unwrap(),
            Some(Event::Activate {
                key: "cell".into(),
                active: false
            })
        );
        assert_eq!(ext.next_event().unwrap(), None, "shutdown");
        shell_thread.join().unwrap();
    }

    /// Pings more often than the timeout do not postpone it: the shell
    /// pings every 5 s and the Tailscale port polls every 5 s, and its
    /// polls stopped while pings kept resetting the read.
    #[test]
    fn pings_do_not_postpone_the_timeout() {
        let (shell, ext) = UnixStream::pair().unwrap();
        let t = std::thread::spawn(move || {
            let mut frames = FrameReader::new();
            frames.read_frame(&mut &shell).unwrap();
            write_frame(
                &mut &shell,
                &Event::Welcome {
                    api: API_VERSION,
                    granted: vec![],
                    features: vec![],
                },
            )
            .unwrap();
            for serial in 0..40 {
                std::thread::sleep(Duration::from_millis(25));
                if write_frame(&mut &shell, &Event::Ping { serial }).is_err() {
                    break;
                }
            }
        });
        let mut ext = Extension::over(ext, "org.example.T").unwrap();
        let start = Instant::now();
        assert_eq!(
            ext.next_event_timeout(Duration::from_millis(150)).unwrap(),
            Some(None)
        );
        assert!(
            start.elapsed() < Duration::from_millis(600),
            "returned after {:?}",
            start.elapsed()
        );
        drop(ext);
        t.join().unwrap();
    }

    #[test]
    fn timeout_returns_and_closed_shell_ends_the_loop() {
        let (shell, ext) = UnixStream::pair().unwrap();
        let t = std::thread::spawn(move || {
            let mut frames = FrameReader::new();
            frames.read_frame(&mut &shell).unwrap();
            write_frame(
                &mut &shell,
                &Event::Welcome {
                    api: API_VERSION,
                    granted: vec![],
                    features: vec![],
                },
            )
            .unwrap();
            std::thread::sleep(Duration::from_millis(150));
            drop(shell);
        });
        let mut ext = Extension::over(ext, "org.example.T").unwrap();
        assert_eq!(
            ext.next_event_timeout(Duration::from_millis(20)).unwrap(),
            Some(None)
        );
        t.join().unwrap();
        assert_eq!(
            ext.next_event_timeout(Duration::from_secs(2)).unwrap(),
            None
        );
    }
}
