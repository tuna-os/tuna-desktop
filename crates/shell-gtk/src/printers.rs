//! Printers panel (P-ST-10 subset of #362): the printers CUPS knows,
//! with status, ink levels, jobs and the actions GNOME 51 offers.
//!
//! GNOME 51's printers panel (`panels/printers/` at control-center
//! 51.0, commit `6ae712c0454f2586f00821c3486150c1e8feb3e7`) reads
//! printers and jobs over IPP through libcups and performs privileged
//! writes (add, remove, default, enable, options) through the
//! `org.opensuse.CupsPkHelper.Mechanism` system service. The IPP/1.1
//! codec, bounded HTTP/1.1 transport and queue model live in
//! `tuna-ipp` ([`CupsClient`]); this module renders the GTK panel and
//! quick-settings menu:
//!
//! - [`PrintersPanel`] renders the panel: one entry per printer with
//!   Model, Location, Status and Ink Level rows, the error banner and
//!   Restart action for stopped printers, the Active Jobs list with
//!   per-job Cancel and Clear All, and Test Page, Clean Print Heads,
//!   Use Printer by Default and Remove Printer actions. Strings follow
//!   the panel's own Blueprint sources (see
//!   `tests/settings/gnome51-control-center-items.json`).
//! - [`PrintersMenu`] drives the quick-settings tile and compact menu.
//!
//! CUPS I/O runs on worker threads admitted through [`WorkerGate`],
//! while [`CupsClient`] enforces connect/read/write/exchange deadlines
//! so an absent or stuck daemon cannot block the UI thread. A missing
//! daemon renders as GNOME's "No Print Service". Privileged writes are
//! attempted as direct IPP and, when cupsd answers 401 or 403, surface
//! as "Authentication Required": a cups-pk-helper mechanism call is the
//! follow-up, not invented here.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use gtk::prelude::*;
use gtk4 as gtk;
use tuna_ipp::{
    CupsClient, CupsError, CupsErrorKind, PrintJob, Printer, PrinterEntry, PrinterState, Snapshot,
};

use crate::services::Tile;

// ---------------------------------------------------------------------------
// Panel
// ---------------------------------------------------------------------------

/// Open GNOME Settings on its printers panel, as the shell's other
/// "... Settings" rows open theirs. Full add-printer discovery lives
/// there until this panel grows it.
pub fn open_printers_settings() {
    let _ = std::process::Command::new("gnome-control-center")
        .arg("printers")
        .spawn();
}

/// One privileged-or-slow action, run on a worker thread.
#[derive(Debug, Clone)]
enum Action {
    TestPage { uri: String },
    Clean { uri: String },
    SetDefault { name: String },
    SetEnabled { name: String, enabled: bool },
    Remove { name: String },
    CancelJob { uri: String, id: i32 },
    ClearJobs { uri: String },
}

/// What a worker thread reports back.
enum PanelUpdate {
    Snapshot {
        generation: u64,
        result: Result<Snapshot, CupsError>,
    },
    Action {
        result: Result<Option<String>, CupsError>,
    },
}

fn perform(client: &CupsClient, action: &Action) -> Result<Option<String>, CupsError> {
    match action {
        Action::TestPage { uri } => client
            .print_test_page(uri)
            .map(|id| Some(format!("Test page submitted as job {id}"))),
        Action::Clean { uri } => client
            .maintenance(uri, "Clean", "Clean print heads")
            .map(|id| Some(format!("Cleaning started as job {id}"))),
        Action::SetDefault { name } => client.set_default(name).map(|()| None),
        Action::SetEnabled { name, enabled } => client.set_enabled(name, *enabled).map(|()| None),
        Action::Remove { name } => client.remove_printer(name).map(|()| None),
        Action::CancelJob { uri, id } => client.cancel_job(uri, *id).map(|()| None),
        Action::ClearJobs { uri } => client.clear_my_jobs(uri).map(|n| {
            if n == 0 {
                None
            } else if n == 1 {
                Some("Cleared 1 job".to_string())
            } else {
                Some(format!("Cleared {n} jobs"))
            }
        }),
    }
}

/// How often the pump checks for worker results while any CUPS
/// query is in flight.
const PUMP_INTERVAL: Duration = Duration::from_millis(50);

/// Maximum concurrent CUPS worker threads admitted per panel. Refresh
/// and action workers share this budget: one refresh plus one action
/// can overlap, and no more.
pub const MAX_PANEL_WORKERS: usize = 2;

/// Bounded admission for panel CUPS workers. GTK-free, so unit tests
/// can prove the bound without a display; the panel owns one and
/// admits every `refresh`/`run` through it. At most
/// [`MAX_PANEL_WORKERS`] workers run at once: an excess refresh
/// coalesces into a single pending refresh (run when a worker reports
/// back), while an excess action is refused and counted.
#[derive(Debug, Default)]
pub struct WorkerGate {
    inflight: usize,
    pending_refresh: bool,
    refused_actions: u64,
}

