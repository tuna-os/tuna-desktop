//! The Caffeine toggle, its timer menu and its panel icon, over the state in
//! [`crate::caffeine`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gio::prelude::*;
use gtk::prelude::*;
use gtk4 as gtk;

use crate::caffeine::*;
use crate::services::Tile;

/// Shows an OSD notice: icon name, label.
type OsdHook = Rc<dyn Fn(&str, &str)>;

thread_local! {
    /// Shows the OSD for `show-notifications` (icon, label); set once the
    /// shell's OSD exists ([`set_osd`]).
    static OSD: RefCell<Option<OsdHook>> = const { RefCell::new(None) };
}

/// Give Caffeine the shell's OSD for its enabled/disabled notices.
pub fn set_osd(show: OsdHook) {
    OSD.with(|osd| *osd.borrow_mut() = Some(show));
}

/// The toggle, its timer menu and the panel icon, bound to the settings.
pub struct Caffeine {
    core: RefCell<Core<DbusInhibitor>>,
    settings: gio::Settings,
    tile: Tile,
    panel_icon: gtk::Image,
    menu: gtk::Box,
    rows: RefCell<Vec<(u32, gtk::Image)>>,
    ticker: RefCell<Option<glib::SourceId>>,
    /// Set once the migration and restore ran; `user-enabled` writes
    /// before then (the migration's own) do not toggle.
    ready: Cell<bool>,
}

impl Caffeine {
    /// Wire `tile` (a menu toggle), the menu's item section and the panel
    /// icon. Without the `org.tuna.shell.caffeine` schema the toggle hides.
    pub fn new(tile: Tile, panel_icon: gtk::Image, menu: gtk::Box) -> Option<Rc<Self>> {
        panel_icon.set_visible(false);
        panel_icon.update_property(&[gtk::accessible::Property::Label("Caffeine is on")]);
        let source = gio::SettingsSchemaSource::default()?;
        if source.lookup(SCHEMA, true).is_none() {
            tile.present(false);
            return None;
        }
        let settings = gio::Settings::new(SCHEMA);
        let duration = u32::try_from(settings.int("countdown-timer")).unwrap_or(0);
        let this = Rc::new(Self {
            core: RefCell::new(Core::new(DbusInhibitor::new(), duration)),
            settings: settings.clone(),
            tile,
            panel_icon,
            menu,
            rows: RefCell::new(Vec::new()),
            ticker: RefCell::new(None),
            ready: Cell::new(false),
        });
        {
            let weak = Rc::downgrade(&this);
            this.tile.on_user_toggle(move |active| {
                if let Some(this) = weak.upgrade() {
                    let changed = this.core.borrow_mut().set_on(active);
                    this.changed(changed);
                }
            });
        }
        {
            let weak = Rc::downgrade(&this);
            settings.connect_changed(None, move |settings, key| {
                let Some(this) = weak.upgrade() else {
                    return;
                };
                match key {
                    "countdown-timer" => {
                        let seconds = u32::try_from(settings.int(key)).unwrap_or(0);
                        if seconds != this.core.borrow().duration() {
                            this.core.borrow_mut().set_duration(seconds);
                            this.run_ticker();
                        }
                        this.sync();
                    }
                    "duration-timer-list" => this.rebuild_menu(),
                    // Another writer (gsettings, a test) turns it on or off.
                    "user-enabled" if this.ready.get() => {
                        let on = settings.boolean(key);
                        let changed = this.core.borrow_mut().set_on(on);
                        if changed {
                            this.changed(true);
                        }
                    }
                    "user-enabled" => {}
                    _ => this.sync(),
                }
            });
        }
        this.rebuild_menu();
        let weak = Rc::downgrade(&this);
        migrate(&settings, move || {
            if let Some(this) = weak.upgrade() {
                this.ready.set(true);
                let duration = u32::try_from(this.settings.int("countdown-timer")).unwrap_or(0);
                let restored = {
                    let mut core = this.core.borrow_mut();
                    core.set_duration(duration);
                    core.restore(
                        this.settings.boolean("user-enabled"),
                        this.settings.boolean("restore-state"),
                    )
                };
                if restored {
                    this.after_change(false);
                } else {
                    // A session that ended with Caffeine on but without
                    // `restore-state` starts with it off.
                    let _ = this.settings.set_boolean("user-enabled", false);
                    this.rebuild_menu();
                }
            }
        });
        Some(this)
    }

