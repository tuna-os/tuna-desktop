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
//! (#3337). The reload that the process's own previous write causes is
//! enough; no other process is needed. Writes go through [`run`].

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

/// What the tests of the writes share: a child of this test binary on the
/// keyfile backend, and another process's write to reload it under them.
#[cfg(test)]
pub(crate) mod testing {
    use std::cell::Cell;
    use std::process::Command;
    use std::time::Duration;

    use gio::prelude::*;

    const CHILD: &str = "TUNA_TEST_KEYFILE_WRITE";

    /// Whether this is the child, which runs the body of the test `name`.
    /// The parent runs that child and fails with it. The backend is one per
    /// process and chosen by the environment. `schemas` is compiled beside
    /// the shipped `org.tuna.shell` schemas.
    pub(crate) fn in_keyfile_child(name: &str, schemas: &str) -> bool {
        if std::env::var_os(CHILD).is_some() {
            return true;
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("org.tuna.shell.gschema.xml"),
            include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"),
        )
        .unwrap();
        std::fs::write(dir.path().join("proof.gschema.xml"), schemas).unwrap();
        assert!(Command::new("glib-compile-schemas")
            .arg(dir.path())
            .status()
            .unwrap()
            .success());
        let child = Command::new(std::env::current_exe().unwrap())
            .args([name, "--exact", "--nocapture"])
            .env(CHILD, "1")
            .env("GSETTINGS_BACKEND", "keyfile")
            .env("GSETTINGS_SCHEMA_DIR", dir.path())
            .env("XDG_CONFIG_HOME", dir.path().join("config"))
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&child.stdout);
        assert!(
            child.status.success() && stdout.contains("1 passed"),
            "{stdout}{}",
            String::from_utf8_lossy(&child.stderr)
        );
        false
    }

    /// What another process does and reads: the file, not this one's memory.
    pub(crate) fn gsettings(args: &[&str]) -> String {
        let out = Command::new("gsettings").args(args).output().unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    /// Force a reload in the middle of the first write of `key`, when the
    /// thread that calls this is the one that writes it: a watcher on that
    /// thread's context runs between the backend's change and its write out.
    pub(crate) fn reload_mid_write(schema: &str, key: &'static str) {
        let settings = gio::Settings::new(schema);
        let seen = Cell::new(false);
        settings.connect_changed(Some(key), move |_, _| {
            if !seen.replace(true) {
                gsettings(&["set", "org.tuna.shell.wm", "mosaic-tour-offer", "skip"]);
                // Time for the settings backend's thread to reload.
                std::thread::sleep(Duration::from_millis(500));
            }
        });
        let _ = settings.value(key);
        std::mem::forget(settings);
    }
}