impl WorkerGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Admit a refresh worker. `true` means spawn; `false` means the
    /// refresh coalesced into the pending one.
    pub fn admit_refresh(&mut self) -> bool {
        if self.inflight < MAX_PANEL_WORKERS {
            self.inflight += 1;
            true
        } else {
            self.pending_refresh = true;
            false
        }
    }

    /// Admit an action worker. `true` means spawn; `false` means the
    /// action was refused and counted.
    pub fn admit_action(&mut self) -> bool {
        if self.inflight < MAX_PANEL_WORKERS {
            self.inflight += 1;
            true
        } else {
            self.refused_actions += 1;
            false
        }
    }

    /// Release one worker. `true` means a coalesced refresh is due:
    /// the caller must launch exactly one refresh.
    pub fn release(&mut self) -> bool {
        self.inflight = self.inflight.saturating_sub(1);
        if self.inflight < MAX_PANEL_WORKERS && self.pending_refresh {
            self.pending_refresh = false;
            true
        } else {
            false
        }
    }

    /// Withdraw an admission whose thread never started.
    pub fn cancel(&mut self) {
        self.inflight = self.inflight.saturating_sub(1);
    }

    /// Workers currently admitted.
    pub fn inflight(&self) -> usize {
        self.inflight
    }

    /// Whether a coalesced refresh waits for a free slot.
    // Test probe; production learns this from `release`.
    #[allow(dead_code)]
    pub fn has_pending(&self) -> bool {
        self.pending_refresh
    }

    /// Excess actions refused since the gate was created.
    // Test probe; production surfaces each refusal in the status line.
    #[allow(dead_code)]
    pub fn refused_actions(&self) -> u64 {
        self.refused_actions
    }
}

/// The printers panel: a header, a status line and one entry per
/// printer. CUPS I/O runs on worker threads, which report back over an
/// `mpsc` channel; a transient main-loop pump (alive only while a
/// query is in flight) applies the results, so the UI never blocks on
/// the daemon.
pub struct PrintersPanel {
    root: gtk::Box,
    list: gtk::Box,
    status: gtk::Label,
    placeholder: gtk::Label,
    client: CupsClient,
    generation: Cell<u64>,
    sender: mpsc::Sender<PanelUpdate>,
    receiver: mpsc::Receiver<PanelUpdate>,
    gate: RefCell<WorkerGate>,
    pumping: Cell<bool>,
}

