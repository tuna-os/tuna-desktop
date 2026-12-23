//! Printers in quick settings (P-ST-10 subset of #362): the printers
//! CUPS knows and their queues, in the tile and its menu. Everything
//! that manages a printer (add, remove, default, options, jobs, test
//! page) is GNOME Settings' printers panel, which this module opens.
//!
//! [`PrintersMenu`] renders the tile subtitle and one row per printer.
//! The IPP codec, HTTP transport and [`CupsClient`] are `tuna-ipp`.
//!
//! CUPS I/O runs on worker threads under `tuna-ipp`'s deadlines, so an
//! absent or stuck daemon cannot block the UI thread. A missing daemon
//! renders as GNOME's "No Print Service".

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use gtk::prelude::*;
use gtk4 as gtk;
use tuna_ipp::{CupsClient, CupsError, PrintJob, Printer, PrinterEntry, Snapshot};

use crate::services::Tile;

// ---------------------------------------------------------------------------
// Panel
// ---------------------------------------------------------------------------

/// Open GNOME Settings on its printers panel.
pub fn open_printers_settings() {
    let _ = std::process::Command::new("gnome-control-center")
        .arg("printers")
        .spawn();
}

// ---------------------------------------------------------------------------
// Quick-settings menu
// ---------------------------------------------------------------------------

/// The menu drains poll results every tick but re-reads CUPS only every
/// [`TILE_POLL_TICKS`] ticks, so rows and subtitle settle within a
/// second of a state change without polling the daemon every second.
/// It ticks only while its tile is on screen (quick settings open): a
/// hidden tile neither wakes the shell nor queries CUPS (#1542), and
/// showing it re-reads at once.
const TILE_TICK: Duration = Duration::from_secs(1);
const TILE_POLL_TICKS: u64 = 5;

/// The tile's subtitle for one poll result: the active queue depth when
/// jobs are running, else the printer (or its count), else the honest
/// absence. Failures show the error's short label ("No Print Service",
/// "Authentication Required", ...), matching the panel.
pub fn tile_subtitle(result: &Result<Snapshot, CupsError>) -> String {
    match result {
        Err(e) => e.title().to_string(),
        Ok(snapshot) => {
            let jobs: usize = snapshot
                .entries
                .iter()
                .map(|e| e.jobs.iter().filter(|j| j.state.is_active()).count())
                .sum();
            if jobs > 0 {
                if jobs == 1 {
                    "1 Job".to_string()
                } else {
                    format!("{jobs} Jobs")
                }
            } else {
                match snapshot.entries.as_slice() {
                    [] => "No Printers".to_string(),
                    [entry] => entry.printer.name.clone(),
                    entries => {
                        let count = entries.len();
                        format!("{count} Printers")
                    }
                }
            }
        }
    }
}

/// Compact row label for one printer: name, default mark, status and
/// active queue depth, e.g. "OfficeJet Pro (Default) — Ready — 1 Job".
pub fn row_label(printer: &Printer, jobs: &[PrintJob]) -> String {
    let mut label = printer.name.clone();
    if printer.is_default {
        label.push_str(" (Default)");
    }
    label.push_str(" — ");
    label.push_str(printer.state.label(printer.accepting_jobs));
    let active = jobs.iter().filter(|j| j.state.is_active()).count();
    if active > 0 {
        if active == 1 {
            label.push_str(" — 1 Job");
        } else {
            label.push_str(&format!(" — {active} Jobs"));
        }
    }
    label
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use tuna_ipp::{
        CupsErrorKind, IppAttr, IppValue, PrinterState, TAG_BOOLEAN, TAG_ENUM, TAG_INTEGER,
        TAG_NAME,
    };

    fn printer_attrs() -> Vec<IppAttr> {
        vec![
            IppAttr {
                name: "printer-name".into(),
                tag: TAG_NAME,
                values: vec![IppValue::Text("Office".into())],
            },
            IppAttr {
                name: "printer-state".into(),
                tag: TAG_ENUM,
                values: vec![IppValue::Enum(5)],
            },
            IppAttr {
                name: "printer-is-accepting-jobs".into(),
                tag: TAG_BOOLEAN,
                values: vec![IppValue::Boolean(false)],
            },
        ]
    }

    fn subtitle_job(state: i32) -> PrintJob {
        PrintJob::from_attrs(&[
            IppAttr {
                name: "job-id".into(),
                tag: TAG_INTEGER,
                values: vec![IppValue::Integer(42)],
            },
            IppAttr {
                name: "job-state".into(),
                tag: TAG_ENUM,
                values: vec![IppValue::Enum(state)],
            },
        ])
        .expect("job")
    }

    fn subtitle_error(kind: CupsErrorKind) -> Result<Snapshot, CupsError> {
        Err(CupsError {
            kind,
            message: String::new(),
        })
    }

    #[test]
    fn tile_subtitle_names_queue_printer_or_absence() {
        assert_eq!(
            tile_subtitle(&subtitle_error(CupsErrorKind::NoPrintService)),
            "No Print Service"
        );
        assert_eq!(
            tile_subtitle(&subtitle_error(CupsErrorKind::AuthRequired)),
            "Authentication Required"
        );
        assert_eq!(tile_subtitle(&Ok(Snapshot::default())), "No Printers");
        let office = Printer::from_attrs(&printer_attrs()).expect("printer");
        let one = Snapshot {
            entries: vec![PrinterEntry {
                printer: office.clone(),
                jobs: Vec::new(),
            }],
        };
        assert_eq!(tile_subtitle(&Ok(one)), "Office");
        let mut lab = office.clone();
        lab.name = "Lab".to_string();
        let two = Snapshot {
            entries: vec![
                PrinterEntry {
                    printer: office.clone(),
                    jobs: Vec::new(),
                },
                PrinterEntry {
                    printer: lab,
                    jobs: Vec::new(),
                },
            ],
        };
        assert_eq!(tile_subtitle(&Ok(two)), "2 Printers");
        let queued = Snapshot {
            entries: vec![PrinterEntry {
                printer: office,
                jobs: vec![subtitle_job(5)],
            }],
        };
        assert_eq!(tile_subtitle(&Ok(queued)), "1 Job");
        let done = Snapshot {
            entries: vec![PrinterEntry {
                printer: Printer::from_attrs(&printer_attrs()).expect("printer"),
                jobs: vec![subtitle_job(9)],
            }],
        };
        assert_eq!(tile_subtitle(&Ok(done)), "Office");
    }

    #[test]
    fn row_label_names_printer_status_and_jobs() {
        let office = Printer::from_attrs(&printer_attrs()).expect("printer");
        assert_eq!(row_label(&office, &[]), "Office — Stopped");
        let mut default = office.clone();
        default.is_default = true;
        default.state = PrinterState::Ready;
        default.accepting_jobs = true;
        assert_eq!(
            row_label(&default, &[subtitle_job(5)]),
            "Office (Default) — Ready — 1 Job"
        );
        assert_eq!(
            row_label(&default, &[subtitle_job(5), subtitle_job(3)]),
            "Office (Default) — Ready — 2 Jobs"
        );
        assert_eq!(
            row_label(&default, &[subtitle_job(9)]),
            "Office (Default) — Ready"
        );
    }
}
