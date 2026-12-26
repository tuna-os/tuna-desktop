//! The extension host: out-of-process Tuna extensions (API v1,
//! `crates/extension`, docs/extensions.md).
//!
//! The shell discovers manifests, launches each enabled extension as
//! its own process with a socket pair on its standard input, and
//! renders what it asks for from bounded declarative data: panel
//! indicators and menus, Quick Settings toggles, notifications. Every
//! request passes the extension's [`Session`] (capabilities, quotas,
//! rates) first. Reading and writing happen on per-extension threads,
//! so a slow or hostile extension never blocks the shell's main loop: a
//! full outgoing queue or a missed heartbeat disconnects it.
//!
//! Lifecycle decisions live in [`registry`] (pure, tested): settings
//! changes, the restart budget, the crash notice, and the tray items
//! superseded while an extension runs.
//!
//! Crash recovery lives in [`crash_guard`]: a breadcrumb names the
//! extensions whose data the shell is handling, so a shell restarted
//! after a crash holds those back, and safe mode holds back all (#1900).
//!
//! With the opt-in extension broker (ADR 0014) the installed extensions'
//! processes are not the shell's: [`remote`] draws what the broker reports
//! instead. The shell still runs those under development, and
//! [`Host::conns`] holds only them.
//!
//! Settings: `org.tuna.shell.extensions` (`enabled-extensions`,
//! `disable-user-extensions`, `revoked-capabilities`). The Extensions
//! window (`tuna-extensions`) reads state over
//! `org.tuna.Shell.Extensions` on the session bus.

pub mod crash_guard;
mod dev;
mod menu_rows;
pub mod registry;
mod remote;
mod watch;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gtk4 as gtk;
use gtk4::prelude::*;
use tuna_extension::broker::{Contribution, Fault, Outcome, Session};
use tuna_extension::decoration::{self, Anchor, Badge, Claim};
use tuna_extension::discovery::{self, Installed, Origin};
use tuna_extension::limits::{HEARTBEAT_SECONDS, HELLO_TIMEOUT_SECONDS, MAX_QUEUED_EVENTS};
use tuna_extension::link::{FromShell, ToShell};
use tuna_extension::protocol::{
    Event, FrameError, FrameReader, IconTone, IndicatorArea, MenuItem, MenuItemKind, NotifyAction,
    PanelBox, PanelPlacement, SearchResult,
};
use tuna_extension::supervisor::Decision;
use tuna_extension::system_status::{Monitor, Topic};
use tuna_extension::{supervisor, Capability};

use self::registry::{Action, Registry, Settings, State};
use self::remote::{Change, LinkEvent, Remote};
use crate::services;

pub const SCHEMA: &str = "org.tuna.shell.extensions";
pub const BUS_NAME: &str = "org.tuna.Shell.Extensions";
pub const BUS_PATH: &str = "/org/tuna/Shell/Extensions";
pub const NOTICE_ICON: &str = "application-x-addon-symbolic";
const WATCH_QUIET: Duration = Duration::from_millis(150);
/// Extensions' icons, under each extensions directory.
pub const ICONS_SUBDIR: &str = "icons";

const XML: &str = r#"<node>
  <interface name="org.tuna.Shell.Extensions">
    <method name="List"><arg type="s" direction="out" name="json"/></method>
    <method name="Restart"><arg type="s" direction="in" name="id"/></method>
    <method name="Reload"/>
    <signal name="Changed"/>
  </interface>
</node>"#;

/// The Extensions window, open at extension `id` (`tuna-extensions
/// --show ID`), launched as the shell launches apps.
fn open_extensions_window(id: &str) {
    launch_extensions_window(details_argv(id));
}

/// The Extensions window at a built-in feature's settings page.
pub fn open_builtin_settings(id: &str) {
    launch_extensions_window(builtin_argv(id));
}

fn launch_extensions_window(argv: Vec<std::ffi::OsString>) {
    let action = tuna_shell_host::apps::DesktopAction {
        id: "show".into(),
        name: "Details".into(),
        argv,
        terminal: false,
    };
    if let Err(e) = tuna_shell_host::apps::launch_action("org.tuna.Extensions", &action) {
        eprintln!("tuna-shell-gtk: opening Extensions: {e}");
    }
}

/// `tuna-extensions --show ID`: one argument each, never a shell line.
fn details_argv(id: &str) -> Vec<std::ffi::OsString> {
    vec!["tuna-extensions".into(), "--show".into(), id.into()]
}

/// `tuna-extensions --extension=builtin:ID`.
fn builtin_argv(id: &str) -> Vec<std::ffi::OsString> {
    vec![
        "tuna-extensions".into(),
        format!("--extension=builtin:{id}").into(),
    ]
}

/// The Quick Settings layout id of an extension's toggle: contributions
/// are keyed, so one extension can hold several toggles.
pub fn toggle_id(id: &str, key: &str) -> String {
    format!("extension:{id}:{key}")
}

/// Adds a toggle and its optional menu to the Quick Settings grid.
pub type AddTile = dyn Fn(&str, &str, &services::Tile, Option<&crate::QsMenu>);

/// Quick Settings hooks: add a tile (with its menu) to the grid, and
/// take one out again.
pub struct QsHooks {
    pub add: Rc<AddTile>,
    pub remove: Rc<dyn Fn(&gtk::Widget)>,
}

/// A shell-owned control extensions may decorate, handed over by the
/// code that builds it. The extension never touches the widgets: the
/// host sets a tone class, the badge text and the accessible
/// description, and clears them again.
pub struct DecorationTarget {
    pub anchor: Anchor,
    pub control: gtk::Widget,
    /// A label the shell placed inside the control, hidden until used.
    pub badge: gtk::Label,
    /// Another control of the shell's, with its own badge, that takes
    /// the mark while `control` is hidden: the battery pill's anchor
    /// falls back to the shutdown button on a machine with no battery.
    pub fallback: Option<(gtk::Widget, gtk::Label)>,
}

/// What the overview's search hears about the extensions it asked.
pub enum SearchUpdate<'a> {
    /// The rows for the current query; may be none.
    Results {
        extension: &'a str,
        results: &'a [SearchResult],
    },
    /// The extension stopped: nothing of it may stay on screen.
    Gone { extension: &'a str },
}

/// Draws search answers ([`Host::set_search_sink`]).
type SearchSink = dyn Fn(SearchUpdate);

/// From the reader threads.
enum Msg {
    Frame(String, u64, Vec<u8>),
    Closed(String, u64, String),
    /// From the extension broker's link.
    Link(LinkEvent),
}

/// What is drawn for one contribution.
enum Drawn {
    Panel {
        widget: gtk::Widget,
        image: gtk::Image,
        label: gtk::Label,
        /// The menu's rows, for panel menus.
        list: Option<menu_rows::MenuList>,
        popover: Option<gtk::Popover>,
        /// Where a panel menu asked to go.
        placement: Option<PanelPlacement>,
    },
    Toggle {
        tile: services::Tile,
        menu: Option<crate::QsMenu>,
        list: Option<menu_rows::MenuList>,
        title: String,
    },
    /// An icon among the system indicators, in the extension's box.
    Status { image: gtk::Image },
}

/// One live connection.
struct Conn {
    generation: u64,
    session: Session,
    child: Option<Child>,
    /// What containment the process launched with; the Extensions window
    /// will list it. Until then it is named in fault logs.
    sandbox: tuna_extension::sandbox::Status,
    /// Its D-Bus filter; it must live as long as the process.
    proxy: Option<tuna_extension::bus_proxy::BusProxy>,
    out: mpsc::SyncSender<Vec<u8>>,
    /// Orders enabling for decoration ownership: later wins.
    enabled_seq: u64,
}

/// One extension's widgets.
#[derive(Default)]
struct Surface {
    drawn: BTreeMap<String, Drawn>,
    /// Its system indicators, GNOME's one `SystemIndicator` per
    /// extension: made at its first, kept while it runs.
    status: Option<gtk::Box>,
}

/// The top bar's left, center and right boxes.
struct PanelBoxes {
    left: gtk::Box,
    center: gtk::Box,
    right: gtk::Box,
}

struct Development {
    installed: Installed,
    lease: dev::Lease,
}

pub struct Host {
    registry: RefCell<Registry>,
    conns: RefCell<HashMap<String, Conn>>,
    /// The session's extension broker, which then runs every extension but
    /// those under development ([`Host::remote_for`]).
    remote: Option<RefCell<Remote>>,
    surfaces: RefCell<HashMap<String, Surface>>,
    discovery_watches: RefCell<Vec<watch::Watch>>,
    binary_watches: RefCell<BTreeMap<String, watch::Binary>>,
    dev_dir: RefCell<Option<PathBuf>>,
    development: RefCell<BTreeMap<String, Development>>,
    watch_timeout: Cell<Option<glib::SourceId>>,
    rescan_pending: Cell<bool>,
    panel: gtk::Box,
    boxes: RefCell<Option<PanelBoxes>>,
    /// Quick Settings indicators, among the system indicators.
    system: gtk::Box,
    qs: RefCell<Option<QsHooks>>,
    /// Shell-owned controls that may be decorated.
    targets: RefCell<Vec<DecorationTarget>>,
    next_seq: std::cell::Cell<u64>,
    notify: Option<Rc<crate::notify::NotifyUi>>,
    /// Live keyed notifications: (extension id, key) to the center id.
    notices: RefCell<HashMap<(String, String), u64>>,
    /// Submenus the user has open: (extension, key, row), kept across
    /// refills.
    open_submenus: RefCell<BTreeSet<(String, String, String)>>,
    settings: Option<gio::Settings>,
    /// Opens the app grid, once the overview exists.
    show_applications: RefCell<Option<Rc<dyn Fn()>>>,
    /// Draws search answers, once the overview exists.
    search_sink: RefCell<Option<Rc<SearchSink>>>,
    tx: async_channel::Sender<Msg>,
    bus: RefCell<Option<gio::DBusConnection>>,
    /// This session's crash-recovery files ([`crash_guard`]).
    guard_dir: Option<std::path::PathBuf>,
    breadcrumb: RefCell<crash_guard::Breadcrumb>,
    /// Whether a timeout to expire the breadcrumb is pending.
    breadcrumb_timer: std::cell::Cell<bool>,
    /// Detects what `read-system-status` extensions subscribe to.
    monitor: RefCell<Monitor>,
}

impl Host {
    pub fn new(notify: Rc<crate::notify::NotifyUi>) -> Rc<Self> {
        let panel = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        panel.add_css_class("tuna-extension-indicators");
        panel.set_visible(false);
        let system = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        system.add_css_class("tuna-extension-system-indicators");
        system.set_visible(false);
        let (tx, rx) = async_channel::bounded::<Msg>(1024);
        Self::assemble(panel, system, tx, rx, Some(notify), Remote::from_env())
    }

    fn assemble(
        panel: gtk::Box,
        system: gtk::Box,
        tx: async_channel::Sender<Msg>,
        rx: async_channel::Receiver<Msg>,
        notify: Option<Rc<crate::notify::NotifyUi>>,
        remote: Option<Remote>,
    ) -> Rc<Self> {
        let host = Rc::new(Self {
            registry: RefCell::new(Registry::default()),
            conns: RefCell::new(HashMap::new()),
            remote: remote.map(RefCell::new),
            surfaces: RefCell::new(HashMap::new()),
            discovery_watches: RefCell::new(Vec::new()),
            binary_watches: RefCell::new(BTreeMap::new()),
            dev_dir: RefCell::new(None),
            development: RefCell::new(BTreeMap::new()),
            watch_timeout: Cell::new(None),
            rescan_pending: Cell::new(false),
            panel,
            boxes: RefCell::new(None),
            system,
            qs: RefCell::new(None),
            targets: RefCell::new(Vec::new()),
            next_seq: std::cell::Cell::new(0),
            notify,
            notices: RefCell::new(HashMap::new()),
            open_submenus: RefCell::new(BTreeSet::new()),
            settings: crate::settings(SCHEMA),
            show_applications: RefCell::new(None),
            search_sink: RefCell::new(None),
            tx,
            bus: RefCell::new(None),
            guard_dir: crash_guard::default_session_dir(),
            breadcrumb: RefCell::new(crash_guard::Breadcrumb::open(None)),
            breadcrumb_timer: std::cell::Cell::new(false),
            monitor: RefCell::new(Monitor::from_env()),
        });
        let weak = Rc::downgrade(&host);
        glib::spawn_future_local(async move {
            while let Ok(msg) = rx.recv().await {
                let Some(host) = weak.upgrade() else { break };
                match msg {
                    Msg::Frame(id, generation, frame) => host.frame(&id, generation, &frame),
                    Msg::Closed(id, generation, why) => {
                        host.fault(&id, generation, Fault::Exited(why))
                    }
                    Msg::Link(event) => host.link_event(event),
                }
            }
        });
        host
    }

    /// A host with no notification surface, for the headless GTK tests:
    /// widgets are built but nothing posts to the notification daemon.
    #[cfg(test)]
    pub fn headless() -> Rc<Self> {
        Self::headless_with(None)
    }

    #[cfg(test)]
    fn headless_with(remote: Option<Remote>) -> Rc<Self> {
        let panel = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        panel.add_css_class("tuna-extension-indicators");
        panel.set_visible(false);
        let system = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        system.add_css_class("tuna-extension-system-indicators");
        system.set_visible(false);
        let (tx, rx) = async_channel::bounded::<Msg>(1024);
        Self::assemble(panel, system, tx, rx, None, remote)
    }

    /// The box of extension indicators and menus for the top bar.
    pub fn panel(&self) -> gtk::Box {
        self.panel.clone()
    }

    /// The top bar's three boxes, for panel menus placed in them. Until
    /// they are set every menu goes into [`Host::panel`].
    pub fn set_panel_boxes(&self, left: &gtk::Box, center: &gtk::Box, right: &gtk::Box) {
        *self.boxes.borrow_mut() = Some(PanelBoxes {
            left: left.clone(),
            center: center.clone(),
            right: right.clone(),
        });
    }

    /// Add a panel widget where `placement` says, as GNOME's
    /// `addToStatusArea` inserts into its box at `position`.
    fn place(&self, widget: &gtk::Widget, placement: Option<PanelPlacement>) {
        let boxes = self.boxes.borrow();
        let (Some(placement), Some(boxes)) = (placement, boxes.as_ref()) else {
            self.panel.append(widget);
            return;
        };
        let target = match placement.panel_box {
            PanelBox::Left => &boxes.left,
            PanelBox::Center => &boxes.center,
            PanelBox::Right => &boxes.right,
        };
        let mut children = Vec::new();
        let mut child = target.first_child();
        while let Some(c) = child {
            child = c.next_sibling();
            children.push(c);
        }
        let labels: Vec<bool> = children
            .iter()
            .map(|c| belongs_to_item_before(|class| c.has_css_class(class)))
            .collect();
        let items = panel_items(&labels);
        let after = insert_after(items.len(), placement.position).map(|i| &children[items[i]]);
        target.insert_child_after(widget, after);
    }

    /// The box of extensions' Quick Settings indicators, for the system
    /// indicators.
    pub fn system_indicators(&self) -> gtk::Box {
        self.system.clone()
    }

    /// Show the boxes only while they hold something: an empty box would
    /// still take the indicators' spacing.
    fn relayout(&self) {
        self.panel.set_visible(self.panel.first_child().is_some());
        let mut any = false;
        let mut child = self.system.first_child();
        while let Some(ext) = child {
            let shown = ext.first_child().is_some();
            ext.set_visible(shown);
            any |= shown;
            child = ext.next_sibling();
        }
        self.system.set_visible(any);
        self.refresh_decorations();
    }

    /// Register a control extensions may decorate.
    pub fn attach_decoration_target(self: &Rc<Self>, target: DecorationTarget) {
        if target.fallback.is_some() {
            // UPower shows and hides the preferred control at any time.
            let weak = Rc::downgrade(self);
            target.control.connect_visible_notify(move |_| {
                if let Some(host) = weak.upgrade() {
                    host.refresh_decorations();
                }
            });
        }
        self.targets.borrow_mut().push(target);
        self.refresh_decorations();
    }

    /// Who owns each anchor right now: the most recently enabled
    /// extension with a decoration on it.
    fn decoration_owners(&self) -> std::collections::BTreeMap<Anchor, Claim> {
        let conns = self.conns.borrow();
        let remote = self.remote.as_ref().map(|remote| remote.borrow());
        let registry = self.registry.borrow();
        let own = conns.iter().flat_map(|(id, conn)| {
            let contributions = conn.session.contributions().values();
            contributions.map(move |c| (id.as_str(), conn.enabled_seq, c))
        });
        let brokered = remote
            .as_ref()
            .map(|r| r.contributions())
            .unwrap_or_default();
        let claims = own
            .chain(brokered)
            .filter_map(|(id, enabled_seq, contribution)| {
                let Contribution::Decoration {
                    anchor,
                    tone,
                    badge,
                } = contribution
                else {
                    return None;
                };
                let name = registry.entry(id).map(|e| &e.installed.manifest.name);
                Some((
                    *anchor,
                    Claim {
                        extension_id: id.to_owned(),
                        extension_name: name.map_or(id, String::as_str).to_owned(),
                        enabled_seq,
                        tone: *tone,
                        badge: *badge,
                    },
                ))
            });
        decoration::resolve(claims)
    }

    /// Draw the winning decoration on each anchor and clear the rest.
    /// Called whenever a connection or contribution changes, so
    /// quarantine, safe mode and disabling (which drop the connection)
    /// remove a decoration at once.
    fn refresh_decorations(&self) {
        let owners = self.decoration_owners();
        for target in self.targets.borrow().iter() {
            apply_decoration(target, owners.get(&target.anchor));
        }
    }

    /// How a menu row's `show_applications` opens the app grid.
    pub fn set_show_applications(&self, show: impl Fn() + 'static) {
        *self.show_applications.borrow_mut() = Some(Rc::new(show));
    }

    /// Who draws search answers.
    pub fn set_search_sink(&self, sink: impl Fn(SearchUpdate) + 'static) {
        *self.search_sink.borrow_mut() = Some(Rc::new(sink));
    }

    fn search_update(&self, update: SearchUpdate) {
        let sink = self.search_sink.borrow().clone();
        if let Some(sink) = sink {
            sink(update);
        }
    }

    /// The extension broker's link, if the broker runs `id`: not without a
    /// broker, nor for an extension under development, which the shell runs
    /// itself.
    fn remote_for(&self, id: &str) -> Option<&RefCell<Remote>> {
        let developing = |id| {
            self.registry
                .borrow()
                .entry(id)
                .is_some_and(|e| e.developing)
        };
        self.remote.as_ref().filter(|_| !developing(id))
    }

