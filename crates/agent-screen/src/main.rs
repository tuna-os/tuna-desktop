//! `tuna-agent-screen run [--share FOLDER] -- COMMAND...`: one command on a
//! screen of its own (docs/agent-screens.md).

use std::ffi::OsString;
use std::io;
use std::process::{ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tuna_agent_screen::{Options, Screen};

/// Agent screens are off unless this is `1`.
const SWITCH: &str = "TUNA_AGENT_SCREENS";
const USAGE: &str = "usage: tuna-agent-screen run [--share FOLDER] -- COMMAND [ARGUMENT...]";

fn main() -> ExitCode {
    match run(std::env::args_os().skip(1).collect()) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("tuna-agent-screen: {error}");
            ExitCode::from(125)
        }
    }
}

/// The shared folder and the command.
fn parse(args: Vec<OsString>) -> Option<(Option<OsString>, Vec<OsString>)> {
    let mut args = args.into_iter();
    if args.next()? != "run" {
        return None;
    }
    let mut shared = None;
    loop {
        let word = args.next()?;
        if word == "--" {
            break;
        }
        if word != "--share" || shared.is_some() {
            return None;
        }
        shared = Some(args.next()?);
    }
    let command: Vec<_> = args.collect();
    (!command.is_empty()).then_some((shared, command))
}

fn run(args: Vec<OsString>) -> io::Result<u8> {
    let (shared, command) = parse(args).ok_or_else(|| io::Error::other(USAGE))?;
    if std::env::var_os(SWITCH).is_none_or(|value| value != "1") {
        return Err(io::Error::other(format!(
            "agent screens are off; set {SWITCH}=1 to try them"
        )));
    }
    let stopped = Arc::new(AtomicBool::new(false));
    for signal in [libc::SIGHUP, libc::SIGINT, libc::SIGTERM] {
        signal_hook::flag::register(signal, Arc::clone(&stopped))?;
    }
    let mut options = Options::from_env(|name| std::env::var_os(name))?;
    options.shared = shared.map(Into::into);
    let mut screen = Screen::open(&options)?;

    // Pipes, not this program's own output: that may be the user's terminal,
    // which the command could then read.
    let child = screen.run(&command, Stdio::piped(), Stdio::piped())?;
    let mut copies = Vec::new();
    if let Some(mut out) = child.stdout.take() {
        copies.push(std::thread::spawn(move || {
            io::copy(&mut out, &mut io::stdout())
        }));
    }
    if let Some(mut err) = child.stderr.take() {
        copies.push(std::thread::spawn(move || {
            io::copy(&mut err, &mut io::stderr())
        }));
    }
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if stopped.load(Ordering::Relaxed) {
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    screen.close()?;
    for copy in copies {
        let _ = copy.join();
    }
    let code = status.and_then(|status| status.code()).unwrap_or(130);
    Ok(u8::try_from(code).unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<OsString> {
        text.split_whitespace().map(Into::into).collect()
    }

    #[test]
    fn the_command_is_what_follows_the_dashes() {
        assert_eq!(
            parse(words("run --share /w -- ls --share x")),
            Some((Some("/w".into()), words("ls --share x")))
        );
        assert_eq!(parse(words("run -- ls")), Some((None, words("ls"))));
        for wrong in [
            "",
            "run",
            "run --",
            "run ls",
            "run --network -- ls",
            "run --share",
            "run --share /a --share /b -- ls",
            "open -- ls",
        ] {
            assert_eq!(parse(words(wrong)), None, "{wrong}");
        }
    }
}
