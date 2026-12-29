//! `tuna-identityd`: the session's identity service, started by D-Bus
//! activation of `org.tunaos.Identity1` (tuna-identityd.service).

use std::process::ExitCode;

const NAME: &str = "tuna-identityd";

/// Release version stamped at build time: `TUNA_VERSION` (a `vX.Y.Z` tag),
/// else the crate version.
fn release_version() -> &'static str {
    match option_env!("TUNA_VERSION") {
        Some(v) if !v.is_empty() => v.strip_prefix('v').unwrap_or(v),
        _ => env!("CARGO_PKG_VERSION"),
    }
}

fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        None => {}
        Some("--version") => {
            println!("{NAME} {}", release_version());
            return ExitCode::SUCCESS;
        }
        Some("--help" | "-h") => {
            println!(
                "Usage: {NAME} [--version]\n\nServes {} on the session bus.",
                tuna_identityd::BUS_NAME
            );
            return ExitCode::SUCCESS;
        }
        Some(other) => {
            eprintln!("{NAME}: unknown argument {other:?}");
            return ExitCode::from(2);
        }
    }
    let result = zbus::block_on(async {
        let connection = zbus::Connection::session().await?;
        // Fixed: nothing at run time widens who may ask for a signature or add an app key.
        let callers = tuna_identityd::Callers::installed();
        tuna_identityd::run(connection, callers).await
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{NAME}: {error}");
            ExitCode::FAILURE
        }
    }
}