    /// The overview's search text is now `query` (`""` when it ends). Each
    /// extension's [`Session::search`] decides whether it is told and
    /// what. The extensions asked: (id, name), by name.
    pub fn search(self: &Rc<Self>, query: &str) -> Vec<(String, String)> {
        let mut ids = self.search_own(query);
        if let Some(remote) = self.remote.as_ref() {
            ids.extend(remote.borrow_mut().search(query, &self.registry.borrow()));
        }
        let mut asked: Vec<(String, String)> = ids
            .into_iter()
            .map(|id| {
                let name = self.display_name(&id);
                (id, name)
            })
            .collect();
        asked.sort_by(|a, b| (&a.1, &a.0).cmp(&(&b.1, &b.0)));
        asked
    }

    /// [`Self::search`] among the extensions the shell runs itself.
    fn search_own(self: &Rc<Self>, query: &str) -> Vec<String> {
        let events: Vec<(String, Event)> = self
            .conns
            .borrow_mut()
            .iter_mut()
            .filter_map(|(id, c)| Some((id.clone(), c.session.search(query)?)))
            .collect();
        for (id, event) in &events {
            self.send(id, event);
        }
        // Sending can end a connection whose queue is full.
        let conns = self.conns.borrow();
        events
            .into_iter()
            .map(|(id, _)| id)
            .filter(|id| conns.contains_key(id))
            .collect()
    }

    /// The user chose the search result `result` of `id`.
    pub fn activate_search_result(self: &Rc<Self>, id: &str, result: &str) {
        self.mark(id);
        if let Some(remote) = self.remote_for(id) {
            remote.borrow_mut().activate_result(id, result);
            return;
        }
        let event = self
            .conns
            .borrow()
            .get(id)
            .and_then(|c| c.session.activate_result(result));
        if let Some(event) = event {
            self.send(id, &event);
        }
    }

    /// The manifest's name for `id`.
    fn display_name(&self, id: &str) -> String {
        self.registry
            .borrow()
            .entry(id)
            .map(|e| e.installed.manifest.name.clone())
            .unwrap_or_else(|| id.to_owned())
    }

    pub fn attach_quick_settings(&self, hooks: QsHooks) {
        *self.qs.borrow_mut() = Some(hooks);
    }

    /// Scan, start what is enabled, and follow the settings.
    pub fn start(self: &Rc<Self>) {
        // Icons extensions ship (`tuna/extensions/icons` in each data
        // dir, a hicolor tree): searched after the theme's own, so they
        // add names and never replace the theme's.
        if let Some(display) = gtk::gdk::Display::default() {
            let theme = gtk::IconTheme::for_display(&display);
            for (dir, _) in discovery::default_dirs() {
                theme.add_search_path(dir.join(ICONS_SUBDIR));
            }
        }
        // Before the first scan: a restarted shell holds back what its
        // predecessor was showing when it crashed (#1900).
        let recovery =
            crash_guard::recover(self.guard_dir.as_deref(), crash_guard::Start::from_env());
        if recovery.safe_mode || !recovery.quarantined.is_empty() {
            eprintln!(
                "tuna-shell-gtk: extensions: safe mode {}, quarantined {:?}",
                recovery.safe_mode, recovery.quarantined
            );
        }
        self.registry.borrow_mut().recover(&recovery);
        *self.breadcrumb.borrow_mut() = crash_guard::Breadcrumb::open(self.guard_dir.as_deref());
        let weak = Rc::downgrade(self);
        glib::timeout_add_seconds_local(HEARTBEAT_SECONDS as u32, move || {
            let Some(host) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            host.heartbeat();
            glib::ControlFlow::Continue
        });
        let weak = Rc::downgrade(self);
        self.migrate_gnome_once(move || {
            if let Some(host) = weak.upgrade() {
                host.start_watching_and_reload();
            }
        });
    }

    fn start_watching_and_reload(self: &Rc<Self>) {
        // Discovery changes reload too, so they are watched only once the
        // GNOME selection has been migrated.
        self.watch_discovery();
        if let Some(settings) = self.settings.as_ref() {
            let weak = Rc::downgrade(self);
            settings.connect_changed(None, move |_, key| {
                if !should_reload_on_key(key) {
                    return;
                }
                if let Some(host) = weak.upgrade() {
                    host.reload();
                }
            });
        }
        self.reload();
        self.connect_broker();
        self.serve_dbus();
    }

    /// Connect to the session's extension broker, if it has one.
    fn connect_broker(&self) {
        let Some(remote) = self.remote.as_ref() else {
            return;
        };
        let tx = self.tx.clone();
        remote::connect(&remote.borrow().socket, move |event| {
            tx.send_blocking(Msg::Link(event)).is_ok()
        });
    }

    fn link_event(self: &Rc<Self>, event: LinkEvent) {
        let Some(remote) = self.remote.as_ref() else {
            return;
        };
        let mut transient = None;
        match event {
            LinkEvent::Connected(out) => {
                eprintln!("tuna-shell-gtk: connected to the extension broker");
                remote.borrow_mut().connected(out, &self.registry.borrow());
            }
            LinkEvent::Frame(frame) => match serde_json::from_slice::<ToShell>(&frame) {
                Ok(frame @ (ToShell::Notification { .. } | ToShell::SearchResults { .. })) => {
                    transient = Some(frame)
                }
                Ok(frame) => remote.borrow_mut().apply(frame),
                Err(error) => {
                    eprintln!("tuna-shell-gtk: extension broker: invalid frame: {error}");
                }
            },
            LinkEvent::Lost(why) => match remote.borrow_mut().lost(Instant::now()) {
                Decision::RestartAfter(delay) => {
                    eprintln!(
                        "tuna-shell-gtk: extension broker lost ({why}); reconnecting in {}s",
                        delay.as_secs()
                    );
                    let weak = Rc::downgrade(self);
                    glib::timeout_add_local_once(delay, move || {
                        if let Some(host) = weak.upgrade() {
                            host.connect_broker();
                        }
                    });
                }
                Decision::Disable => eprintln!(
                    "tuna-shell-gtk: extension broker lost ({why}); extensions are unavailable \
                     for this session"
                ),
            },
        }
        match transient {
            Some(ToShell::Notification {
                extension,
                title,
                body,
                icon,
                id,
                actions,
            }) => {
                let allowed = remote.borrow().allows(&extension);
                if allowed {
                    self.show_notification(&extension, &title, &body, &icon, &id, &actions);
                }
            }
            Some(ToShell::SearchResults {
                extension,
                serial,
                results,
            }) => {
                let awaited = remote.borrow().awaits_answer(&extension, serial);
                if awaited {
                    self.mark(&extension);
                    self.search_update(SearchUpdate::Results {
                        extension: &extension,
                        results: &results,
                    });
                }
            }
            _ => self.follow_broker(),
        }
    }

    /// Take the extensions' states and contributions from the broker's link.
    fn follow_broker(self: &Rc<Self>) {
        let Some(remote) = self.remote.as_ref() else {
            return;
        };
        let states = |registry: &Registry| -> Vec<State> {
            registry
                .entries()
                .values()
                .map(|e| e.state.clone())
                .collect()
        };
        let (gone, actions, changed) = {
            let mut registry = self.registry.borrow_mut();
            let mut remote = remote.borrow_mut();
            let gone = remote.take_gone(&registry);
            remote.note_running(registry.entries().keys(), &self.next_seq);
            let before = states(&registry);
            let announced = remote.take_announced();
            let actions = registry.follow_broker(|id| remote.reported(id), &announced);
            (gone, actions, before != states(&registry))
        };
        for extension in &gone {
            self.search_update(SearchUpdate::Gone { extension });
        }
        self.run(actions);
        if changed {
            self.changed();
        }
        let changes = remote.borrow_mut().changes();
        for change in changes {
            self.apply_change(change);
        }
    }

    fn apply_change(self: &Rc<Self>, change: Change) {
        match change {
            Change::Draw {
                id,
                key,
                contribution,
                sensitive,
            } => {
                self.mark(&id);
                self.draw_contribution(&id, &key, contribution);
                self.set_sensitive(&id, &key, sensitive);
            }
            Change::Sensitive { id, key, sensitive } => self.set_sensitive(&id, &key, sensitive),
            Change::Undraw { id, key } => {
                self.mark(&id);
                self.remove_drawn(&id, &key);
            }
        }
    }

    fn set_sensitive(&self, id: &str, key: &str, sensitive: bool) {
        let surfaces = self.surfaces.borrow();
        match surfaces.get(id).and_then(|s| s.drawn.get(key)) {
            Some(Drawn::Panel { widget, .. }) => widget.set_sensitive(sensitive),
            Some(Drawn::Toggle { tile, menu, .. }) => {
                tile.outer.set_sensitive(sensitive);
                if let Some(menu) = menu {
                    menu.list().set_sensitive(sensitive);
                }
            }
            Some(Drawn::Status { image }) => image.set_sensitive(sensitive),
            None => {}
        }
    }

    fn read_settings(&self) -> Settings {
        let Some(s) = self.settings.as_ref() else {
            return Settings::default();
        };
        let revoked = s
            .value("revoked-capabilities")
            .get::<HashMap<String, Vec<String>>>()
            .unwrap_or_default()
            .into_iter()
            .map(|(id, caps)| {
                let caps: BTreeSet<Capability> =
                    caps.iter().filter_map(|c| c.parse().ok()).collect();
                (id, caps)
            })
            .collect();
        Settings {
            enabled: s
                .strv("enabled-extensions")
                .iter()
                .map(|v| v.to_string())
                .collect(),
            disable_user_extensions: s.boolean("disable-user-extensions"),
            revoked,
            developing: BTreeSet::new(),
        }
    }

    fn watch_discovery(self: &Rc<Self>) {
        let notify = self.watch_callback(true);
        let dirs: BTreeSet<_> = discovery::default_dirs()
            .into_iter()
            .map(|(dir, _)| dir)
            .collect();
        let mut watches = self.discovery_watches.borrow_mut();
        watches.extend(
            dirs.into_iter()
                .map(|dir| watch::Watch::new(dir, watch::Interest::Manifests, notify.clone())),
        );
        if let Ok(dir) = dev::directory() {
            watches.push(watch::Watch::new(
                dir.clone(),
                watch::Interest::Directory,
                notify,
            ));
            *self.dev_dir.borrow_mut() = Some(dir);
        }
    }

    fn watch_callback(self: &Rc<Self>, rescan: bool) -> Rc<dyn Fn()> {
        let weak = Rc::downgrade(self);
        Rc::new(move || {
            let Some(host) = weak.upgrade() else { return };
            if rescan {
                host.rescan_pending.set(true);
            }
            if let Some(source) = host.watch_timeout.take() {
                source.remove();
            }
            let weak = Rc::downgrade(&host);
            host.watch_timeout
                .set(Some(glib::timeout_add_local_once(WATCH_QUIET, move || {
                    let Some(host) = weak.upgrade() else { return };
                    host.watch_timeout.take();
                    // Reconcile manifests first: a simultaneous manifest and
                    // binary update must not relaunch the same ID twice.
                    if host.rescan_pending.replace(false) {
                        host.reload();
                    }
                    let replaced = host
                        .binary_watches
                        .borrow_mut()
                        .iter_mut()
                        .filter_map(|(id, watch)| watch.refresh().then(|| id.clone()))
                        .collect::<Vec<_>>();
                    let mut actions = Vec::new();
                    for id in &replaced {
                        match host.remote_for(id) {
                            Some(remote) => remote.borrow_mut().check_executable(id),
                            None => {
                                actions.extend(host.registry.borrow_mut().binary_updated(id));
                            }
                        }
                    }
                    if !actions.is_empty() {
                        host.run(actions);
                        host.changed();
                    }
                })));
        })
    }

    fn watch_binary(self: &Rc<Self>, id: &str, path: &Path) {
        let mut watches = self.binary_watches.borrow_mut();
        if let Some(watch) = watches.get_mut(id).filter(|w| w.path() == path) {
            // The launch takes this image, even if a monitor event was
            // already queued, so that event must not replace it again.
            watch.refresh();
        } else {
            watches.insert(
                id.to_owned(),
                watch::Binary::new(path.to_owned(), self.watch_callback(false)),
            );
        }
    }

    /// Tell the extension broker, if there is one, what to run, and watch
    /// the executables of just those extensions and, as [`Self::launch`] left
    /// them, of those under development.
    fn send_settings(self: &Rc<Self>) {
        let Some(remote) = self.remote.as_ref() else {
            return;
        };
        let registry = self.registry.borrow();
        let brokered: BTreeMap<&String, &Path> = registry
            .brokered_entries()
            .map(|(id, entry)| (id, entry.installed.manifest.exec.as_path()))
            .collect();
        let mut watches = self.binary_watches.borrow_mut();
        // A watch that stays is not refreshed: that would swallow a change
        // the broker has not been asked about yet.
        watches.retain(|id, watch| {
            registry.entry(id).is_some_and(|entry| entry.developing)
                || brokered.get(id).is_some_and(|exec| *exec == watch.path())
        });
        for (id, exec) in brokered {
            watches
                .entry(id.clone())
                .or_insert_with(|| watch::Binary::new(exec.to_owned(), self.watch_callback(false)));
        }
        drop(watches);
        remote.borrow_mut().send_settings(&registry);
    }

    /// Rescan manifests and re-apply settings.
    pub fn reload(self: &Rc<Self>) {
        for watch in self.discovery_watches.borrow_mut().iter_mut() {
            watch.refresh();
        }
        let mut found = discovery::discover(&discovery::default_dirs());
        for (path, why) in &found.problems {
            eprintln!("tuna-shell-gtk: extension {}: {why}", path.display());
        }
        let mut settings = self.read_settings();
        self.load_development(&mut found, &mut settings);
        let actions = self.registry.borrow_mut().reconcile(found, settings);
        self.run(actions);
        if self.remote.is_some() {
            self.send_settings();
            self.follow_broker();
        }
        self.changed();
    }

    fn load_development(self: &Rc<Self>, found: &mut discovery::Found, settings: &mut Settings) {
        let mut sessions = self.development.borrow_mut();
        sessions.retain(|id, _| {
            !settings.disable_user_extensions && !found.extensions.contains_key(id)
        });
        if let Some(dir) = self.dev_dir.borrow().as_ref() {
            for path in dev::pending(dir) {
                let (installed, mut lease) = match dev::accept(&path) {
                    Ok(session) => session,
                    Err(error) => {
                        eprintln!("tuna-shell-gtk: extension development request: {error}");
                        continue;
                    }
                };
                let id = &installed.manifest.id;
                if settings.disable_user_extensions {
                    lease.reject("User extensions are disabled");
                } else if found.extensions.contains_key(id) || sessions.contains_key(id) {
                    lease.reject(
                        "An extension with this ID is already installed or under development",
                    );
                } else if lease.accept().is_ok() {
                    let weak = Rc::downgrade(self);
                    let id = id.clone();
                    let session_id = id.clone();
                    lease.on_disconnect(move || {
                        if let Some(host) = weak.upgrade() {
                            host.development.borrow_mut().remove(&session_id);
                            host.reload();
                        }
                    });
                    sessions.insert(id, Development { installed, lease });
                }
            }
        }
        for (id, session) in sessions.iter() {
            settings.developing.insert(id.clone());
            found
                .extensions
                .insert(id.clone(), session.installed.clone());
        }
    }

    /// Carry GNOME Shell's `enabled-extensions` over once
    /// (`gnome-migrated`): only a list the *user* set counts. An image's
    /// default (a gschema override or system dconf, as Ohio sets for its
    /// GNOME heritage) is the image's choice, not the user's, so it never
    /// overrides `org.tuna.shell.extensions` defaults; the dock reads
    /// GNOME's list the same way. With GNOME's schema installed that is
    /// its `user_value`; without it, `dconf read` compared with
    /// `dconf read -d` (the system default).
    fn migrate_gnome_once(self: &Rc<Self>, done: impl FnOnce() + 'static) {
        let Some(settings) = self.settings.clone() else {
            done();
            return;
        };
        if settings.boolean("gnome-migrated") {
            done();
            return;
        }
        if let Some(shell) = crate::settings("org.gnome.shell") {
            let has_key = shell
                .settings_schema()
                .is_some_and(|schema| schema.has_key("enabled-extensions"));
            let user = has_key
                .then(|| shell.user_value("enabled-extensions"))
                .flatten()
                .and_then(|value| value.get::<Vec<String>>());
            apply_gnome_migration(
                &settings,
                || discovery::discover(&discovery::default_dirs()),
                user.as_deref(),
            );
            done();
            return;
        }
        let Ok(process) = gio::Subprocess::newv(
            &[
                std::ffi::OsStr::new("/bin/sh"),
                std::ffi::OsStr::new("-c"),
                std::ffi::OsStr::new(
                    "dconf read /org/gnome/shell/enabled-extensions; echo '#'; \
                     dconf read -d /org/gnome/shell/enabled-extensions",
                ),
            ],
            gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE,
        ) else {
            apply_gnome_migration(
                &settings,
                || discovery::discover(&discovery::default_dirs()),
                None,
            );
            done();
            return;
        };
        process.communicate_utf8_async(None, gio::Cancellable::NONE, move |result| {
            let out = match result {
                Ok((Some(out), _)) => out.to_string(),
                _ => String::new(),
            };
            let (read, default) = out.split_once("#\n").unwrap_or((out.as_str(), ""));
            let user = user_gnome_list(read, default);
            apply_gnome_migration(
                &settings,
                || discovery::discover(&discovery::default_dirs()),
                user.as_deref(),
            );
            done();
        });
    }

    fn run(self: &Rc<Self>, actions: Vec<Action>) {
        for action in actions {
            match action {
                // The broker launches and stops what `send_settings` lists,
                // and `stop` finds no connection of the shell's to those.
                Action::Launch { id, .. } if self.remote_for(&id).is_some() => {}
                Action::Launch { id, generation } => self.launch(&id, generation),
                Action::Stop { id, generation } => self.stop(&id, generation),
                Action::RestartAfter {
                    id,
                    generation,
                    delay,
                } => {
                    let weak = Rc::downgrade(self);
                    glib::timeout_add_local_once(delay, move || {
                        if let Some(host) = weak.upgrade() {
                            let actions = host.registry.borrow_mut().restart_due(&id, generation);
                            host.run(actions);
                            host.changed();
                        }
                    });
                }
                Action::Notice { id, title, body } => self.notice(&id, &title, &body),
                Action::TrayRules(rules) => crate::tray::set_superseding(rules),
            }
        }
        if self.remote.is_some() {
            // `send_settings` sees to them: the broker's stay while one
            // restarts.
            return;
        }
        let registry = self.registry.borrow();
        self.binary_watches.borrow_mut().retain(|id, _| {
            registry.entry(id).is_some_and(|entry| {
                entry.developing || matches!(entry.state, State::Starting | State::Running)
            })
        });
    }

