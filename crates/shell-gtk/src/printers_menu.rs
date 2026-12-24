//! The quick-settings printers menu, over the CUPS client `tuna-ipp` and
//! [`crate::printers`]'s labels.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc;

use gtk::prelude::*;
use gtk4 as gtk;

use tuna_ipp::PrinterEntry;

use crate::printers::*;
use crate::services::Tile;

/// The quick-settings printers menu: one compact row per printer plus
/// the tile's live subtitle, refreshed from CUPS on worker threads. A
/// row opens GNOME Settings on Printers.
pub struct PrintersMenu {
    list: gtk::Box,
    placeholder: gtk::Label,
    tile: RefCell<Option<Tile>>,
    on_open: RefCell<Option<Rc<dyn Fn()>>>,
    client: CupsClient,
    sender: mpsc::Sender<Result<Snapshot, CupsError>>,
    receiver: mpsc::Receiver<Result<Snapshot, CupsError>>,
    inflight: Cell<bool>,
    ticks: Cell<u64>,
    /// The [`TILE_TICK`] timer, while the tile is mapped.
    timer: RefCell<Option<glib::SourceId>>,
    rendered: RefCell<Option<Result<Snapshot, CupsError>>>,
}

impl PrintersMenu {
    /// Fill `list` (the menu's runtime box) with compact printer rows.
    pub fn new(list: gtk::Box) -> Rc<Self> {
        let placeholder = gtk::Label::new(Some("Loading…"));
        placeholder.set_halign(gtk::Align::Start);
        list.append(&placeholder);
        let (sender, receiver) = mpsc::channel();
        let menu = Rc::new(Self {
            list,
            placeholder,
            tile: RefCell::new(None),
            on_open: RefCell::new(None),
            client: CupsClient::system(),
            sender,
            receiver,
            inflight: Cell::new(false),
            ticks: Cell::new(0),
            timer: RefCell::new(None),
            rendered: RefCell::new(None),
        });
        menu.tick();
        menu
    }

    /// The tile whose subtitle tracks the print service. The menu polls
    /// while the tile is mapped, from the moment it is.
    pub fn set_tile(self: &Rc<Self>, tile: Tile) {
        let weak = Rc::downgrade(self);
        tile.button.connect_map(move |_| {
            if let Some(menu) = weak.upgrade() {
                menu.start_ticking();
            }
        });
        let weak = Rc::downgrade(self);
        tile.button.connect_unmap(move |_| {
            if let Some(menu) = weak.upgrade() {
                menu.stop_ticking();
            }
        });
        let mapped = tile.button.is_mapped();
        *self.tile.borrow_mut() = Some(tile);
        if mapped {
            self.start_ticking();
        }
    }

    /// Drain and re-read now, then every [`TILE_TICK`] until stopped.
    fn start_ticking(self: &Rc<Self>) {
        if self.timer.borrow().is_some() {
            return;
        }
        // The next tick polls: what was read while hidden is stale.
        self.ticks.set(0);
        self.tick();
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local(TILE_TICK, move || match weak.upgrade() {
            Some(menu) => {
                menu.tick();
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
        *self.timer.borrow_mut() = Some(id);
    }

    fn stop_ticking(&self) {
        if let Some(id) = self.timer.borrow_mut().take() {
            id.remove();
        }
    }

    /// Run when Settings is asked for (the shell closes quick
    /// settings, as menu activation does).
    pub fn set_on_open(&self, on_open: impl Fn() + 'static) {
        *self.on_open.borrow_mut() = Some(Rc::new(on_open));
    }

    /// Re-read CUPS now (the menu calls this when it opens); the
    /// periodic tick keeps rows and subtitle fresh in between.
    pub fn refresh(&self) {
        self.poll();
    }

    /// Open GNOME Settings on Printers. The toggle that asked for it
    /// resets to off.
    pub fn open_settings(&self) {
        if let Some(tile) = self.tile.borrow().as_ref() {
            // Momentary toggle: resetting to off emits no handler call
            // that reopens, since the handler only acts when turning on.
            tile.button.set_active(false);
        }
        let on_open = self.on_open.borrow().clone();
        if let Some(on_open) = on_open {
            on_open();
        }
        open_printers_settings();
    }

    fn tick(self: &Rc<Self>) {
        while let Ok(result) = self.receiver.try_recv() {
            self.inflight.set(false);
            self.apply(result);
        }
        let ticks = self.ticks.get() + 1;
        self.ticks.set(ticks);
        if ticks % TILE_POLL_TICKS == 1 {
            self.poll();
        }
    }

    fn poll(&self) {
        if self.inflight.get() {
            return;
        }
        self.inflight.set(true);
        let client = self.client.clone();
        let sender = self.sender.clone();
        if std::thread::Builder::new()
            .name("tuna-printers-menu".to_string())
            .spawn(move || {
                let _ = sender.send(client.snapshot());
            })
            .is_err()
        {
            self.inflight.set(false);
        }
    }

    fn apply(self: &Rc<Self>, result: Result<Snapshot, CupsError>) {
        // AT-SPI actions and keyboard focus belong to the current buttons.
        // A periodic identical snapshot must not detach those buttons while
        // an accessibility activation is queued on the main loop.
        if self.rendered.borrow().as_ref() == Some(&result) {
            return;
        }
        let subtitle = tile_subtitle(&result);
        if let Some(tile) = self.tile.borrow().as_ref() {
            tile.subtitle.set_text(&subtitle);
            tile.subtitle.set_visible(true);
        }
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        match &result {
            Ok(snapshot) if !snapshot.entries.is_empty() => {
                for entry in &snapshot.entries {
                    self.append_row(entry);
                }
            }
            _ => {
                // Tile and menu agree on the honest absence.
                self.placeholder.set_text(&subtitle);
                self.list.append(&self.placeholder);
            }
        }
        self.rendered.replace(Some(result));
    }

    fn append_row(self: &Rc<Self>, entry: &PrinterEntry) {
        let label = row_label(&entry.printer, &entry.jobs);
        let button = gtk::Button::with_label(&label);
        button.add_css_class("qs-menu-item");
        button.update_property(&[gtk::accessible::Property::Label(&label)]);
        let weak = Rc::downgrade(self);
        button.connect_clicked(move |_| {
            if let Some(menu) = weak.upgrade() {
                menu.open_settings();
            }
        });
        self.list.append(&button);
    }
}