    /// After a state change: persist it, run the countdown and notify.
    fn changed(self: &Rc<Self>, changed: bool) {
        if changed {
            self.after_change(true);
        } else {
            self.sync();
        }
    }

    fn after_change(self: &Rc<Self>, notify: bool) {
        let on = self.core.borrow().is_on();
        if self.settings.boolean("user-enabled") != on {
            let _ = self.settings.set_boolean("user-enabled", on);
        }
        self.run_ticker();
        if notify && self.settings.boolean("show-notifications") {
            OSD.with(|osd| {
                if let Some(show) = osd.borrow().as_ref() {
                    let (icon, label) = if on {
                        (ICON_ON, "Caffeine enabled")
                    } else {
                        (ICON_OFF, "Caffeine disabled")
                    };
                    show(icon, label);
                }
            });
        }
        self.sync();
    }

    /// A one-second ticker while a countdown runs.
    fn run_ticker(self: &Rc<Self>) {
        let running = self.core.borrow().remaining().is_some();
        let mut ticker = self.ticker.borrow_mut();
        match (running, ticker.is_some()) {
            (true, false) => {
                let weak = Rc::downgrade(self);
                *ticker = Some(glib::timeout_add_seconds_local(1, move || {
                    let Some(this) = weak.upgrade() else {
                        return glib::ControlFlow::Break;
                    };
                    let expired = this.core.borrow_mut().tick();
                    if expired {
                        this.ticker.borrow_mut().take();
                        this.after_change(true);
                        return glib::ControlFlow::Break;
                    }
                    this.sync();
                    glib::ControlFlow::Continue
                }));
            }
            (false, true) => {
                if let Some(id) = ticker.take() {
                    id.remove();
                }
            }
            _ => {}
        }
    }

    fn rebuild_menu(self: &Rc<Self>) {
        while let Some(child) = self.menu.first_child() {
            self.menu.remove(&child);
        }
        let list: Vec<i32> = self.settings.get("duration-timer-list");
        let mut rows = Vec::new();
        for seconds in presets(&list) {
            let label = duration_label(seconds);
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            row.append(&gtk::Label::new(Some(&label)));
            let ornament = gtk::Image::from_icon_name("ornament-check-symbolic");
            ornament.set_visible(false);
            row.append(&ornament);
            let button = gtk::Button::builder().child(&row).build();
            button.add_css_class("qs-menu-item");
            button.update_property(&[gtk::accessible::Property::Label(&label)]);
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    let was_on = this.core.borrow().is_on();
                    this.core.borrow_mut().choose(seconds);
                    let _ = this
                        .settings
                        .set_int("countdown-timer", i32::try_from(seconds).unwrap_or(0));
                    if was_on {
                        this.run_ticker_restart();
                    } else {
                        this.after_change(true);
                    }
                }
            });
            self.menu.append(&button);
            rows.push((seconds, ornament));
        }
        *self.rows.borrow_mut() = rows;
        self.sync();
    }

    /// The countdown restarted while on: restart the ticker so the first
    /// second is a whole one.
    fn run_ticker_restart(self: &Rc<Self>) {
        if let Some(id) = self.ticker.borrow_mut().take() {
            id.remove();
        }
        self.run_ticker();
        self.sync();
    }

    /// Reflect the state on the toggle, the menu and the panel icon.
    fn sync(&self) {
        let core = self.core.borrow();
        let on = core.is_on();
        let subtitle = core.subtitle(self.settings.boolean("show-timer"));
        self.tile.show_state(on, subtitle.as_deref());
        self.tile.present(self.settings.boolean("show-toggle"));
        let icon = if on { ICON_ON } else { ICON_OFF };
        self.tile.icon.set_icon_name(Some(icon));
        self.panel_icon.set_icon_name(Some(icon));
        let show = ShowIndicator::parse(&self.settings.string("show-indicator"));
        self.panel_icon.set_visible(show.visible(on));
        for (seconds, ornament) in self.rows.borrow().iter() {
            ornament.set_visible(*seconds == core.duration());
        }
    }
}
