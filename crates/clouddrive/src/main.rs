//! `tuna-clouddrive`: owns `org.tuna.CloudDrive` on the session bus and keeps
//! the drives of the person's Nextcloud accounts in sync (ADR 0020). The
//! packages ship it, but nothing enables or starts it
//! (tuna-clouddrive.service).
//!
//! What it writes to stderr are fixed texts: a path, an account or the text of
//! an error may be private. It installs no logger for the same reason.
//!
//! `tuna-clouddrive open <file>` is another program: it asks the running
//! service for the page of a web-only item and opens it.

use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use async_io::Async;
use futures_lite::future;
use signal_hook::consts::SIGTERM;
use tuna_clouddrive::process::{prepare_state, Folders};
use tuna_clouddrive::schedule::Schedule;
use tuna_clouddrive::{accounts, open, service};
use zbus::connection::Builder;
use zbus::Connection;

const NAME: &str = "tuna-clouddrive";

/// Online Accounts answers only after the user has unlocked the keyring.
const UNLOCK_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Release version stamped at build time: `TUNA_VERSION` (a `vX.Y.Z` tag),
/// else the crate version.
fn release_version() -> &'static str {
    match option_env!("TUNA_VERSION") {
        Some(v) if !v.is_empty() => v.strip_prefix('v').unwrap_or(v),
        _ => env!("CARGO_PKG_VERSION"),
    }
}

/// Fails if another process has the name.
async fn session() -> zbus::Result<Connection> {
    // By default a second process would take the name from the first, which
    // would go on syncing the same folders.
    let builder = Builder::session()
        .method_timeout(UNLOCK_TIMEOUT)
        .allow_name_replacements(false)
        .replace_existing_names(false);
    service::serve(builder, Vec::new()).build().await
}

/// `None` without a system bus: then nothing pauses the service by itself.
async fn follow_conditions(connection: &Connection) -> Option<service::Following> {
    let system = Connection::system().await.ok()?;
    service::follow_conditions(connection, &system).await.ok()
}

/// Readable once the process gets SIGTERM, which no longer ends it by itself.
fn sigterm() -> std::io::Result<Async<UnixStream>> {
    let (received, sender) = UnixStream::pair()?;
    signal_hook::low_level::pipe::register(SIGTERM, sender)?;
    Async::new(received)
}

/// Returns when the session bus goes away, which is the normal end of a
/// session, or on SIGTERM, with every folder unmounted. An error is the text to
/// show.
async fn serve(placeholders: bool) -> Result<(), &'static str> {
    let folders = Folders::from_environment(|name| std::env::var_os(name))
        .ok_or("HOME is not an absolute path")?;
    // Before anything is mounted. One that comes during the start is kept.
    let terminated = sigterm().map_err(|_| "cannot wait for SIGTERM")?;
    // First of all: two processes must never share a drive or its records, and
    // only one gets the name.
    let connection = session()
        .await
        .map_err(|_| "cannot serve org.tuna.CloudDrive on the session bus")?;
    prepare_state(&folders.state).map_err(|_| "cannot use the state folder")?;
    // Before the first sync, which must not run on a metered connection.
    let _conditions = follow_conditions(&connection).await;
    let _syncing = service::start_syncing(&connection, Schedule::default())
        .await
        .map_err(|_| "cannot start syncing")?;
    let (home, state, data) = (&folders.home, &folders.state, &folders.data);
    let accounts = if placeholders {
        accounts::follow_with_placeholders(&connection, home, state, accounts::SETTLE, data).await
    } else {
        accounts::leave_placeholders(home, state, data);
        accounts::follow(&connection, home, state, accounts::SETTLE).await
    }
    .map_err(|_| "cannot follow the accounts")?;
    let terminated = async {
        // Also on an error: then it is better to end than to ignore SIGTERM.
        let _ = terminated.readable().await;
    };
    future::or(connection.closed(), terminated).await;
    accounts.close();
    Ok(())
}

fn main() -> ExitCode {
    // `args` would panic, and repeat an argument that is not UTF-8.
    let argument = std::env::args_os().nth(1);
    let mut placeholders = false;
    match argument.as_ref().map(|argument| argument.to_str()) {
        None => {}
        Some(Some("--placeholders")) if std::env::args_os().len() == 2 => placeholders = true,
        Some(Some("--version")) => {
            println!("{NAME} {}", release_version());
            return ExitCode::SUCCESS;
        }
        Some(Some("--help" | "-h")) => {
            println!(
                "Usage: {NAME} [--placeholders | --version]\n       {NAME} open FILE\n\n\
                 Serves {} on the session bus, or opens the page of a web-only item.",
                service::NAME
            );
            return ExitCode::SUCCESS;
        }
        Some(Some("open")) if std::env::args_os().len() == 3 => {
            let file = std::env::args_os().nth(2).unwrap_or_default();
            return match futures_lite::future::block_on(open::open(Path::new(&file))) {
                Ok(()) => ExitCode::SUCCESS,
                Err(open::NotOpened) => {
                    eprintln!("{NAME}: cannot open this item");
                    ExitCode::FAILURE
                }
            };
        }
        Some(_) => {
            eprintln!("{NAME}: unknown argument");
            return ExitCode::from(2);
        }
    }
    match futures_lite::future::block_on(serve(placeholders)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(text) => {
            eprintln!("{NAME}: {text}");
            ExitCode::FAILURE
        }
    }
}
