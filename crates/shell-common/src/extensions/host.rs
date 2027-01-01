//! The part of the extension host that has no toolkit in it: it finds
//! manifests, launches each enabled extension, passes what it sends
//! through its [`Session`] and tells the shell what to draw ([`View`]).
//! Each shell (the GTK one and `runa/`) compiles this file, so both make
//! the same checks. It needs `crate::notify::NotifyUi`,
//! `crate::settings` and `crate::fd_watch` from the shell.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gio::prelude::*;
use tuna_extension::broker::{Contribution, Fault, Outcome, Session};
use tuna_extension::decoration::{self, Anchor, Claim};
use tuna_extension::discovery::{self, Installed, Origin};
use tuna_extension::limits::{
    HEARTBEAT_SECONDS, HELLO_TIMEOUT_SECONDS, MAX_QUEUED_EVENTS, SECRET_SECONDS,
};
use tuna_extension::link::{FromShell, ToShell};
use tuna_extension::protocol::{
    Event, FrameError, FrameReader, MenuItem, NotifyAction, SearchResult, SecretText,
};
use tuna_extension::supervisor::Decision;
use tuna_extension::system_status::{Monitor, Topic};
use tuna_extension::tray::SupersedeRule;
use tuna_extension::{supervisor, Capability};
use tuna_shell_control::features::secret_clipboard::SecretClipboard;

use super::registry::{self, Action, Registry, Settings, State};
use super::remote::{self, Change, LinkEvent, Remote};
use super::{crash_guard, dev, watch};

/// Who writes in the log.
pub(super) const SHELL: &str = env!("CARGO_PKG_NAME");

pub const SCHEMA: &str = "org.tuna.shell.extensions";

pub const BUS_NAME: &str = "org.tuna.Shell.Extensions";

pub const BUS_PATH: &str = "/org/tuna/Shell/Extensions";

pub const NOTICE_ICON: &str = "application-x-addon-symbolic";

pub(super) const WATCH_QUIET: Duration = Duration::from_millis(150);

/// The Quick Settings layout id of an extension's toggle: contributions
/// are keyed, so one extension can hold several toggles.
pub fn toggle_id(id: &str, key: &str) -> String {
    format!("extension:{id}:{key}")
}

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
        eprintln!("{SHELL}: opening Extensions: {e}");
    }
}

/// `tuna-extensions --show ID`: one argument each, never a shell line.
pub(super) fn details_argv(id: &str) -> Vec<std::ffi::OsString> {
    vec!["tuna-extensions".into(), "--show".into(), id.into()]
}

