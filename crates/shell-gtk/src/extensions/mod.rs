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
//! Settings: `org.tuna.shell.extensions` (`enabled-extensions`,
//! `disable-user-extensions`, `revoked-capabilities`). The Extensions
//! window (`tuna-extensions`) reads state over
//! `org.tuna.Shell.Extensions` on the session bus.

pub mod registry;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::process::Child;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gtk4 as gtk;
use gtk4::prelude::*;
use tuna_extension::broker::{Contribution, Fault, Outcome, Session};
use tuna_extension::discovery::{self, Origin};
use tuna_extension::limits::{HEARTBEAT_SECONDS, HELLO_TIMEOUT_SECONDS, MAX_QUEUED_EVENTS};
use tuna_extension::protocol::{
    Event, FrameError, FrameReader, IndicatorArea, MenuItem, MenuItemKind, PanelBox, PanelPlacement,
};
use tuna_extension::{supervisor, Capability};

use self::registry::{Action, Registry, Settings, State};
use crate::services;

pub const SCHEMA: &str = "org.tuna.shell.extensions";
pub const BUS_NAME: &str = "org.tuna.Shell.Extensions";
pub const BUS_PATH: &str = "/org/tuna/Shell/Extensions";
const NOTICE_ICON: &str = "application-x-addon-symbolic";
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

/// Adds a toggle and its optional menu to the Quick Settings grid.
pub type AddTile = dyn Fn(&services::Tile, Option<&crate::QsMenu>);

/// Quick Settings hooks: add a tile (with its menu) to the grid, and
/// take one out again.
pub struct QsHooks {
    pub add: Rc<AddTile>,
    pub remove: Rc<dyn Fn(&gtk::Widget)>,
}

/// From the reader threads.
enum Msg {
    Frame(String, u64, Vec<u8>),
    Closed(String, u64, String),
}