    fn launch(self: &Rc<Self>, id: &str, generation: u64) {
        let Some(entry) = self.registry.borrow().entry(id).cloned() else {
            return;
        };
        let manifest = &entry.installed.manifest;
        let revoked = self.registry.borrow().revoked(id);
        self.watch_binary(id, &manifest.exec);
        let launched = match self.development.borrow().get(id) {
            Some(session) => session
                .lease
                .stderr()
                .and_then(|stderr| supervisor::launch_with_stderr(manifest, stderr)),
            None => supervisor::launch(manifest),
        };
        let launched = match launched {
            Ok(launched) => launched,
            Err(e) => {
                let id = id.to_owned();
                let weak = Rc::downgrade(self);
                // Report on the next turn, as a crash would be.
                glib::idle_add_local_once(move || {
                    if let Some(host) = weak.upgrade() {
                        host.fault(
                            &id,
                            generation,
                            Fault::Exited(format!("could not start: {e}")),
                        );
                    }
                });
                return;
            }
        };
        tuna_shell_host::app_scope::place_extension(id, launched.child.id());
        let (out_tx, out_rx) = mpsc::sync_channel::<Vec<u8>>(MAX_QUEUED_EVENTS);
        match launched.socket.try_clone() {
            Ok(writer) => spawn_writer(writer, out_rx),
            Err(e) => eprintln!("tuna-shell-gtk: extension {id}: {e}"),
        }
        spawn_reader(launched.socket, id.to_owned(), generation, self.tx.clone());
        self.conns.borrow_mut().insert(
            id.to_owned(),
            Conn {
                generation,
                session: Session::new(manifest, &revoked, Instant::now()),
                child: Some(launched.child),
                sandbox: launched.sandbox,
                proxy: launched.proxy,
                out: out_tx,
                enabled_seq: {
                    let seq = self.next_seq.get() + 1;
                    self.next_seq.set(seq);
                    seq
                },
            },
        );
        let weak = Rc::downgrade(self);
        let id = id.to_owned();
        glib::timeout_add_seconds_local_once(HELLO_TIMEOUT_SECONDS as u32, move || {
            let Some(host) = weak.upgrade() else { return };
            let waiting = host
                .conns
                .borrow()
                .get(&id)
                .is_some_and(|c| c.generation == generation && !c.session.welcomed());
            if waiting {
                host.fault(&id, generation, Fault::HelloTimeout);
            }
        });
        self.changed();
    }

    /// Close a connection: remove what it drew, ask it to stop, and end
    /// the process off the main loop.
    fn stop(&self, id: &str, generation: u64) {
        let conn = {
            let mut conns = self.conns.borrow_mut();
            match conns.get(id) {
                Some(c) if c.generation == generation => conns.remove(id),
                _ => None,
            }
        };
        let Some(mut conn) = conn else { return };
        let surface = self.surfaces.borrow_mut().remove(id).unwrap_or_default();
        for (_, drawn) in surface.drawn {
            self.undraw(drawn);
        }
        if let Some(status) = surface.status {
            self.system.remove(&status);
        }
        self.relayout();
        self.search_update(SearchUpdate::Gone { extension: id });
        let _ = conn.out.try_send(encode(&Event::Shutdown));
        drop(conn.out);
        if let Some(mut child) = conn.child.take() {
            let proxy = conn.proxy.take();
            std::thread::spawn(move || {
                // Its buses stay up until it has ended.
                let _proxy = proxy;
                // A grace period to exit on Shutdown, then SIGKILL.
                for _ in 0..20 {
                    if matches!(child.try_wait(), Ok(Some(_))) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                let _ = child.kill();
                let _ = child.wait();
            });
        }
    }

    /// "“X” was turned off", with Restart (a fresh budget, as the
    /// Extensions window's button) and Details (the Extensions window at
    /// that extension, with its logs).
    fn notice(self: &Rc<Self>, id: &str, title: &str, body: &str) {
        // About no one extension (safe mode): nothing to restart or show.
        if id.is_empty() {
            if let Some(notify) = self.notify.as_ref() {
                notify.post("Extensions", NOTICE_ICON, title, body);
            }
            return;
        }
        let _ = tuna_extension::journal::line(
            id,
            tuna_extension::journal::WARNING,
            &format!("tuna-shell-gtk: {title}"),
        );
        let Some(notify) = self.notify.as_ref() else {
            return;
        };
        let actions = [
            ("restart".to_owned(), "Restart".to_owned()),
            ("details".to_owned(), "Details".to_owned()),
        ];
        let Some(notice) = notify.post_with_actions(
            "Extensions",
            NOTICE_ICON,
            title,
            body,
            &actions,
            tuna_shell_host::notifications::Urgency::Normal,
            None,
        ) else {
            return;
        };
        let weak = Rc::downgrade(self);
        let restart_id = id.to_owned();
        notify.on_notification_action(
            notice,
            "restart",
            Rc::new(move || {
                if let Some(host) = weak.upgrade() {
                    host.manual_restart(&restart_id);
                }
            }),
        );
        let details_id = id.to_owned();
        notify.on_notification_action(
            notice,
            "details",
            Rc::new(move || open_extensions_window(&details_id)),
        );
    }

    /// Restart in the Extensions window or a notice: a fresh budget.
    fn manual_restart(self: &Rc<Self>, id: &str) {
        // The broker has every extension it runs but those held back, which
        // it starts once they are listed.
        let remote = self.remote_for(id);
        let listed = remote.is_some_and(|remote| remote.borrow().allows(id));
        if let Some(remote) = remote.filter(|_| listed) {
            let request = FromShell::Restart {
                extension: id.to_owned(),
            };
            if !remote.borrow_mut().send(&request) {
                eprintln!(
                    "tuna-shell-gtk: extension {id}: not restarted: no link to the extension \
                     broker"
                );
                return;
            }
        }
        let actions = self.registry.borrow_mut().manual_restart(id);
        self.run(actions);
        if remote.is_some() && !listed {
            self.send_settings();
            self.follow_broker();
        }
        self.changed();
    }

    fn fault(self: &Rc<Self>, id: &str, generation: u64, fault: Fault) {
        let sandbox = self
            .conns
            .borrow()
            .get(id)
            .map(|c| c.sandbox.describe())
            .unwrap_or_else(|| "no connection".into());
        let actions = self
            .registry
            .borrow_mut()
            .failed(id, generation, &fault, Instant::now());
        if actions.is_empty() {
            return;
        }
        eprintln!("tuna-shell-gtk: extension {id} {fault} ({sandbox})");
        // The extension's own log (its journal identifier) says why the
        // shell stopped it, beside what the extension printed.
        let _ = tuna_extension::journal::line(
            id,
            tuna_extension::journal::WARNING,
            &format!("tuna-shell-gtk: the extension {fault}"),
        );
        if let Some(dev) = self.development.borrow().get(id) {
            dev.lease
                .report_failure(&format!("tuna-extensions: {id} {fault}"));
        }
        self.run(actions);
        self.changed();
    }

    fn send(self: &Rc<Self>, id: &str, event: &Event) {
        let result = {
            let conns = self.conns.borrow();
            let Some(conn) = conns.get(id) else { return };
            (conn.generation, conn.out.try_send(encode(event)))
        };
        if let (generation, Err(mpsc::TrySendError::Full(_))) = result {
            self.fault(
                id,
                generation,
                Fault::Exited("stopped reading its events".into()),
            );
        }
    }

    fn heartbeat(self: &Rc<Self>) {
        let pings: Vec<(String, u64, Result<Event, Fault>)> = self
            .conns
            .borrow_mut()
            .iter_mut()
            .filter(|(_, c)| c.session.welcomed())
            .map(|(id, c)| (id.clone(), c.generation, c.session.ping()))
            .collect();
        for (id, generation, ping) in pings {
            match ping {
                Ok(event) => self.send(&id, &event),
                Err(fault) => self.fault(&id, generation, fault),
            }
        }
        self.send_status(Instant::now());
    }

    /// Read the subscribed topics and send each extension what it is
    /// owed. Nothing is read without a subscriber.
    fn send_status(self: &Rc<Self>, now: Instant) {
        let topics: Vec<Topic> = self
            .conns
            .borrow()
            .values()
            .flat_map(|c| c.session.topics())
            .collect();
        if topics.is_empty() {
            return;
        }
        let readings = self.monitor.borrow_mut().read(&topics, now);
        let due: Vec<(String, Vec<Event>)> = self
            .conns
            .borrow_mut()
            .iter_mut()
            .map(|(id, c)| (id.clone(), c.session.status_due(&readings, now)))
            .collect();
        for (id, events) in due {
            for event in &events {
                self.send(&id, event);
            }
        }
    }

    fn frame(self: &Rc<Self>, id: &str, generation: u64, frame: &[u8]) {
        self.frame_at(id, generation, frame, Instant::now());
    }

    /// [`Self::frame`] with the clock the broker sees. The headless
    /// extension tests advance it so a long hostile sequence does not
    /// trip the per-second rate limit.
    fn frame_at(self: &Rc<Self>, id: &str, generation: u64, frame: &[u8], now: Instant) {
        let outcome = {
            let mut conns = self.conns.borrow_mut();
            let Some(conn) = conns.get_mut(id).filter(|c| c.generation == generation) else {
                return;
            };
            conn.session.handle_frame(frame, now)
        };
        match outcome {
            Err(fault) => self.fault(id, generation, fault),
            Ok(Outcome::Nothing) => {}
            Ok(Outcome::Welcome(event)) => {
                // Before the extension can react to the welcome.
                if let Some(dev) = self.development.borrow().get(id) {
                    dev.lease.report_welcome(id, &event);
                }
                self.send(id, &event);
                let actions = self.registry.borrow_mut().welcomed(id, generation);
                self.run(actions);
                self.changed();
            }
            Ok(Outcome::Subscribed) => self.send_status(now),
            Ok(Outcome::Reply(event)) => self.send(id, &event),
            Ok(Outcome::SearchResults(results)) => {
                self.mark(id);
                self.search_update(SearchUpdate::Results {
                    extension: id,
                    results: &results,
                });
            }
            Ok(Outcome::Notify {
                title,
                body,
                icon,
                id: key,
                actions,
            }) => {
                self.show_notification(id, &title, &body, &icon, &key, &actions);
            }
            Ok(Outcome::Removed(key)) => {
                self.mark(id);
                self.remove_drawn(id, &key);
            }
            Ok(Outcome::Upsert(key)) => {
                self.mark(id);
                self.draw(id, &key);
            }
        }
    }

    /// Show a notification from `id`; `key` is empty for one it will not
    /// replace or hear about.
    fn show_notification(
        self: &Rc<Self>,
        id: &str,
        title: &str,
        body: &str,
        icon: &str,
        key: &str,
        actions: &[NotifyAction],
    ) {
        self.mark(id);
        let name = self.display_name(id);
        let icon = if icon.is_empty() { NOTICE_ICON } else { icon };
        // The headless test host has no notification surface.
        let Some(notify) = self.notify.as_ref() else {
            return;
        };
        if key.is_empty() {
            notify.post(&name, icon, title, body);
            return;
        }
        // A resend with the same key replaces the live one.
        let slot = (id.to_owned(), key.to_owned());
        let replaces = self.notices.borrow().get(&slot).copied();
        if let Some(old) = replaces {
            notify.drop_notification_actions(old);
        }
        let listed: Vec<(String, String)> = actions
            .iter()
            .map(|a| (a.id.clone(), a.label.clone()))
            .collect();
        let posted = notify.post_with_actions(
            &name,
            icon,
            title,
            body,
            &listed,
            tuna_shell_host::notifications::Urgency::Normal,
            replaces,
        );
        let Some(notice) = posted else { return };
        self.notices.borrow_mut().insert(slot, notice);
        for action in actions {
            let host = Rc::downgrade(self);
            let (owner, key, action) = (id.to_owned(), key.to_owned(), action.id.clone());
            notify.on_notification_action(
                notice,
                &action.clone(),
                Rc::new(move || {
                    if let Some(host) = host.upgrade() {
                        host.notification_action(&owner, &key, &action);
                    }
                }),
            );
        }
    }

    /// `id`'s data is being applied or drawn: name it in the breadcrumb
    /// until [`crash_guard::WINDOW`] after its last change.
    fn mark(self: &Rc<Self>, id: &str) {
        self.breadcrumb.borrow_mut().touch(id, Instant::now());
        if !self.breadcrumb_timer.replace(true) {
            self.arm_breadcrumb_expiry(crash_guard::WINDOW);
        }
    }

    fn arm_breadcrumb_expiry(self: &Rc<Self>, after: Duration) {
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(after, move || {
            let Some(host) = weak.upgrade() else { return };
            let now = Instant::now();
            let next = host.breadcrumb.borrow_mut().expire(now);
            match next {
                Some(next) => host.arm_breadcrumb_expiry(next.saturating_duration_since(now)),
                None => host.breadcrumb_timer.set(false),
            }
        });
    }

    fn undraw(&self, drawn: Drawn) {
        match drawn {
            Drawn::Panel {
                widget, popover, ..
            } => {
                if let Some(popover) = popover {
                    popover.popdown();
                }
                if let Some(parent) = widget.parent().and_downcast::<gtk::Box>() {
                    parent.remove(&widget);
                }
            }
            Drawn::Toggle { tile, .. } => {
                if let Some(qs) = self.qs.borrow().as_ref() {
                    (qs.remove)(&tile.outer);
                }
            }
            Drawn::Status { image } => {
                if let Some(status) = image.parent().and_downcast::<gtk::Box>() {
                    status.remove(&image);
                }
            }
        }
    }

    /// Draw or update the contribution `key` of `id`.
    fn draw(self: &Rc<Self>, id: &str, key: &str) {
        let contribution = {
            let conns = self.conns.borrow();
            conns
                .get(id)
                .and_then(|conn| conn.session.contribution(key).cloned())
        };
        if let Some(contribution) = contribution {
            self.draw_contribution(id, key, contribution);
        }
    }

    fn draw_contribution(self: &Rc<Self>, id: &str, key: &str, contribution: Contribution) {
        let old = self.take_drawn(id, key);
        // A decoration draws nothing of its own: the shell's control
        // takes the winning claim.
        if matches!(contribution, Contribution::Decoration { .. }) {
            self.refresh_decorations();
            return;
        }
        let drawn = match (contribution, old) {
            (
                Contribution::Indicator {
                    icon,
                    label,
                    tooltip,
                    tone,
                    area: IndicatorArea::Panel,
                },
                Some(Drawn::Panel {
                    widget,
                    image,
                    label: text,
                    list: None,
                    popover: None,
                    placement: None,
                }),
            ) => {
                set_panel(&widget, &image, &text, &icon, &label, &tooltip);
                set_panel_tone(&widget, &image, tone, &label, &tooltip);
                Drawn::Panel {
                    widget,
                    image,
                    label: text,
                    list: None,
                    popover: None,
                    placement: None,
                }
            }
            (
                Contribution::PanelMenu {
                    icon,
                    label,
                    tooltip,
                    items,
                    placement,
                    tone,
                },
                Some(Drawn::Panel {
                    widget,
                    image,
                    label: text,
                    list: Some(list),
                    popover: Some(popover),
                    placement: drawn_at,
                }),
            ) if placement == drawn_at => {
                set_panel(&widget, &image, &text, &icon, &label, &tooltip);
                set_panel_tone(&widget, &image, tone, &label, &tooltip);
                self.fill_menu(&list, id, key, &items, Some(&popover), None);
                Drawn::Panel {
                    widget,
                    image,
                    label: text,
                    list: Some(list),
                    popover: Some(popover),
                    placement,
                }
            }
            (
                Contribution::Toggle {
                    title,
                    subtitle,
                    icon,
                    active,
                    items,
                    tone,
                    ..
                },
                Some(Drawn::Toggle {
                    tile,
                    menu,
                    list,
                    title: old_title,
                }),
            ) if old_title == title && list.is_some() == !items.is_empty() => {
                tile.icon.set_icon_name(Some(&icon));
                set_tone(&tile.icon, &tile.button, tone, "");
                tile.show_state(active, (!subtitle.is_empty()).then_some(subtitle.as_str()));
                if let (Some(list), Some(menu)) = (list.as_ref(), menu.as_ref()) {
                    menu.header_icon.set_icon_name(Some(&icon));
                    self.fill_menu(list, id, key, &items, None, Some(menu));
                }
                Drawn::Toggle {
                    tile,
                    menu,
                    list,
                    title,
                }
            }
            (
                Contribution::Indicator {
                    icon,
                    label,
                    tooltip,
                    tone,
                    area: IndicatorArea::QuickSettings,
                },
                Some(Drawn::Status { image }),
            ) => {
                set_status(&image, &icon, &label, &tooltip);
                set_tone(&image, &image, tone, "");
                Drawn::Status { image }
            }
            (contribution, old) => {
                if let Some(old) = old {
                    self.undraw(old);
                }
                match self.build(id, key, contribution) {
                    Some(drawn) => drawn,
                    None => return,
                }
            }
        };
        {
            let mut surfaces = self.surfaces.borrow_mut();
            let surface = surfaces.entry(id.to_owned()).or_default();
            surface.drawn.insert(key.to_owned(), drawn);
            surface.order_status();
        }
        self.relayout();
    }

    fn take_drawn(&self, id: &str, key: &str) -> Option<Drawn> {
        self.surfaces.borrow_mut().get_mut(id)?.drawn.remove(key)
    }

    fn remove_drawn(&self, id: &str, key: &str) {
        if let Some(drawn) = self.take_drawn(id, key) {
            self.undraw(drawn);
        }
        self.relayout();
    }

    fn build(self: &Rc<Self>, id: &str, key: &str, c: Contribution) -> Option<Drawn> {
        match c {
            Contribution::Decoration { .. } => None,
            Contribution::Indicator {
                icon,
                label,
                tooltip,
                tone,
                area: IndicatorArea::QuickSettings,
            } => {
                let mut surfaces = self.surfaces.borrow_mut();
                let surface = surfaces.entry(id.to_owned()).or_default();
                let status = surface.status.get_or_insert_with(|| {
                    let status = gtk::Box::new(gtk::Orientation::Horizontal, 4);
                    self.system.append(&status);
                    status
                });
                let image = gtk::Image::new();
                image.add_css_class("system-status-icon");
                set_status(&image, &icon, &label, &tooltip);
                set_tone(&image, &image, tone, "");
                status.append(&image);
                Some(Drawn::Status { image })
            }
            Contribution::Indicator {
                icon,
                label,
                tooltip,
                tone,
                area: IndicatorArea::Panel,
            } => {
                let (content, image, text) = panel_content();
                let button = gtk::Button::builder().child(&content).build();
                button.add_css_class("panel-button");
                button.add_css_class("flat");
                set_panel(button.upcast_ref(), &image, &text, &icon, &label, &tooltip);
                set_panel_tone(button.upcast_ref(), &image, tone, &label, &tooltip);
                let (weak, id, key) = (Rc::downgrade(self), id.to_owned(), key.to_owned());
                button.connect_clicked(move |_| {
                    if let Some(host) = weak.upgrade() {
                        host.press(&id, &key, false);
                    }
                });
                self.panel.append(&button);
                Some(Drawn::Panel {
                    widget: button.upcast(),
                    image,
                    label: text,
                    list: None,
                    popover: None,
                    placement: None,
                })
            }
            Contribution::PanelMenu {
                icon,
                label,
                tooltip,
                items,
                placement,
                tone,
            } => {
                let (content, image, text) = panel_content();
                let popover = crate::transient::MenuPopover::new_popover();
                popover.add_css_class("tuna-shell-popover");
                popover.add_css_class("tuna-tray-menu");
                popover.set_has_arrow(false);
                let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
                list.add_css_class("popup-menu-content");
                popover.set_child(Some(&list));
                let list = menu_rows::MenuList::new(list);
                let name = if label.is_empty() { &tooltip } else { &label };
                let button = crate::panel_menu_button(&content, name, &popover);
                set_panel(button.upcast_ref(), &image, &text, &icon, &label, &tooltip);
                set_panel_tone(button.upcast_ref(), &image, tone, &label, &tooltip);
                self.fill_menu(&list, id, key, &items, Some(&popover), None);
                self.place(button.upcast_ref(), placement);
                Some(Drawn::Panel {
                    widget: button.upcast(),
                    image,
                    label: text,
                    list: Some(list),
                    popover: Some(popover),
                    placement,
                })
            }
            Contribution::Toggle {
                title,
                subtitle,
                icon,
                active,
                menu_title,
                items,
                tone,
            } => {
                let hooks = self.qs.borrow();
                let hooks = hooks.as_ref()?;
                let sub = (!subtitle.is_empty()).then_some(subtitle.as_str());
                let (tile, menu, list) = if items.is_empty() {
                    (crate::qs_tile(&icon, &title, sub), None, None)
                } else {
                    let heading = if menu_title.is_empty() {
                        &title
                    } else {
                        &menu_title
                    };
                    let menu = crate::QsMenu::new(&icon, heading);
                    let list = menu_rows::MenuList::new(menu.list());
                    let tile = crate::qs_menu_tile(&icon, &title, sub, &menu);
                    self.fill_menu(&list, id, key, &items, None, Some(&menu));
                    (tile, Some(menu), Some(list))
                };
                set_tone(&tile.icon, &tile.button, tone, "");
                tile.show_state(active, sub);
                let (weak, owner, k) = (Rc::downgrade(self), id.to_owned(), key.to_owned());
                tile.on_user_toggle(move |active| {
                    if let Some(host) = weak.upgrade() {
                        host.press(&owner, &k, active);
                    }
                });
                (hooks.add)(&toggle_id(id, key), &title, &tile, menu.as_ref());
                Some(Drawn::Toggle {
                    tile,
                    menu,
                    list,
                    title,
                })
            }
        }
    }

    /// (Re)fill a menu's rows.
    fn fill_menu(
        self: &Rc<Self>,
        list: &menu_rows::MenuList,
        id: &str,
        key: &str,
        items: &[MenuItem],
        popover: Option<&gtk::Popover>,
        qs_menu: Option<&crate::QsMenu>,
    ) {
        if list.update(items) {
            return;
        }
        list.clear(items);
        let menu = Menu {
            host: self,
            id,
            key,
            popover,
            rows: list,
            class: if qs_menu.is_some() {
                "qs-menu-item"
            } else {
                "popup-menu-item"
            },
            separator: if qs_menu.is_some() {
                "qs-menu-separator"
            } else {
                "popup-separator-menu-item-separator"
            },
        };
        menu.fill(&list.list, items, "");
    }

    fn press(self: &Rc<Self>, id: &str, key: &str, active: bool) {
        self.mark(id);
        if let Some(remote) = self.remote_for(id) {
            remote.borrow_mut().send(&FromShell::Press {
                extension: id.to_owned(),
                key: key.to_owned(),
                active,
            });
            return;
        }
        let event = self
            .conns
            .borrow()
            .get(id)
            .and_then(|c| c.session.press(key, active));
        if let Some(event) = event {
            self.send(id, &event);
        }
    }

    fn notification_action(self: &Rc<Self>, id: &str, notification: &str, action: &str) {
        if let Some(remote) = self.remote_for(id) {
            remote.borrow_mut().send(&FromShell::NotificationAction {
                extension: id.to_owned(),
                id: notification.to_owned(),
                action: action.to_owned(),
            });
            return;
        }
        let event = self
            .conns
            .borrow()
            .get(id)
            .and_then(|c| c.session.notification_action(notification, action));
        if let Some(event) = event {
            self.send(id, &event);
        }
    }

    /// The user chose a row (`value` is a slider's). What the row asks
    /// of the shell (copy, app grid) happens here, on their action only.
    fn menu_item(self: &Rc<Self>, id: &str, key: &str, item: &str, value: Option<u8>) {
        self.mark(id);
        let row_asks = |row: Option<&MenuItem>| {
            (
                row.map(|r| r.copy.clone()).unwrap_or_default(),
                row.is_some_and(|r| r.show_applications),
            )
        };
        let (event, (copy, apps)) = if let Some(remote) = self.remote_for(id) {
            let mut remote = remote.borrow_mut();
            let row = remote.contribution(id, key).and_then(|c| c.item(item));
            let asks = row_asks(row);
            remote.send(&FromShell::MenuItem {
                extension: id.to_owned(),
                key: key.to_owned(),
                item: item.to_owned(),
                value,
            });
            (None, asks)
        } else {
            let conns = self.conns.borrow();
            let Some(conn) = conns.get(id) else { return };
            (
                conn.session.menu_item(key, item, value),
                row_asks(conn.session.row(key, item)),
            )
        };
        if !copy.is_empty() {
            if let Some(display) = gtk::gdk::Display::default() {
                display.clipboard().set_text(&copy);
            }
        }
        if apps {
            let show = self.show_applications.borrow().clone();
            if let Some(show) = show {
                show();
            }
        }
        if let Some(event) = event {
            self.send(id, &event);
        }
    }

    // --- org.tuna.Shell.Extensions ------------------------------------

    /// The state the Extensions window lists.
    pub fn list_json(&self) -> String {
        let registry = self.registry.borrow();
        let conns = self.conns.borrow();
        let owners = self.decoration_owners();
        let mut list: Vec<serde_json::Value> = registry
            .entries()
            .values()
            .map(|e| {
                let m = &e.installed.manifest;
                let revoked = registry.revoked(&m.id);
                let remote = self.remote_for(&m.id);
                let running = remote.is_some() && e.state == State::Running;
                let granted: Vec<&str> = if running {
                    let granted = m.capabilities.difference(&revoked);
                    granted.map(|c| c.as_str()).collect()
                } else {
                    conns
                        .get(&m.id)
                        .map(|c| c.session.granted().iter().map(|c| c.as_str()).collect())
                        .unwrap_or_default()
                };
                let sandbox_status = conns
                    .get(&m.id)
                    .map(|c| c.sandbox)
                    .or_else(|| remote?.borrow().sandbox(&m.id))
                    .map(|status| status.describe())
                    .unwrap_or_else(|| {
                        if running {
                            "not reported by the extension broker".to_owned()
                        } else {
                            "not sandboxed".to_owned()
                        }
                    });
                // Who owns each decoratable anchor, for extensions that
                // may decorate at all.
                let anchors: Vec<serde_json::Value> =
                    if m.capabilities.contains(&Capability::DecorateShell) {
                        Anchor::ALL
                            .iter()
                            .map(|a| {
                                serde_json::json!({
                                    "anchor": a.as_str(),
                                    "label": a.label(),
                                    "owner": owners.get(a).map(|c| c.extension_name.clone()),
                                    "mine": owners.get(a).is_some_and(|c| c.extension_id == m.id),
                                })
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };
                serde_json::json!({
                    "id": m.id,
                    "name": m.name,
                    "description": m.description,
                    "license": m.license,
                    "url": m.url,
                    "path": e.installed.path,
                    "origin": if e.developing { "development" } else if e.installed.origin == Origin::System { "system" } else { "user" },
                    "enabled": e.enabled,
                    "state": e.state.name(),
                    "error": e.state.held().map(str::to_owned).or_else(|| e.last_error.clone()),
                    "capabilities": m.capabilities.iter().map(|c| serde_json::json!({
                        "name": c.as_str(),
                        "description": m.describe(*c),
                        "sensitive": c.sensitive(),
                        "revoked": revoked.contains(c),
                    })).collect::<Vec<_>>(),
                    "granted": granted,
                    "sandbox": m.sandbox.as_ref().map(|sandbox| serde_json::json!({
                        "fs_read": sandbox.fs_read,
                        "fs_write": sandbox.fs_write,
                        "net_connect": sandbox.net_connect,
                        "dbus_talk": sandbox.dbus_talk,
                    })),
                    "sandbox_status": sandbox_status,
                    // Who owns each decoratable anchor, for extensions
                    // that may decorate at all.
                    "anchors": anchors,
                })
            })
            .collect();
        for (path, why) in registry.problems() {
            list.push(serde_json::json!({
                "path": path,
                "state": "invalid",
                "error": why,
            }));
        }
        serde_json::Value::Array(list).to_string()
    }

    fn changed(&self) {
        if let Some(conn) = self.bus.borrow().as_ref() {
            let _ = conn.emit_signal(None, BUS_PATH, BUS_NAME, "Changed", None);
        }
    }

    fn serve_dbus(self: &Rc<Self>) {
        let Ok(node) = gio::DBusNodeInfo::for_xml(XML) else {
            return;
        };
        let Some(info) = node.lookup_interface(BUS_NAME) else {
            return;
        };
        let weak = Rc::downgrade(self);
        // Owned for the session: the id is never released.
        let _owner = gio::bus_own_name(
            gio::BusType::Session,
            BUS_NAME,
            gio::BusNameOwnerFlags::NONE,
            move |conn, _| {
                let Some(host) = weak.upgrade() else { return };
                *host.bus.borrow_mut() = Some(conn.clone());
                let weak = weak.clone();
                let registered = conn
                    .register_object(BUS_PATH, &info)
                    .method_call(move |_, _, _, _, method, params, invocation| {
                        let Some(host) = weak.upgrade() else {
                            invocation.return_dbus_error(
                                "org.freedesktop.DBus.Error.Failed",
                                "the shell is shutting down",
                            );
                            return;
                        };
                        match method {
                            "List" => {
                                invocation.return_value(Some(&(host.list_json(),).to_variant()))
                            }
                            "Restart" => {
                                let id = params.child_value(0).str().unwrap_or("").to_owned();
                                crash_guard::release(host.guard_dir.as_deref(), &id);
                                host.manual_restart(&id);
                                invocation.return_value(None);
                            }
                            "Reload" => {
                                host.reload();
                                invocation.return_value(None);
                            }
                            _ => invocation.return_dbus_error(
                                "org.freedesktop.DBus.Error.UnknownMethod",
                                method,
                            ),
                        }
                    })
                    .build();
                if let Err(e) = registered {
                    eprintln!("tuna-shell-gtk: {BUS_PATH}: {e}");
                }
            },
            |_, _| {},
            |_, _| eprintln!("tuna-shell-gtk: {BUS_NAME} is owned elsewhere"),
        );
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        if let Some(source) = self.watch_timeout.take() {
            source.remove();
        }
    }
}

fn encode(event: &Event) -> Vec<u8> {
    let mut frame = Vec::new();
    // Events are small and shell-built: they always fit a frame.
    let _ = tuna_extension::protocol::write_frame(&mut frame, event);
    frame
}

/// One menu being filled.
#[derive(Clone, Copy)]
struct Menu<'a> {
    host: &'a Rc<Host>,
    id: &'a str,
    key: &'a str,
    popover: Option<&'a gtk::Popover>,
    rows: &'a menu_rows::MenuList,
    class: &'static str,
    separator: &'static str,
}

impl Menu<'_> {
    /// Append the rows whose submenu is `parent` to `list`.
    fn fill(&self, list: &gtk::Box, items: &[MenuItem], parent: &str) {
        let mut rows = items.iter().filter(|i| i.parent == parent).peekable();
        while let Some(item) = rows.next() {
            match item.kind {
                MenuItemKind::Separator => {
                    let separator = gtk::Separator::new(gtk::Orientation::Horizontal);
                    separator.add_css_class(self.separator);
                    list.append(&separator);
                }
                MenuItemKind::Header => {
                    let label = gtk::Label::new(Some(&item.label));
                    label.set_xalign(0.0);
                    label.add_css_class("dimmed");
                    label.add_css_class("tuna-extension-menu-header");
                    list.append(&label);
                }
                MenuItemKind::Action | MenuItemKind::Check | MenuItemKind::Radio => {
                    list.append(&self.row(item));
                }
                MenuItemKind::Switch => {
                    let (button, live) = menu_rows::switch(item, self.class);
                    let choose = self.choose(item);
                    button.connect_clicked(move |_| choose());
                    list.append(&button);
                    self.rows.keep(&item.id, live);
                }
                MenuItemKind::Progress => {
                    let (row, live) = menu_rows::progress(item);
                    list.append(&row);
                    self.rows.keep(&item.id, live);
                }
                MenuItemKind::Submenu => self.submenu(list, items, item),
                MenuItemKind::Slider => list.append(&self.slider(item)),
                MenuItemKind::Segment => {
                    let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                    row.add_css_class("linked");
                    row.add_css_class("tuna-extension-segments");
                    row.set_halign(gtk::Align::Center);
                    row.append(&self.segment(item));
                    while let Some(next) = rows.next_if(|i| i.kind == MenuItemKind::Segment) {
                        row.append(&self.segment(next));
                    }
                    list.append(&row);
                }
                MenuItemKind::Gauge => {
                    let row = gtk::Box::new(gtk::Orientation::Horizontal, 18);
                    row.add_css_class("tuna-extension-gauges");
                    row.set_halign(gtk::Align::Center);
                    row.append(&gauge(item));
                    while let Some(next) = rows.next_if(|i| i.kind == MenuItemKind::Gauge) {
                        row.append(&gauge(next));
                    }
                    list.append(&row);
                }
            }
        }
    }

    fn choose(&self, item: &MenuItem) -> impl Fn() + 'static {
        let (weak, id, key, row) = (
            Rc::downgrade(self.host),
            self.id.to_owned(),
            self.key.to_owned(),
            item.id.clone(),
        );
        let popover = self.popover.cloned();
        move || {
            if let Some(popover) = popover.as_ref() {
                popover.popdown();
            }
            if let Some(host) = weak.upgrade() {
                host.menu_item(&id, &key, &row, None);
            }
        }
    }

