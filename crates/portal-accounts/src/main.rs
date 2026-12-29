//! `tuna-portal-accounts`: owns `org.tunaos.portal.Accounts` on the session
//! bus, started by D-Bus activation (tuna-portal-accounts.service).

use std::process::ExitCode;

use tuna_portal_accounts::host::HostBackend;
use tuna_portal_accounts::service::{until_bus_closes, Accounts};
use tuna_portal_accounts::{BUS_NAME, OBJECT_PATH};

const NAME: &str = "tuna-portal-accounts";

/// Release version stamped at build time: `TUNA_VERSION` (a `vX.Y.Z` tag),
/// else the crate version.
fn release_version() -> &'static str {
    match option_env!("TUNA_VERSION") {
        Some(v) if !v.is_empty() => v.strip_prefix('v').unwrap_or(v),
        _ => env!("CARGO_PKG_VERSION"),
    }
}

async fn serve() -> zbus::Result<()> {
    let conn = zbus::Connection::session().await?;
    // The backend calls from the connection that owns the name: identityd
    // admits AddAppKey only from it, and the shell takes consent questions
    // only from it.
    conn.object_server()
        .at(OBJECT_PATH, Accounts::new(HostBackend::on(conn.clone())))
        .await?;
    conn.request_name(BUS_NAME).await?;
    // The session bus going away is the normal end of a session, not a
    // failure: exit successfully, so Restart=on-failure stays quiet.
    until_bus_closes(&conn).await;
    Ok(())
}

fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        None => {}
        Some("--version") => {
            println!("{NAME} {}", release_version());
            return ExitCode::SUCCESS;
        }
        Some("--help" | "-h") => {
            println!("Usage: {NAME} [--version]\n\nServes {BUS_NAME} on the session bus.");
            return ExitCode::SUCCESS;
        }
        Some(other) => {
            eprintln!("{NAME}: unknown argument {other:?}");
            return ExitCode::from(2);
        }
    }
    match futures_lite::future::block_on(serve()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{NAME}: {error}");
            ExitCode::FAILURE
        }
    }
}
