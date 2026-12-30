//! Tuna Settings, from rune-adwaita, with the Rune that the shell uses.

/// `--version`: the release, as the desktop's other programs say it.
fn version() -> &'static str {
    match option_env!("TUNA_VERSION") {
        Some(v) if !v.is_empty() => v.strip_prefix('v').unwrap_or(v),
        _ => env!("CARGO_PKG_VERSION"),
    }
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("tuna-settings {}", version());
        return;
    }
    tuna_settings::main();
}
