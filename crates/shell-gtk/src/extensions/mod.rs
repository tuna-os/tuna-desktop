//! The extension host: the shell's half of out-of-process Tuna
//! extensions (API v1, `crates/extension`, docs/extensions.md).
//!
//! The extensions themselves are owned by `tuna-extension-broker`, a
//! separate process (#1902): it discovers manifests, launches each
//! enabled extension with a socket pair on its standard input, runs the
//! sessions (capabilities, quotas, heartbeat) and the restart budget.
//! The shell connects to it over a Unix socket ([`tuna_extension::link`]),
//! sends the user's settings and presses, and draws what it reports from
//! bounded declarative data: panel indicators and menus, Quick Settings
//! toggles, notifications. A shell restart (a crash, or ADR 0003's
//! recovery) therefore restarts no extension: the new shell reconnects
//! and the broker replays what is running as a snapshot.
//!
//! While the broker is away (it crashed and is being restarted) what was
//! drawn stays on screen insensitive. The shell restarts the broker
//! within a finite budget; when that is spent the Extensions window
//! shows them unavailable instead of waiting.
//!
//! Settings: `org.tuna.shell.extensions` (`enabled-extensions`,
//! `disable-user-extensions`, `revoked-capabilities`). The Extensions
//! window (`tuna-extensions`) reads state over
//! `org.tuna.Shell.Extensions` on the session bus, served by the shell
//! from the broker's last report.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::process::Child;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use gtk4 as gtk;
use gtk4::prelude::*;
use tuna_extension::broker::Contribution;
use tuna_extension::discovery;
use tuna_extension::limits::MAX_QUEUED_EVENTS;
use tuna_extension::link::{self, Command, Update};
use tuna_extension::protocol::{
    write_frame, FrameError, FrameReader, IndicatorArea, MenuItem, MenuItemKind, PanelBox,
    PanelPlacement,
};
use tuna_extension::registry::{self, Settings};
use tuna_extension::supervisor::{Decision, RestartBudget};
use tuna_extension::Capability;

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

/// From the link thread.
enum Msg {
    /// Connected: commands go through this queue.
    Up(mpsc::SyncSender<Vec<u8>>),
    Update(Box<Update>),
    /// The connection ended.
    Down,
    /// The broker could not be started again within the budget.
    Unavailable,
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

/// What one extension has drawn.
struct Conn {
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
    conns: RefCell<HashMap<String, Conn>>,
    panel: gtk::Box,
    boxes: RefCell<Option<PanelBoxes>>,
    /// Quick Settings indicators, among the system indicators.
    system: gtk::Box,
    qs: RefCell<Option<QsHooks>>,
    notify: Rc<crate::notify::NotifyUi>,
    settings: Option<gio::Settings>,
    tx: async_channel::Sender<Msg>,
    rx: RefCell<Option<async_channel::Receiver<Msg>>>,
    /// Commands for the broker; `None` while it is not connected.
    out: RefCell<Option<mpsc::SyncSender<Vec<u8>>>>,
    /// What the broker last said the Extensions window lists.
    state_json: RefCell<String>,
    /// The broker is gone and not coming back this session.
    unavailable: Cell<bool>,
    /// Set by a manual Reload: lets the link try again after giving up.
    retry: Arc<AtomicBool>,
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
        Rc::new(Self {
            conns: RefCell::new(HashMap::new()),
            panel,
            boxes: RefCell::new(None),
            system,
            qs: RefCell::new(None),
            notify,
            settings: crate::settings(SCHEMA),
            tx,
            rx: RefCell::new(Some(rx)),
            out: RefCell::new(None),
            state_json: RefCell::new("[]".into()),
            unavailable: Cell::new(false),
            retry: Arc::new(AtomicBool::new(false)),
            bus: RefCell::new(None),
        })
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

