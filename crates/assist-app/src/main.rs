//! `tuna-assist-app`: see the library.

use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use tuna_assist_app::{client, ui::View};

fn main() -> glib::ExitCode {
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
        glib::spawn_future_local(async move {
            let served = async {
                let connection = zbus::Connection::session().await?;
                let drawn = view.clone();
                client::run(connection, presses, move |screen| drawn.show(screen)).await
            };
            if let Err(error) = served.await {
                eprintln!("tuna-assist-app: {error}");
                view.show(&tuna_assist_app::model::Screen::Over(
                    tuna_assist_app::model::UNAVAILABLE,
                ));
            }
        });
    });
    app.run()
}
