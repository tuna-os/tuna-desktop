//! The Keyboard tile and its menu, over the state in [`crate::kbd_backlight`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gio::prelude::*;
use gtk::prelude::*;
use gtk4 as gtk;

use crate::kbd_backlight::*;
use crate::services::{self, Tile};

/// The Keyboard tile, its brightness menu and the daemon behind them.
pub struct KeyboardBacklight {
    tile: Tile,
    slider_row: gtk::Box,
    slider: gtk::Scale,
    levels_row: gtk::Box,
    level_buttons: Vec<(Level, gtk::Box, gtk::ToggleButton)>,
    /// The daemon's last report.
    state: Cell<KeyboardState>,
    /// `_savedBrightness`: what a click turns the backlight back on to.
    saved: Cell<i32>,
    /// `DiscreteItem.nLevels`.
    levels: Cell<i32>,
    /// Set while the shell updates the menu from daemon state, so its
    /// handlers do not write it back.
    syncing: Cell<bool>,
    conn: RefCell<Option<gio::DBusConnection>>,
    /// Bumped on every read, so a slower earlier one cannot win.
    generation: Cell<u64>,
}

impl KeyboardBacklight {
    /// The menu's slider and level rows go into `section`.
    pub fn new(tile: Tile, section: &gtk::Box) -> Rc<Self> {
        tile.present(false);
        let slider_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        slider_row.add_css_class("keyboard-brightness-item");
        let slider = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
        slider.set_hexpand(true);
        slider.update_property(&[gtk::accessible::Property::Label(SLIDER_NAME)]);
        slider_row.append(&slider);
        section.append(&slider_row);
        let levels_row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        levels_row.set_homogeneous(true);
        levels_row.add_css_class("keyboard-brightness-levels");
        let level_buttons: Vec<_> = LEVELS
            .into_iter()
            .map(|level| {
                let column = gtk::Box::new(gtk::Orientation::Vertical, 6);
                column.add_css_class("keyboard-brightness-level");
                column.set_hexpand(true);
                let button = gtk::ToggleButton::new();
                button.set_icon_name(level.icon());
                button.set_halign(gtk::Align::Center);
                button.add_css_class("qs-round");
                button.update_property(&[gtk::accessible::Property::Label(level.label())]);
                column.append(&button);
                column.append(&gtk::Label::new(Some(level.label())));
                levels_row.append(&column);
                (level, column, button)
            })
            .collect();
        section.append(&levels_row);
        let this = Rc::new(Self {
            tile,
            slider_row,
            slider,
            levels_row,
            level_buttons,
            state: Cell::new(KeyboardState::default()),
            saved: Cell::new(100),
            levels: Cell::new(1),
            syncing: Cell::new(false),
            conn: RefCell::default(),
            generation: Cell::new(0),
        });
        this.sync_levels(0);
        {
            let weak = Rc::downgrade(&this);
            this.tile.on_user_toggle(move |_| {
                let Some(this) = weak.upgrade() else { return };
                let checked = this.state.get().checked();
                // The tile shows the daemon's state, not the click.
                this.tile.show_state(checked, None);
                this.write(click_brightness(checked, this.saved.get()));
            });
        }
        {
            let weak = Rc::downgrade(&this);
            this.slider.connect_value_changed(move |slider| {
                let Some(this) = weak.upgrade() else { return };
                if !this.syncing.get() && this.slider_row.is_visible() {
                    this.write(slider_brightness(slider.value()));
                }
            });
        }
        for (level, _, button) in &this.level_buttons {
            let (weak, level) = (Rc::downgrade(&this), *level);
            button.connect_toggled(move |_| {
                let Some(this) = weak.upgrade() else { return };
                if this.syncing.get() {
                    return;
                }
                let value = brightness_for_level(level, this.levels.get());
                this.syncing.set(true);
                this.sync_levels(value);
                this.syncing.set(false);
                if this.levels_row.is_visible() {
                    this.write(value);
                }
            });
        }
        this
    }

