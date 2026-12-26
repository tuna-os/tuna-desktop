//! The Airplane Mode tile and panel icon, over the state in [`crate::rfkill`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gio::prelude::*;
use gtk::prelude::*;
use gtk4 as gtk;

use crate::rfkill::*;
use crate::services::{self, Tile};

/// The Airplane Mode tile and panel indicator, following gsd-rfkill.
pub struct Airplane {
    tile: Tile,
    indicator: gtk::Image,
    /// The daemon's last report, with a click's write cached at once as
    /// gjs's proxy setter does.
    state: Cell<RfkillState>,
    conn: RefCell<Option<gio::DBusConnection>>,
    /// Bumped on every read, so a slower earlier one cannot win.
    generation: Cell<u64>,
}

impl Airplane {
    /// Both widgets start hidden until the daemon says otherwise.
    pub fn new(tile: Tile, indicator: gtk::Image) -> Rc<Self> {
        tile.present(false);
        indicator.set_visible(false);
        let this = Rc::new(Self {
            tile,
            indicator,
            state: Cell::new(RfkillState::default()),
            conn: RefCell::default(),
            generation: Cell::new(0),
        });
        let weak = Rc::downgrade(&this);
        this.tile.on_user_toggle(move |_| {
            if let Some(this) = weak.upgrade() {
                this.clicked();
            }
        });
        this
    }

    /// Follow gsd-rfkill on the session bus. Without a session bus the
    /// tile stays hidden.
    pub fn attach(self: &Rc<Self>) {
        let this = self.clone();
        gio::bus_get(
            gio::BusType::Session,
            None::<&gio::Cancellable>,
            move |conn| match conn {
                Ok(conn) => this.watch(&conn),
                Err(e) => eprintln!("tuna-shell-gtk: no session bus, Airplane Mode hidden: {e}"),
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
                this.show(RfkillState::default());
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
                        RfkillState::from_props(&glib::VariantDict::new(Some(&v.child_value(0))))
                    })
                    .unwrap_or_default();
                this.show(state);
            },
        );
    }

    fn show(&self, state: RfkillState) {
        self.state.set(state);
        self.tile.present(state.toggle_visible());
        self.tile.show_state(state.toggle_checked(), None);
        self.indicator.set_visible(state.indicator_visible());
    }

    /// `RfkillToggle`'s click: write the flipped `AirplaneMode`. The
    /// tile keeps the daemon's last word until its `PropertiesChanged`
    /// confirms; a refused write re-reads the daemon.
    fn clicked(self: &Rc<Self>) {
        let mut state = self.state.get();
        let shown = state.toggle_checked();
        let next = state.after_click();
        state.airplane_mode = next;
        self.state.set(state);
        self.tile.show_state(shown, None);
        let Some(conn) = self.conn.borrow().clone() else {
            return;
        };
        let this = self.clone();
        conn.call(
            Some(BUS_NAME),
            OBJECT_PATH,
            PROPS,
            "Set",
            Some(&(IFACE, "AirplaneMode", next.to_variant()).to_variant()),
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
