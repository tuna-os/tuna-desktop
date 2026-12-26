//! The process's default GSettings backend, created where its events are
//! dispatched.
//!
//! The first GSettings in a process creates the backend, and the keyfile
//! backend watches its file from the creating thread's main context. Created
//! on a thread that runs no main loop, as the compositor's main thread is,
//! no reader ever sees a key another process changes (#3214).

use std::sync::{mpsc, Once};

use gio::glib;

/// Create the backend on a thread that runs its context for the rest of the
/// process; returns once it exists. Call before the first GSettings.
pub(crate) fn start() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        let (ready, created) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("tuna-settings-backend".into())
            .spawn(move || {
                let context = glib::MainContext::new();
                let _ = context.with_thread_default(|| {
                    let _backend = gio::SettingsBackend::default();
                    let _ = ready.send(());
                    glib::MainLoop::new(Some(&context), false).run();
                });
            });
        match spawned {
            // An error is a thread that is gone: nothing left to wait for.
            Ok(_) => drop(created.recv()),
            Err(error) => eprintln!("tuna-compositor: settings backend thread: {error}"),
        }
    });
}
