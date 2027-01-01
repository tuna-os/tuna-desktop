//! `tuna-transfer-app`: see the library.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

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
    // Where GTK can save state, the page comes back after a logout.
    let restore = Rc::new(Cell::new(None::<tuna_restorable::Restore>));
    let build = {
        let restore = restore.clone();
        move |app: &adw::Application| {
            let view = View::restorable(restore.get().as_ref());
            app.add_window(&view.window);
            view.window.present();
            view
        }
    };
    // A restored window that no launch has claimed yet: a file that the
    // same launch names is opened in it.
    let restored = Rc::new(RefCell::new(None::<View>));
    restore.set(tuna_restorable::enable(&app, {
        let (build, restored) = (build.clone(), restored.clone());
        move |app| {
            restored.replace(Some(build(app)));
        }
    }));
    app.connect_activate({
        let (build, restored) = (build.clone(), restored.clone());
        move |app| {
            restored.take();
            // A second start shows the window there is: it may be applying a list.
            match app.active_window() {
                Some(window) => window.present(),
                None => drop(build(app)),
            }
        }
    });
    app.connect_open(move |app, files, _| {
        let view = restored.take().unwrap_or_else(|| build(app));
        if let Some(path) = files.first().and_then(|file| file.path()) {
            view.open_instead(path);
        }
    });
    app.run()
}
