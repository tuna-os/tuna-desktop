//! The compositor's first GSettings must not tie the process's settings
//! backend to a thread that runs no main loop (#3214). The backend is one
//! per process, so this is a test binary of its own, with one test.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use gio::glib;
use gio::prelude::*;
use tuna_compositor::dock_startup::DockStartup;

const SCHEMA: &str = "org.tuna.shell.wm";

#[test]
fn a_change_from_another_process_is_seen_after_the_startup_read() {
    let dir = tempfile::tempdir().unwrap();
    let schemas = dir.path().join("schemas");
    std::fs::create_dir(&schemas).unwrap();
    let shipped = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../share/glib-2.0/schemas");
    std::fs::copy(
        shipped.join("org.tuna.shell.gschema.xml"),
        schemas.join("org.tuna.shell.gschema.xml"),
    )
    .unwrap();
    assert!(Command::new("glib-compile-schemas")
        .arg(&schemas)
        .status()
        .unwrap()
        .success());
    // The only test of this binary: no other thread reads the environment.
    std::env::set_var("GSETTINGS_BACKEND", "keyfile");
    std::env::set_var("GSETTINGS_SCHEMA_DIR", &schemas);
    std::env::set_var("XDG_CONFIG_HOME", dir.path().join("config"));

    let set = |value: &str| {
        assert!(Command::new("gsettings")
            .args(["set", SCHEMA, "layout-mode", value])
            .status()
            .unwrap()
            .success());
    };
    set("windowed");

    // As at `--startup-overview`: the main thread, which never runs a GLib
    // main loop, opens settings before any worker does.
    DockStartup::read();

    // As `wm_preferences` watches: on a context of its own.
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let settings = gio::Settings::new(SCHEMA);
            settings.connect_changed(None, |_, _| {});
            assert_eq!(settings.string("layout-mode"), "windowed");
            set("scrolling");
            let end = Instant::now() + Duration::from_secs(10);
            while settings.string("layout-mode") != "scrolling" && Instant::now() < end {
                context.iteration(false);
                std::thread::sleep(Duration::from_millis(20));
            }
            assert_eq!(settings.string("layout-mode"), "scrolling");
        })
        .unwrap();
}