impl PrintersPanel {
    pub fn new() -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 12);
        root.set_margin_top(12);
        root.set_margin_bottom(12);
        root.set_margin_start(12);
        root.set_margin_end(12);

        let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let title = gtk::Label::new(Some("Printers"));
        title.set_halign(gtk::Align::Start);
        title.set_hexpand(true);
        let refresh = gtk::Button::with_label("Refresh");
        let add = gtk::Button::with_label("Add Printer…");
        add.connect_clicked(|_| open_printers_settings());
        header.append(&title);
        header.append(&refresh);
        header.append(&add);

        let status = gtk::Label::new(None);
        status.set_halign(gtk::Align::Start);
        status.set_wrap(true);
        status.set_visible(false);

        let list = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let placeholder = gtk::Label::new(Some("Loading…"));
        placeholder.set_halign(gtk::Align::Start);

        root.append(&header);
        root.append(&status);
        root.append(&placeholder);
        root.append(&list);

        let (sender, receiver) = mpsc::channel();
        let panel = Rc::new(Self {
            root,
            list,
            status,
            placeholder,
            client: CupsClient::system(),
            generation: Cell::new(0),
            sender,
            receiver,
            gate: RefCell::new(WorkerGate::new()),
            pumping: Cell::new(false),
        });
        {
            let weak = Rc::downgrade(&panel);
            refresh.connect_clicked(move |_| {
                if let Some(panel) = weak.upgrade() {
                    panel.refresh();
                }
            });
        }
        panel.refresh();
        panel
    }

    /// The panel's root widget, for the shell to place.
    pub fn widget(&self) -> gtk::Box {
        self.root.clone()
    }

    /// Re-read printers and jobs on a worker thread. Past the cap
    /// the refresh coalesces into the pending one instead of spawning.
    pub fn refresh(self: &Rc<Self>) {
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        if !self.gate.borrow_mut().admit_refresh() {
            return; // At cap: the pending refresh covers this one.
        }
        let client = self.client.clone();
        let sender = self.sender.clone();
        if std::thread::Builder::new()
            .name("tuna-printers".to_string())
            .spawn(move || {
                let result = client.snapshot();
                let _ = sender.send(PanelUpdate::Snapshot { generation, result });
            })
            .is_err()
        {
            self.gate.borrow_mut().cancel();
            self.show_status("Could not start a print query thread");
            return;
        }
        self.ensure_pump();
    }

    /// Run `action` on a worker thread, then refresh. Past the cap the
    /// action is refused (and counted) rather than queued.
    fn run(self: &Rc<Self>, action: Action) {
        if !self.gate.borrow_mut().admit_action() {
            self.show_status("Printer busy; try again shortly");
            return;
        }
        let client = self.client.clone();
        let sender = self.sender.clone();
        if std::thread::Builder::new()
            .name("tuna-printers".to_string())
            .spawn(move || {
                let result = perform(&client, &action);
                let _ = sender.send(PanelUpdate::Action { result });
            })
            .is_err()
        {
            self.gate.borrow_mut().cancel();
            self.show_status("Could not start a print action thread");
            return;
        }
        self.ensure_pump();
    }

    /// Drain worker results on the main loop until every in-flight
    /// query has reported. Only one pump runs at a time.
    fn ensure_pump(self: &Rc<Self>) {
        if self.pumping.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(PUMP_INTERVAL, move || {
            let Some(panel) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            while let Ok(update) = panel.receiver.try_recv() {
                panel.apply(update);
            }
            if panel.gate.borrow().inflight() == 0 {
                panel.pumping.set(false);
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }

    fn show_status(&self, text: &str) {
        self.status.set_text(text);
        self.status.set_visible(true);
    }

    fn apply(self: &Rc<Self>, update: PanelUpdate) {
        let pending = self.gate.borrow_mut().release();
        match update {
            PanelUpdate::Snapshot { generation, result } => {
                if generation != self.generation.get() {
                    // A newer refresh already superseded this one.
                    if pending {
                        self.refresh();
                    }
                    return;
                }
                match result {
                    Ok(snapshot) => {
                        self.status.set_visible(false);
                        self.render(snapshot);
                    }
                    Err(e) => {
                        self.render(Snapshot::default());
                        if e.kind == CupsErrorKind::NoPrintService {
                            self.placeholder.set_text("No Print Service");
                        } else {
                            self.placeholder.set_text("No Printers");
                        }
                        self.show_status(&e.to_string());
                    }
                }
                if pending {
                    self.refresh();
                }
            }
            PanelUpdate::Action { result } => match result {
                Ok(notice) => {
                    if let Some(text) = notice {
                        self.show_status(&text);
                    }
                    // The post-action refresh subsumes any coalesced one.
                    self.refresh();
                }
                Err(e) => {
                    self.show_status(&e.to_string());
                    if pending {
                        self.refresh();
                    }
                }
            },
        }
    }

    fn clear(list: &gtk::Box) {
        while let Some(child) = list.first_child() {
            list.remove(&child);
        }
    }

    fn detail_row(parent: &gtk::Box, label: &str, value: &str) {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let name = gtk::Label::new(Some(label));
        name.set_halign(gtk::Align::Start);
        name.set_size_request(110, -1);
        let text = gtk::Label::new(Some(value));
        text.set_halign(gtk::Align::Start);
        text.set_hexpand(true);
        text.set_wrap(true);
        row.append(&name);
        row.append(&text);
        parent.append(&row);
    }

    fn action_button(
        panel: &Rc<Self>,
        parent: &gtk::Box,
        label: &str,
        action: Action,
    ) -> gtk::Button {
        let button = gtk::Button::with_label(label);
        let weak = Rc::downgrade(panel);
        button.connect_clicked(move |_| {
            if let Some(panel) = weak.upgrade() {
                panel.run(action.clone());
            }
        });
        parent.append(&button);
        button
    }

    fn render(self: &Rc<Self>, snapshot: Snapshot) {
        Self::clear(&self.list);
        self.placeholder.set_visible(snapshot.entries.is_empty());
        if snapshot.entries.is_empty() {
            self.placeholder.set_text("No Printers");
        }
        for entry in snapshot.entries {
            self.render_entry(&entry);
        }
    }

    fn render_entry(self: &Rc<Self>, entry: &PrinterEntry) {
        let printer = &entry.printer;
        let title = if printer.is_default {
            format!("{} (Default)", printer.name)
        } else {
            printer.name.clone()
        };
        let expander = gtk::Expander::builder().label(&title).build();
        // The queue UI shows jobs and actions without an extra click.
        expander.set_expanded(true);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 6);
        body.set_margin_start(12);

        if !printer.make_and_model.is_empty() {
            Self::detail_row(&body, "Model", &printer.make_and_model);
        }
        if !printer.location.is_empty() {
            Self::detail_row(&body, "Location", &printer.location);
        }
        if !printer.device_uri.is_empty() {
            Self::detail_row(&body, "Address", &printer.device_uri);
        }
        let (state, banner) = printer.status();
        Self::detail_row(&body, "Status", &state);
        if let Some(ink) = printer.ink_summary() {
            Self::detail_row(&body, "Ink Level", &ink);
        }
        if let Some(text) = banner {
            let warning = gtk::Label::new(Some(&format!(
                "{text}\nPlease restart when the problem is resolved"
            )));
            warning.set_halign(gtk::Align::Start);
            warning.set_wrap(true);
            body.append(&warning);
        }
        if printer.state == PrinterState::Stopped {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            Self::action_button(
                self,
                &row,
                "Restart",
                Action::SetEnabled {
                    name: printer.name.clone(),
                    enabled: true,
                },
            );
            body.append(&row);
        }

        body.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let jobs_title = gtk::Label::new(Some("Active Jobs"));
        jobs_title.set_halign(gtk::Align::Start);
        body.append(&jobs_title);
        let active: Vec<&PrintJob> = entry.jobs.iter().filter(|j| j.state.is_active()).collect();
        if active.is_empty() {
            let none = gtk::Label::new(Some("No Active Printer Jobs"));
            none.set_halign(gtk::Align::Start);
            body.append(&none);
        }
        for job in active {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let mut text = format!("{} — {} — {}", job.name, job.user, job.state.label());
            if job.auth_required() {
                text.push_str(" — Authentication required");
            } else if !job.message.is_empty() {
                text.push_str(&format!(" — {}", job.message));
            }
            let label = gtk::Label::new(Some(&text));
            label.set_halign(gtk::Align::Start);
            label.set_hexpand(true);
            label.set_wrap(true);
            row.append(&label);
            Self::action_button(
                self,
                &row,
                "Cancel",
                Action::CancelJob {
                    uri: printer.uri.clone(),
                    id: job.id,
                },
            );
            body.append(&row);
        }

        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        actions.set_margin_top(6);
        Self::action_button(
            self,
            &actions,
            "Test Page",
            Action::TestPage {
                uri: printer.uri.clone(),
            },
        );
        if printer.commands.iter().any(|c| c == "Clean") {
            Self::action_button(
                self,
                &actions,
                "Clean Print Heads",
                Action::Clean {
                    uri: printer.uri.clone(),
                },
            );
        }
        let default = Self::action_button(
            self,
            &actions,
            "Use Printer by Default",
            Action::SetDefault {
                name: printer.name.clone(),
            },
        );
        default.set_sensitive(!printer.is_default);
        Self::action_button(
            self,
            &actions,
            "Clear All",
            Action::ClearJobs {
                uri: printer.uri.clone(),
            },
        );
        Self::action_button(
            self,
            &actions,
            "Remove Printer",
            Action::Remove {
                name: printer.name.clone(),
            },
        );
        body.append(&actions);

        expander.set_child(Some(&body));
        self.list.append(&expander);
    }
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
/// row opens the queue window with the full panel; the menu itself
/// stays short enough to fit the screen.
pub struct PrintersMenu {
    list: gtk::Box,
    placeholder: gtk::Label,
    tile: RefCell<Option<Tile>>,
    on_open: RefCell<Option<Rc<dyn Fn()>>>,
    panel: Rc<PrintersPanel>,
    window: RefCell<Option<gtk::Window>>,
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
            panel: PrintersPanel::new(),
            window: RefCell::new(None),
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

    /// Run after the queue window opens (the shell closes quick
    /// settings, as menu activation does).
    pub fn set_on_open(&self, on_open: impl Fn() + 'static) {
        *self.on_open.borrow_mut() = Some(Rc::new(on_open));
    }

    /// Re-read CUPS now (the menu calls this when it opens); the
    /// periodic tick keeps rows and subtitle fresh in between. The
    /// shared panel refreshes too, so an open window never goes stale.
    pub fn refresh(self: &Rc<Self>) {
        self.poll();
        self.panel.refresh();
    }

    /// Show the queue window with the full panel, creating it on first
    /// use. The toggle that opened it resets to off.
    pub fn open_window(&self) {
        if let Some(tile) = self.tile.borrow().as_ref() {
            // Momentary toggle: resetting to off emits no handler call
            // that reopens, since the handler only acts when turning on.
            tile.button.set_active(false);
        }
        {
            let mut slot = self.window.borrow_mut();
            if slot.is_none() {
                let window = gtk::Window::new();
                window.set_title(Some("Printers"));
                window.set_default_size(560, 700);
                let header = gtk::HeaderBar::new();
                header.set_title_widget(Some(&gtk::Label::new(Some("Printers"))));
                window.set_titlebar(Some(&header));
                let scrolled = gtk::ScrolledWindow::new();
                scrolled.set_child(Some(&self.panel.widget()));
                scrolled.set_max_content_height(660);
                scrolled.set_propagate_natural_height(true);
                scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
                window.set_child(Some(&scrolled));
                window.connect_close_request(|window| {
                    window.set_visible(false);
                    glib::Propagation::Stop
                });
                *slot = Some(window);
            }
            if let Some(window) = slot.as_ref() {
                window.present();
            }
        }
        let on_open = self.on_open.borrow().clone();
        if let Some(on_open) = on_open {
            on_open();
        }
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
                menu.open_window();
            }
        });
        self.list.append(&button);
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::time::Instant;

    use tuna_ipp::{
        encode_request, Endpoint, IppAttr, IppValue, OutAttr, OP_PRINT_JOB, STATUS_OK, TAG_BOOLEAN,
        TAG_CHARSET, TAG_ENUM, TAG_INTEGER, TAG_KEYWORD, TAG_LANGUAGE, TAG_NAME, TAG_OPERATION,
        TAG_PRINTER, TAG_TEXT,
    };

    use super::*;

    fn op_group() -> Vec<OutAttr<'static>> {
        vec![
            OutAttr::text("attributes-charset", TAG_CHARSET, "utf-8"),
            OutAttr::text("attributes-natural-language", TAG_LANGUAGE, "en"),
        ]
    }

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
                name: "printer-state-reasons".into(),
                tag: TAG_KEYWORD,
                values: vec![IppValue::Text("media-empty-error".into())],
            },
            IppAttr {
                name: "printer-is-accepting-jobs".into(),
                tag: TAG_BOOLEAN,
                values: vec![IppValue::Boolean(false)],
            },
            IppAttr {
                name: "printer-make-and-model".into(),
                tag: TAG_TEXT,
                values: vec![IppValue::Text("Acme 3000".into())],
            },
            IppAttr {
                name: "marker-names".into(),
                tag: TAG_NAME,
                values: vec![IppValue::Text("Black,Cyan".into())],
            },
            IppAttr {
                name: "marker-levels".into(),
                tag: TAG_INTEGER,
                values: vec![IppValue::Integer(80), IppValue::Integer(-1)],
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

    // -- Fake CUPS server ---------------------------------------------------

    fn http_ok(body: &[u8]) -> Vec<u8> {
        let mut out = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/ipp\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        out.extend_from_slice(body);
        out
    }

    fn ok_printers_body(id: u32) -> Vec<u8> {
        encode_request(
            STATUS_OK,
            id,
            &[
                (TAG_OPERATION, op_group()),
                (
                    TAG_PRINTER,
                    vec![
                        OutAttr::text("printer-name", TAG_NAME, "Office"),
                        OutAttr::int("printer-state", TAG_ENUM, 3),
                        OutAttr::texts("printer-state-reasons", TAG_KEYWORD, &["none"]),
                    ],
                ),
                (
                    TAG_PRINTER,
                    vec![
                        OutAttr::text("printer-name", TAG_NAME, "Lab"),
                        OutAttr::int("printer-state", TAG_ENUM, 4),
                    ],
                ),
            ],
        )
    }

    /// The Content-Length of a recorded HTTP request head.
    fn request_length(head: &[u8]) -> usize {
        String::from_utf8_lossy(head)
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-length"))
            .and_then(|(_, value)| value.trim().parse().ok())
            .unwrap_or(0)
    }

    #[test]
    fn worker_gate_bounds_rapid_refresh_to_cap() {
        // N rapid refresh invocations admit at most MAX_PANEL_WORKERS;
        // the rest coalesce into one pending refresh.
        let mut gate = WorkerGate::new();
        let mut admitted = 0usize;
        let mut peak = 0usize;
        for _ in 0..32 {
            if gate.admit_refresh() {
                admitted += 1;
            }
            peak = peak.max(gate.inflight());
        }
        assert_eq!(admitted, MAX_PANEL_WORKERS);
        assert_eq!(gate.inflight(), MAX_PANEL_WORKERS);
        assert!(peak <= MAX_PANEL_WORKERS);
        assert!(gate.has_pending());
        // Draining one worker surfaces the coalesced refresh exactly
        // once; further releases report nothing pending.
        assert!(gate.release());
        assert!(!gate.has_pending());
        assert!(!gate.release());
        assert_eq!(gate.inflight(), 0);
    }

    #[test]
    fn worker_gate_refuses_excess_actions_and_counts() {
        let mut gate = WorkerGate::new();
        assert!(gate.admit_refresh());
        assert!(gate.admit_action());
        assert!(!gate.admit_action());
        assert!(!gate.admit_action());
        assert_eq!(gate.inflight(), MAX_PANEL_WORKERS);
        assert_eq!(gate.refused_actions(), 2);
        // A freed slot admits again without counting a refusal.
        gate.release();
        assert!(gate.admit_action());
        assert_eq!(gate.refused_actions(), 2);
        // Withdrawing an admission that never spawned frees its slot.
        gate.cancel();
        assert_eq!(gate.inflight(), MAX_PANEL_WORKERS - 1);
    }

    /// Join `handle` by `deadline`: polls `is_finished` so a stuck
    /// fake server fails the test instead of hanging CI forever.
    fn join_with_deadline(handle: std::thread::JoinHandle<()>, deadline: Instant, what: &str) {
        while !handle.is_finished() {
            if Instant::now() >= deadline {
                panic!("{what} did not finish by its deadline (CI hang prevented)");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        handle.join().expect("server ends");
    }

    /// Serve `plans` in connection order: each `(reply, chunk, delay)`
    /// is written in `chunk`-byte pieces with `delay` between pieces.
    /// A healthy reply uses one chunk and zero delay; a dribble uses
    /// 1-byte chunks with a delay under the per-call limit. Write
    /// errors (the client gave up by its deadline) end that reply and
    /// the server moves to the next connection. Each `accept` waits at
    /// most `accept_timeout`: a peer that never connects ends the
    /// server instead of hanging CI, and tests join with a deadline.
    fn start_dribble(
        plans: Vec<(Vec<u8>, usize, Duration)>,
        accept_timeout: Duration,
    ) -> (Endpoint, std::thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind dribble");
        let port = listener.local_addr().expect("port").port();
        listener.set_nonblocking(true).expect("nonblocking dribble");
        let handle = std::thread::spawn(move || {
            for (reply, chunk_size, delay) in plans {
                let mut accepted = None;
                let wait_start = Instant::now();
                while accepted.is_none() {
                    match listener.accept() {
                        Ok((conn, _)) => {
                            accepted = Some(conn);
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            if wait_start.elapsed() >= accept_timeout {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        Err(_) => break,
                    }
                }
                let Some(mut conn) = accepted else {
                    break;
                };
                conn.set_nonblocking(false).ok();
                conn.set_read_timeout(Some(Duration::from_secs(5))).ok();
                let mut head = Vec::new();
                let mut one = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") && head.len() < 65536 {
                    match conn.read(&mut one) {
                        Ok(1) => head.extend_from_slice(&one),
                        _ => break,
                    }
                }
                let length = request_length(&head);
                let mut body = vec![0u8; length];
                let _ = conn.read_exact(&mut body);
                let chunk_size = chunk_size.max(1);
                let mut offset = 0;
                while offset < reply.len() {
                    let end = offset.saturating_add(chunk_size).min(reply.len());
                    if conn.write_all(&reply[offset..end]).is_err() {
                        break;
                    }
                    offset = end;
                    if offset < reply.len() && !delay.is_zero() {
                        std::thread::sleep(delay);
                    }
                }
            }
        });
        (Endpoint::Tcp("127.0.0.1".to_string(), port), handle)
    }

    #[test]
    fn dribble_terminates_by_absolute_deadline_and_releases_worker() {
        // Per-call 600ms, dribble 200ms per byte (well under per-call,
        // so only the absolute deadline can stop it), absolute 1500ms.
        // The dribbled reply is hundreds of bytes: without the deadline
        // it would hold the worker for over a minute.
        let connect_timeout = Duration::from_millis(500);
        let io_timeout = Duration::from_millis(600);
        let exchange_timeout = Duration::from_millis(1500);
        let dribble_delay = Duration::from_millis(200);
        let dribble = http_ok(&ok_printers_body(1));
        assert!(
            dribble.len() > 50,
            "dribble reply must be many chunks: {}",
            dribble.len()
        );
        let healthy = http_ok(&ok_printers_body(2));
        let (endpoint, server) = start_dribble(
            vec![
                (dribble, 1, dribble_delay),
                (healthy, usize::MAX, Duration::ZERO),
            ],
            Duration::from_secs(10),
        );
        let client = CupsClient::single(endpoint);

        // Occupy one worker slot, as the panel's refresh does.
        let mut gate = WorkerGate::new();
        assert!(gate.admit_refresh());
        assert_eq!(gate.inflight(), 1);

        let start = Instant::now();
        let err = client
            .printers_with_budget(
                start + exchange_timeout,
                connect_timeout,
                io_timeout,
                exchange_timeout,
            )
            .expect_err("dribble must fail");
        let elapsed = start.elapsed();
        assert_eq!(err.kind, CupsErrorKind::Transport);
        assert!(
            err.message.contains("deadline"),
            "must fail by the deadline: {err}"
        );
        // Terminates by the absolute deadline (with slack for CI
        // scheduling), far sooner than the full dribble would take.
        assert!(
            elapsed >= Duration::from_millis(800),
            "must wait for the deadline, not fail fast: {elapsed:?}"
        );
        assert!(
            elapsed < exchange_timeout + Duration::from_secs(5),
            "must terminate by the deadline: {elapsed:?}"
        );

        // Releasing the worker frees the slot ...
        assert!(!gate.release());
        assert_eq!(gate.inflight(), 0);

        // ... and the next healthy exchange succeeds on the freed worker.
        assert!(gate.admit_refresh());
        let printers = client
            .printers_with_budget(
                Instant::now() + exchange_timeout,
                connect_timeout,
                io_timeout,
                exchange_timeout,
            )
            .expect("healthy retry succeeds");
        assert_eq!(printers.len(), 2);
        assert_eq!(printers[0].name, "Office");
        gate.release();
        assert_eq!(gate.inflight(), 0);
        join_with_deadline(
            server,
            Instant::now() + Duration::from_secs(10),
            "dribble server",
        );
    }

    /// One blackhole connection: accept, then hold without reading
    /// or writing for `hold`, so the peer's large write meets TCP
    /// backpressure. The `accept` waits at most `accept_timeout`, so a
    /// peer that never connects ends the server instead of hanging CI.
    fn start_blackhole(
        accept_timeout: Duration,
        hold: Duration,
    ) -> (Endpoint, std::thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind blackhole");
        let port = listener.local_addr().expect("port").port();
        listener
            .set_nonblocking(true)
            .expect("nonblocking blackhole");
        let handle = std::thread::spawn(move || {
            let wait_start = Instant::now();
            let mut accepted = None;
            while accepted.is_none() {
                match listener.accept() {
                    Ok((conn, _)) => {
                        accepted = Some(conn);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        if wait_start.elapsed() >= accept_timeout {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
            if let Some(conn) = accepted {
                std::thread::sleep(hold);
                drop(conn);
            }
        });
        (Endpoint::Tcp("127.0.0.1".to_string(), port), handle)
    }

    /// Mirror the panel's refresh worker: admit through `gate`, spawn a
    /// thread running `task`, and report the `Result` over `sender`.
    /// Tests `recv_timeout` the result (standing in for the GLib pump's
    /// `try_recv`), `release` the gate, and — when `release` reports a
    /// coalesced refresh due — launch the retry, exactly as `apply`
    /// does with `if pending { self.refresh(); }`.
    fn spawn_panel_like_worker<T, F>(
        gate: &mut WorkerGate,
        task: F,
        sender: mpsc::Sender<T>,
    ) -> bool
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        if !gate.admit_refresh() {
            return false;
        }
        if std::thread::Builder::new()
            .name("tuna-printers-test".to_string())
            .spawn(move || {
                let _ = sender.send(task());
            })
            .is_err()
        {
            gate.cancel();
            return false;
        }
        true
    }

    #[test]
    fn worker_release_covers_interim_1xx_through_channel() {
        // A `100 Continue` interim followed by a dribbled final (1
        // byte per 200ms, under the 600ms per-call limit) must still
        // fail by the 1500ms exchange deadline — through a panel-like
        // worker thread and channel, not a direct call — freeing its
        // budget so the GLib-side pending retry succeeds healthy.
        let connect_timeout = Duration::from_millis(500);
        let io_timeout = Duration::from_millis(600);
        let exchange_timeout = Duration::from_millis(1500);
        let mut interim_dribble = b"HTTP/1.1 100 Continue\r\n\r\n".to_vec();
        interim_dribble.extend_from_slice(&http_ok(&ok_printers_body(1)));
        assert!(
            interim_dribble.len() > 50,
            "interim dribble must be many chunks"
        );
        // One plan only: the retry runs against a fresh server
        // below, so a second plan here would wait out its accept
        // timeout for a connection that never comes.
        let (endpoint, server) = start_dribble(
            vec![(interim_dribble, 1, Duration::from_millis(200))],
            Duration::from_secs(10),
        );
        let client = CupsClient::single(endpoint);
        let mut gate = WorkerGate::new();
        let (tx, rx) = mpsc::channel();
        let outer = Instant::now() + exchange_timeout;
        assert!(spawn_panel_like_worker(
            &mut gate,
            move || {
                let client = client;
                client.printers_with_budget(outer, connect_timeout, io_timeout, exchange_timeout)
            },
            tx
        ));
        assert_eq!(gate.inflight(), 1);
        // Fill to the cap-2 with an overlapping action worker, then a
        // further refresh coalesces into the pending one.
        assert!(gate.admit_action());
        assert_eq!(gate.inflight(), 2);
        assert!(!gate.admit_refresh());
        assert!(gate.has_pending());
        let start = Instant::now();
        let result = rx
            .recv_timeout(exchange_timeout + Duration::from_secs(5))
            .expect("worker must report by its deadline");
        let elapsed = start.elapsed();
        let err = result.expect_err("interim dribble must fail");
        assert_eq!(err.kind, CupsErrorKind::Transport);
        assert!(
            err.message.contains("deadline"),
            "must fail by the deadline: {err}"
        );
        assert!(
            elapsed < exchange_timeout + Duration::from_secs(5),
            "must terminate by the deadline: {elapsed:?}"
        );
        // The GLib pump's `release` frees the budget and reports the
        // coalesced refresh due; the retry (as `apply` launches it)
        // succeeds healthy on the freed worker.
        assert!(gate.release());
        assert_eq!(gate.inflight(), 1);
        let (endpoint2, server2) = start_dribble(
            vec![(http_ok(&ok_printers_body(1)), usize::MAX, Duration::ZERO)],
            Duration::from_secs(10),
        );
        let retry_client = CupsClient::single(endpoint2);
        let (tx2, rx2) = mpsc::channel();
        assert!(spawn_panel_like_worker(
            &mut gate,
            move || {
                retry_client.printers_with_budget(
                    Instant::now() + exchange_timeout,
                    connect_timeout,
                    io_timeout,
                    exchange_timeout,
                )
            },
            tx2
        ));
        let printers = rx2
            .recv_timeout(exchange_timeout + Duration::from_secs(5))
            .expect("retry must report")
            .expect("healthy retry succeeds");
        assert_eq!(printers.len(), 2);
        assert!(!gate.release());
        assert!(!gate.release());
        assert_eq!(gate.inflight(), 0);
        join_with_deadline(
            server,
            Instant::now() + Duration::from_secs(10),
            "interim dribble server",
        );
        join_with_deadline(
            server2,
            Instant::now() + Duration::from_secs(10),
            "retry server",
        );
    }

    #[test]
    fn worker_release_covers_body_dribble_through_channel() {
        // Same panel-like worker/channel/pending flow as the interim
        // case, with a plain body dribble: the worker still fails by
        // its deadline, releases, and the pending retry succeeds.
        let connect_timeout = Duration::from_millis(500);
        let io_timeout = Duration::from_millis(600);
        let exchange_timeout = Duration::from_millis(1500);
        let dribble = http_ok(&ok_printers_body(1));
        // One plan only: the retry runs against a fresh server below.
        let (endpoint, server) = start_dribble(
            vec![(dribble, 1, Duration::from_millis(200))],
            Duration::from_secs(10),
        );
        let client = CupsClient::single(endpoint);
        let mut gate = WorkerGate::new();
        let (tx, rx) = mpsc::channel();
        let outer = Instant::now() + exchange_timeout;
        assert!(spawn_panel_like_worker(
            &mut gate,
            move || {
                let client = client;
                client.printers_with_budget(outer, connect_timeout, io_timeout, exchange_timeout)
            },
            tx
        ));
        assert!(gate.admit_action());
        assert!(!gate.admit_refresh());
        let result = rx
            .recv_timeout(exchange_timeout + Duration::from_secs(5))
            .expect("worker must report");
        let err = result.expect_err("body dribble must fail");
        assert_eq!(err.kind, CupsErrorKind::Transport);
        assert!(
            err.message.contains("deadline"),
            "must fail by the deadline: {err}"
        );
        assert!(gate.release());
        assert_eq!(gate.inflight(), 1);
        let (endpoint2, server2) = start_dribble(
            vec![(http_ok(&ok_printers_body(1)), usize::MAX, Duration::ZERO)],
            Duration::from_secs(10),
        );
        let retry_client = CupsClient::single(endpoint2);
        let (tx2, rx2) = mpsc::channel();
        assert!(spawn_panel_like_worker(
            &mut gate,
            move || {
                retry_client.printers_with_budget(
                    Instant::now() + exchange_timeout,
                    connect_timeout,
                    io_timeout,
                    exchange_timeout,
                )
            },
            tx2
        ));
        let printers = rx2
            .recv_timeout(exchange_timeout + Duration::from_secs(5))
            .expect("retry must report")
            .expect("healthy retry succeeds");
        assert_eq!(printers.len(), 2);
        assert!(!gate.release());
        assert!(!gate.release());
        assert_eq!(gate.inflight(), 0);
        join_with_deadline(
            server,
            Instant::now() + Duration::from_secs(10),
            "body dribble server",
        );
        join_with_deadline(
            server2,
            Instant::now() + Duration::from_secs(10),
            "retry server",
        );
    }

    #[test]
    fn worker_release_covers_write_backpressure_through_channel() {
        // A peer that accepts but never reads, met with a 4MiB
        // document: the large write meets TCP backpressure and fails
        // by its budget through the panel-like worker/channel flow,
        // releasing so the pending retry succeeds healthy.
        let connect_timeout = Duration::from_millis(500);
        let io_timeout = Duration::from_millis(600);
        let exchange_timeout = Duration::from_millis(2000);
        let (endpoint, server) = start_blackhole(Duration::from_secs(10), Duration::from_secs(3));
        let client = CupsClient::single(endpoint);
        let mut gate = WorkerGate::new();
        let (tx, rx) = mpsc::channel();
        let outer = Instant::now() + exchange_timeout;
        let document = vec![0x55u8; 4 << 20];
        assert!(spawn_panel_like_worker(
            &mut gate,
            move || {
                let groups = vec![(TAG_OPERATION, op_group())];
                client.exchange_with_budget(
                    OP_PRINT_JOB,
                    groups,
                    Some(&document),
                    outer,
                    connect_timeout,
                    io_timeout,
                )
            },
            tx
        ));
        assert!(gate.admit_action());
        assert!(!gate.admit_refresh());
        let start = Instant::now();
        let result = rx
            .recv_timeout(exchange_timeout + Duration::from_secs(5))
            .expect("backpressured worker must report");
        let elapsed = start.elapsed();
        let err = result.expect_err("backpressured write must fail");
        assert_eq!(err.kind, CupsErrorKind::Transport);
        assert!(
            elapsed < exchange_timeout + Duration::from_secs(5),
            "must terminate by its budget: {elapsed:?}"
        );
        assert!(gate.release());
        assert_eq!(gate.inflight(), 1);
        let (endpoint2, server2) = start_dribble(
            vec![(http_ok(&ok_printers_body(1)), usize::MAX, Duration::ZERO)],
            Duration::from_secs(10),
        );
        let retry_client = CupsClient::single(endpoint2);
        let (tx2, rx2) = mpsc::channel();
        assert!(spawn_panel_like_worker(
            &mut gate,
            move || {
                retry_client.printers_with_budget(
                    Instant::now() + exchange_timeout,
                    connect_timeout,
                    io_timeout,
                    exchange_timeout,
                )
            },
            tx2
        ));
        let printers = rx2
            .recv_timeout(exchange_timeout + Duration::from_secs(5))
            .expect("retry must report")
            .expect("healthy retry succeeds");
        assert_eq!(printers.len(), 2);
        assert!(!gate.release());
        assert!(!gate.release());
        assert_eq!(gate.inflight(), 0);
        join_with_deadline(
            server,
            Instant::now() + Duration::from_secs(10),
            "blackhole server",
        );
        join_with_deadline(
            server2,
            Instant::now() + Duration::from_secs(10),
            "retry server",
        );
    }
}
