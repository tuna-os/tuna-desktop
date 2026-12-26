//! The process's default GSettings backend, created where its events are
//! dispatched.
//!
//! The first GSettings in a process creates the backend, and the keyfile
//! backend watches its file from the creating thread's main context. Created
//! on a thread that runs no main loop, as the compositor's main thread is,
//! no reader ever sees a key another process changes (#3214).
//!
//! The keyfile backend also reloads there with no lock: a write made on
//! another thread can be replaced by a reload before it reaches the file
//! (#3337). Writes go through [`run`].

use std::sync::{mpsc, Once, OnceLock};

use gio::glib;

/// The context that dispatches the backend's events.
static CONTEXT: OnceLock<glib::MainContext> = OnceLock::new();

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
                    let _ = CONTEXT.set(context.clone());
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

/// Run `write` on the backend's thread, between its reloads, and wait for it.
/// Never call this from a thread the backend's thread waits for. Without
/// that thread, `write` runs here.
pub(crate) fn run(write: impl FnOnce() + Send + 'static) {
    start();
    let Some(context) = CONTEXT.get() else {
        return write();
    };
    let (done, written) = mpsc::channel();
    context.invoke(move || {
        write();
        let _ = done.send(());
    });
    // An error is a write that panicked: nothing left to wait for.
    let _ = written.recv();
}