/// `tuna-extensions --extension=builtin:ID`.
pub(super) fn builtin_argv(id: &str) -> Vec<std::ffi::OsString> {
    vec![
        "tuna-extensions".into(),
        format!("--extension=builtin:{id}").into(),
    ]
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

/// From the reader threads.
enum Msg {
    Frame(String, u64, Vec<u8>),
    Closed(String, u64, String),
    /// From the extension broker's link.
    Link(LinkEvent),
}

/// One live connection.
pub(super) struct Conn {
    pub(super) generation: u64,
    pub(super) session: Session,
    pub(super) child: Option<Child>,
    /// What containment the process launched with; the Extensions window
    /// will list it. Until then it is named in fault logs.
    pub(super) sandbox: tuna_extension::sandbox::Status,
    /// Its D-Bus filter; it must live as long as the process.
    pub(super) proxy: Option<tuna_extension::bus_proxy::BusProxy>,
    pub(super) out: mpsc::SyncSender<Vec<u8>>,
    /// Orders enabling for decoration ownership: later wins.
    pub(super) enabled_seq: u64,
}

pub(super) struct Development {
    pub(super) installed: Installed,
    pub(super) lease: dev::Lease,
}

pub struct Core {
    pub(super) registry: RefCell<Registry>,
    pub(super) conns: RefCell<HashMap<String, Conn>>,
    /// The session's extension broker, which then runs every extension but
    /// those under development ([`Core::remote_for`]).
    pub(super) remote: Option<RefCell<Remote>>,
    discovery_watches: RefCell<Vec<watch::Watch>>,
    pub(super) binary_watches: RefCell<BTreeMap<String, watch::Binary>>,
    pub(super) dev_dir: RefCell<Option<PathBuf>>,
    pub(super) development: RefCell<BTreeMap<String, Development>>,
    watch_timeout: Cell<Option<glib::SourceId>>,
    rescan_pending: Cell<bool>,
    pub(super) next_seq: Cell<u64>,
    notify: Option<Rc<crate::notify::NotifyUi>>,
    /// Live keyed notifications: (extension id, key) to the center id.
    notices: RefCell<HashMap<(String, String), u64>>,
    settings: Option<gio::Settings>,
    /// Draws what extensions show. Set before anything runs.
    view: OnceCell<Box<dyn View>>,
    tx: async_channel::Sender<Msg>,
    bus: RefCell<Option<gio::DBusConnection>>,
    /// This session's crash-recovery files ([`crash_guard`]).
    guard_dir: Option<PathBuf>,
    breadcrumb: RefCell<crash_guard::Breadcrumb>,
    /// Whether a timeout to expire the breadcrumb is pending.
    breadcrumb_timer: Cell<bool>,
    /// Detects what `read-system-status` extensions subscribe to.
    pub(super) monitor: RefCell<Monitor>,
    /// Tells of the monitor's files: only while something is subscribed.
    status_watches: RefCell<Vec<watch::PathWatch>>,
    /// The latest status timer; an earlier one does nothing.
    status_timer: Cell<u64>,
}

/// What a shell does for the extensions that run. Everything here has
/// passed the extension's [`Session`]: it may ask for it, and it is within
/// the limits.
pub trait View {
    /// Draw the contribution `key` of `id`, in the place of an earlier one.
    fn draw(&self, id: &str, key: &str, contribution: Contribution);
    /// Dim it: the extension can't be reached.
    fn set_sensitive(&self, id: &str, key: &str, sensitive: bool);
    fn remove(&self, id: &str, key: &str);
    /// `id` was stopped: nothing of it may stay on screen.
    fn stopped(&self, id: &str);
    /// The overview's search has an answer, or lost who gave it.
    fn search(&self, update: SearchUpdate);
    /// The user chose a row that puts `text` on the clipboard.
    fn copy(&self, text: &str);
    /// Hand a secret the user asked an extension for to the compositor,
    /// which alone can take the clipboard with no window focused.
    fn copy_secret(&self, secret: SecretClipboard);
    /// The user chose a row that opens the app grid.
    fn show_applications(&self);
    /// The tray items to hide from now on.
    fn supersede(&self, rules: Vec<SupersedeRule>);
}

impl Core {
    /// A host that draws nothing before [`Self::set_view`].
    pub fn new(notify: Option<Rc<crate::notify::NotifyUi>>, remote: Option<Remote>) -> Rc<Self> {
        let (tx, rx) = async_channel::bounded::<Msg>(1024);
        let host = Rc::new(Self {
            registry: RefCell::new(Registry::default()),
            conns: RefCell::new(HashMap::new()),
            remote: remote.map(RefCell::new),
            discovery_watches: RefCell::new(Vec::new()),
            binary_watches: RefCell::new(BTreeMap::new()),
            dev_dir: RefCell::new(None),
            development: RefCell::new(BTreeMap::new()),
            watch_timeout: Cell::new(None),
            rescan_pending: Cell::new(false),
            next_seq: Cell::new(0),
            notify,
            notices: RefCell::new(HashMap::new()),
            settings: crate::settings(SCHEMA),
            view: OnceCell::new(),
            tx,
            bus: RefCell::new(None),
            guard_dir: crash_guard::default_session_dir(),
            breadcrumb: RefCell::new(crash_guard::Breadcrumb::open(None)),
            breadcrumb_timer: Cell::new(false),
            monitor: RefCell::new(Monitor::from_env()),
            status_watches: RefCell::new(Vec::new()),
            status_timer: Cell::new(0),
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

    pub fn set_view(&self, view: Box<dyn View>) {
        let _ = self.view.set(view);
    }

    fn view(&self) -> Option<&dyn View> {
        self.view.get().map(Box::as_ref)
    }

    /// Who owns each anchor right now: the most recently enabled
    /// extension with a decoration on it.
    pub fn decoration_owners(&self) -> std::collections::BTreeMap<Anchor, Claim> {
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

    fn search_update(&self, update: SearchUpdate) {
        if let Some(view) = self.view() {
            view.search(update);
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

    /// The icon that stands for `id`: its manifest's, else the one for any
    /// extension.
    pub fn icon(&self, id: &str) -> String {
        self.registry
            .borrow()
            .entry(id)
            .and_then(|e| e.installed.manifest.icon.clone())
            .unwrap_or_else(|| NOTICE_ICON.to_owned())
    }

    /// Scan, start what is enabled, and follow the settings.
    pub fn start(self: &Rc<Self>) {
        // Before the first scan: a restarted shell holds back what its
        // predecessor was showing when it crashed (#1900).
        let recovery =
            crash_guard::recover(self.guard_dir.as_deref(), crash_guard::Start::from_env());
        if recovery.safe_mode || !recovery.quarantined.is_empty() {
            eprintln!(
                "{SHELL}: extensions: safe mode {}, quarantined {:?}",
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

    pub fn link_event(self: &Rc<Self>, event: LinkEvent) {
        let Some(remote) = self.remote.as_ref() else {
            return;
        };
        let mut transient = None;
        match event {
            LinkEvent::Connected(out) => {
                eprintln!("{SHELL}: connected to the extension broker");
                remote.borrow_mut().connected(out, &self.registry.borrow());
            }
            LinkEvent::Frame(frame) => match serde_json::from_slice::<ToShell>(&frame) {
                Ok(
                    frame @ (ToShell::Notification { .. }
                    | ToShell::SearchResults { .. }
                    | ToShell::CopySecret { .. }),
                ) => transient = Some(frame),
                Ok(frame) => remote.borrow_mut().apply(frame),
                Err(error) => {
                    eprintln!("{SHELL}: extension broker: invalid frame: {error}");
                }
            },
            LinkEvent::Lost(why) => match remote.borrow_mut().lost(Instant::now()) {
                Decision::RestartAfter(delay) => {
                    eprintln!(
                        "{SHELL}: extension broker lost ({why}); reconnecting in {}s",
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
                    "{SHELL}: extension broker lost ({why}); extensions are unavailable \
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
            Some(ToShell::CopySecret { extension, text }) => {
                let allowed = remote.borrow().allows(&extension);
                if allowed {
                    self.copy_secret(&extension, text);
                }
            }
            _ => self.follow_broker(),
        }
    }

    /// The user asked `id` for a secret, and here it is.
    fn copy_secret(self: &Rc<Self>, id: &str, text: SecretText) {
        self.mark(id);
        if let Some(view) = self.view() {
            view.copy_secret(SecretClipboard {
                text: tuna_shell_control::Secret(text.0),
                clear_after_secs: SECRET_SECONDS,
            });
        }
    }

    /// Take the extensions' states and contributions from the broker's link.
    pub(super) fn follow_broker(self: &Rc<Self>) {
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
        let Some(view) = self.view() else { return };
        match change {
            Change::Draw {
                id,
                key,
                contribution,
                sensitive,
            } => {
                self.mark(&id);
                view.draw(&id, &key, contribution);
                view.set_sensitive(&id, &key, sensitive);
            }
            Change::Sensitive { id, key, sensitive } => view.set_sensitive(&id, &key, sensitive),
            Change::Undraw { id, key } => {
                self.mark(&id);
                view.remove(&id, &key);
            }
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
    pub(super) fn send_settings(self: &Rc<Self>) {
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
            eprintln!("{SHELL}: extension {}: {why}", path.display());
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

    pub(super) fn load_development(
        self: &Rc<Self>,
        found: &mut discovery::Found,
        settings: &mut Settings,
    ) {
        let mut sessions = self.development.borrow_mut();
        sessions.retain(|id, _| {
            !settings.disable_user_extensions && !found.extensions.contains_key(id)
        });
        if let Some(dir) = self.dev_dir.borrow().as_ref() {
            for path in dev::pending(dir) {
                let (installed, mut lease) = match dev::accept(&path) {
                    Ok(session) => session,
                    Err(error) => {
                        eprintln!("{SHELL}: extension development request: {error}");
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

    pub fn run(self: &Rc<Self>, actions: Vec<Action>) {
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
                Action::TrayRules(rules) => {
                    if let Some(view) = self.view() {
                        view.supersede(rules);
                    }
                }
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
            Err(e) => eprintln!("{SHELL}: extension {id}: {e}"),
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
    pub(super) fn stop(&self, id: &str, generation: u64) {
        let conn = {
            let mut conns = self.conns.borrow_mut();
            match conns.get(id) {
                Some(c) if c.generation == generation => conns.remove(id),
                _ => None,
            }
        };
        let Some(mut conn) = conn else { return };
        if let Some(view) = self.view() {
            view.stopped(id);
        }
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
            &format!("{SHELL}: {title}"),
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
    pub fn manual_restart(self: &Rc<Self>, id: &str) {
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
                    "{SHELL}: extension {id}: not restarted: no link to the extension \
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

    pub(super) fn fault(self: &Rc<Self>, id: &str, generation: u64, fault: Fault) {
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
        eprintln!("{SHELL}: extension {id} {fault} ({sandbox})");
        // The extension's own log (its journal identifier) says why the
        // shell stopped it, beside what the extension printed.
        let _ = tuna_extension::journal::line(
            id,
            tuna_extension::journal::WARNING,
            &format!("{SHELL}: the extension {fault}"),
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
            conn.session.sent(event);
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
        let now = Instant::now();
        let pings: Vec<(String, u64, Result<Option<Event>, Fault>)> = self
            .conns
            .borrow_mut()
            .iter_mut()
            .filter(|(_, c)| c.session.welcomed())
            .map(|(id, c)| (id.clone(), c.generation, c.session.heartbeat(now)))
            .collect();
        for (id, generation, ping) in pings {
            match ping {
                Ok(Some(event)) => self.send(&id, &event),
                Ok(None) => {}
                Err(fault) => self.fault(&id, generation, fault),
            }
        }
    }

    /// Read the subscribed topics and send each extension what it is
    /// owed. Nothing is read without a subscriber.
    pub(super) fn send_status(self: &Rc<Self>, now: Instant) {
        let topics: Vec<Topic> = self
            .conns
            .borrow()
            .values()
            .flat_map(|c| c.session.topics())
            .collect();
        let timer = self.status_timer.get() + 1;
        self.status_timer.set(timer);
        if topics.is_empty() {
            self.status_watches.take();
            return;
        }
        // Before the read, so that a change in between is not lost.
        if self.status_watches.borrow().is_empty() {
            let markers: Vec<_> = self.monitor.borrow().markers().collect();
            let watches = markers.into_iter().map(|path| {
                let weak = Rc::downgrade(self);
                watch::PathWatch::new(path, watch::Interest::File, move || {
                    if let Some(host) = weak.upgrade() {
                        host.send_status(Instant::now());
                    }
                })
            });
            self.status_watches.replace(watches.collect());
        }
        let readings = self.monitor.borrow_mut().read(&topics, now);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(self.monitor.borrow().next_read(now), move || {
            if let Some(host) = weak.upgrade() {
                if host.status_timer.get() == timer {
                    host.send_status(Instant::now());
                }
            }
        });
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

    pub fn frame(self: &Rc<Self>, id: &str, generation: u64, frame: &[u8]) {
        self.frame_at(id, generation, frame, Instant::now());
    }

    /// [`Self::frame`] with the clock the broker sees. The headless
    /// extension tests advance it so a long hostile sequence does not
    /// trip the per-second rate limit.
    pub fn frame_at(self: &Rc<Self>, id: &str, generation: u64, frame: &[u8], now: Instant) {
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
            Ok(Outcome::CopySecret(text)) => self.copy_secret(id, text),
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
                if let Some(view) = self.view() {
                    view.remove(id, &key);
                }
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
    pub fn mark(self: &Rc<Self>, id: &str) {
        self.breadcrumb.borrow_mut().touch(id, Instant::now());
        if !self.breadcrumb_timer.replace(true) {
            self.arm_breadcrumb_expiry(crash_guard::WINDOW);
        }
    }

    fn arm_breadcrumb_expiry(self: &Rc<Self>, after: Duration) {
        let weak = Rc::downgrade(self);
        // Of the thread's own context, so that a host in a test leaves nothing in the default one.
        glib::spawn_future_local(async move {
            glib::timeout_future(after).await;
            let Some(host) = weak.upgrade() else { return };
            let now = Instant::now();
            let next = host.breadcrumb.borrow_mut().expire(now);
            match next {
                Some(next) => host.arm_breadcrumb_expiry(next.saturating_duration_since(now)),
                None => host.breadcrumb_timer.set(false),
            }
        });
    }

    /// Draw or update the contribution `key` of `id`.
    fn draw(self: &Rc<Self>, id: &str, key: &str) {
        let contribution = {
            let conns = self.conns.borrow();
            conns
                .get(id)
                .and_then(|conn| conn.session.contribution(key).cloned())
        };
        if let (Some(contribution), Some(view)) = (contribution, self.view()) {
            view.draw(id, key, contribution);
        }
    }

    pub fn press(self: &Rc<Self>, id: &str, key: &str, active: bool) {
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
    pub fn menu_item(self: &Rc<Self>, id: &str, key: &str, item: &str, value: Option<u8>) {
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
        if let Some(view) = self.view() {
            if !copy.is_empty() {
                view.copy(&copy);
            }
            if apps {
                view.show_applications();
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
                let granted: Vec<&str> = if running || (!m.has_program() && e.state == State::Running)
                {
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
                    eprintln!("{SHELL}: {BUS_PATH}: {e}");
                }
            },
            |_, _| {},
            |_, _| eprintln!("{SHELL}: {BUS_NAME} is owned elsewhere"),
        );
    }
}

impl Drop for Core {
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
        eprintln!("{SHELL}: extension reader: {e}");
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
        eprintln!("{SHELL}: extension writer: {e}");
    }
}

/// GNOME's `enabled-extensions` as the user set it, from `dconf read`
/// (`read`, the effective value) and `dconf read -d` (`default`, what
/// the system's dconf databases give). Unset, or equal to the system
/// default, means the image chose it: `None`. Here rather than in the
/// toolkit-free `registry` so that file stays free of GLib: the fuzz
/// target compiles it directly.
pub(super) fn user_gnome_list(read: &str, default: &str) -> Option<Vec<String>> {
    let read = read.trim();
    if read.is_empty() || read == default.trim() {
        return None;
    }
    glib::Variant::parse(Some(glib::VariantTy::STRING_ARRAY), read)
        .ok()?
        .get::<Vec<String>>()
}

pub(super) fn should_reload_on_key(key: &str) -> bool {
    key != "gnome-migrated"
}

/// Apply GNOME's user `enabled-extensions` selection to `settings` before
/// marking `gnome-migrated`, so `enabled-extensions` settles before any
/// listener or initial reload runs.
pub(super) fn apply_gnome_migration(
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

/// Which of `children` existing children a widget added at `position`
/// follows (`None`: it goes first), as Clutter's
/// `insert_child_at_index`: a position past the end appends.
pub fn insert_after(children: usize, position: u32) -> Option<usize> {
    let position = usize::try_from(position).unwrap_or(usize::MAX);
    position.min(children).checked_sub(1)
}
