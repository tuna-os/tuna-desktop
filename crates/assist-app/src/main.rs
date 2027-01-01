//! `tuna-assist-app`: see the library.

use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use tuna_assist_app::{client, ui::View};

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
        println!("tuna-assist-app {}", release_version());
        return glib::ExitCode::SUCCESS;
    }
    // Not unique: a second window would be a second bus connection, and only
    // the one that invited may answer.
    let app = adw::Application::builder()
        .application_id("org.tunaos.AssistApp")
        .flags(gtk4::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(|app| {
        let (press, presses) = async_channel::unbounded();
        let view = View::new(press);
        app.add_window(&view.window);
        view.window.present();
        let input = view.input();
        glib::spawn_future_local(async move {
            let connect = zbus::Connection::session();
            let drawn = view.clone();
            client::run(
                connect,
                presses,
                input,
                move |screen| view.show(screen),
                move |picture| drawn.paint(picture),
            )
            .await;
        });
    });
    app.run()
}
