//! Measures the access token of a Google account (ADR 0020, slice 5,
//! sub-slice 5): the scopes that it was granted, and the answer to one
//! read-only Drive `files.list`.
//!
//! ```text
//! gdrive-token-probe [--account ID] [--tokeninfo-url URL] [--drive-url URL]
//! gdrive-token-probe --stdin [--tokeninfo-url URL] [--drive-url URL] < token-file
//! ```
//!
//! By default it asks GNOME Online Accounts on the session bus for the token
//! of the account whose provider type is `google` (`--account` names its `Id`
//! if there are several). With `--stdin` it reads the token from standard
//! input instead, so that it is in no argument or environment. The token is
//! held in memory only and is in no output.
//!
//! Run it with a GOA built with `google_files` and a freshly added Google
//! account: without that, the scopes say nothing about what Drive needs. It
//! sends nothing but the two requests, and writes nothing to the account.

use std::io::Read;
use std::process::ExitCode;

use tuna_clouddrive::engine::EngineError;
use tuna_clouddrive::gdrive::{goa_token_source, Probe, TokenSource, DRIVE_URL, TOKENINFO_URL};
use zeroize::Zeroizing;

const USAGE: &str = "usage: gdrive-token-probe [--stdin | --account ID] \
                     [--tokeninfo-url URL] [--drive-url URL]";

/// What an error says: its `Display` hides the text of an `Other`, which here
/// is always a fixed one or a transport error, never what the token was.
fn says(error: &EngineError) -> String {
    match error {
        EngineError::Other(text) => text.clone(),
        error => error.to_string(),
    }
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let (mut stdin, mut account) = (false, None);
    let mut tokeninfo = TOKENINFO_URL.to_owned();
    let mut drive = DRIVE_URL.to_owned();
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--stdin" => stdin = true,
            "--account" => account = Some(args.next().unwrap_or_default()),
            "--tokeninfo-url" => tokeninfo = args.next().unwrap_or_default(),
            "--drive-url" => drive = args.next().unwrap_or_default(),
            _ => {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    if stdin && account.is_some() {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    let source: TokenSource = if stdin {
        let mut token = Zeroizing::new(String::new());
        if std::io::stdin().read_to_string(&mut token).is_err() {
            eprintln!("the token could not be read from standard input");
            return ExitCode::FAILURE;
        }
        let token = Zeroizing::new(token.trim().to_owned());
        Box::new(move || Some(token.clone()))
    } else {
        let source = zbus::block_on(async {
            let connection = zbus::Connection::session().await;
            let connection =
                connection.map_err(|_| "the session bus cannot be reached".to_owned())?;
            let source = goa_token_source(&connection, account.as_deref()).await;
            source.map_err(|error| says(&error))
        });
        match source {
            Ok(source) => source,
            Err(reason) => {
                eprintln!("no token: {reason}");
                return ExitCode::FAILURE;
            }
        }
    };
    let probe = match Probe::new(&tokeninfo, &drive, source) {
        Ok(probe) => probe,
        Err(error) => {
            eprintln!("{error:?}");
            return ExitCode::FAILURE;
        }
    };
    match probe.run() {
        Ok(report) => {
            println!("{report}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("the probe stopped: {}", says(&error));
            ExitCode::FAILURE
        }
    }
}