    fn row(&self, item: &MenuItem) -> gtk::Button {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        if !item.icon.is_empty() {
            let icon = gtk::Image::from_icon_name(&item.icon);
            icon.add_css_class("popup-menu-icon");
            row.append(&icon);
        }
        row.append(&menu_rows::text(item));
        if !item.detail_icon.is_empty() {
            let icon = gtk::Image::from_icon_name(&item.detail_icon);
            icon.add_css_class("popup-menu-icon");
            row.append(&icon);
        }
        if !item.detail.is_empty() {
            let detail = gtk::Label::new(Some(&item.detail));
            detail.add_css_class("dimmed");
            row.append(&detail);
        }
        if matches!(item.kind, MenuItemKind::Check | MenuItemKind::Radio) {
            let ornament = gtk::Image::from_icon_name(match item.kind {
                MenuItemKind::Radio => "ornament-dot-checked-symbolic",
                _ => "ornament-check-symbolic",
            });
            ornament.add_css_class("popup-menu-ornament");
            ornament.set_visible(item.checked);
            row.append(&ornament);
        }
        let button = gtk::Button::builder().child(&row).build();
        button.add_css_class(self.class);
        button.set_sensitive(item.sensitive);
        let name = if item.detail.is_empty() {
            item.label.clone()
        } else {
            format!("{}, {}", item.label, item.detail)
        };
        button.update_property(&[gtk::accessible::Property::Label(&name)]);
        menu_rows::describe(&button, item);
        if matches!(item.kind, MenuItemKind::Check | MenuItemKind::Radio) {
            button.update_state(&[gtk::accessible::State::Checked(if item.checked {
                gtk::AccessibleTristate::True
            } else {
                gtk::AccessibleTristate::False
            })]);
        }
        let choose = self.choose(item);
        button.connect_clicked(move |_| choose());
        button
    }

    /// A row that opens in place, as GNOME's `PopupSubMenuMenuItem`.
    fn submenu(&self, list: &gtk::Box, items: &[MenuItem], item: &MenuItem) {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        if !item.icon.is_empty() {
            let icon = gtk::Image::from_icon_name(&item.icon);
            icon.add_css_class("popup-menu-icon");
            row.append(&icon);
        }
        row.append(&menu_rows::text(item));
        // The row chooses nothing: it only opens.
        let arrow = gtk::Image::from_icon_name("pan-end-symbolic");
        row.append(&arrow);
        let button = gtk::Button::builder().child(&row).build();
        button.add_css_class(self.class);
        button.set_sensitive(item.sensitive);
        button.update_property(&[gtk::accessible::Property::Label(&item.label)]);
        menu_rows::describe(&button, item);
        let children = gtk::Box::new(gtk::Orientation::Vertical, 0);
        children.add_css_class("tuna-extension-submenu");
        self.fill(&children, items, &item.id);
        let slot = (self.id.to_owned(), self.key.to_owned(), item.id.clone());
        let show = {
            let (arrow, children, button) = (arrow.clone(), children.clone(), button.clone());
            move |open: bool| {
                children.set_visible(open);
                arrow.set_icon_name(Some(if open {
                    "pan-down-symbolic"
                } else {
                    "pan-end-symbolic"
                }));
                button.update_state(&[gtk::accessible::State::Expanded(Some(open))]);
            }
        };
        show(self.host.open_submenus.borrow().contains(&slot));
        let host = Rc::downgrade(self.host);
        button.connect_clicked(move |_| {
            let Some(host) = host.upgrade() else { return };
            let open = !host.open_submenus.borrow().contains(&slot);
            if open {
                host.open_submenus.borrow_mut().insert(slot.clone());
            } else {
                host.open_submenus.borrow_mut().remove(&slot);
            }
            show(open);
        });
        list.append(&button);
        list.append(&children);
    }

    fn slider(&self, item: &MenuItem) -> gtk::Box {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        row.add_css_class(self.class);
        if !item.icon.is_empty() {
            row.append(&gtk::Image::from_icon_name(&item.icon));
        }
        let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
        scale.set_value(f64::from(item.value));
        scale.set_hexpand(true);
        scale.set_width_request(180);
        scale.set_sensitive(item.sensitive);
        scale.update_property(&[gtk::accessible::Property::Label(&item.label)]);
        // Report where it came to rest, not every step of a drag.
        let pending: Rc<std::cell::Cell<Option<u8>>> = Rc::default();
        let (weak, id, key, row_id) = (
            Rc::downgrade(self.host),
            self.id.to_owned(),
            self.key.to_owned(),
            item.id.clone(),
        );
        scale.connect_value_changed(move |scale| {
            let value = scale.value().round().clamp(0.0, 100.0) as u8;
            if pending.replace(Some(value)).is_some() {
                return;
            }
            let (pending, weak) = (pending.clone(), weak.clone());
            let (id, key, row_id) = (id.clone(), key.clone(), row_id.clone());
            glib::timeout_add_local_once(Duration::from_millis(250), move || {
                if let (Some(value), Some(host)) = (pending.take(), weak.upgrade()) {
                    host.menu_item(&id, &key, &row_id, Some(value));
                }
            });
        });
        row.append(&scale);
        row
    }

