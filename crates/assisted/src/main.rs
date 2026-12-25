//! `tuna-assisted`: the session's attended remote help service, which owns
//! `org.tunaos.Assist1` (ADR 0023, step 3b-ii). The packages install it, and
//! only D-Bus activation starts it.

use std::process::ExitCode;

const NAME: &str = "tuna-assisted";

/// Release version stamped at build time: `TUNA_VERSION` (a `vX.Y.Z` tag),
/// else the crate version.
fn release_version() -> &'static str {
    match option_env!("TUNA_VERSION") {
        Some(v) if !v.is_empty() => v.strip_prefix('v').unwrap_or(v),
        _ => env!("CARGO_PKG_VERSION"),
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        None => {}
        Some("--version") => {
            println!("{NAME} {}", release_version());
            return ExitCode::SUCCESS;
        }
        Some("--help" | "-h") => {
            println!(
                "Usage: {NAME} [--version]\n\nServes {} on the session bus.",
                tuna_assisted::BUS_NAME
            );
            return ExitCode::SUCCESS;
        }
        Some(other) => {
            eprintln!("{NAME}: unknown argument {other:?}");
            return ExitCode::from(2);
        }
    }
    let result = match zbus::Connection::session().await {
        Ok(connection) => tuna_assisted::serve(connection).await,
        Err(error) => Err(error.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{NAME}: {error}");
            ExitCode::FAILURE
        }
    }
}
