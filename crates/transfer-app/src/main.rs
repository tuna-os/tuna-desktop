//! `tuna-transfer-app`: see the library.

use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use tuna_transfer_app::ui::View;

/// Release version stamped at build time: `TUNA_VERSION` (a `vX.Y.Z` tag),
/// else the crate version.
fn release_version() -> &'static str {
    match option_env!("TUNA_VERSION") {
        Some(tag) if !tag.is_empty() => tag.strip_prefix('v').unwrap_or(tag),
        _ => env!("CARGO_PKG_VERSION"),
    }
}

fn main() -> glib::ExitCode {
    // Before GTK: the packages check the version with no display.
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("tuna-transfer-app {}", release_version());
        return glib::ExitCode::SUCCESS;
    }
    let app = adw::Application::builder()
        .application_id("org.tunaos.TransferApp")
        .flags(gio::ApplicationFlags::HANDLES_OPEN)
        .build();
    let window = |app: &adw::Application| {
        let view = View::new();
        app.add_window(&view.window);
        view.window.present();
        view
    };
    app.connect_activate(move |app| {
        // A second start shows the window there is: it may be applying a list.
        match app.active_window() {
            Some(window) => window.present(),
            None => drop(window(app)),
        }
    });
    app.connect_open(move |app, files, _| {
        let view = window(app);
        if let Some(path) = files.first().and_then(|file| file.path()) {
            glib::spawn_future_local(async move { view.open(path).await });
        }
    });
    app.run()
}