    fn segment(&self, item: &MenuItem) -> gtk::ToggleButton {
        let button = gtk::ToggleButton::new();
        if item.icon.is_empty() {
            button.set_label(&item.label);
        } else {
            button.set_icon_name(&item.icon);
            button.set_tooltip_text(Some(&item.label));
        }
        button.set_active(item.checked);
        button.set_sensitive(item.sensitive);
        button.update_property(&[gtk::accessible::Property::Label(&item.label)]);
        // Unlike a row, a segment leaves the menu open (BudsLink's noise
        // control), so the result shows.
        let choose = Menu {
            popover: None,
            ..*self
        }
        .choose(item);
        button.connect_clicked(move |_| choose());
        button
    }
}

/// A battery's ring: `value` percent of a circle, its icon inside and the
/// level under it.
fn gauge(item: &MenuItem) -> gtk::Box {
    let area = gtk::DrawingArea::new();
    area.set_content_width(48);
    area.set_content_height(48);
    let level = f64::from(item.value) / 100.0;
    area.set_draw_func(move |area, cr, width, height| {
        let (x, y) = (f64::from(width) / 2.0, f64::from(height) / 2.0);
        let radius = x.min(y) - 3.0;
        let fg = area.color();
        let (r, g, b) = (
            f64::from(fg.red()),
            f64::from(fg.green()),
            f64::from(fg.blue()),
        );
        cr.set_line_width(4.0);
        cr.set_source_rgba(r, g, b, 0.25);
        cr.arc(x, y, radius, 0.0, std::f64::consts::TAU);
        let _ = cr.stroke();
        let start = -std::f64::consts::FRAC_PI_2;
        // Upstream BudsLink's: green, amber from 20% down.
        let (r, g, b) = if level > 0.20 {
            (0.20, 0.82, 0.48)
        } else {
            (0.90, 0.65, 0.04)
        };
        cr.set_source_rgb(r, g, b);
        cr.arc(x, y, radius, start, start + level * std::f64::consts::TAU);
        let _ = cr.stroke();
    });
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&area));
    if !item.icon.is_empty() {
        overlay.add_overlay(&gtk::Image::from_icon_name(&item.icon));
    }
    let column = gtk::Box::new(gtk::Orientation::Vertical, 4);
    column.append(&overlay);
    column.append(&gtk::Label::new(Some(&item.detail)));
    column.set_accessible_role(gtk::AccessibleRole::Group);
    column.update_property(&[gtk::accessible::Property::Label(&format!(
        "{}, {}",
        item.label, item.detail
    ))]);
    column
}

/// Which of `children` existing children a widget added at `position`
/// follows (`None`: it goes first), as Clutter's
/// `insert_child_at_index`: a position past the end appends.
fn insert_after(children: usize, position: u32) -> Option<usize> {
    let position = usize::try_from(position).unwrap_or(usize::MAX);
    position.min(children).checked_sub(1)
}

/// Whether a panel widget with these CSS classes is no item of its own: the
/// workspace name, its colour swatch and the position bar.
fn belongs_to_item_before(has_class: impl Fn(&str) -> bool) -> bool {
    [
        crate::workspace_names::LABEL_CLASS,
        crate::workspace_names::SWATCH_CLASS,
        crate::strip_view::CLASS,
    ]
    .into_iter()
    .any(has_class)
}

/// The panel items a placement counts, each as the index of its last
/// widget: the widgets marked in `labels` belong to the item before them
/// (`belongs_to_item_before`), so positions stay GNOME's.
fn panel_items(labels: &[bool]) -> Vec<usize> {
    (0..labels.len())
        .filter(|&i| labels.get(i + 1) != Some(&true))
        .collect()
}

fn panel_content() -> (gtk::Box, gtk::Image, gtk::Label) {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    let image = gtk::Image::new();
    image.add_css_class("system-status-icon");
    let label = gtk::Label::new(None);
    // An extension's text stays one short line, as the Quick Settings tiles'
    // labels do (#1656).
    label.set_single_line_mode(true);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_max_width_chars(24);
    content.append(&image);
    content.append(&label);
    (content, image, label)
}

/// Tone, badge and description for one anchor, or all cleared.
fn apply_decoration(target: &DecorationTarget, claim: Option<&Claim>) {
    let preferred = (&target.control, &target.badge);
    let Some((fallback, fallback_badge)) = &target.fallback else {
        return decorate(preferred, claim);
    };
    let other = (fallback, fallback_badge);
    // The control's own flag: a closed popover hides neither.
    let (shown, hidden) = if target.control.get_visible() {
        (preferred, other)
    } else {
        (other, preferred)
    };
    decorate(hidden, None);
    decorate(shown, claim);
}

fn decorate((control, badge_label): (&gtk::Widget, &gtk::Label), claim: Option<&Claim>) {
    for tone in decoration::Tone::ALL {
        control.remove_css_class(&format!("tuna-tone-{}", tone.as_str()));
    }
    match claim {
        Some(claim) => {
            control.add_css_class("tuna-decorated");
            control.add_css_class(&format!("tuna-tone-{}", claim.tone.as_str()));
            match claim.badge {
                Some(badge) => {
                    badge_label.set_label(&badge.text());
                    badge_label.set_visible(true);
                    badge_label.set_css_classes(&[
                        "tuna-badge",
                        if matches!(badge, Badge::Dot) {
                            "tuna-badge-dot"
                        } else {
                            "tuna-badge-count"
                        },
                    ]);
                }
                None => badge_label.set_visible(false),
            }
            control
                .update_property(&[gtk::accessible::Property::Description(&claim.description())]);
        }
        None => {
            control.remove_css_class("tuna-decorated");
            badge_label.set_visible(false);
            // Back to the shell's own value (unset), not an empty string.
            control.reset_property(gtk::AccessibleProperty::Description);
        }
    }
}

/// A Quick Settings indicator's icon. GNOME's system indicators carry
/// no tooltip; the label (or else the tooltip) is its accessible name.
fn set_status(image: &gtk::Image, icon: &str, label: &str, tooltip: &str) {
    image.set_icon_name(Some(icon));
    let name = if !label.is_empty() { label } else { tooltip };
    image.update_property(&[gtk::accessible::Property::Label(name)]);
}

impl Surface {
    /// Keep the extension's system indicators in key order, as one
    /// `SystemIndicator` keeps the icons it added.
    fn order_status(&self) {
        let Some(status) = self.status.as_ref() else {
            return;
        };
        let mut prev: Option<gtk::Widget> = None;
        for drawn in self.drawn.values() {
            if let Drawn::Status { image } = drawn {
                status.reorder_child_after(image, prev.as_ref());
                prev = Some(image.clone().upcast());
            }
        }
    }
}

fn set_panel(
    widget: &gtk::Widget,
    image: &gtk::Image,
    text: &gtk::Label,
    icon: &str,
    label: &str,
    tooltip: &str,
) {
    image.set_icon_name(Some(icon));
    text.set_text(label);
    text.set_visible(!label.is_empty());
    widget.set_tooltip_text((!tooltip.is_empty()).then_some(tooltip));
    let name = if !label.is_empty() { label } else { tooltip };
    if !name.is_empty() {
        widget.update_property(&[gtk::accessible::Property::Label(name)]);
    }
}

/// [`set_tone`] for a panel button: a tooltip that is not already its
/// name stays in the description.
fn set_panel_tone(
    widget: &gtk::Widget,
    image: &gtk::Image,
    tone: IconTone,
    label: &str,
    tooltip: &str,
) {
    set_tone(
        image,
        widget,
        tone,
        if label.is_empty() { "" } else { tooltip },
    );
}

/// Colour `image` with libadwaita's style class for `tone`, and say the
/// tone in `described`'s accessible description, after `also`: colour is
/// never the only signal.
fn set_tone(image: &gtk::Image, described: &impl IsA<gtk::Accessible>, tone: IconTone, also: &str) {
    for class in IconTone::MARKED.into_iter().filter_map(IconTone::name) {
        image.remove_css_class(class);
    }
    let Some(name) = tone.name() else {
        // Back to unset, not an empty string.
        described.reset_property(gtk::AccessibleProperty::Description);
        return;
    };
    image.add_css_class(name);
    let description = if also.is_empty() {
        name.to_owned()
    } else {
        format!("{also}, {name}")
    };
    described.update_property(&[gtk::accessible::Property::Description(&description)]);
}

/// Read frames and hand them to the main loop. Back-pressure: a full
/// channel blocks this thread, never the shell.
fn spawn_reader(socket: UnixStream, id: String, generation: u64, tx: async_channel::Sender<Msg>) {
    let spawned = std::thread::Builder::new()
        .name("tuna-ext-read".into())
        .spawn(move || {
            let mut frames = FrameReader::new();
            let mut socket = socket;
            loop {
                let why = match frames.read_frame(&mut socket) {
                    Ok(Some(frame)) => {
                        if tx
                            .send_blocking(Msg::Frame(id.clone(), generation, frame))
                            .is_err()
                        {
                            return;
                        }
                        continue;
                    }
                    Ok(None) => continue,
                    Err(FrameError::Closed) => "exited".to_string(),
                    Err(e @ FrameError::TooLarge(_)) => e.to_string(),
                    Err(FrameError::Io(e)) => e.to_string(),
                };
                let _ = tx.send_blocking(Msg::Closed(id, generation, why));
                return;
            }
        });
    if let Err(e) = spawned {
        eprintln!("tuna-shell-gtk: extension reader: {e}");
    }
}

/// Write queued frames. Ends when the queue closes (stop) or the
/// extension stops reading.
fn spawn_writer(mut socket: UnixStream, rx: mpsc::Receiver<Vec<u8>>) {
    let spawned = std::thread::Builder::new()
        .name("tuna-ext-write".into())
        .spawn(move || {
            let _ = socket.set_write_timeout(Some(Duration::from_secs(HEARTBEAT_SECONDS)));
            while let Ok(frame) = rx.recv() {
                if socket.write_all(&frame).is_err() {
                    break;
                }
            }
            let _ = socket.shutdown(std::net::Shutdown::Both);
        });
    if let Err(e) = spawned {
        eprintln!("tuna-shell-gtk: extension writer: {e}");
    }
}

/// GNOME's `enabled-extensions` as the user set it, from `dconf read`
/// (`read`, the effective value) and `dconf read -d` (`default`, what
/// the system's dconf databases give). Unset, or equal to the system
/// default, means the image chose it: `None`. Here rather than in the
/// toolkit-free `registry` so that file stays free of GLib: the fuzz
/// target compiles it directly.
fn user_gnome_list(read: &str, default: &str) -> Option<Vec<String>> {
    let read = read.trim();
    if read.is_empty() || read == default.trim() {
        return None;
    }
    glib::Variant::parse(Some(glib::VariantTy::STRING_ARRAY), read)
        .ok()?
        .get::<Vec<String>>()
}

fn should_reload_on_key(key: &str) -> bool {
    key != "gnome-migrated"
}

