//! The update indicator's panel icon and tile, and the schedule that fills
//! them ([`crate::updates`] says what is counted and when).

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;
use gtk4 as gtk;
use gtk4::glib;
use gtk4::prelude::*;

use crate::updates::*;

/// The indicator: the top-bar icon, the Quick Settings tile and the
/// schedule that fills them.
pub struct Updates {
    icon: gtk::Image,
    tile: crate::services::Tile,
    settings: gio::Settings,
    summary: Cell<Summary>,
    checking: Cell<bool>,
    timer: RefCell<Option<glib::SourceId>>,
    _monitors: RefCell<Vec<gio::FileMonitor>>,
}

impl Updates {
    /// Wire the icon and tile; `None` without the schema. `close` closes
    /// Quick Settings when the tile opens the store.
    pub fn start(
        icon: gtk::Image,
        tile: crate::services::Tile,
        close: Rc<dyn Fn()>,
    ) -> Option<Rc<Self>> {
        let settings = crate::settings(SCHEMA)?;
        let me = Rc::new(Self {
            icon,
            tile,
            settings,
            summary: Cell::new(Summary::default()),
            checking: Cell::new(false),
            timer: RefCell::new(None),
            _monitors: RefCell::new(Vec::new()),
        });
        me.show();
        me.tile.on_user_toggle(move |_| {
            close();
            open_store();
        });
        {
            let weak = Rc::downgrade(&me);
            me.settings.connect_changed(None, move |_, key| {
                if let Some(me) = weak.upgrade() {
                    // A change of switch or sources checks at once.
                    me.schedule(if key == "check-interval" {
                        me.interval()
                    } else {
                        Duration::ZERO
                    });
                }
            });
        }
        let monitors = changed_files()
            .into_iter()
            .filter_map(|path| {
                let monitor = gio::File::for_path(path)
                    .monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
                    .ok()?;
                let weak = Rc::downgrade(&me);
                monitor.connect_changed(move |_, _, _, _| {
                    if let Some(me) = weak.upgrade() {
                        me.schedule(AFTER_CHANGE);
                    }
                });
                Some(monitor)
            })
            .collect();
        *me._monitors.borrow_mut() = monitors;
        me.schedule(FIRST_CHECK);
        Some(me)
    }

    fn enabled(&self) -> bool {
        self.settings.boolean("enabled")
    }

    fn interval(&self) -> Duration {
        Duration::from_secs(u64::from(self.settings.uint("check-interval").max(1)) * 60)
    }

    /// Check after `delay`, replacing any check already planned.
    fn schedule(self: &Rc<Self>, delay: Duration) {
        if let Some(id) = self.timer.borrow_mut().take() {
            id.remove();
        }
        if !self.enabled() {
            self.summary.set(Summary::default());
            self.show();
            return;
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(delay, move || {
            if let Some(me) = weak.upgrade() {
                me.timer.borrow_mut().take();
                me.check();
            }
        });
        *self.timer.borrow_mut() = Some(id);
    }

    fn check(self: &Rc<Self>) {
        if self.checking.replace(true) {
            return;
        }
        let names: Vec<String> = self
            .settings
            .strv("sources")
            .iter()
            .map(|s| s.to_string())
            .collect();
        let sources = chosen(&names, Path::new("/run/ostree-booted"));
        // Asking a remote costs data: skip on a metered network.
        let metered = gio::NetworkMonitor::default().is_network_metered();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let summary = if metered {
                None
            } else {
                gio::spawn_blocking(move || {
                    sources
                        .into_iter()
                        .map(Source::check)
                        .fold(Summary::default(), Summary::merge)
                })
                .await
                .ok()
            };
            let Some(me) = weak.upgrade() else { return };
            me.checking.set(false);
            if let Some(summary) = summary {
                eprintln!("tuna-shell-gtk: updates: {summary:?}");
                me.summary.set(summary);
                me.show();
            }
            let interval = me.interval();
            me.schedule(interval);
        });
    }

    fn show(&self) {
        let summary = self.summary.get();
        let text = summary.describe();
        self.icon.set_visible(summary.any());
        self.tile.present(summary.any());
        self.tile.show_state(false, text.as_deref());
        let label = match &text {
            Some(text) => format!("Updates available: {text}"),
            None => "No updates".to_owned(),
        };
        self.icon
            .update_property(&[gtk::accessible::Property::Label(&label)]);
    }
}

/// The store, as the app menu's App Details opens it.
fn open_store() {
    let Some(store) = crate::store::store_app() else {
        eprintln!("tuna-shell-gtk: updates: no store installed");
        return;
    };
    let context = tuna_shell_host::apps::application_launch_context();
    if let Err(e) = store.launch(&[], Some(&context)) {
        eprintln!("tuna-shell-gtk: updates: opening the store: {e}");
    }
}