    /// Follow gsd-power on the session bus. Without a session bus the
    /// tile stays hidden.
    pub fn attach(self: &Rc<Self>) {
        let this = self.clone();
        gio::bus_get(
            gio::BusType::Session,
            None::<&gio::Cancellable>,
            move |conn| match conn {
                Ok(conn) => this.watch(&conn),
                Err(e) => eprintln!("tuna-shell-gtk: no session bus, Keyboard hidden: {e}"),
            },
        );
    }

    fn watch(self: &Rc<Self>, conn: &gio::DBusConnection) {
        *self.conn.borrow_mut() = Some(conn.clone());
        let this = self.clone();
        let sub = conn.subscribe_to_signal(
            Some(BUS_NAME),
            Some(PROPS),
            Some("PropertiesChanged"),
            Some(OBJECT_PATH),
            Some(IFACE),
            gio::DBusSignalFlags::NONE,
            move |_| this.refresh(),
        );
        // The subscription lives as long as the shell.
        std::mem::forget(sub);
        let this = self.clone();
        services::watch_name(conn, BUS_NAME, move |owned| {
            if owned {
                this.refresh();
            } else {
                this.generation.set(this.generation.get() + 1);
                this.show(KeyboardState::default());
            }
        });
    }

    /// Re-read every property; a failed read hides the tile.
    fn refresh(self: &Rc<Self>) {
        let Some(conn) = self.conn.borrow().clone() else {
            return;
        };
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        let this = self.clone();
        conn.call(
            Some(BUS_NAME),
            OBJECT_PATH,
            PROPS,
            "GetAll",
            Some(&(IFACE,).to_variant()),
            glib::VariantTy::new("(a{sv})").ok(),
            gio::DBusCallFlags::NO_AUTO_START,
            CALL_TIMEOUT_MS,
            None::<&gio::Cancellable>,
            move |reply| {
                if this.generation.get() != generation {
                    return;
                }
                let state = reply
                    .ok()
                    .map(|v| {
                        KeyboardState::from_props(&glib::VariantDict::new(Some(&v.child_value(0))))
                    })
                    .unwrap_or_default();
                this.show(state);
            },
        );
    }

    /// `_sync`: the tile, and the slider or level buttons, from the
    /// daemon's state.
    fn show(&self, state: KeyboardState) {
        self.state.set(state);
        let visible = state.visible();
        self.tile.present(visible);
        if !visible {
            return;
        }
        let brightness = state.brightness.unwrap_or(0);
        self.saved.set(saved_brightness(self.saved.get(), state));
        self.tile.show_state(state.checked(), None);
        let slider = state.uses_slider();
        self.syncing.set(true);
        self.slider_row.set_visible(slider);
        self.levels_row.set_visible(!slider);
        self.slider.set_value(f64::from(brightness));
        if !slider {
            self.levels.set(state.levels());
        }
        self.sync_levels(brightness);
        self.syncing.set(false);
    }

    /// `_syncLevels` and `_syncChecked` for a brightness.
    fn sync_levels(&self, brightness: i32) {
        let levels = self.levels.get();
        let checked = level_for_brightness(brightness, levels);
        for (level, column, button) in &self.level_buttons {
            column.set_visible(level.visible(levels));
            button.set_active(Some(*level) == checked);
        }
    }

    /// Write `Brightness`; a refused write re-reads the daemon.
    fn write(self: &Rc<Self>, brightness: i32) {
        let Some(conn) = self.conn.borrow().clone() else {
            return;
        };
        let this = self.clone();
        conn.call(
            Some(BUS_NAME),
            OBJECT_PATH,
            PROPS,
            "Set",
            Some(&(IFACE, "Brightness", brightness.to_variant()).to_variant()),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            CALL_TIMEOUT_MS,
            None::<&gio::Cancellable>,
            move |reply| {
                if reply.is_err() {
                    this.refresh();
                }
            },
        );
    }
}