    /// Follow the settings, connect to the broker (starting it when it
    /// is not running) and serve the Extensions window's interface.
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
                    host.configure();
                }
            });
        }
        self.migrate_gnome_once();
        self.serve_dbus();
        let Some(rx) = self.rx.borrow_mut().take() else {
            return;
        };
        spawn_link(self.tx.clone(), self.retry.clone());
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok(msg) = rx.recv().await {
                let Some(host) = weak.upgrade() else { break };
                host.message(msg);
            }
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

    /// Send the user's settings to the broker. The same settings change
    /// nothing there, so this is also how a new shell introduces itself.
    fn configure(&self) {
        let settings = self.read_settings();
        self.command(&Command::Configure {
            enabled: settings.enabled.into_iter().collect(),
            disable_user_extensions: settings.disable_user_extensions,
            revoked: settings
                .revoked
                .into_iter()
                .map(|(id, caps)| (id, caps.iter().map(|c| c.as_str().to_owned()).collect()))
                .collect(),
        });
    }

    /// Ask the broker to rescan manifests. After the broker was given up
    /// on, also lets the link try to start it again.
    pub fn reload(self: &Rc<Self>) {
        self.retry.store(true, Ordering::Relaxed);
        self.command(&Command::Reload);
    }

    /// Queue a command for the broker. Dropped while it is away: the
    /// settings are sent again on connect, and what is drawn is
    /// insensitive, so nothing can be pressed meanwhile.
    fn command(&self, command: &Command) {
        let mut frame = Vec::new();
        if write_frame(&mut frame, command).is_err() {
            return;
        }
        if let Some(out) = self.out.borrow().as_ref() {
            let _ = out.try_send(frame);
        }
    }

    fn message(self: &Rc<Self>, msg: Msg) {
        match msg {
            Msg::Up(out) => {
                *self.out.borrow_mut() = Some(out);
                self.unavailable.set(false);
                self.configure();
            }
            Msg::Update(update) => self.update(*update),
            Msg::Down => {
                *self.out.borrow_mut() = None;
                self.set_drawn_sensitive(false);
                self.changed();
            }
            Msg::Unavailable => {
                *self.out.borrow_mut() = None;
                self.unavailable.set(true);
                self.set_drawn_sensitive(false);
                self.notify.post(
                    "Extensions",
                    NOTICE_ICON,
                    "Extensions are unavailable",
                    "The extension service stopped and could not be started again. \
                     Extensions stay off until you log in again or reload them.",
                );
                self.changed();
            }
        }
    }

    /// Draw last-known contributions insensitive while the broker is
    /// away, so nothing is offered that cannot be delivered.
    fn set_drawn_sensitive(&self, sensitive: bool) {
        for conn in self.conns.borrow().values() {
            for drawn in conn.drawn.values() {
                match drawn {
                    Drawn::Panel { widget, .. } => widget.set_sensitive(sensitive),
                    Drawn::Toggle { tile, .. } => tile.outer.set_sensitive(sensitive),
                    Drawn::Status { image } => image.set_sensitive(sensitive),
                }
            }
        }
    }

    /// What the broker reported.
    fn update(self: &Rc<Self>, update: Update) {
        match update {
            Update::Reset => {
                let all: Vec<Conn> = self.conns.borrow_mut().drain().map(|(_, c)| c).collect();
                for conn in all {
                    self.undraw_conn(conn);
                }
                self.relayout();
            }
            Update::Upsert {
                id,
                key,
                contribution,
            } => self.draw(&id, &key, contribution),
            Update::Removed { id, key } => {
                let drawn = self
                    .conns
                    .borrow_mut()
                    .get_mut(&id)
                    .and_then(|c| c.drawn.remove(&key));
                if let Some(drawn) = drawn {
                    self.undraw(drawn);
                }
                self.relayout();
            }
            Update::Gone { id } => {
                let conn = self.conns.borrow_mut().remove(&id);
                if let Some(conn) = conn {
                    self.undraw_conn(conn);
                }
                self.relayout();
            }
            Update::Notify {
                name,
                title,
                body,
                icon,
            } => {
                let icon = if icon.is_empty() { NOTICE_ICON } else { &icon };
                self.notify.post(&name, icon, &title, &body);
            }
            Update::Notice { title, body } => {
                self.notify.post("Extensions", NOTICE_ICON, &title, &body);
            }
            Update::TrayRules { rules } => crate::tray::set_superseding(rules),
            Update::State { json } => {
                *self.state_json.borrow_mut() = json;
                self.changed();
            }
            Update::Synced => self.set_drawn_sensitive(true),
        }
    }

    /// Remove everything one extension drew.
    fn undraw_conn(&self, mut conn: Conn) {
        for (_, drawn) in std::mem::take(&mut conn.drawn) {
            self.undraw(drawn);
        }
        if let Some(status) = conn.status.take() {
            self.system.remove(&status);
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
            apply(registry::user_gnome_list(read, default));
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
    fn draw(self: &Rc<Self>, id: &str, key: &str, contribution: Contribution) {
        let old = {
            let mut conns = self.conns.borrow_mut();
            let conn = conns.entry(id.to_owned()).or_insert_with(|| Conn {
                drawn: BTreeMap::new(),
                status: None,
            });
            conn.drawn.remove(key)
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
        self.command(&Command::Press {
            id: id.to_owned(),
            key: key.to_owned(),
            active,
        });
    }

    fn menu_item(self: &Rc<Self>, id: &str, key: &str, item: &str) {
        self.command(&Command::MenuItem {
            id: id.to_owned(),
            key: key.to_owned(),
            item: item.to_owned(),
        });
    }

    // --- org.tuna.Shell.Extensions ------------------------------------

    /// The state the Extensions window lists: the broker's last report,
    /// every extension marked failed once the broker is given up on.
    pub fn list_json(&self) -> String {
        let json = self.state_json.borrow().clone();
        if !self.unavailable.get() {
            return json;
        }
        let Ok(mut list) = serde_json::from_str::<Vec<serde_json::Value>>(&json) else {
            return json;
        };
        for e in &mut list {
            if let Some(o) = e.as_object_mut() {
                o.insert("state".into(), "failed".into());
                o.insert(
                    "error".into(),
                    "the extension service is unavailable".into(),
                );
            }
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
                                host.retry.store(true, Ordering::Relaxed);
                                host.command(&Command::Restart { id });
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

/// How long a started broker has to bind its socket.
const START_WAIT: Duration = Duration::from_secs(3);

/// The broker binary: a sibling of this one, else `PATH`.
fn broker_bin() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(link::BROKER_BIN)))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| link::BROKER_BIN.into())
}

/// Connect to the broker, starting it when nothing listens. The broker
/// is detached (its own process group) and outlives this shell.
fn connect_or_start(
    path: &std::path::Path,
    started: &mut Option<Child>,
) -> std::io::Result<UnixStream> {
    if let Ok(stream) = UnixStream::connect(path) {
        return Ok(stream);
    }
    // Reap a broker this shell started earlier that has since died.
    if let Some(mut old) = started.take() {
        let _ = old.try_wait();
    }
    use std::os::unix::process::CommandExt;
    let child = std::process::Command::new(broker_bin())
        .process_group(0)
        .stdin(std::process::Stdio::null())
        .spawn()?;
    *started = Some(child);
    let begin = Instant::now();
    loop {
        match UnixStream::connect(path) {
            Ok(stream) => return Ok(stream),
            Err(e) if begin.elapsed() >= START_WAIT => return Err(e),
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// Keep a connection to the broker: read its updates for the main loop,
/// start it again when it goes, and give up after the restart budget
/// (the one ADR 0012 gives an extension) so the shell shows extensions
/// unavailable rather than waiting. A manual reload tries again with a
/// fresh budget.
fn spawn_link(tx: async_channel::Sender<Msg>, retry: Arc<AtomicBool>) {
    let spawned = std::thread::Builder::new()
        .name("tuna-ext-link".into())
        .spawn(move || {
            let Some(path) = link::socket_path() else {
                let _ = tx.send_blocking(Msg::Unavailable);
                return;
            };
            let mut budget = RestartBudget::new();
            let mut started: Option<Child> = None;
            loop {
                match connect_or_start(&path, &mut started) {
                    Ok(stream) => {
                        if !run_link(stream, &tx) {
                            return;
                        }
                    }
                    Err(e) => eprintln!("tuna-shell-gtk: extension broker: {e}"),
                }
                if tx.send_blocking(Msg::Down).is_err() {
                    return;
                }
                match budget.failed(Instant::now()) {
                    Decision::RestartAfter(delay) => std::thread::sleep(delay),
                    Decision::Disable => {
                        if tx.send_blocking(Msg::Unavailable).is_err() {
                            return;
                        }
                        while !retry.swap(false, Ordering::Relaxed) {
                            std::thread::sleep(Duration::from_millis(500));
                            if tx.is_closed() {
                                return;
                            }
                        }
                        budget.reset();
                    }
                }
            }
        });
    if let Err(e) = spawned {
        eprintln!("tuna-shell-gtk: extension link: {e}");
    }
}

/// One connection's life: hand the main loop a command queue, then
/// forward updates until it ends. `false` when the shell is gone.
fn run_link(stream: UnixStream, tx: &async_channel::Sender<Msg>) -> bool {
    let Ok(writer) = stream.try_clone() else {
        return true;
    };
    let (out, out_rx) = mpsc::sync_channel::<Vec<u8>>(MAX_QUEUED_EVENTS);
    spawn_writer(writer, out_rx);
    if tx.send_blocking(Msg::Up(out)).is_err() {
        return false;
    }
    let mut frames = FrameReader::new();
    let mut stream = stream;
    loop {
        match frames.read_frame(&mut stream) {
            Ok(Some(frame)) => match serde_json::from_slice::<Update>(&frame) {
                Ok(update) => {
                    if tx.send_blocking(Msg::Update(Box::new(update))).is_err() {
                        return false;
                    }
                }
                Err(e) => {
                    eprintln!("tuna-shell-gtk: extension broker sent {e}");
                    return true;
                }
            },
            Ok(None) => {}
            Err(FrameError::Closed) => return true,
            Err(e) => {
                eprintln!("tuna-shell-gtk: extension broker: {e}");
                return true;
            }
        }
    }
}

/// Write queued commands. Ends when the queue closes or the broker
/// stops reading.
fn spawn_writer(mut socket: UnixStream, rx: mpsc::Receiver<Vec<u8>>) {
    let spawned = std::thread::Builder::new()
        .name("tuna-ext-write".into())
        .spawn(move || {
            let _ = socket.set_write_timeout(Some(Duration::from_secs(5)));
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
/// default, means the image chose it: `None`.
pub fn user_gnome_list(read: &str, default: &str) -> Option<Vec<String>> {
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
    use super::{insert_after, user_gnome_list};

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
