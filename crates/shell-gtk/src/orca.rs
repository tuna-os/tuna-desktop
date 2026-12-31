//! Publish the GNOME preference; the compositor that serves the
//! KeyboardMonitor (hardware, or nested with `--screen-reader`) owns Orca.
use gio::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

const KEY: &str = "screen-reader-enabled";
/// Between tries to tell a compositor that did not take the value.
const RETRY: Duration = Duration::from_secs(1);

fn applications() -> Option<gio::Settings> {
    crate::settings("org.gnome.desktop.a11y.applications").filter(|settings| {
        settings
            .settings_schema()
            .is_some_and(|schema| schema.has_key("screen-reader-enabled"))
    })
}

/// `gsd-media-keys`' `screenreader` binding (Super+Alt+S): flip
/// `screen-reader-enabled` (`do_toggle_accessibility_key`, gsd 51.0).
pub fn toggle() {
    let Some(settings) = applications() else {
        return;
    };
    let enabled = settings.boolean("screen-reader-enabled");
    if let Err(error) = settings.set_boolean("screen-reader-enabled", !enabled) {
        eprintln!("tuna-shell-gtk: screen reader toggle: {error}");
    }
}

pub fn start(shell: Rc<RefCell<crate::Shell>>) {
    let Some(settings) = applications() else {
        return;
    };
    let send = move |enabled: bool| {
        if enabled {
            if let Some(interface) = crate::settings("org.gnome.desktop.interface") {
                if let Err(error) = interface.set_boolean("toolkit-accessibility", true) {
                    eprintln!("tuna-shell-gtk: toolkit accessibility unavailable: {error}");
                }
            }
        }
        match shell.borrow_mut().control.as_mut() {
            Some(control) => control
                .set_screen_reader(enabled)
                .map(drop)
                .map_err(|error| error.to_string()),
            // No compositor connection was ever made: nothing to retry on.
            None => Ok(()),
        }
    };
    follow(settings, send, |again| {
        glib::timeout_add_local_once(RETRY, again);
    });
}

/// Sends the key's value now and on every change, until a send succeeds.
fn follow(
    settings: gio::Settings,
    send: impl Fn(bool) -> Result<(), String> + 'static,
    later: impl Fn(Box<dyn FnOnce()>) + 'static,
) {
    let publisher = Rc::new(Publisher {
        settings: settings.clone(),
        send: Box::new(send),
        later: Box::new(later),
        waiting: Cell::new(false),
    });
    // Connect before the first read: GSettings only promises `changed` for
    // keys read while a handler is connected. The handler keeps both alive.
    let changed = publisher.clone();
    settings.connect_changed(Some(KEY), move |_, _| changed.clone().publish());
    publisher.publish();
}

/// Runs a task after a delay.
type Later = Box<dyn Fn(Box<dyn FnOnce()>)>;

struct Publisher {
    settings: gio::Settings,
    send: Box<dyn Fn(bool) -> Result<(), String>>,
    later: Later,
    /// A retry is already scheduled; it reads the value when it runs.
    waiting: Cell<bool>,
}

impl Publisher {
    fn publish(self: Rc<Self>) {
        let enabled = self.settings.boolean(KEY);
        let Err(error) = (self.send)(enabled) else {
            return;
        };
        if self.waiting.replace(true) {
            return;
        }
        eprintln!("tuna-shell-gtk: screen reader {enabled} not sent, will retry: {error}");
        let publisher = self.clone();
        (self.later)(Box::new(move || {
            publisher.waiting.set(false);
            publisher.publish();
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    type Retries = Rc<RefCell<VecDeque<Box<dyn FnOnce()>>>>;

    /// Runs `test` with the key in a private in-memory backend, on a main
    /// context of its own so `changed` is emitted inside the write.
    fn with_key(test: impl FnOnce(gio::Settings)) {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let backend = gio::functions::memory_settings_backend_new();
                let settings =
                    gio::Settings::with_backend("org.gnome.desktop.a11y.applications", &backend);
                test(settings);
            })
            .expect("a fresh main context");
    }

    #[test]
    fn a_change_during_the_first_publish_is_not_missed() {
        with_key(|settings| {
            settings.set_boolean(KEY, true).unwrap();
            let sent = Rc::new(RefCell::new(Vec::new()));
            let (log, writer) = (sent.clone(), settings.clone());
            follow(
                settings,
                move |enabled| {
                    log.borrow_mut().push(enabled);
                    if enabled {
                        writer.set_boolean(KEY, false).unwrap();
                    }
                    Ok(())
                },
                |_| panic!("nothing failed"),
            );
            assert_eq!(*sent.borrow(), [true, false]);
        });
    }

    #[test]
    fn a_failed_send_is_retried_with_the_current_value() {
        with_key(|settings| {
            settings.set_boolean(KEY, true).unwrap();
            let sent = Rc::new(RefCell::new(Vec::new()));
            let down = Rc::new(Cell::new(true));
            let retries = Retries::default();
            let (log, link, queue) = (sent.clone(), down.clone(), retries.clone());
            follow(
                settings.clone(),
                move |enabled| {
                    if link.get() {
                        return Err("compositor gone".into());
                    }
                    log.borrow_mut().push(enabled);
                    Ok(())
                },
                move |again| queue.borrow_mut().push_back(again),
            );
            settings.set_boolean(KEY, false).unwrap();
            // One retry waits, however many sends failed.
            assert_eq!(retries.borrow().len(), 1);
            let again = retries.borrow_mut().pop_front().unwrap();
            again();
            assert_eq!(retries.borrow().len(), 1, "still down: wait again");
            down.set(false);
            let again = retries.borrow_mut().pop_front().unwrap();
            again();
            assert_eq!(*sent.borrow(), [false]);
            assert!(retries.borrow().is_empty());
        });
    }
}
