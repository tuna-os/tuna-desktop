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
            let connect = zbus::Connection::session();
            client::run(connect, presses, move |screen| view.show(screen)).await;
        });
    });
    app.run()
}