/// What is drawn for one contribution.
enum Drawn {
    Panel {
        widget: gtk::Widget,
        image: gtk::Image,
        label: gtk::Label,
        /// The menu rows' box, for panel menus.
        list: Option<gtk::Box>,
        popover: Option<gtk::Popover>,
        /// Where a panel menu asked to go.
        placement: Option<PanelPlacement>,
    },
    Toggle {
        tile: services::Tile,
        menu: Option<crate::QsMenu>,
        list: Option<gtk::Box>,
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
    out: mpsc::SyncSender<Vec<u8>>,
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

pub struct Host {
    registry: RefCell<Registry>,
    conns: RefCell<HashMap<String, Conn>>,
    panel: gtk::Box,
    boxes: RefCell<Option<PanelBoxes>>,
    /// Quick Settings indicators, among the system indicators.
    system: gtk::Box,
    qs: RefCell<Option<QsHooks>>,
    notify: Option<Rc<crate::notify::NotifyUi>>,
    settings: Option<gio::Settings>,
    tx: async_channel::Sender<Msg>,
    bus: RefCell<Option<gio::DBusConnection>>,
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
        Self::assemble(panel, system, tx, rx, Some(notify))
    }

    fn assemble(
        panel: gtk::Box,
        system: gtk::Box,
        tx: async_channel::Sender<Msg>,
        rx: async_channel::Receiver<Msg>,
        notify: Option<Rc<crate::notify::NotifyUi>>,
    ) -> Rc<Self> {
        let host = Rc::new(Self {
            registry: RefCell::new(Registry::default()),
            conns: RefCell::new(HashMap::new()),
            panel,
            boxes: RefCell::new(None),
            system,
            qs: RefCell::new(None),
            notify,
            settings: crate::settings(SCHEMA),
            tx,
            bus: RefCell::new(None),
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
                }
            }
        });
        host
    }

    /// A host with no notification surface, for the headless GTK tests:
    /// widgets are built but nothing posts to the notification daemon.
    #[cfg(test)]
    pub fn headless() -> Rc<Self> {
        let panel = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        panel.add_css_class("tuna-extension-indicators");
        panel.set_visible(false);
        let system = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        system.add_css_class("tuna-extension-system-indicators");
        system.set_visible(false);
        let (tx, rx) = async_channel::bounded::<Msg>(1024);
        Self::assemble(panel, system, tx, rx, None)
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
        let after = insert_after(children.len(), placement.position).map(|i| &children[i]);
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
        if let Some(settings) = self.settings.as_ref() {
            let weak = Rc::downgrade(self);
            settings.connect_changed(None, move |_, _| {
                if let Some(host) = weak.upgrade() {
                    host.reload();
                }
            });
        }
        self.migrate_gnome_once();
        self.reload();
        self.serve_dbus();
        let weak = Rc::downgrade(self);
        glib::timeout_add_seconds_local(HEARTBEAT_SECONDS as u32, move || {
            let Some(host) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            host.heartbeat();
            glib::ControlFlow::Continue
        });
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
        }
    }

    /// Rescan manifests and re-apply settings.
    pub fn reload(self: &Rc<Self>) {
        let found = discovery::discover(&discovery::default_dirs());
        for (path, why) in &found.problems {
            eprintln!("tuna-shell-gtk: extension {}: {why}", path.display());
        }
        let actions = self
            .registry
            .borrow_mut()
            .reconcile(found, self.read_settings());
        self.run(actions);
        self.changed();
    }

    /// Carry GNOME Shell's `enabled-extensions` over once
    /// (`gnome-migrated`): only a list the *user* set counts. An image's
    /// default (a gschema override or system dconf, as Ohio sets for its
    /// GNOME heritage) is the image's choice, not the user's, so it never
    /// overrides `org.tuna.shell.extensions` defaults; the dock reads
    /// GNOME's list the same way. With GNOME's schema installed that is
    /// its `user_value`; without it, `dconf read` compared with
    /// `dconf read -d` (the system default).
    fn migrate_gnome_once(self: &Rc<Self>) {
        let Some(settings) = self.settings.clone() else {
            return;
        };
        if settings.boolean("gnome-migrated") {
            return;
        }
        let apply = move |gnome: Option<Vec<String>>| {
            let _ = settings.set_boolean("gnome-migrated", true);
            let Some(gnome) = gnome else { return };
            let found = discovery::discover(&discovery::default_dirs());
            let current: BTreeSet<String> = settings
                .strv("enabled-extensions")
                .iter()
                .map(|v| v.to_string())
                .collect();
            let next = registry::migrate_enabled(&current, &found, &gnome);
            if next != current {
                let list: Vec<&str> = next.iter().map(String::as_str).collect();
                let _ = settings.set_strv("enabled-extensions", list.as_slice());
            }
        };
        if let Some(shell) = crate::settings("org.gnome.shell") {
            let has_key = shell
                .settings_schema()
                .is_some_and(|schema| schema.has_key("enabled-extensions"));
            let user = has_key
                .then(|| shell.user_value("enabled-extensions"))
                .flatten()
                .and_then(|value| value.get::<Vec<String>>());
            apply(user);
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
            apply(None);
            return;
        };
        process.communicate_utf8_async(None, gio::Cancellable::NONE, move |result| {
            let out = match result {
                Ok((Some(out), _)) => out.to_string(),
                _ => String::new(),
            };
            let (read, default) = out.split_once("#\n").unwrap_or((out.as_str(), ""));
            apply(user_gnome_list(read, default));
        });
    }

    fn run(self: &Rc<Self>, actions: Vec<Action>) {
        for action in actions {
            match action {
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
                Action::Notice { title, body } => {
                    if let Some(notify) = self.notify.as_ref() {
                        notify.post("Extensions", NOTICE_ICON, &title, &body);
                    }
                }
                Action::TrayRules(rules) => crate::tray::set_superseding(rules),
            }
        }
    }

    fn launch(self: &Rc<Self>, id: &str, generation: u64) {
        let Some(entry) = self.registry.borrow().entry(id).cloned() else {
            return;
        };
        let manifest = &entry.installed.manifest;
        let revoked = self.registry.borrow().revoked(id);
        let launched = match supervisor::launch(manifest) {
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
                out: out_tx,
                drawn: BTreeMap::new(),
                status: None,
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
        for (_, drawn) in std::mem::take(&mut conn.drawn) {
            self.undraw(drawn);
        }
        if let Some(status) = conn.status.take() {
            self.system.remove(&status);
        }
        self.relayout();
        let _ = conn.out.try_send(encode(&Event::Shutdown));
        drop(conn.out);
        if let Some(mut child) = conn.child.take() {
            std::thread::spawn(move || {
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

    fn fault(self: &Rc<Self>, id: &str, generation: u64, fault: Fault) {
        eprintln!("tuna-shell-gtk: extension {id} {fault}");
        let actions = self
            .registry
            .borrow_mut()
            .failed(id, generation, &fault, Instant::now());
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
                self.send(id, &event);
                let actions = self.registry.borrow_mut().welcomed(id, generation);
                self.run(actions);
                self.changed();
            }
            Ok(Outcome::Reply(event)) => self.send(id, &event),
            Ok(Outcome::Notify { title, body, icon }) => {
                let name = self
                    .registry
                    .borrow()
                    .entry(id)
                    .map(|e| e.installed.manifest.name.clone())
                    .unwrap_or_else(|| id.to_owned());
                let icon = if icon.is_empty() { NOTICE_ICON } else { &icon };
                if let Some(notify) = self.notify.as_ref() {
                    notify.post(&name, icon, &title, &body);
                }
            }
            Ok(Outcome::Removed(key)) => {
                let drawn = self
                    .conns
                    .borrow_mut()
                    .get_mut(id)
                    .and_then(|c| c.drawn.remove(&key));
                if let Some(drawn) = drawn {
                    self.undraw(drawn);
                }
                self.relayout();
            }
            Ok(Outcome::Upsert(key)) => self.draw(id, &key),
        }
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
        let (contribution, old) = {
            let mut conns = self.conns.borrow_mut();
            let Some(conn) = conns.get_mut(id) else {
                return;
            };
            let Some(c) = conn.session.contribution(key).cloned() else {
                return;
            };
            (c, conn.drawn.remove(key))
        };
        let drawn = match (contribution, old) {
            (
                Contribution::Indicator {
                    icon,
                    label,
                    tooltip,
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
                    area: IndicatorArea::QuickSettings,
                },
                Some(Drawn::Status { image }),
            ) => {
                set_status(&image, &icon, &label, &tooltip);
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
        if let Some(conn) = self.conns.borrow_mut().get_mut(id) {
            conn.drawn.insert(key.to_owned(), drawn);
            conn.order_status();
        }
        self.relayout();
    }

    fn build(self: &Rc<Self>, id: &str, key: &str, c: Contribution) -> Option<Drawn> {
        match c {
            Contribution::Indicator {
                icon,
                label,
                tooltip,
                area: IndicatorArea::QuickSettings,
            } => {
                let mut conns = self.conns.borrow_mut();
                let conn = conns.get_mut(id)?;
                let status = conn.status.get_or_insert_with(|| {
                    let status = gtk::Box::new(gtk::Orientation::Horizontal, 4);
                    self.system.append(&status);
                    status
                });
                let image = gtk::Image::new();
                image.add_css_class("system-status-icon");
                set_status(&image, &icon, &label, &tooltip);
                status.append(&image);
                Some(Drawn::Status { image })
            }
            Contribution::Indicator {
                icon,
                label,
                tooltip,
                area: IndicatorArea::Panel,
            } => {
                let (content, image, text) = panel_content();
                let button = gtk::Button::builder().child(&content).build();
                button.add_css_class("panel-button");
                button.add_css_class("flat");
                set_panel(button.upcast_ref(), &image, &text, &icon, &label, &tooltip);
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
            } => {
                let (content, image, text) = panel_content();
                let popover = crate::transient::MenuPopover::new_popover();
                popover.add_css_class("tuna-shell-popover");
                popover.add_css_class("tuna-tray-menu");
                popover.set_has_arrow(false);
                let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
                list.add_css_class("popup-menu-content");
                popover.set_child(Some(&list));
                let name = if label.is_empty() { &tooltip } else { &label };
                let button = crate::panel_menu_button(&content, name, &popover);
                set_panel(button.upcast_ref(), &image, &text, &icon, &label, &tooltip);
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
                    let list = menu.list();
                    let tile = crate::qs_menu_tile(&icon, &title, sub, &menu);
                    self.fill_menu(&list, id, key, &items, None, Some(&menu));
                    (tile, Some(menu), Some(list))
                };
                tile.show_state(active, sub);
                let (weak, owner, k) = (Rc::downgrade(self), id.to_owned(), key.to_owned());
                tile.on_user_toggle(move |active| {
                    if let Some(host) = weak.upgrade() {
                        host.press(&owner, &k, active);
                    }
                });
                (hooks.add)(&tile, menu.as_ref());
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
        list: &gtk::Box,
        id: &str,
        key: &str,
        items: &[MenuItem],
        popover: Option<&gtk::Popover>,
        qs_menu: Option<&crate::QsMenu>,
    ) {
        while let Some(child) = list.first_child() {
            list.remove(&child);
        }
        for item in items {
            match item.kind {
                MenuItemKind::Separator => {
                    let separator = gtk::Separator::new(gtk::Orientation::Horizontal);
                    separator.add_css_class(if qs_menu.is_some() {
                        "qs-menu-separator"
                    } else {
                        "popup-separator-menu-item-separator"
                    });
                    list.append(&separator);
                }
                MenuItemKind::Header => {
                    let label = gtk::Label::new(Some(&item.label));
                    label.set_xalign(0.0);
                    label.add_css_class("dim-label");
                    label.add_css_class("tuna-extension-menu-header");
                    list.append(&label);
                }
                MenuItemKind::Action | MenuItemKind::Check | MenuItemKind::Radio => {
                    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                    if !item.icon.is_empty() {
                        let icon = gtk::Image::from_icon_name(&item.icon);
                        icon.add_css_class("popup-menu-icon");
                        row.append(&icon);
                    }
                    let label = gtk::Label::new(Some(&item.label));
                    label.set_xalign(0.0);
                    label.set_hexpand(true);
                    row.append(&label);
                    if !item.detail_icon.is_empty() {
                        let icon = gtk::Image::from_icon_name(&item.detail_icon);
                        icon.add_css_class("popup-menu-icon");
                        row.append(&icon);
                    }
                    if !item.detail.is_empty() {
                        let detail = gtk::Label::new(Some(&item.detail));
                        detail.add_css_class("dim-label");
                        row.append(&detail);
                    }
                    if item.kind != MenuItemKind::Action {
                        let ornament = gtk::Image::from_icon_name(match item.kind {
                            MenuItemKind::Radio => "ornament-dot-checked-symbolic",
                            _ => "ornament-check-symbolic",
                        });
                        ornament.add_css_class("popup-menu-ornament");
                        ornament.set_visible(item.checked);
                        row.append(&ornament);
                    }
                    let button = gtk::Button::builder().child(&row).build();
                    button.add_css_class(if qs_menu.is_some() {
                        "qs-menu-item"
                    } else {
                        "popup-menu-item"
                    });
                    button.set_sensitive(item.sensitive);
                    let name = if item.detail.is_empty() {
                        item.label.clone()
                    } else {
                        format!("{}, {}", item.label, item.detail)
                    };
                    button.update_property(&[gtk::accessible::Property::Label(&name)]);
                    if item.kind != MenuItemKind::Action {
                        button.update_state(&[gtk::accessible::State::Checked(if item.checked {
                            gtk::AccessibleTristate::True
                        } else {
                            gtk::AccessibleTristate::False
                        })]);
                    }
                    let (weak, owner, k, row_id) = (
                        Rc::downgrade(self),
                        id.to_owned(),
                        key.to_owned(),
                        item.id.clone(),
                    );
                    let popover = popover.cloned();
                    button.connect_clicked(move |_| {
                        if let Some(popover) = popover.as_ref() {
                            popover.popdown();
                        }
                        if let Some(host) = weak.upgrade() {
                            host.menu_item(&owner, &k, &row_id);
                        }
                    });
                    list.append(&button);
                }
            }
        }
    }

    fn press(self: &Rc<Self>, id: &str, key: &str, active: bool) {
        let event = self
            .conns
            .borrow()
            .get(id)
            .and_then(|c| c.session.press(key, active));
        if let Some(event) = event {
            self.send(id, &event);
        }
    }

    fn menu_item(self: &Rc<Self>, id: &str, key: &str, item: &str) {
        let event = self
            .conns
            .borrow()
            .get(id)
            .and_then(|c| c.session.menu_item(key, item));
        if let Some(event) = event {
            self.send(id, &event);
        }
    }

    // --- org.tuna.Shell.Extensions ------------------------------------

    /// The state the Extensions window lists.
    pub fn list_json(&self) -> String {
        let registry = self.registry.borrow();
        let conns = self.conns.borrow();
        let mut list: Vec<serde_json::Value> = registry
            .entries()
            .values()
            .map(|e| {
                let m = &e.installed.manifest;
                let granted: Vec<&str> = conns
                    .get(&m.id)
                    .map(|c| c.session.granted().iter().map(|c| c.as_str()).collect())
                    .unwrap_or_default();
                let revoked = registry.revoked(&m.id);
                serde_json::json!({
                    "id": m.id,
                    "name": m.name,
                    "description": m.description,
                    "license": m.license,
                    "url": m.url,
                    "path": e.installed.path,
                    "origin": if e.installed.origin == Origin::System { "system" } else { "user" },
                    "enabled": e.enabled,
                    "state": e.state.name(),
                    "error": match &e.state { State::Failed(why) => Some(why.clone()), _ => e.last_error.clone() },
                    "capabilities": m.capabilities.iter().map(|c| serde_json::json!({
                        "name": c.as_str(),
                        "description": c.describe(),
                        "revoked": revoked.contains(c),
                    })).collect::<Vec<_>>(),
                    "granted": granted,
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
                                let actions = host.registry.borrow_mut().manual_restart(&id);
                                host.run(actions);
                                host.changed();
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

fn encode(event: &Event) -> Vec<u8> {
    let mut frame = Vec::new();
    // Events are small and shell-built: they always fit a frame.
    let _ = tuna_extension::protocol::write_frame(&mut frame, event);
    frame
}

/// Which of `children` existing children a widget added at `position`
/// follows (`None`: it goes first), as Clutter's
/// `insert_child_at_index`: a position past the end appends.
fn insert_after(children: usize, position: u32) -> Option<usize> {
    let position = usize::try_from(position).unwrap_or(usize::MAX);
    position.min(children).checked_sub(1)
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

/// A Quick Settings indicator's icon. GNOME's system indicators carry
/// no tooltip; the label (or else the tooltip) is its accessible name.
fn set_status(image: &gtk::Image, icon: &str, label: &str, tooltip: &str) {
    image.set_icon_name(Some(icon));
    let name = if !label.is_empty() { label } else { tooltip };
    image.update_property(&[gtk::accessible::Property::Label(name)]);
}

impl Conn {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    use tuna_extension::limits::{MAX_CONTRIBUTIONS, MAX_MENU_ITEMS, MAX_TEXT};
    use tuna_extension::protocol::Request;
    use tuna_extension::Manifest;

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
                out: tx,
                drawn: BTreeMap::new(),
                status: None,
            },
        );
        rx
    }

    fn test_manifest(id: &str, capabilities: &[Capability]) -> Manifest {
        let caps: Vec<String> = capabilities
            .iter()
            .map(|c| format!("\"{}\"", c.as_str()))
            .collect();
        let text = format!(
            "id = \"{id}\"\nname = \"{id}\"\nexec = \"/bin/true\"\napi = 1\ncapabilities = [{}]\n",
            caps.join(", ")
        );
        // The file stem must match the id, as discovery requires.
        let path = std::path::PathBuf::from(format!("/x/{id}.toml"));
        Manifest::parse(&text, &path, true).unwrap()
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
        host.conns
            .borrow()
            .get(id)
            .map(|conn| conn.drawn.keys().cloned().collect())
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
    #[test]
    fn headless_host_renders_updates_and_stays_bounded_under_a_hostile_sequence() {
        if no_display() {
            return;
        }
        renders_indicator_menu_and_toggle_updates();
        keeps_contribution_and_menu_bounds_under_a_hostile_sequence();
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
                Rc::new(move |tile, _menu| added.borrow_mut().push(tile.clone()))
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
                Rc::new(move |_, _| added.set(added.get() + 1))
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
            },
            Request::SetIndicator {
                key: "bad-text".into(),
                icon: "network-vpn-symbolic".into(),
                label: hostile_text.clone(),
                tooltip: String::new(),
                area: IndicatorArea::Panel,
            },
            Request::SetPanelMenu {
                key: "bad-items".into(),
                icon: "open-menu-symbolic".into(),
                label: String::new(),
                tooltip: String::new(),
                items: many_items.clone(),
                placement: None,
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
                },
            };
            render_at(&host, "org.fuzz.Hostile", &request, now);
            let conns = host.conns.borrow();
            let conn = conns.get("org.fuzz.Hostile").unwrap();
            assert!(conn.session.contributions().len() <= MAX_CONTRIBUTIONS);
            assert!(conn.drawn.len() <= conn.session.contributions().len());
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
}
