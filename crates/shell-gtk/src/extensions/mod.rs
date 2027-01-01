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
//! [`host::Core::conns`] holds only them.
//!
//! Settings: `org.tuna.shell.extensions` (`enabled-extensions`,
//! `disable-user-extensions`, `revoked-capabilities`). The Extensions
//! window (`tuna-extensions`) reads state over
//! `org.tuna.Shell.Extensions` on the session bus.

#[path = "../../../shell-common/src/extensions/crash_guard.rs"]
pub mod crash_guard;
#[path = "../../../shell-common/src/extensions/dev.rs"]
mod dev;
#[path = "../../../shell-common/src/extensions/host.rs"]
pub mod host;
mod menu_rows;
#[path = "../../../shell-common/src/extensions/registry.rs"]
pub mod registry;
#[path = "../../../shell-common/src/extensions/remote.rs"]
mod remote;
#[path = "../../../shell-common/src/extensions/watch.rs"]
pub(crate) mod watch;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk4 as gtk;
use gtk4::prelude::*;
use tuna_extension::broker::Contribution;
use tuna_extension::decoration::{self, Anchor, Badge, Claim};
use tuna_extension::discovery;
use tuna_extension::protocol::{
    IconTone, IndicatorArea, MenuItem, MenuItemKind, PanelBox, PanelPlacement,
};
use tuna_extension::tray::SupersedeRule;
use tuna_shell_control::features::secret_clipboard::SecretClipboard;

use self::host::{insert_after, Core, View};
pub use self::host::{open_builtin_settings, toggle_id, SearchUpdate, NOTICE_ICON};
use self::remote::Remote;
use crate::services;

/// Extensions' icons, under each extensions directory.
pub const ICONS_SUBDIR: &str = "icons";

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

/// Draws search answers ([`Host::set_search_sink`]).
type SearchSink = dyn Fn(SearchUpdate);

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

/// Hands a secret to the compositor.
type Copies = Rc<dyn Fn(SecretClipboard)>;

pub struct Host {
    /// Runs the extensions; reached through [`std::ops::Deref`].
    core: Rc<Core>,
    surfaces: RefCell<HashMap<String, Surface>>,
    panel: gtk::Box,
    boxes: RefCell<Option<PanelBoxes>>,
    /// Quick Settings indicators, among the system indicators.
    system: gtk::Box,
    qs: RefCell<Option<QsHooks>>,
    /// Shell-owned controls that may be decorated.
    targets: RefCell<Vec<DecorationTarget>>,
    /// Submenus the user has open: (extension, key, row), kept across
    /// refills.
    open_submenus: RefCell<BTreeSet<(String, String, String)>>,
    /// Opens the app grid, once the overview exists.
    show_applications: RefCell<Option<Rc<dyn Fn()>>>,
    /// Takes a secret to the compositor, once it is connected.
    copies: RefCell<Option<Copies>>,
    /// Draws search answers, once the overview exists.
    search_sink: RefCell<Option<Rc<SearchSink>>>,
}

impl std::ops::Deref for Host {
    type Target = Rc<Core>;

    fn deref(&self) -> &Self::Target {
        &self.core
    }
}

/// The host's widgets, for [`Core`], which doesn't keep the host alive.
struct Widgets(Weak<Host>);

impl Widgets {
    fn with(&self, f: impl FnOnce(&Rc<Host>)) {
        if let Some(host) = self.0.upgrade() {
            f(&host);
        }
    }
}

impl View for Widgets {
    fn draw(&self, id: &str, key: &str, contribution: Contribution) {
        self.with(|host| host.draw_contribution(id, key, contribution));
    }

    fn set_sensitive(&self, id: &str, key: &str, sensitive: bool) {
        self.with(|host| host.set_sensitive(id, key, sensitive));
    }

    fn remove(&self, id: &str, key: &str) {
        self.with(|host| host.remove_drawn(id, key));
    }

    fn stopped(&self, id: &str) {
        self.with(|host| host.remove_all(id));
    }

    fn search(&self, update: SearchUpdate) {
        self.with(|host| {
            let sink = host.search_sink.borrow().clone();
            if let Some(sink) = sink {
                sink(update);
            }
        });
    }

    fn copy(&self, text: &str) {
        if let Some(display) = gtk::gdk::Display::default() {
            display.clipboard().set_text(text);
        }
    }

    fn copy_secret(&self, secret: SecretClipboard) {
        self.with(|host| {
            let copies = host.copies.borrow().clone();
            if let Some(copies) = copies {
                copies(secret);
            }
        });
    }

    fn show_applications(&self) {
        self.with(|host| {
            let show = host.show_applications.borrow().clone();
            if let Some(show) = show {
                show();
            }
        });
    }