/// Apply GNOME's user `enabled-extensions` selection to `settings` before
/// marking `gnome-migrated`, so `enabled-extensions` settles before any
/// listener or initial reload runs.
fn apply_gnome_migration(
    settings: &gio::Settings,
    discover: impl FnOnce() -> discovery::Found,
    gnome: Option<&[String]>,
) {
    if let Some(gnome) = gnome {
        let found = discover();
        let current: BTreeSet<String> = settings
            .strv("enabled-extensions")
            .iter()
            .map(|v| v.to_string())
            .collect();
        let next = registry::migrate_enabled(&current, &found, gnome);
        if next != current {
            let list: Vec<&str> = next.iter().map(String::as_str).collect();
            let _ = settings.set_strv("enabled-extensions", list.as_slice());
        }
    }
    let _ = settings.set_boolean("gnome-migrated", true);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/support/write_executable.rs"
    ));

    use tuna_extension::discovery::{Found, Installed, Origin};
    use tuna_extension::limits::{MAX_CONTRIBUTIONS, MAX_MENU_ITEMS, MAX_TEXT};
    use tuna_extension::protocol::Request;
    use tuna_extension::Manifest;

    use crate::test_settings::{dispatch_until, SettingsFixture};

    /// Quick Settings' "Window Layout Settings" (#2017).
    #[test]
    fn window_layout_settings_open_their_extensions_page() {
        assert_eq!(
            builtin_argv(crate::layout_mode::SETTINGS_PAGE),
            ["tuna-extensions", "--extension=builtin:window-layout"]
        );
    }

    /// GNOME's `addToStatusArea(role, indicator, position, box)` puts the
    /// item at `position` in the box: 0 first, past the end last.
    #[test]
    fn placement_inserts_at_the_position_like_add_to_status_area() {
        // The left box holds Activities: 0 goes before it, 1 after it.
        assert_eq!(insert_after(1, 0), None);
        assert_eq!(insert_after(1, 1), Some(0));
        assert_eq!(insert_after(1, 20), Some(0));
        assert_eq!(insert_after(1, u32::MAX), Some(0));
        assert_eq!(insert_after(0, 3), None);
        assert_eq!(insert_after(8, 2), Some(1));
        // Activities, its workspace name, two menus: three items.
        assert_eq!(panel_items(&[false, true, false, false]), [1, 2, 3]);
        // A menu ahead of Activities.
        assert_eq!(panel_items(&[false, false, true]), [0, 2]);
        // Activities, the workspace name, the position bar, an extension.
        assert_eq!(panel_items(&[false, true, true, false]), [2, 3]);
    }

    /// Activities, the workspace's colour swatch and name, the position bar
    /// and an extension's menu are two items: position 1 is after the bar.
    #[test]
    fn placement_does_not_count_the_workspace_swatch_as_an_item() {
        let labels = [
            "panel-button",
            crate::workspace_names::SWATCH_CLASS,
            crate::workspace_names::LABEL_CLASS,
            crate::strip_view::CLASS,
            "panel-button",
        ]
        .map(|own| belongs_to_item_before(|class| class == own));
        let items = panel_items(&labels);
        assert_eq!(items, [3, 4]);
        assert_eq!(insert_after(items.len(), 1).map(|i| items[i]), Some(3));
    }

    /// Build an extension session and its connection inside a headless
    /// host, as the shell's reader thread would after hello.
    fn connected(
        host: &Rc<Host>,
        id: &str,
        capabilities: &[Capability],
    ) -> std::sync::mpsc::Receiver<Vec<u8>> {
        let manifest = test_manifest(id, capabilities);
        let now = std::time::Instant::now();
        let mut session = Session::new(&manifest, &BTreeSet::new(), now);
        let hello = Request::Hello {
            api: tuna_extension::API_VERSION,
            id: id.to_owned(),
        };
        let mut frame = Vec::new();
        tuna_extension::protocol::write_frame(&mut frame, &hello).unwrap();
        assert!(matches!(
            session.handle_frame(&frame[4..], now),
            Ok(Outcome::Welcome(_))
        ));
        let (tx, rx) = std::sync::mpsc::sync_channel(8);
        host.conns.borrow_mut().insert(
            id.to_owned(),
            Conn {
                generation: 0,
                session,
                child: None,
                sandbox: tuna_extension::sandbox::Status::default(),
                proxy: None,
                out: tx,
                enabled_seq: host.next_seq.get(),
            },
        );
        host.next_seq.set(host.next_seq.get() + 1);
        rx
    }

    fn test_manifest(id: &str, capabilities: &[Capability]) -> Manifest {
        let caps: Vec<String> = capabilities
            .iter()
            .map(|c| format!("\"{}\"", c.as_str()))
            .collect();
        let prefix = if capabilities.contains(&Capability::AddSearchProvider) {
            "search-prefix = \"ts \"\n"
        } else {
            ""
        };
        let text = format!(
            "id = \"{id}\"\nname = \"{id}\"\nexec = \"/bin/true\"\napi = 1\ncapabilities = [{}]\n{prefix}",
            caps.join(", ")
        );
        // The file stem must match the id, as discovery requires.
        let path = std::path::PathBuf::from(format!("/x/{id}.toml"));
        Manifest::parse(&text, &path, true).unwrap()
    }

    fn sandbox_manifest(id: &str, sandbox: Option<&str>) -> Manifest {
        let sandbox = sandbox
            .map(|value| format!("\n[sandbox]\n{value}\n"))
            .unwrap_or_default();
        let text = format!(
            "id = \"{id}\"\nname = \"{id}\"\nexec = \"/bin/true\"\napi = 1\n\
             capabilities = []{sandbox}"
        );
        let path = std::path::PathBuf::from(format!("/x/{id}.toml"));
        Manifest::parse(&text, &path, true).unwrap()
    }

    fn assert_list_json_sandbox_fields() {
        let host = Host::headless();
        let sandboxed_id = "org.tuna.extensions.SandboxedList";
        let stopped_id = "org.tuna.extensions.StoppedSandboxList";
        let plain_id = "org.tuna.extensions.PlainList";
        let sandboxed = sandbox_manifest(
            sandboxed_id,
            Some(
                "fs-read = [\"~/Documents\"]\nnet-connect = [\"127.0.0.1:8384\"]\n\
                 dbus-talk = [\"org.freedesktop.UPower\"]",
            ),
        );
        let stopped = sandbox_manifest(
            stopped_id,
            Some("fs-read = [\"~/Documents\"]\nnet-connect = [\"127.0.0.1:8384\"]"),
        );
        let plain = sandbox_manifest(plain_id, None);
        let found = Found {
            extensions: [
                (sandboxed_id.to_owned(), sandboxed),
                (stopped_id.to_owned(), stopped),
                (plain_id.to_owned(), plain),
            ]
            .into_iter()
            .map(|(id, manifest)| {
                (
                    id.clone(),
                    Installed {
                        path: format!("/x/{id}.toml").into(),
                        manifest,
                        origin: Origin::User,
                    },
                )
            })
            .collect(),
            problems: Vec::new(),
        };
        host.registry
            .borrow_mut()
            .reconcile(found, Settings::default());
        let _events = connected(&host, sandboxed_id, &[]);
        host.conns
            .borrow_mut()
            .get_mut(sandboxed_id)
            .unwrap()
            .sandbox = tuna_extension::sandbox::Status {
            filesystem: true,
            network: true,
            dbus: tuna_extension::sandbox::Dbus::Filtered,
        };

        let listed: serde_json::Value =
            serde_json::from_str(&host.list_json()).expect("List returns JSON");
        let sandboxed = listed
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == sandboxed_id)
            .unwrap();
        assert_eq!(
            sandboxed["sandbox"],
            serde_json::json!({
                "fs_read": ["~/Documents"],
                "fs_write": [],
                "net_connect": ["127.0.0.1:8384"],
                "dbus_talk": ["org.freedesktop.UPower"],
            })
        );
        assert_eq!(
            sandboxed["sandbox_status"],
            "filesystem confined, network denied, D-Bus filtered"
        );
        let stopped = listed
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == stopped_id)
            .unwrap();
        assert_eq!(
            stopped["sandbox"],
            serde_json::json!({
                "fs_read": ["~/Documents"],
                "fs_write": [],
                "net_connect": ["127.0.0.1:8384"],
                "dbus_talk": null,
            })
        );
        assert_eq!(stopped["sandbox_status"], "not sandboxed");
        let plain = listed
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == plain_id)
            .unwrap();
        assert!(plain["sandbox"].is_null());
        assert_eq!(plain["sandbox_status"], "not sandboxed");
    }

    fn frame(request: &Request) -> Vec<u8> {
        let mut frame = Vec::new();
        tuna_extension::protocol::write_frame(&mut frame, request).unwrap();
        frame[4..].to_vec()
    }

    fn indicator(key: &str) -> Request {
        Request::SetIndicator {
            key: key.into(),
            icon: "network-vpn-symbolic".into(),
            label: "VPN".into(),
            tooltip: "Connected".into(),
            area: IndicatorArea::Panel,
            tone: Default::default(),
        }
    }

    fn menu(key: &str, placement: Option<PanelPlacement>) -> Request {
        Request::SetPanelMenu {
            key: key.into(),
            icon: "open-menu-symbolic".into(),
            label: "Menu".into(),
            tooltip: String::new(),
            items: vec![
                MenuItem::header("Header"),
                MenuItem::action("row", "Row"),
                MenuItem::check("check", "Check", true),
                MenuItem::separator(),
            ],
            placement,
            tone: Default::default(),
        }
    }

    fn toggle(key: &str, title: &str, items: Vec<MenuItem>) -> Request {
        Request::SetToggle {
            key: key.into(),
            title: title.into(),
            subtitle: "Subtitle".into(),
            icon: "network-vpn-symbolic".into(),
            active: true,
            menu_title: String::new(),
            items,
            tone: Default::default(),
        }
    }

    fn children(widget: &impl IsA<gtk::Widget>) -> usize {
        let mut count = 0;
        let mut child = widget.first_child();
        while let Some(next) = child {
            count += 1;
            child = next.next_sibling();
        }
        count
    }

    fn render(host: &Rc<Host>, id: &str, request: &Request) {
        host.frame(id, 0, &frame(request));
    }

    /// [`render`] with the broker clock `now`; the hostile test advances
    /// it one second per request so the rate limit sees a realistic
    /// sustained stream rather than a flood.
    fn render_at(host: &Rc<Host>, id: &str, request: &Request, now: Instant) {
        host.frame_at(id, 0, &frame(request), now);
    }

    fn drawn_keys(host: &Rc<Host>, id: &str) -> Vec<String> {
        host.surfaces
            .borrow()
            .get(id)
            .map(|surface| surface.drawn.keys().cloned().collect())
            .unwrap_or_default()
    }

    fn no_display() -> bool {
        // GTK belongs to the thread that first initialized it; another
        // test thread that got there first counts as no display here.
        let elsewhere = gtk::is_initialized() && !gtk::is_initialized_main_thread();
        if !elsewhere && gtk::init().is_ok() {
            return false;
        }
        assert!(
            std::env::var_os("TUNA_REQUIRE_DISPLAY").is_none(),
            "a display is required: run under xvfb-run with GDK_BACKEND=x11"
        );
        eprintln!("extension widget tests: no display, skipped");
        true
    }

    /// libtest runs every test on a thread of its own and GTK may only be
    /// used from the thread that initialized it, so the widget scenarios
    /// share one test.
    // Ignored like every widget test in this crate: gtk::init() takes the
    // default main context for good, which the other tests'
    // test_dispatch_guard() then never gets. ci.yml runs it alone under
    // xvfb with --include-ignored.
    #[test]
    #[ignore = "initializes GTK; run alone under xvfb (ci.yml)"]
    fn headless_host_renders_updates_and_stays_bounded_under_a_hostile_sequence() {
        if no_display() {
            return;
        }
        assert_list_json_sandbox_fields();
        renders_indicator_menu_and_toggle_updates();
        keeps_contribution_and_menu_bounds_under_a_hostile_sequence();
        draws_subtitles_switches_and_progress_in_both_menus();
        an_indeterminate_bar_moves_only_while_it_is_on_screen();
        tones_set_the_icons_class_and_the_accessible_description();
        a_development_session_reports_its_welcome();
        a_subscribed_extension_is_sent_restart_pending_on_change();
        a_search_reaches_only_the_addressed_extension_and_its_rows_go_with_it();
        broker_mode_draws_presses_dims_and_gives_up();
        broker_mode_restarts_a_quarantined_extension();
        broker_mode_searches_only_the_addressed_extension();
        broker_mode_asks_once_about_a_replaced_executable();
        broker_mode_runs_a_development_extension_in_the_shell();
    }

    /// The extension broker's link end to end in the host, bar the socket.
    fn broker_mode_draws_presses_dims_and_gives_up() {
        let _dispatch = crate::test_dispatch_guard();
        let host = Host::headless_with(Some(Remote::new("/nonexistent/shell.sock")));
        let id = "org.tuna.extensions.Brokered";
        let path = PathBuf::from(format!("/x/{id}.toml"));
        let installed = Installed {
            manifest: test_manifest(id, &[Capability::AddIndicator]),
            path: path.clone(),
            origin: Origin::User,
        };
        let actions = host.registry.borrow_mut().reconcile(
            Found {
                extensions: [(id.to_owned(), installed)].into(),
                problems: Vec::new(),
            },
            Settings {
                enabled: [id.to_owned()].into(),
                ..Settings::default()
            },
        );
        assert!(matches!(&actions[..], [Action::Launch { .. }]));
        host.run(actions);
        assert!(host.conns.borrow().is_empty(), "the shell launches nothing");

        let (out, sent) = std::sync::mpsc::sync_channel::<Vec<u8>>(8);
        let next = || serde_json::from_slice::<FromShell>(&sent.try_recv().unwrap()[4..]).unwrap();
        host.link_event(LinkEvent::Connected(out));
        assert!(matches!(next(), FromShell::SetRevoked { .. }));
        let listed = FromShell::SetExtensions {
            manifests: vec![path],
        };
        assert_eq!(next(), listed);
        let check = FromShell::CheckExecutable {
            extension: id.into(),
        };
        assert_eq!(next(), check);
        let frame = |frame: ToShell| {
            host.link_event(LinkEvent::Frame(serde_json::to_vec(&frame).unwrap()));
        };
        let cell = || ToShell::Upsert {
            extension: id.into(),
            key: "cell".into(),
            contribution: Contribution::Indicator {
                icon: "x".into(),
                label: "Hello".into(),
                tooltip: String::new(),
                area: IndicatorArea::Panel,
                tone: Default::default(),
            },
        };
        frame(ToShell::SnapshotBegin);
        frame(cell());
        frame(ToShell::SnapshotEnd);
        let state = || {
            let list: serde_json::Value = serde_json::from_str(&host.list_json()).unwrap();
            (list[0]["state"].clone(), list[0]["error"].clone())
        };
        let sandbox = || {
            let list: serde_json::Value = serde_json::from_str(&host.list_json()).unwrap();
            list[0]["sandbox_status"].clone()
        };
        assert_eq!(state().0, "running");
        assert_eq!(shown_text(&host.panel()), ["Hello"]);
        let button = all::<gtk::Button>(&host.panel()).remove(0);
        assert!(button.is_sensitive());
        button.emit_clicked();
        assert_eq!(
            next(),
            FromShell::Press {
                extension: id.into(),
                key: "cell".into(),
                active: false
            }
        );

        // Restart asks the broker, whose reports then say how it went.
        let restart = FromShell::Restart {
            extension: id.into(),
        };
        host.manual_restart(id);
        assert_eq!(next(), restart);
        assert_eq!(state().0, "starting");
        frame(ToShell::Unavailable {
            extension: id.into(),
        });
        frame(ToShell::Failed {
            extension: id.into(),
            reason: "stopped responding".into(),
            announce: true,
        });
        assert_eq!(state(), ("failed".into(), "stopped responding".into()));
        assert_eq!(sandbox(), "not sandboxed", "no process, as in-process");
        assert_eq!(children(&host.panel()), 0);
        // A failed extension stays the broker's to keep off or restart.
        host.remote
            .as_ref()
            .unwrap()
            .borrow_mut()
            .send_settings(&host.registry.borrow());
        assert!(matches!(next(), FromShell::SetRevoked { .. }));
        assert_eq!(next(), listed);
        host.manual_restart(id);
        assert_eq!(next(), restart);
        frame(ToShell::Unavailable {
            extension: id.into(),
        });
        frame(ToShell::Available {
            extension: id.into(),
            sandbox: None,
        });
        assert_eq!(sandbox(), "not reported by the extension broker");
        frame(ToShell::Available {
            extension: id.into(),
            sandbox: Some(tuna_extension::sandbox::Status {
                filesystem: true,
                network: true,
                ..Default::default()
            }),
        });
        assert_eq!(sandbox(), "filesystem confined, network denied");
        frame(cell());
        assert_eq!(state(), ("running".into(), serde_json::Value::Null));
        let button = all::<gtk::Button>(&host.panel()).remove(0);

        host.link_event(LinkEvent::Lost("gone".into()));
        assert!(!button.is_sensitive(), "last known, dimmed");
        assert_eq!(state().0, "restarting");
        host.manual_restart(id);
        assert!(host.conns.borrow().is_empty());
        for _ in 0..3 {
            host.link_event(LinkEvent::Lost("gone".into()));
        }
        assert_eq!(children(&host.panel()), 0);
        assert_eq!(state(), ("failed".into(), remote::UNAVAILABLE.into()));
    }

    /// Restart lists an extension held back after a shell crash, which is
    /// all the broker needs to start it: once, not twice.
    fn broker_mode_restarts_a_quarantined_extension() {
        let _dispatch = crate::test_dispatch_guard();
        let host = Host::headless_with(Some(Remote::new("/nonexistent/shell.sock")));
        let id = "org.tuna.extensions.Held";
        let path = PathBuf::from(format!("/x/{id}.toml"));
        let installed = Installed {
            manifest: test_manifest(id, &[Capability::AddIndicator]),
            path: path.clone(),
            origin: Origin::User,
        };
        host.registry.borrow_mut().recover(&crash_guard::Recovery {
            quarantined: [id.to_owned()].into(),
            ..Default::default()
        });
        host.registry.borrow_mut().reconcile(
            Found {
                extensions: [(id.to_owned(), installed)].into(),
                problems: Vec::new(),
            },
            Settings {
                enabled: [id.to_owned()].into(),
                ..Settings::default()
            },
        );
        let (out, sent) = std::sync::mpsc::sync_channel::<Vec<u8>>(8);
        let next = || serde_json::from_slice::<FromShell>(&sent.try_recv().unwrap()[4..]).unwrap();
        host.link_event(LinkEvent::Connected(out));
        next();
        assert_eq!(
            next(),
            FromShell::SetExtensions {
                manifests: Vec::new()
            }
        );
        let state = || host.registry.borrow().entry(id).unwrap().state.clone();
        assert!(matches!(state(), State::Quarantined(_)));

        host.manual_restart(id);
        assert!(matches!(next(), FromShell::SetRevoked { .. }));
        assert_eq!(
            next(),
            FromShell::SetExtensions {
                manifests: vec![path]
            }
        );
        assert!(sent.try_recv().is_err(), "no second start");
        assert_eq!(state(), State::Starting);
        for frame in [
            ToShell::SnapshotBegin,
            ToShell::Available {
                extension: id.into(),
                sandbox: None,
            },
            ToShell::SnapshotEnd,
        ] {
            host.link_event(LinkEvent::Frame(serde_json::to_vec(&frame).unwrap()));
        }
        assert_eq!(state(), State::Running);
    }

    /// The shell watches the executables of just the broker's extensions,
    /// also while one restarts, and asks the broker about a new file once.
    fn broker_mode_asks_once_about_a_replaced_executable() {
        let _dispatch = crate::test_dispatch_guard();
        let host = Host::headless_with(Some(Remote::new("/nonexistent/shell.sock")));
        let (id, off) = ("org.example.Replaced", "org.example.Off");
        let dir = tempfile::tempdir().unwrap();
        let replace = |id: &str| {
            use std::os::unix::fs::PermissionsExt;
            let staging = dir.path().join("staging");
            std::fs::write(&staging, "image").unwrap();
            std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o700)).unwrap();
            std::fs::rename(&staging, dir.path().join(id)).unwrap();
        };
        let extensions: BTreeMap<_, _> = [id, off]
            .map(|id| {
                replace(id);
                let mut manifest = test_manifest(id, &[Capability::AddIndicator]);
                manifest.exec = dir.path().join(id);
                let installed = Installed {
                    manifest,
                    path: PathBuf::from(format!("/x/{id}.toml")),
                    origin: Origin::User,
                };
                (id.to_owned(), installed)
            })
            .into();
        // What a reload does, bar reading the disk.
        let set_enabled = |enabled: &[&str]| {
            let actions = host.registry.borrow_mut().reconcile(
                Found {
                    extensions: extensions.clone(),
                    problems: Vec::new(),
                },
                Settings {
                    enabled: enabled.iter().map(|id| id.to_string()).collect(),
                    ..Settings::default()
                },
            );
            host.run(actions);
            host.send_settings();
            host.follow_broker();
        };
        let watched = || -> Vec<String> { host.binary_watches.borrow().keys().cloned().collect() };
        let (out, sent) = std::sync::mpsc::sync_channel::<Vec<u8>>(32);
        let checked = || -> Vec<String> {
            sent.try_iter()
                .filter_map(|frame| match serde_json::from_slice(&frame[4..]).unwrap() {
                    FromShell::CheckExecutable { extension } => Some(extension),
                    _ => None,
                })
                .collect()
        };
        let context = glib::MainContext::default();
        // Dispatch until a check is sent, then as long again as one takes.
        let checks = |patience: Duration| {
            let mut found = Vec::new();
            let mut deadline = Instant::now() + patience;
            while Instant::now() < deadline {
                while context.iteration(false) {}
                let new = checked();
                if !new.is_empty() {
                    found.extend(new);
                    deadline = Instant::now() + 3 * WATCH_QUIET;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            found
        };

        set_enabled(&[id]);
        assert_eq!(watched(), [id]);
        host.link_event(LinkEvent::Connected(out));
        assert_eq!(checked(), [id]);
        for frame in [
            ToShell::SnapshotBegin,
            ToShell::Available {
                extension: id.into(),
                sandbox: None,
            },
            ToShell::SnapshotEnd,
        ] {
            host.link_event(LinkEvent::Frame(serde_json::to_vec(&frame).unwrap()));
        }

        // The other one is not the broker's to run.
        replace(off);
        assert_eq!(checks(3 * WATCH_QUIET), [] as [&str; 0]);
        // A reload that comes first does not swallow the change.
        replace(id);
        set_enabled(&[id]);
        assert_eq!(checks(Duration::from_secs(5)), [id]);

        let down = ToShell::Unavailable {
            extension: id.into(),
        };
        host.link_event(LinkEvent::Frame(serde_json::to_vec(&down).unwrap()));
        assert_eq!(
            host.registry.borrow().entry(id).unwrap().state,
            State::Restarting
        );
        host.run(Vec::new());
        assert_eq!(watched(), [id], "it restarts");
        replace(id);
        assert_eq!(checks(Duration::from_secs(5)), [id]);

        set_enabled(&[off]);
        assert_eq!(watched(), [off]);
        set_enabled(&[]);
        assert!(watched().is_empty());
    }

    /// `tuna-extensions dev` beside the extension broker: the shell runs
    /// that one extension, of which the broker never hears.
    fn broker_mode_runs_a_development_extension_in_the_shell() {
        use std::io::Read;
        use std::os::unix::fs::{symlink, PermissionsExt};
        use tuna_extension::dev_dir as transport;

        const ID: &str = "org.example.Installed";
        const DEV: &str = "org.example.Developed";
        let _dispatch = crate::test_dispatch_guard();
        let host = Host::headless_with(Some(Remote::new("/nonexistent/shell.sock")));
        let runtime = tempfile::tempdir().unwrap();
        let private = std::fs::Permissions::from_mode(0o700);
        std::fs::set_permissions(runtime.path(), private).unwrap();

        // It writes down what the shell sends it.
        let exec = runtime.path().join("developed");
        let build = || {
            let staging = runtime.path().join("staging");
            write_executable(&staging, "#!/bin/sh\nexec cat >>\"$0.heard\"\n");
            std::fs::rename(&staging, &exec).unwrap();
        };
        build();
        let heard = || {
            let heard = std::fs::read(runtime.path().join("developed.heard"));
            String::from_utf8_lossy(&heard.unwrap_or_default()).into_owned()
        };
        let manifest = runtime.path().join(format!("{DEV}.toml"));
        std::fs::write(
            &manifest,
            format!(
                "id = \"{DEV}\"\nname = \"{DEV}\"\nexec = \"{}\"\napi = 1\n\
                 capabilities = [\"add-indicator\", \"add-search-provider\"]\n\
                 search-prefix = \"ts \"\n",
                exec.display()
            ),
        )
        .unwrap();
        // The request `tuna-extensions dev` leaves for the shell.
        let requests = transport::open_directory(runtime.path(), true).unwrap();
        let request = |token: &str| {
            let path = transport::pinned_path(&requests).join(token);
            let listener =
                std::os::unix::net::UnixListener::bind(path.with_extension(transport::SOCKET_EXT))
                    .unwrap();
            listener.set_nonblocking(true).unwrap();
            symlink(&manifest, path.with_extension(transport::REQUEST_EXT)).unwrap();
            listener
        };
        *host.dev_dir.borrow_mut() = Some(runtime.path().join(transport::SUBDIR));

        let installed = Installed {
            manifest: test_manifest(
                ID,
                &[Capability::AddIndicator, Capability::AddSearchProvider],
            ),
            path: PathBuf::from(format!("/x/{ID}.toml")),
            origin: Origin::User,
        };
        // What a reload does, bar finding the installed extensions.
        let reload = || {
            let mut found = Found {
                extensions: [(ID.to_owned(), installed.clone())].into(),
                problems: Vec::new(),
            };
            let mut settings = Settings {
                enabled: [ID.to_owned()].into(),
                ..Settings::default()
            };
            host.load_development(&mut found, &mut settings);
            let actions = host.registry.borrow_mut().reconcile(found, settings);
            host.run(actions);
            host.send_settings();
            host.follow_broker();
        };
        let (out, sent) = std::sync::mpsc::sync_channel::<Vec<u8>>(64);
        let told = || -> Vec<FromShell> {
            sent.try_iter()
                .map(|frame| serde_json::from_slice(&frame[4..]).unwrap())
                .collect()
        };
        let from_broker = |frame: ToShell| {
            host.link_event(LinkEvent::Frame(serde_json::to_vec(&frame).unwrap()));
        };
        let generation = || host.registry.borrow().entry(DEV).unwrap().generation;
        let from_dev = |request: &Request| {
            host.frame(DEV, generation(), &serde_json::to_vec(request).unwrap());
        };
        let hello = Request::Hello {
            api: tuna_extension::API_VERSION,
            id: DEV.into(),
        };
        let state = |id: &str| host.registry.borrow().entry(id).unwrap().state.clone();
        let context = glib::MainContext::default();
        let wait = |what: &str, done: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !done() {
                assert!(Instant::now() < deadline, "{what}");
                while context.iteration(false) {}
                std::thread::sleep(Duration::from_millis(5));
            }
        };

        host.link_event(LinkEvent::Connected(out));
        let listener = request("0123456789abcdef");
        told();
        reload();
        let (mut cli, _) = listener.accept().unwrap();
        cli.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let mut answer = [0];
        cli.read_exact(&mut answer).unwrap();
        assert_eq!(answer, [transport::ACCEPTED]);
        let only_installed = FromShell::SetExtensions {
            manifests: vec![installed.path.clone()],
        };
        assert_eq!(told().get(1), Some(&only_installed));
        let conns = || -> Vec<String> { host.conns.borrow().keys().cloned().collect() };
        assert_eq!(conns(), [DEV]);
        let watched = || -> Vec<String> { host.binary_watches.borrow().keys().cloned().collect() };
        assert_eq!(watched(), [DEV, ID]);

        from_broker(ToShell::SnapshotBegin);
        from_broker(ToShell::Upsert {
            extension: ID.into(),
            key: "cell".into(),
            contribution: Contribution::Indicator {
                icon: "x".into(),
                label: "Brokered".into(),
                tooltip: String::new(),
                area: IndicatorArea::Panel,
                tone: Default::default(),
            },
        });
        from_broker(ToShell::SnapshotEnd);
        from_dev(&hello);
        from_dev(&indicator("cell"));
        assert_eq!((state(ID), state(DEV)), (State::Running, State::Running));
        let list: serde_json::Value = serde_json::from_str(&host.list_json()).unwrap();
        assert_eq!(list[0]["origin"], "development");
        assert_eq!(list[0]["sandbox_status"], "not sandboxed");
        assert_eq!(
            list[1]["sandbox_status"],
            "not reported by the extension broker"
        );

        // A press on each goes to whoever runs it.
        host.press(DEV, "cell", false);
        wait("the press never reached the extension", &|| {
            heard().contains("activate")
        });
        assert_eq!(told(), []);
        host.press(ID, "cell", false);
        assert!(matches!(&told()[..], [FromShell::Press { extension, .. }] if extension == ID));

        // Both declare the prefix, so both are asked.
        let asked: Vec<String> = host
            .search("ts lap")
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(asked, [DEV, ID]);
        assert!(matches!(&told()[..], [FromShell::Search { extension, .. }] if extension == ID));
        wait("the search never reached the extension", &|| {
            heard().contains("lap")
        });

        // A rebuild is the shell's to notice and to run.
        let before = generation();
        build();
        wait("the rebuilt executable did not run", &|| {
            generation() > before && conns() == [DEV]
        });
        assert_eq!(told(), []);
        from_dev(&hello);
        from_dev(&indicator("cell"));

        // The broker gone for good takes only its own extension along.
        for _ in 0..4 {
            host.link_event(LinkEvent::Lost("gone".into()));
            assert_eq!(state(DEV), State::Running);
        }
        assert_eq!(state(ID), State::Failed(remote::UNAVAILABLE.into()));
        assert_eq!(drawn_keys(&host, ID), [] as [&str; 0]);
        assert_eq!(drawn_keys(&host, DEV), ["cell"]);
        // Restart needs no link either.
        let before = generation();
        host.manual_restart(DEV);
        assert!(generation() > before);
        assert_eq!(conns(), [DEV]);
        from_dev(&hello);
        from_dev(&indicator("cell"));

        // A failed one keeps its watch, for the rebuild that mends it.
        host.fault(DEV, generation(), Fault::HelloTimeout);
        assert!(matches!(state(DEV), State::Failed(_)));
        assert!(conns().is_empty());
        reload();
        assert_eq!(watched(), [DEV, ID]);
        let before = generation();
        build();
        wait("a rebuild did not restart the failed extension", &|| {
            generation() > before && conns() == [DEV]
        });
        from_dev(&hello);
        from_dev(&indicator("cell"));
        assert_eq!(drawn_keys(&host, DEV), ["cell"]);

        // The command ends: so do its process, its items and its watch.
        host.development.borrow_mut().remove(DEV);
        reload();
        assert!(conns().is_empty());
        assert_eq!(drawn_keys(&host, DEV), [] as [&str; 0]);
        assert_eq!(watched(), [ID]);
        assert!(host.registry.borrow().entry(DEV).is_none());
    }

    /// The overview's search over the broker's link, as
    /// [`a_search_reaches_only_the_addressed_extension_and_its_rows_go_with_it`]
    /// has it without one.
    fn broker_mode_searches_only_the_addressed_extension() {
        let _dispatch = crate::test_dispatch_guard();
        let host = Host::headless_with(Some(Remote::new("/nonexistent/shell.sock")));
        let (id, other) = ("org.example.Devices", "org.example.Other");
        let installed = [
            (id, Capability::AddSearchProvider),
            (other, Capability::AddIndicator),
        ]
        .map(|(id, capability)| {
            let installed = Installed {
                manifest: test_manifest(id, &[capability]),
                path: PathBuf::from(format!("/x/{id}.toml")),
                origin: Origin::User,
            };
            (id.to_owned(), installed)
        });
        let set_enabled = |enabled: &[&str]| {
            host.registry.borrow_mut().reconcile(
                Found {
                    extensions: installed.clone().into(),
                    problems: Vec::new(),
                },
                Settings {
                    enabled: enabled.iter().map(|id| id.to_string()).collect(),
                    ..Settings::default()
                },
            );
        };
        set_enabled(&[id, other]);
        let (out, sent) = std::sync::mpsc::sync_channel::<Vec<u8>>(32);
        let next = || {
            let frame = sent.try_recv().ok()?;
            Some(serde_json::from_slice::<FromShell>(&frame[4..]).unwrap())
        };
        let frame = |frame: ToShell| {
            host.link_event(LinkEvent::Frame(serde_json::to_vec(&frame).unwrap()));
        };
        let available = |id: &str| ToShell::Available {
            extension: id.into(),
            sandbox: None,
        };
        host.link_event(LinkEvent::Connected(out));
        assert!(matches!(next(), Some(FromShell::SetRevoked { .. })));
        assert!(matches!(next(), Some(FromShell::SetExtensions { .. })));
        for id in [id, other] {
            let extension = id.to_owned();
            assert_eq!(next(), Some(FromShell::CheckExecutable { extension }));
        }
        frame(ToShell::SnapshotBegin);
        frame(available(id));
        frame(available(other));
        frame(ToShell::SnapshotEnd);

        let parent = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let selection = Rc::new(crate::search_nav::Selection::new(
            vec![parent.clone().upcast()],
            parent.clone().upcast(),
            gtk::SearchEntry::new(),
        ));
        let search = crate::extension_search::ExtensionSearch::new(
            host.clone(),
            parent.clone(),
            selection.clone(),
            Rc::new(|| {}),
        );
        let asked = |serial, query: &str| {
            Some(FromShell::Search {
                extension: id.into(),
                serial,
                query: query.into(),
            })
        };
        let answer = |serial| ToShell::SearchResults {
            extension: id.into(),
            serial,
            results: vec![SearchResult {
                id: "ssh:laptop".into(),
                label: "SSH".into(),
                subtitle: "laptop".into(),
                icon: String::new(),
            }],
        };
        for typed in ["t", "ts", "ts ", "secret", "my ts lap"] {
            search.query(typed);
            assert_eq!(next(), None, "{typed:?} crossed the link");
            assert_eq!(children(&parent), 0);
        }
        search.query("ts l");
        assert_eq!(next(), asked(6, "ts l"));
        search.query("ts lap");
        assert_eq!(next(), asked(7, "ts lap"));
        assert_eq!(next(), None, "only the addressed one is asked");
        frame(answer(6));
        assert_eq!(selection.default_result(), None, "a stale answer");
        frame(answer(7));
        assert_eq!(shown_text(&parent), [id, "SSH", "laptop"]);
        let row = selection.default_result().expect("a default result");
        row.downcast::<gtk::Button>().unwrap().emit_clicked();
        let chosen = FromShell::ActivateResult {
            extension: id.into(),
            serial: 7,
            result: "ssh:laptop".into(),
        };
        assert_eq!(next(), Some(chosen));
        // No longer addressed, it is told once, and only that.
        search.query("secret");
        assert_eq!(next(), asked(8, ""));
        search.query("secrets");
        assert_eq!(next(), None);

        // Its rows go at once with its process, its grant and the link, and
        // it is asked again only when the text changes.
        let mut serial = 9;
        let mut draw = || {
            serial += 1;
            search.query("ts lap");
            assert_eq!(next(), asked(serial, "ts lap"));
            frame(answer(serial));
            assert_eq!(shown_text(&parent), [id, "SSH", "laptop"]);
        };
        draw();
        frame(ToShell::Unavailable {
            extension: id.into(),
        });
        assert_eq!(children(&parent), 0);
        frame(available(id));
        assert_eq!(next(), None);
        draw();
        set_enabled(&[other]);
        host.follow_broker();
        assert_eq!(children(&parent), 0);
        set_enabled(&[id, other]);
        draw();
        host.link_event(LinkEvent::Lost("gone".into()));
        assert_eq!(children(&parent), 0, "no dimmed rows");
        assert_eq!(selection.default_result(), None);
    }

    /// Whether `widget`'s accessible description is `text`, or unset for
    /// `None`.
    fn described(widget: &gtk::Widget, text: Option<&str>) -> bool {
        use gtk::glib::translate::{IntoGlib, ToGlibPtr};
        let property = gtk::AccessibleProperty::Description;
        let Some(text) = text else {
            return !gtk::test_accessible_has_property(widget, property);
        };
        let accessible: &gtk::Accessible = widget.upcast_ref();
        let text = std::ffi::CString::new(text).unwrap();
        // SAFETY: the description's value is one string, which outlives the
        // call; a mismatch comes back as a string to free.
        unsafe {
            let found = gtk::ffi::gtk_test_accessible_check_property(
                accessible.to_glib_none().0,
                property.into_glib(),
                text.as_ptr(),
            );
            glib::ffi::g_free(found.cast());
            found.is_null()
        }
    }

    fn tones_set_the_icons_class_and_the_accessible_description() {
        let _dispatch = crate::test_dispatch_guard();
        let host = Host::headless();
        host.attach_quick_settings(QsHooks {
            add: Rc::new(|_, _, _, _| {}),
            remove: Rc::new(|_| {}),
        });
        let id = "org.fuzz.Tone";
        let _events = connected(
            &host,
            id,
            &[
                Capability::AddIndicator,
                Capability::AddPanelMenu,
                Capability::AddQuickSettingsToggle,
            ],
        );
        // The icon, and the widget that carries the description.
        let drawn = || match host.surfaces.borrow()[id].drawn.get("k") {
            Some(Drawn::Panel { widget, image, .. }) => (image.clone(), widget.clone()),
            Some(Drawn::Toggle { tile, .. }) => (tile.icon.clone(), tile.button.clone().upcast()),
            Some(Drawn::Status { image }) => (image.clone(), image.clone().upcast()),
            None => panic!("nothing drawn"),
        };
        // Each contribution, and the tooltip its description must keep.
        for (request, tooltip) in [
            (indicator("k"), Some("Connected")),
            (menu("k", None), None),
            (toggle("k", "Toggle", vec![]), None),
            (
                toggle("k", "Toggle", vec![MenuItem::action("a", "A")]),
                None,
            ),
            (
                Request::SetIndicator {
                    key: "k".into(),
                    icon: "network-vpn-symbolic".into(),
                    label: "VPN".into(),
                    tooltip: String::new(),
                    area: IndicatorArea::QuickSettings,
                    tone: Default::default(),
                },
                None,
            ),
        ] {
            let mut first = None;
            // From the first drawing on, then in place, there and back.
            for tone in [
                "warning",
                "error",
                "accent",
                "normal",
                "warning",
                "unheard-of",
            ] {
                let mut json: serde_json::Value = serde_json::from_slice(&frame(&request)).unwrap();
                json["tone"] = tone.into();
                host.frame(id, 0, json.to_string().as_bytes());
                let (image, widget) = drawn();
                assert_eq!(*first.get_or_insert(image.clone()), image, "in place");
                let known = ["accent", "warning", "error"];
                for class in known {
                    assert_eq!(image.has_css_class(class), class == tone, "{tone}: {class}");
                }
                let spoken = known.contains(&tone).then(|| match tooltip {
                    Some(tooltip) => format!("{tooltip}, {tone}"),
                    None => tone.to_owned(),
                });
                assert!(
                    described(&widget, spoken.as_deref()),
                    "{request:?}: {tone} is described as {spoken:?}"
                );
            }
            render(&host, id, &Request::Remove { key: "k".into() });
        }
    }

    /// `tuna-extensions dev` streams what the shell writes to the lease:
    /// each welcome says the API, the grants left and the features.
    fn a_development_session_reports_its_welcome() {
        use std::io::Read;

        const ID: &str = "org.tuna.extensions.Developed";
        let declared = [Capability::AddIndicator, Capability::SendNotification];
        let host = Host::headless();
        let _events = connected(&host, ID, &declared);
        let manifest = test_manifest(ID, &declared);
        let revoked = BTreeSet::from([Capability::SendNotification]);
        host.conns.borrow_mut().get_mut(ID).unwrap().session =
            Session::new(&manifest, &revoked, Instant::now());
        let (stream, mut cli) = std::os::unix::net::UnixStream::pair().unwrap();
        cli.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let installed = Installed {
            manifest,
            path: PathBuf::from("/dev.toml"),
            origin: Origin::User,
        };
        let lease = dev::Lease::new(stream);
        host.development
            .borrow_mut()
            .insert(ID.into(), Development { installed, lease });
        let hello = Request::Hello {
            api: tuna_extension::API_VERSION,
            id: ID.into(),
        };
        host.frame(ID, 0, &serde_json::to_vec(&hello).unwrap());
        host.development.borrow_mut().clear();
        let mut streamed = String::new();
        cli.read_to_string(&mut streamed).unwrap();
        let features = tuna_extension::protocol::FEATURES.join(", ");
        assert_eq!(
            streamed,
            format!(
                "tuna-shell-gtk: {ID} started with extension API 1\n\
                 tuna-shell-gtk: capabilities: add-indicator\n\
                 tuna-shell-gtk: features: {features}\n"
            )
        );
    }

    fn a_search_reaches_only_the_addressed_extension_and_its_rows_go_with_it() {
        let host = Host::headless();
        let id = "org.example.Devices";
        let sent = connected(&host, id, &[Capability::AddSearchProvider]);
        let other = connected(&host, "org.example.Other", &[Capability::AddIndicator]);
        let next = || {
            sent.try_recv()
                .ok()
                .map(|f| serde_json::from_slice::<serde_json::Value>(&f[4..]).unwrap())
        };
        let parent = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let selection = Rc::new(crate::search_nav::Selection::new(
            vec![parent.clone().upcast()],
            parent.clone().upcast(),
            gtk::SearchEntry::new(),
        ));
        let closed = Rc::new(Cell::new(0));
        let count = closed.clone();
        let search = crate::extension_search::ExtensionSearch::new(
            host.clone(),
            parent.clone(),
            selection.clone(),
            Rc::new(move || count.set(count.get() + 1)),
        );
        for typed in ["t", "ts", "ts ", "secret", "my ts lap"] {
            search.query(typed);
            assert_eq!(next(), None, "{typed:?} reached the extension");
            assert_eq!(children(&parent), 0);
        }
        let answer = |serial| Request::SearchResults {
            serial,
            results: vec![SearchResult {
                id: "ssh:laptop".into(),
                label: "SSH".into(),
                subtitle: "laptop".into(),
                icon: String::new(),
            }],
        };
        search.query("ts Lap");
        let event = next().expect("the addressed extension is asked");
        assert_eq!(
            event,
            serde_json::json!({"type": "search", "serial": 1, "terms": ["lap"]})
        );
        render(&host, id, &answer(1));
        // Attributed to the extension, and the default result.
        assert_eq!(shown_text(&parent), [id, "SSH", "laptop"]);
        let row = selection.default_result().expect("a default result");
        row.downcast::<gtk::Button>().unwrap().emit_clicked();
        assert_eq!(
            next().unwrap(),
            serde_json::json!({"type": "activate-result", "id": "ssh:laptop"})
        );
        assert_eq!(closed.get(), 1);
        // A late answer to an older query draws nothing.
        search.query("ts lapt");
        search.query("ts lapto");
        render(&host, id, &answer(2));
        assert_eq!(selection.default_result(), None);
        render(&host, id, &answer(3));
        assert!(selection.default_result().is_some());
        // Disabled: its rows go at once and nothing asks it again.
        host.stop(id, 0);
        assert_eq!(children(&parent), 0);
        assert_eq!(selection.default_result(), None);
        while next().is_some() {}
        search.query("ts laptop");
        assert_eq!(next(), None);
        assert_eq!(children(&parent), 0);
        assert!(other.try_recv().is_err(), "only the addressed one is told");
    }

    fn a_subscribed_extension_is_sent_restart_pending_on_change() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("run")).unwrap();
        let host = Host::headless();
        host.monitor.replace(Monitor::new(root.path()));
        let id = "org.example.Status";
        let sent = connected(&host, id, &[Capability::ReadSystemStatus]);
        let other = connected(&host, "org.example.Other", &[Capability::ReadSystemStatus]);
        let next = || {
            sent.try_recv()
                .ok()
                .map(|f| serde_json::from_slice::<serde_json::Value>(&f[4..]).unwrap())
        };
        let subscribe = Request::Subscribe {
            topic: "restart-pending".into(),
        };
        render(&host, id, &subscribe);
        assert_eq!(next().unwrap()["value"]["pending"], false);
        host.send_status(Instant::now());
        assert_eq!(next(), None, "unchanged");
        std::fs::write(root.path().join("run/reboot-required"), "").unwrap();
        host.send_status(Instant::now());
        let event = next().expect("the change is sent");
        assert_eq!(event["type"], "status");
        assert_eq!(event["topic"], "restart-pending");
        assert_eq!(event["value"]["source"], "reboot-required");
        assert!(event["value"]["since"].is_u64());
        assert!(other.try_recv().is_err(), "only subscribers are told");
    }

    /// Every descendant of `root` of type `T`, in order.
    fn all<T: IsA<gtk::Widget>>(root: &impl IsA<gtk::Widget>) -> Vec<T> {
        let mut found = Vec::new();
        let mut child = root.first_child();
        while let Some(widget) = child {
            found.extend(widget.downcast_ref::<T>().cloned());
            found.extend(all::<T>(&widget));
            child = widget.next_sibling();
        }
        found
    }

    fn shown_text(root: &impl IsA<gtk::Widget>) -> Vec<String> {
        all::<gtk::Label>(root)
            .iter()
            .filter(|l| l.get_visible())
            .map(|l| l.text().to_string())
            .collect()
    }

    fn an_indeterminate_bar_moves_only_while_it_is_on_screen() {
        let _dispatch = crate::test_dispatch_guard();
        let context = glib::MainContext::default();
        let rows = |done| [MenuItem::progress("p", "Copying", done)];
        let list = menu_rows::MenuList::new(gtk::Box::new(gtk::Orientation::Vertical, 0));
        list.clear(&rows(None));
        let (row, live) = menu_rows::progress(&rows(None)[0]);
        list.list.append(&row);
        list.keep("p", live);
        assert!(!list.pulsing("p"), "not on screen yet");
        let window = gtk::Window::new();
        window.set_child(Some(&list.list));
        window.present();
        dispatch_until(&context, || list.pulsing("p"));
        assert!(list.update(&rows(Some(0.5))));
        assert!(!list.pulsing("p"), "a known fraction stands still");
        assert!(list.update(&rows(None)));
        assert!(list.pulsing("p"));
        window.set_visible(false);
        assert!(!list.pulsing("p"), "a closed menu costs nothing");
        window.destroy();
    }

    fn draws_subtitles_switches_and_progress_in_both_menus() {
        let _dispatch = crate::test_dispatch_guard();
        let host = Host::headless();
        host.attach_quick_settings(QsHooks {
            add: Rc::new(|_, _, _, _| {}),
            remove: Rc::new(|_| {}),
        });
        let id = "org.fuzz.Kinds";
        let events = connected(
            &host,
            id,
            &[Capability::AddPanelMenu, Capability::AddQuickSettingsToggle],
        );
        let rows = |on: bool, done: Option<f64>, step: &str| {
            vec![
                MenuItem::action("a", "Open").with_subtitle("In a window"),
                MenuItem::switch("s", "Share", on).with_subtitle("3 devices"),
                MenuItem::progress("p", "Copying", done).with_subtitle(step),
            ]
        };
        let panel = |items: Vec<MenuItem>| {
            let mut request = menu("k", None);
            if let Request::SetPanelMenu { items: old, .. } = &mut request {
                *old = items;
            }
            request
        };
        type Draw<'a> = &'a dyn Fn(Vec<MenuItem>) -> Request;
        let hosts: [(&str, &str, Draw); 2] = [
            ("k", "popup-menu-item", &panel),
            ("t", "qs-menu-item", &|items| toggle("t", "Kinds", items)),
        ];
        for (key, class, request) in hosts {
            let list = || match &host.surfaces.borrow()[id].drawn[key] {
                Drawn::Panel { list, .. } | Drawn::Toggle { list, .. } => {
                    list.as_ref().unwrap().list.clone()
                }
                Drawn::Status { .. } => panic!("no menu"),
            };
            render(&host, id, &request(rows(false, Some(0.25), "1 of 4")));
            let drawn = list();
            assert_eq!(
                shown_text(&drawn),
                [
                    "Open",
                    "In a window",
                    "Share",
                    "3 devices",
                    "Copying",
                    "1 of 4"
                ],
                "{key}"
            );
            let buttons = all::<gtk::Button>(&drawn);
            assert_eq!(buttons.len(), 2, "{key}: progress is not a button");
            assert!(buttons.iter().all(|b| b.has_css_class(class)), "{key}");
            assert_eq!(buttons[1].accessible_role(), gtk::AccessibleRole::Switch);
            let switch = all::<gtk::Switch>(&drawn).remove(0);
            let bar = all::<gtk::ProgressBar>(&drawn).remove(0);
            assert!(!switch.is_active() && !switch.can_target(), "{key}");
            assert_eq!(bar.fraction(), 0.25, "{key}");

            // Choosing the switch reports it; the extension's answer moves it.
            buttons[1].emit_clicked();
            let event = tuna_extension::protocol::decode_event(&events.try_recv().unwrap()[4..]);
            assert_eq!(
                event.unwrap(),
                Event::MenuItem {
                    key: key.into(),
                    item: "s".into(),
                    value: None
                }
            );
            assert!(!switch.is_active(), "{key}: only the extension says so");
            render(&host, id, &request(rows(true, Some(0.5), "2 of 4")));
            assert!(switch.is_active(), "{key}");
            assert_eq!(bar.fraction(), 0.5, "{key}");
            assert!(shown_text(&drawn).contains(&"2 of 4".to_owned()), "{key}");
            // The same widgets, so an open menu keeps its focus.
            assert_eq!(all::<gtk::Button>(&list()), buttons, "{key}");
            assert_eq!(all::<gtk::ProgressBar>(&list()).len(), 1, "{key}");
            assert_eq!(all::<gtk::ProgressBar>(&list())[0], bar, "{key}");

            // Indeterminate and back, still in place.
            render(&host, id, &request(rows(true, None, "")));
            assert!(!shown_text(&drawn).contains(&"2 of 4".to_owned()), "{key}");
            render(&host, id, &request(rows(true, Some(1.0), "")));
            assert_eq!(bar.fraction(), 1.0, "{key}");
            assert_eq!(all::<gtk::ProgressBar>(&list())[0], bar, "{key}");

            // Another row's change rebuilds the menu.
            let mut more = rows(true, Some(1.0), "");
            more.push(MenuItem::action("b", "Close"));
            render(&host, id, &request(more));
            assert_eq!(all::<gtk::Button>(&list()).len(), 3, "{key}");
            assert_ne!(all::<gtk::Button>(&list())[0], buttons[0], "{key}");
        }
    }

    fn renders_indicator_menu_and_toggle_updates() {
        let _dispatch = crate::test_dispatch_guard();
        let host = Host::headless();
        let left = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let center = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let right = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        host.set_panel_boxes(&left, &center, &right);
        let added = Rc::new(RefCell::new(Vec::<services::Tile>::new()));
        let removed = Rc::new(Cell::new(0usize));
        host.attach_quick_settings(QsHooks {
            add: {
                let added = added.clone();
                Rc::new(move |id, _, tile, _menu| {
                    assert_eq!(id, "extension:org.fuzz.All:t");
                    added.borrow_mut().push(tile.clone())
                })
            },
            remove: {
                let removed = removed.clone();
                Rc::new(move |_| removed.set(removed.get() + 1))
            },
        });
        let _events = connected(
            &host,
            "org.fuzz.All",
            &[
                Capability::AddIndicator,
                Capability::AddPanelMenu,
                Capability::AddQuickSettingsToggle,
            ],
        );

        // Every contribution kind renders.
        render(&host, "org.fuzz.All", &indicator("i"));
        assert_eq!(drawn_keys(&host, "org.fuzz.All"), vec!["i".to_owned()]);
        assert_eq!(children(&host.panel()), 1);
        render(
            &host,
            "org.fuzz.All",
            &menu(
                "m",
                Some(PanelPlacement {
                    panel_box: PanelBox::Right,
                    position: 0,
                }),
            ),
        );
        assert_eq!(children(&right), 1, "a placed menu goes in its box");
        render(
            &host,
            "org.fuzz.All",
            &toggle("t", "Toggle", vec![MenuItem::action("a", "A")]),
        );
        assert_eq!(added.borrow().len(), 1);
        assert_eq!(children(&host.system_indicators()), 0);

        // Updating in place changes no widget count; moving a menu moves
        // the widget between boxes.
        render(
            &host,
            "org.fuzz.All",
            &menu(
                "m",
                Some(PanelPlacement {
                    panel_box: PanelBox::Left,
                    position: 0,
                }),
            ),
        );
        assert_eq!(children(&right), 0, "the old placement is removed");
        assert_eq!(children(&left), 1, "the new placement is used");
        render(&host, "org.fuzz.All", &indicator("i"));
        assert_eq!(children(&host.panel()), 1, "indicator updates in place");

        // A toggle losing its menu is rebuilt without a menu arrow, and
        // removing the contribution removes the tile.
        render(&host, "org.fuzz.All", &toggle("t", "Toggle", vec![]));
        assert_eq!(removed.get(), 1, "the old tile is removed");
        assert_eq!(added.borrow().len(), 2, "the plain tile replaces it");
        render(&host, "org.fuzz.All", &Request::Remove { key: "t".into() });
        assert_eq!(removed.get(), 2);
        assert!(drawn_keys(&host, "org.fuzz.All").contains(&"m".to_owned()));
        assert!(!drawn_keys(&host, "org.fuzz.All").contains(&"t".to_owned()));

        // Quick Settings indicators get their own per-extension box.
        render(
            &host,
            "org.fuzz.All",
            &Request::SetIndicator {
                key: "status".into(),
                icon: "network-vpn-symbolic".into(),
                label: "VPN".into(),
                tooltip: String::new(),
                area: IndicatorArea::QuickSettings,
                tone: Default::default(),
            },
        );
        assert_eq!(children(&host.system_indicators()), 1);
        render(
            &host,
            "org.fuzz.All",
            &Request::SetIndicator {
                key: "status".into(),
                icon: "network-vpn-symbolic".into(),
                label: "VPN2".into(),
                tooltip: String::new(),
                area: IndicatorArea::Panel,
                tone: Default::default(),
            },
        );
        assert_eq!(children(&host.panel()), 2, "changing area rebuilds it");
    }

    fn keeps_contribution_and_menu_bounds_under_a_hostile_sequence() {
        let _dispatch = crate::test_dispatch_guard();
        let host = Host::headless();
        let added = Rc::new(Cell::new(0usize));
        host.attach_quick_settings(QsHooks {
            add: {
                let added = added.clone();
                Rc::new(move |_, _, _, _| added.set(added.get() + 1))
            },
            remove: Rc::new(|_| {}),
        });
        let _events = connected(
            &host,
            "org.fuzz.Hostile",
            &[
                Capability::AddIndicator,
                Capability::AddPanelMenu,
                Capability::AddQuickSettingsToggle,
                Capability::SendNotification,
            ],
        );
        let hostile_icon = "../../etc/passwd";
        let hostile_text = "x".repeat(MAX_TEXT + 1);
        let many_items: Vec<MenuItem> = (0..MAX_MENU_ITEMS + 8)
            .map(|i| MenuItem::action(&format!("row{i}"), "Row"))
            .collect();

        // Eight valid contributions, then a quota-refused ninth.
        for index in 0..MAX_CONTRIBUTIONS {
            render(
                &host,
                "org.fuzz.Hostile",
                &toggle(&format!("t{index}"), "Toggle", vec![]),
            );
        }
        render(&host, "org.fuzz.Hostile", &indicator("ninth"));
        assert_eq!(
            host.conns
                .borrow()
                .get("org.fuzz.Hostile")
                .unwrap()
                .session
                .contributions()
                .len(),
            MAX_CONTRIBUTIONS
        );
        assert_eq!(added.get(), MAX_CONTRIBUTIONS);

        // Invalid content is refused without reaching any widget.
        let mut bad_toggle = toggle("bad-icon", "Bad", vec![]);
        if let Request::SetToggle { icon, .. } = &mut bad_toggle {
            *icon = hostile_icon.into();
        }
        for bad in [
            bad_toggle,
            Request::SetIndicator {
                key: "bad-icon2".into(),
                icon: hostile_icon.into(),
                label: String::new(),
                tooltip: String::new(),
                area: IndicatorArea::Panel,
                tone: Default::default(),
            },
            Request::SetIndicator {
                key: "bad-text".into(),
                icon: "network-vpn-symbolic".into(),
                label: hostile_text.clone(),
                tooltip: String::new(),
                area: IndicatorArea::Panel,
                tone: Default::default(),
            },
            Request::SetPanelMenu {
                key: "bad-items".into(),
                icon: "open-menu-symbolic".into(),
                label: String::new(),
                tooltip: String::new(),
                items: many_items.clone(),
                placement: None,
                tone: Default::default(),
            },
        ] {
            render(&host, "org.fuzz.Hostile", &bad);
        }
        assert!(!drawn_keys(&host, "org.fuzz.Hostile").contains(&"bad-icon".to_owned()));
        assert!(!drawn_keys(&host, "org.fuzz.Hostile").contains(&"bad-text".to_owned()));
        assert!(!drawn_keys(&host, "org.fuzz.Hostile").contains(&"bad-items".to_owned()));

        // A key cannot change contribution kind; removing frees a slot.
        render(&host, "org.fuzz.Hostile", &indicator("t0"));
        assert_eq!(
            host.conns
                .borrow()
                .get("org.fuzz.Hostile")
                .unwrap()
                .session
                .contribution("t0")
                .map(Contribution::capability),
            Some(Capability::AddQuickSettingsToggle)
        );
        render(
            &host,
            "org.fuzz.Hostile",
            &Request::Remove { key: "t0".into() },
        );
        render(&host, "org.fuzz.Hostile", &indicator("t0"));
        assert_eq!(
            host.conns
                .borrow()
                .get("org.fuzz.Hostile")
                .unwrap()
                .session
                .contribution("t0")
                .map(Contribution::capability),
            Some(Capability::AddIndicator)
        );

        // A flood with arbitrary keys/removals cannot grow the drawn map
        // past the contribution limit. One second per request keeps the
        // broker's sustained rate limit out of the way.
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut now = Instant::now();
        for _ in 0..512 {
            now += Duration::from_secs(1);
            let key = format!("k{}", next() % 64);
            let request = match next() % 4 {
                0 => Request::Remove { key },
                1 => toggle(&key, "Toggle", vec![]),
                2 => menu(&key, None),
                _ => Request::SetIndicator {
                    key,
                    icon: "network-vpn-symbolic".into(),
                    label: String::new(),
                    tooltip: String::new(),
                    area: if next() % 2 == 0 {
                        IndicatorArea::Panel
                    } else {
                        IndicatorArea::QuickSettings
                    },
                    tone: Default::default(),
                },
            };
            render_at(&host, "org.fuzz.Hostile", &request, now);
            let conns = host.conns.borrow();
            let conn = conns.get("org.fuzz.Hostile").unwrap();
            assert!(conn.session.contributions().len() <= MAX_CONTRIBUTIONS);
            let drawn = drawn_keys(&host, "org.fuzz.Hostile");
            assert!(drawn.len() <= conn.session.contributions().len());
        }
    }

    #[test]
    fn only_a_users_own_gnome_list_counts() {
        let user = "['gsconnect@andyholmes.github.io']";
        let image = "['caffeine@patapon.info', 'gsconnect@andyholmes.github.io']";
        assert_eq!(
            user_gnome_list(user, image),
            Some(vec!["gsconnect@andyholmes.github.io".to_string()])
        );
        assert_eq!(user_gnome_list(image, image), None, "the image's default");
        assert_eq!(user_gnome_list("", image), None);
        assert_eq!(user_gnome_list("\n", ""), None, "unset everywhere");
        assert_eq!(
            user_gnome_list("@as []", ""),
            Some(Vec::new()),
            "the user turned everything off"
        );
        assert_eq!(user_gnome_list("not a variant", ""), None);
    }

    fn extensions_fixture() -> (SettingsFixture, gio::Settings) {
        let fixture = SettingsFixture::new(
            r#"<schemalist>
  <schema id="org.tuna.shell.extensions" path="/org/tuna/shell/extensions/">
    <key name="enabled-extensions" type="as"><default>['org.tuna.extensions.Valent', 'org.tuna.extensions.CommandMenu', 'org.tuna.extensions.BudsLink']</default></key>
    <key name="disable-user-extensions" type="b"><default>false</default></key>
    <key name="revoked-capabilities" type="a{sas}"><default>{}</default></key>
    <key name="gnome-migrated" type="b"><default>false</default></key>
  </schema>
</schemalist>"#,
        );
        let settings = fixture.settings("org.tuna.shell.extensions");
        (fixture, settings)
    }

    #[test]
    fn migration_ignores_bookkeeping_key_and_updates_list_before_flag() {
        assert!(!should_reload_on_key("gnome-migrated"));
        assert!(should_reload_on_key("enabled-extensions"));
        assert!(should_reload_on_key("disable-user-extensions"));
        assert!(should_reload_on_key("revoked-capabilities"));

        let _guard = crate::test_dispatch_guard();
        let (_fixture, settings) = extensions_fixture();
        let reloads: Rc<RefCell<Vec<Vec<String>>>> = Rc::new(RefCell::new(Vec::new()));
        let seen = reloads.clone();
        settings.connect_changed(None, move |s, key| {
            if should_reload_on_key(key) {
                let list = s
                    .strv("enabled-extensions")
                    .iter()
                    .map(|v| v.to_string())
                    .collect();
                seen.borrow_mut().push(list);
            }
        });

        let make_found = || {
            let entries = [
                ("org.tuna.extensions.Valent", "gsconnect@andyholmes.github.io"),
                ("org.tuna.extensions.CommandMenu", "custom-command-list@storageb.github.com"),
                ("org.tuna.extensions.BudsLink", "BudsLink-Companion@maniacx.github.com"),
            ]
            .into_iter()
            .map(|(id, uuid)| {
                let path = PathBuf::from(format!("/x/{id}.toml"));
                let text = format!(
                    "id = \"{id}\"\nname = \"{id}\"\nexec = \"/bin/true\"\napi = 1\ngnome-uuid = [\"{uuid}\"]\n"
                );
                let installed = Installed {
                    manifest: Manifest::parse(&text, Path::new(&path), true).unwrap(),
                    path,
                    origin: Origin::System,
                };
                (id.to_owned(), installed)
            })
            .collect();
            Found {
                extensions: entries,
                problems: Vec::new(),
            }
        };

        let gnome = vec!["caffeine@patapon.info".to_string()];
        apply_gnome_migration(&settings, make_found, Some(&gnome));
        dispatch_until(&glib::MainContext::default(), || {
            !reloads.borrow().is_empty()
        });
        assert!(settings.boolean("gnome-migrated"));
        assert!(settings.strv("enabled-extensions").is_empty());
        assert_eq!(*reloads.borrow(), vec![Vec::<String>::new()]);
    }

    #[test]
    fn migration_without_user_gnome_selection_preserves_image_defaults() {
        let _guard = crate::test_dispatch_guard();
        let (_fixture, settings) = extensions_fixture();
        apply_gnome_migration(&settings, Found::default, None);
        assert!(settings.boolean("gnome-migrated"));
        let enabled: Vec<String> = settings
            .strv("enabled-extensions")
            .iter()
            .map(|v| v.to_string())
            .collect();
        assert_eq!(
            enabled,
            vec![
                "org.tuna.extensions.Valent",
                "org.tuna.extensions.CommandMenu",
                "org.tuna.extensions.BudsLink",
            ]
        );
    }
}
