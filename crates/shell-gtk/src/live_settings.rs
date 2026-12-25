//! Applying settings and keeping them applied.

use gtk4::gio;
use gtk4::gio::prelude::*;
use std::rc::Rc;

/// Runs `apply` now and on every change of `key` (any key when `None`) in
/// `watched`; the caller keeps the objects alive.
///
/// GSettings only promises `changed` for a key read while a handler is
/// connected, so the handlers go on before the first `apply` reads.
pub fn watch_and_apply<'a>(
    watched: impl IntoIterator<Item = &'a gio::Settings>,
    key: Option<&str>,
    apply: Rc<dyn Fn()>,
) {
    for settings in watched {
        let apply = apply.clone();
        settings.connect_changed(key, move |_, _| apply());
    }
    apply();
}

#[cfg(test)]
mod tests {
    use super::*;
    use gtk4::glib;
    use std::cell::RefCell;

    const KEY: &str = "current-workspace-only";

    fn app_switcher() -> gio::Settings {
        let dir = tempfile::tempdir().unwrap();
        let xml = include_str!("../../../tests/settings/gnome51-shell-switchers.gschema.xml");
        std::fs::write(dir.path().join("switchers.gschema.xml"), xml).unwrap();
        let status = std::process::Command::new("glib-compile-schemas")
            .arg(dir.path())
            .status()
            .unwrap();
        assert!(status.success());
        let source = gio::SettingsSchemaSource::from_directory(dir.path(), None, false).unwrap();
        let schema = source
            .lookup("org.gnome.shell.app-switcher", false)
            .unwrap();
        gio::Settings::new_full(&schema, Some(&gio::memory_settings_backend_new()), None)
    }

    /// Keeps the default main context owned by another thread, as the GTK
    /// tests running beside this one do.
    fn with_busy_default_context(test: impl FnOnce()) {
        let (held, is_held) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            let context = glib::MainContext::default();
            let _owner = loop {
                match context.acquire() {
                    Ok(owner) => break owner,
                    Err(_) => std::thread::yield_now(),
                }
            };
            held.send(()).unwrap();
            let _ = released.recv();
        });
        is_held.recv().unwrap();
        test();
        drop(release);
        holder.join().unwrap();
    }

    #[test]
    fn keys_are_watched_before_they_are_first_read_and_stay_applied() {
        // GSettings sends `changed` through the context that was the thread's
        // default at construction; with our own, it arrives inside the write.
        with_busy_default_context(|| {
            glib::MainContext::new()
                .with_thread_default(watched_then_read)
                .unwrap();
        });
    }

    fn watched_then_read() {
        for key in [Some(KEY), None] {
            let settings = app_switcher();
            let seen = Rc::new(RefCell::new(Vec::new()));
            let apply: Rc<dyn Fn()> = {
                let (settings, seen) = (settings.clone(), seen.clone());
                Rc::new(move || {
                    let changed =
                        glib::subclass::SignalId::lookup("changed", gio::Settings::static_type())
                            .unwrap();
                    let watched = glib::signal::signal_has_handler_pending(
                        &settings,
                        changed,
                        key.map(glib::Quark::from_str),
                        false,
                    );
                    seen.borrow_mut().push((watched, settings.boolean(KEY)));
                })
            };
            watch_and_apply([&settings], key, apply);
            settings.set_boolean(KEY, true).unwrap();
            assert_eq!(*seen.borrow(), [(true, false), (true, true)], "{key:?}");
        }
    }
}