    fn supersede(&self, rules: Vec<SupersedeRule>) {
        crate::tray::set_superseding(rules);
    }
}

impl Host {
    pub fn new(notify: Rc<crate::notify::NotifyUi>) -> Rc<Self> {
        Self::assemble(Core::new(Some(notify), Remote::from_env()))
    }

    fn assemble(core: Rc<Core>) -> Rc<Self> {
        let panel = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        panel.add_css_class("tuna-extension-indicators");
        panel.set_visible(false);
        let system = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        system.add_css_class("tuna-extension-system-indicators");
        system.set_visible(false);
        let host = Rc::new(Self {
            core,
            surfaces: RefCell::new(HashMap::new()),
            panel,
            boxes: RefCell::new(None),
            system,
            qs: RefCell::new(None),
            targets: RefCell::new(Vec::new()),
            open_submenus: RefCell::new(BTreeSet::new()),
            show_applications: RefCell::new(None),
            copies: RefCell::new(None),
            search_sink: RefCell::new(None),
        });
        host.set_view(Box::new(Widgets(Rc::downgrade(&host))));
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
        Self::assemble(Core::new(None, remote))
    }

    /// Scan, start what is enabled, and follow the settings.
    pub fn start(&self) {
        // Icons extensions ship (`tuna/extensions/icons` in each data
        // dir, a hicolor tree): searched after the theme's own, so they
        // add names and never replace the theme's.
        if let Some(display) = gtk::gdk::Display::default() {
            let theme = gtk::IconTheme::for_display(&display);
            for (dir, _) in discovery::default_dirs() {
                theme.add_search_path(dir.join(ICONS_SUBDIR));
            }
        }
        self.core.start();
    }

    /// `id` was stopped: remove what it drew.
    fn remove_all(&self, id: &str) {
        let surface = self.surfaces.borrow_mut().remove(id).unwrap_or_default();
        for (_, drawn) in surface.drawn {
            self.undraw(drawn);
        }
        if let Some(status) = surface.status {
            self.system.remove(&status);
        }
        self.relayout();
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

    /// Who takes an extension's secret to the compositor.
    pub fn set_copies(&self, copies: impl Fn(SecretClipboard) + 'static) {
        *self.copies.borrow_mut() = Some(Rc::new(copies));
    }

    /// Who draws search answers.
    pub fn set_search_sink(&self, sink: impl Fn(SearchUpdate) + 'static) {
        *self.search_sink.borrow_mut() = Some(Rc::new(sink));
    }

    pub fn attach_quick_settings(&self, hooks: QsHooks) {
        *self.qs.borrow_mut() = Some(hooks);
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

/// Whether a panel widget with these CSS classes is no item of its own: the
/// workspace name, its colour swatch, the position bar and scroll mode's
/// two indicators.
fn belongs_to_item_before(has_class: impl Fn(&str) -> bool) -> bool {
    [
        crate::workspace_label::LABEL_CLASS,
        crate::workspace_label::SWATCH_CLASS,
        crate::strip_view_bar::CLASS,
        crate::layout_widgets::INDICATOR_CLASS,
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

#[cfg(test)]
mod tests {
    use super::host::{builtin_argv, Conn, *};
    use super::registry::{Action, Settings, State};
    use super::remote::LinkEvent;
    use super::*;
    use std::cell::Cell;
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/support/write_executable.rs"
    ));

    use tuna_extension::broker::{Fault, Outcome, Session};
    use tuna_extension::discovery::{Found, Installed, Origin};
    use tuna_extension::limits::{MAX_CONTRIBUTIONS, MAX_MENU_ITEMS, MAX_TEXT};
    use tuna_extension::link::{FromShell, ToShell};
    use tuna_extension::protocol::{Event, Request, SearchResult};
    use tuna_extension::system_status::Monitor;
    use tuna_extension::{Capability, Manifest};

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
            crate::workspace_label::SWATCH_CLASS,
            crate::workspace_label::LABEL_CLASS,
            crate::strip_view_bar::CLASS,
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
            crate::search_status::SearchStatus::new(&gtk::Box::default(), &parent),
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
            crate::search_status::SearchStatus::new(&gtk::Box::default(), &parent),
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
        // Unasked, a later change arrives with the file's own event: nothing
        // polls for it (#1542).
        std::fs::remove_file(root.path().join("run/reboot-required")).unwrap();
        let context = gtk::glib::MainContext::default();
        let deadline = Instant::now() + Duration::from_secs(3);
        let event = loop {
            context.iteration(false);
            if let Some(event) = next() {
                break event;
            }
            assert!(Instant::now() < deadline, "the change was not noticed");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(event["value"]["pending"], false);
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
