//! polkit's helper, which checks a password through PAM, reached the way
//! libpolkit-agent-1's `PolkitAgentSession` reaches it (polkit 128
//! src/polkitagent/polkitagentsession.c, `polkit_agent_session_initiate`):
//! first through `/run/polkit/agent-helper.socket`, which socket-activates
//! `polkit-agent-helper@.service` (since polkit 127 the helper binary is
//! no longer setuid), and only when that socket is missing or refuses the
//! connection by running the setuid `polkit-agent-helper-1 USER`.
//! Harnesses point `TUNA_POLKIT_HELPER` at a stand-in helper, which then
//! replaces both.

use std::cell::Cell;
use std::rc::Rc;

use gio::prelude::*;
use zeroize::Zeroize;

use crate::Secret;

/// One line from polkit's helper (its PAM conversation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelperLine {
    /// PAM asks for a secret (a password): the prompt text.
    Secret(String),
    /// PAM asks for visible text.
    Text(String),
    /// PAM reports an error, or information.
    Error(String),
    Info(String),
    Success,
    /// FAILURE, or a line polkit does not know (which libpolkit-agent-1
    /// also ends the session on as a failure).
    Failure,
}

/// GLib's `g_strcompress`: the helper `g_strescape`s every message
/// (polkitagenthelper-pam.c `send_to_helper`), and polkit unescapes it.
fn strcompress(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'\\' {
            out.push(b[i]);
            i += 1;
            continue;
        }
        i += 1;
        let Some(&c) = b.get(i) else { break };
        match c {
            b'0'..=b'7' => {
                let mut v: u32 = 0;
                let mut n = 0;
                while n < 3 && i < b.len() && (b'0'..=b'7').contains(&b[i]) {
                    v = v * 8 + u32::from(b[i] - b'0');
                    i += 1;
                    n += 1;
                }
                out.push(v as u8);
                continue;
            }
            b'b' => out.push(b'\x08'),
            b'f' => out.push(b'\x0c'),
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'v' => out.push(b'\x0b'),
            other => out.push(other),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parse one helper output line as libpolkit-agent-1 does
/// (polkitagentsession.c `io_watch_have_data`).
pub fn parse_helper_line(line: &str) -> HelperLine {
    let line = strcompress(line.strip_suffix('\n').unwrap_or(line));
    let line = line.trim_end_matches('\r');
    let rest = |prefix: &str| line.strip_prefix(prefix).map(|r| r.trim().to_owned());
    if let Some(p) = rest("PAM_PROMPT_ECHO_OFF ") {
        HelperLine::Secret(p)
    } else if let Some(p) = rest("PAM_PROMPT_ECHO_ON ") {
        HelperLine::Text(p)
    } else if let Some(m) = rest("PAM_ERROR_MSG ") {
        HelperLine::Error(m)
    } else if let Some(m) = rest("PAM_TEXT_INFO ") {
        HelperLine::Info(m)
    } else if line.starts_with("SUCCESS") {
        HelperLine::Success
    } else {
        HelperLine::Failure
    }
}

/// GNOME's prompt text for a PAM prompt: "Password: " shows as "Password".
pub fn prompt_hint(prompt: &str) -> String {
    let p = prompt.trim().trim_end_matches([':', '：']).trim();
    if p.is_empty() {
        "Password".to_owned()
    } else {
        p.to_owned()
    }
}

/// polkit's helper socket (polkit-agent-helper.socket).
const HELPER_SOCKET: &str = "/run/polkit/agent-helper.socket";

/// Where polkit's helper is reached.
#[derive(Debug, Clone, Default)]
pub struct Endpoints {
    /// The socket-activated helper, tried first.
    pub socket: Option<std::path::PathBuf>,
    /// The setuid helper binary, the fallback.
    pub helper: Option<std::path::PathBuf>,
}

impl Endpoints {
    pub(crate) fn system() -> Self {
        if let Some(p) = std::env::var_os("TUNA_POLKIT_HELPER") {
            return Self {
                socket: None,
                helper: Some(p.into()),
            };
        }
        let helper = [
            "/usr/lib/polkit-1/polkit-agent-helper-1",
            "/usr/libexec/polkit-agent-helper-1",
            "/usr/lib/policykit-1/polkit-agent-helper-1",
        ]
        .iter()
        .map(std::path::PathBuf::from)
        .find(|p| p.exists());
        Self {
            socket: Some(HELPER_SOCKET.into()),
            helper,
        }
    }
}

/// What the helper says, as `PolkitAgentSession`'s signals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEvent {
    Request { prompt: String, echo: bool },
    ShowError(String),
    ShowInfo(String),
    Completed(bool),
}

/// Why a session could not start at all.
#[derive(Debug)]
pub enum StartError {
    NoHelper,
    Spawn(glib::Error),
}

struct SessionInner {
    output: gio::OutputStream,
    /// Held so the socket stays open.
    conn: Option<gio::SocketConnection>,
    proc: Option<gio::Subprocess>,
    cancel: gio::Cancellable,
    done: Cell<bool>,
    on_event: Box<dyn Fn(SessionEvent)>,
}

impl SessionInner {
    fn stop(&self) {
        self.done.set(true);
        self.cancel.cancel();
        if let Some(c) = &self.conn {
            let _ = c.close(gio::Cancellable::NONE);
        }
        if let Some(p) = &self.proc {
            p.force_exit();
        }
    }
}

/// One conversation with polkit's helper: libpolkit-agent-1's
/// `PolkitAgentSession`. Dropping it ends the helper.
pub struct HelperSession(Rc<SessionInner>);

impl HelperSession {
    /// Connect to the helper for `user` and hand it `cookie`, as
    /// `polkit_agent_session_initiate` does: on the socket the first line
    /// is the user name, then the cookie; the setuid helper gets the user
    /// as its argument and the cookie on stdin. Events arrive on the
    /// thread-default main context.
    pub fn start(
        endpoints: &Endpoints,
        user: &str,
        cookie: &str,
        on_event: impl Fn(SessionEvent) + 'static,
    ) -> Result<Self, StartError> {
        let mut conn = None;
        if let Some(path) = endpoints.socket.as_ref().filter(|p| p.exists()) {
            match SocketClientExt::connect(
                &gio::SocketClient::new(),
                &gio::UnixSocketAddress::new(path),
                gio::Cancellable::NONE,
            ) {
                Ok(c) => conn = Some(c),
                Err(e) => eprintln!(
                    "tuna-shell-gtk: polkit helper socket {}: {e}; falling back to the setuid helper",
                    path.display()
                ),
            }
        }
        let (input, output, proc) = if let Some(c) = &conn {
            let output = c.output_stream();
            let _ = output.write_all(format!("{user}\n").as_bytes(), gio::Cancellable::NONE);
            (c.input_stream(), output, None)
        } else {
            let path = endpoints.helper.as_ref().ok_or(StartError::NoHelper)?;
            let argv = [path.as_os_str(), std::ffi::OsStr::new(user)];
            let proc = gio::Subprocess::newv(
                &argv,
                gio::SubprocessFlags::STDIN_PIPE | gio::SubprocessFlags::STDOUT_PIPE,
            )
            .map_err(StartError::Spawn)?;
            let (Some(stdin), Some(stdout)) = (proc.stdin_pipe(), proc.stdout_pipe()) else {
                proc.force_exit();
                return Err(StartError::NoHelper);
            };
            (stdout, stdin, Some(proc))
        };
        // The cookie goes on the stream so no other process can see it.
        let _ = output.write_all(format!("{cookie}\n").as_bytes(), gio::Cancellable::NONE);
        let inner = Rc::new(SessionInner {
            output,
            conn,
            proc,
            cancel: gio::Cancellable::new(),
            done: Cell::new(false),
            on_event: Box::new(on_event),
        });
        read_helper(&inner, gio::DataInputStream::new(&input));
        Ok(Self(inner))
    }

    /// Answer the helper's request (`polkit_agent_session_response`).
    pub fn response(&self, secret: Secret) {
        if self.0.done.get() {
            return;
        }
        let text = secret.expose();
        let mut line = Vec::with_capacity(text.len() + 1);
        line.extend_from_slice(text.as_bytes());
        line.push(b'\n');
        let _ = self.0.output.write_all(&line, gio::Cancellable::NONE);
        line.zeroize();
    }
}

impl Drop for HelperSession {
    fn drop(&mut self) {
        self.0.stop();
    }
}

fn read_helper(inner: &Rc<SessionInner>, reader: gio::DataInputStream) {
    let inner2 = inner.clone();
    reader
        .clone()
        .read_line_utf8_async(glib::Priority::DEFAULT, Some(&inner.cancel), move |res| {
            if inner2.done.get() {
                return;
            }
            // The helper going away without a verdict is a failure.
            let line = match res {
                Ok(Some(line)) => parse_helper_line(&line),
                _ => HelperLine::Failure,
            };
            let event = match line {
                HelperLine::Secret(prompt) => SessionEvent::Request {
                    prompt,
                    echo: false,
                },
                HelperLine::Text(prompt) => SessionEvent::Request { prompt, echo: true },
                HelperLine::Error(m) => SessionEvent::ShowError(m),
                HelperLine::Info(m) => SessionEvent::ShowInfo(m),
                HelperLine::Success => SessionEvent::Completed(true),
                HelperLine::Failure => SessionEvent::Completed(false),
            };
            if let SessionEvent::Completed(_) = event {
                inner2.stop();
            } else {
                read_helper(&inner2, reader);
            }
            (inner2.on_event)(event);
        });
}

/// After a failed session, whether to start the next one at once.
/// GNOME restarts after every failure (polkitAgent.js
/// `_onSessionCompleted`); that is bounded by the user only when the
/// failed session had their answer. A helper that fails before taking
/// one would be restarted forever, so it waits for Authenticate instead.
pub fn restart_at_once(answered: bool) -> bool {
    answered
}

#[cfg(test)]
pub(crate) mod session_tests {
    use super::*;
    use std::cell::RefCell;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    const PASSWORD: &str = "s3cret-admin-pw";

    /// Run one session to completion on a private main context, answering
    /// every request with `answer`; returns its events.
    fn run(endpoints: &Endpoints, answer: Option<&str>) -> Result<Vec<SessionEvent>, StartError> {
        let ctx = glib::MainContext::new();
        ctx.with_thread_default(|| {
            let events = Rc::new(RefCell::new(Vec::new()));
            let session: Rc<RefCell<Option<HelperSession>>> = Rc::new(RefCell::new(None));
            let (ev2, s2) = (events.clone(), session.clone());
            let answer = answer.map(str::to_owned);
            let started = HelperSession::start(endpoints, "alice", "cookie-42", move |ev| {
                if let (SessionEvent::Request { .. }, Some(a)) = (&ev, &answer) {
                    if let Some(s) = s2.borrow().as_ref() {
                        s.response(Secret::new(a.clone()));
                    }
                }
                ev2.borrow_mut().push(ev);
            })?;
            *session.borrow_mut() = Some(started);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !events
                .borrow()
                .iter()
                .any(|e| matches!(e, SessionEvent::Completed(_)))
            {
                assert!(
                    std::time::Instant::now() < deadline,
                    "session never completed"
                );
                ctx.iteration(true);
            }
            // Nothing more arrives after the verdict.
            while ctx.iteration(false) {}
            drop(session.borrow_mut().take());
            let out = events.borrow().clone();
            Ok(out)
        })
        .unwrap()
    }

    /// A fake polkit-agent-helper@.service behind a socket: records every
    /// line it is sent and plays `script` (None = read a line).
    pub(crate) fn fake_socket(
        dir: &Path,
        script: Vec<Option<&'static str>>,
    ) -> (PathBuf, std::thread::JoinHandle<Vec<String>>) {
        let path = dir.join("agent-helper.socket");
        let listener = UnixListener::bind(&path).unwrap();
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut out = stream.try_clone().unwrap();
            let mut input = BufReader::new(stream);
            let mut got = Vec::new();
            for step in script {
                match step {
                    None => {
                        let mut l = String::new();
                        input.read_line(&mut l).unwrap();
                        got.push(l);
                    }
                    Some(line) => {
                        let _ = out.write_all(line.as_bytes());
                    }
                }
            }
            got
        });
        (path, handle)
    }

    /// A fake setuid helper: logs its argv and stdin lines to `log`.
    fn fake_helper(dir: &Path, body: &str) -> (PathBuf, PathBuf) {
        // Never open the executable for writing in this multithreaded test
        // process: a concurrent fork can retain that fd even after we close
        // it, making exec fail with ETXTBSY. Only the writer child opens the
        // inode, and it must exit before any caller executes the fixture.
        let log = dir.join("helper.log");
        let path = dir.join("helper");
        let script = format!(
            "#!/bin/sh\necho \"argv:$*\" >> '{log}'\n{body}\n",
            log = log.display()
        );
        let mut writer = Command::new("/bin/sh")
            .args([
                "-c",
                "cat > \"$1\" && chmod 755 \"$1\"",
                "fake-helper-writer",
            ])
            .arg(&path)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        writer
            .stdin
            .take()
            .unwrap()
            .write_all(script.as_bytes())
            .unwrap();
        assert!(writer.wait().unwrap().success(), "helper writer failed");
        (path, log)
    }

    const CONVERSE: &str = "read c; echo \"cookie:$c\" >> \"$(dirname \"$0\")/helper.log\"\n\
        echo 'PAM_PROMPT_ECHO_OFF Password: '\n\
        read p; echo \"pw:$p\" >> \"$(dirname \"$0\")/helper.log\"\n\
        if [ \"$p\" = s3cret-admin-pw ]; then echo SUCCESS; else echo FAILURE; fi";

    #[test]
    fn fake_helpers_are_ready_to_execute_under_parallel_process_creation() {
        const WORKERS: usize = 4;
        let start = std::sync::Barrier::new(WORKERS);
        std::thread::scope(|scope| {
            for _ in 0..WORKERS {
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    for _ in 0..16 {
                        let dir = tempfile::tempdir().unwrap();
                        let (helper, log) = fake_helper(
                            dir.path(),
                            "printf '%s\\n' 'literal $(not-expanded) \\backslash %s'; exit 7",
                        );
                        assert!(!log.exists(), "the writer must not execute the helper");
                        // Other workers keep spawning while fixtures are
                        // written. Every execution must work on its first try.
                        let output = Command::new(helper).arg("alice").output().unwrap();
                        assert_eq!(output.status.code(), Some(7));
                        assert_eq!(output.stdout, b"literal $(not-expanded) \\backslash %s\n");
                        assert!(output.stderr.is_empty());
                        assert_eq!(std::fs::read_to_string(log).unwrap(), "argv:alice\n");
                    }
                });
            }
        });
    }

    #[test]
    fn socket_comes_first_and_speaks_polkits_wire_protocol() {
        let dir = tempfile::tempdir().unwrap();
        let (socket, server) = fake_socket(
            dir.path(),
            vec![
                None,
                None,
                Some("PAM_PROMPT_ECHO_OFF Password: \n"),
                None,
                Some("SUCCESS\n"),
            ],
        );
        let (helper, log) = fake_helper(dir.path(), CONVERSE);
        let events = run(
            &Endpoints {
                socket: Some(socket),
                helper: Some(helper),
            },
            Some(PASSWORD),
        )
        .unwrap();
        assert_eq!(
            server.join().unwrap(),
            ["alice\n", "cookie-42\n", &format!("{PASSWORD}\n")]
        );
        assert_eq!(
            events,
            [
                SessionEvent::Request {
                    prompt: "Password:".into(),
                    echo: false
                },
                SessionEvent::Completed(true)
            ]
        );
        assert!(
            !log.exists(),
            "the setuid helper must not run when the socket answers"
        );
    }

    #[test]
    fn wrong_password_over_the_socket_is_denied() {
        let dir = tempfile::tempdir().unwrap();
        let (socket, server) = fake_socket(
            dir.path(),
            vec![
                None,
                None,
                Some("PAM_PROMPT_ECHO_OFF Password: \n"),
                None,
                Some("PAM_ERROR_MSG Authentication\\040failure\n"),
                Some("FAILURE\n"),
            ],
        );
        let events = run(
            &Endpoints {
                socket: Some(socket),
                helper: None,
            },
            Some("wrong"),
        )
        .unwrap();
        server.join().unwrap();
        assert_eq!(
            events[1],
            SessionEvent::ShowError("Authentication failure".into())
        );
        assert_eq!(events.last(), Some(&SessionEvent::Completed(false)));
    }

    #[test]
    fn refused_socket_falls_back_to_the_setuid_helper_without_leaking_the_password() {
        let dir = tempfile::tempdir().unwrap();
        // A stale socket: the path exists but nobody listens.
        let socket = dir.path().join("agent-helper.socket");
        drop(UnixListener::bind(&socket).unwrap());
        assert!(socket.exists());
        let (helper, log) = fake_helper(dir.path(), CONVERSE);
        let events = run(
            &Endpoints {
                socket: Some(socket),
                helper: Some(helper),
            },
            Some(PASSWORD),
        )
        .unwrap();
        assert_eq!(events.last(), Some(&SessionEvent::Completed(true)));
        let log = std::fs::read_to_string(log).unwrap();
        // The user is the only argument; cookie and password go on stdin.
        assert_eq!(
            log,
            format!("argv:alice\ncookie:cookie-42\npw:{PASSWORD}\n")
        );
    }

    #[test]
    fn absent_socket_and_helper_cannot_start() {
        let dir = tempfile::tempdir().unwrap();
        let r = run(
            &Endpoints {
                socket: Some(dir.path().join("missing.socket")),
                helper: None,
            },
            Some(PASSWORD),
        );
        assert!(matches!(r, Err(StartError::NoHelper)));
    }

    #[test]
    fn crashing_helper_fails_without_ever_taking_the_password() {
        let dir = tempfile::tempdir().unwrap();
        let (helper, log) = fake_helper(
            dir.path(),
            "echo 'polkit-agent-helper-1: needs to be setuid root' >&2; exit 1",
        );
        let events = run(
            &Endpoints {
                socket: None,
                helper: Some(helper),
            },
            Some(PASSWORD),
        )
        .unwrap();
        assert_eq!(events, [SessionEvent::Completed(false)]);
        assert!(!std::fs::read_to_string(log).unwrap().contains(PASSWORD));
        // GNOME would restart it at once; with no answer taken, that is
        // the respawn loop, so it waits for the user instead.
        assert!(!restart_at_once(false));
        assert!(restart_at_once(true));
    }

    #[test]
    fn spoofed_or_unknown_lines_end_the_session_as_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        let (socket, server) = fake_socket(
            dir.path(),
            vec![None, None, Some("YES_REALLY_SUCCESS\n"), Some("SUCCESS\n")],
        );
        let events = run(
            &Endpoints {
                socket: Some(socket),
                helper: None,
            },
            Some(PASSWORD),
        )
        .unwrap();
        // No prompt was asked, so the password was never sent.
        assert_eq!(server.join().unwrap(), ["alice\n", "cookie-42\n"]);
        assert_eq!(events, [SessionEvent::Completed(false)]);
    }

    #[test]
    fn helper_lines_parse() {
        assert_eq!(
            parse_helper_line("PAM_PROMPT_ECHO_OFF Password: \n"),
            HelperLine::Secret("Password:".into())
        );
        assert_eq!(
            parse_helper_line("PAM_ERROR_MSG nope"),
            HelperLine::Error("nope".into())
        );
        assert_eq!(parse_helper_line("SUCCESS"), HelperLine::Success);
        assert_eq!(parse_helper_line("FAILURE\n"), HelperLine::Failure);
        assert_eq!(prompt_hint("Password: "), "Password");
        assert_eq!(prompt_hint(""), "Password");
    }

    #[test]
    fn helper_messages_are_unescaped_like_g_strcompress() {
        assert_eq!(strcompress(r"a\tb\\c\042\n"), "a\tb\\c\"\n");
        assert_eq!(
            parse_helper_line("PAM_TEXT_INFO Touch\\040the\\040key\n"),
            HelperLine::Info("Touch the key".into())
        );
        assert_eq!(parse_helper_line("garbage"), HelperLine::Failure);
    }
}
