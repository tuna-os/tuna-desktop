//! `tuna-extension-broker`: the process that owns the extensions
//! (#1902). The shell connects to it; a shell restart leaves every
//! extension running. See `tuna_extension::service` and
//! docs/extensions.md.

use tuna_extension::{link, service};

fn main() {
    let Some(path) = link::socket_path() else {
        eprintln!("tuna-extension-broker: no XDG_RUNTIME_DIR; nowhere to listen");
        std::process::exit(1);
    };
    match link::bind(&path) {
        Ok(Some(listener)) => {
            let config = service::Config::system();
            eprintln!(
                "tuna-extension-broker: serving {}; session lock {}",
                path.display(),
                config
                    .session_lock
                    .as_deref()
                    .map_or("none".into(), |l| l.display().to_string())
            );
            service::serve(listener, config)
        }
        // Another broker is serving this session.
        Ok(None) => {}
        Err(e) => {
            eprintln!("tuna-extension-broker: {}: {e}", path.display());
            std::process::exit(1);
        }
    }
    let _ = std::fs::remove_file(&path);
}
