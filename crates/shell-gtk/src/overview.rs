//! The shell's half of the GNOME 51 overview (#54, #57).
//!
//! The compositor draws the workspace card and the live window previews;
//! the shell adds what GNOME Shell draws on top: the "Type to search"
//! entry at the top with its app results, the dash at the bottom
//! (favorites plus running apps, and Show Apps), and the app grid. All
//! three are layer surfaces shown only while the compositor reports the
//! overview open. The search surface uses the overview namespace, so the
//! compositor parks keyboard focus on it and typing goes straight to
//! search.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4::subclass::prelude::ObjectSubclassIsExt;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tuna_shell_host::apps::AppEntry;

use crate::app_favorites::AppFavorites;
use crate::app_menu::{AppMenus, Subject, WindowApp};
use crate::live_apps::LiveApps;
use crate::switcheroo::Switcheroo;

use crate::providers;
use crate::system_actions::SystemAction;

/// Layer-shell namespace and contract constants shared with the compositor.
pub use tuna_shell_control::OVERVIEW_NAMESPACE;
/// App results shown under the search entry (GNOME shows one row).
pub const MAX_RESULTS: usize = 6;

type StartTour = Rc<dyn Fn(crate::layout_mode::Layout)>;

/// What the shell lets the overview's search do with the system actions.
pub struct SystemActionsHost {
    pub available: Rc<dyn Fn(SystemAction) -> bool>,
    pub orientation_locked: Rc<dyn Fn() -> bool>,
    pub activate: Rc<dyn Fn(SystemAction)>,
}

/// What the overview asks the rest of the shell to do.
pub trait OverviewActions {
    /// CI diagnostic admission only; absent original control always withholds.
    fn public_navigation_unlocked(&self) -> bool {
        false
    }
    /// Close the overview (after a launch or an activation).
    fn close_overview(&self);
    /// Raise an existing window by compositor id.
    fn activate_window(&self, id: u64);
    /// An app was launched (`app_id` its desktop id): the compositor shows
    /// the busy cursor until its window maps (mutter's startup sequence).
    fn launch_started(&self, _app_id: &str) {}
    /// Running windows as `(id, app_id)`.
    fn window_icon(&self, _id: u64) -> Option<String> {
        None
    }
    fn running(&self) -> Vec<(u64, Option<String>)>;
    fn set_window_icon_geometries(&self, _geometries: Vec<tuna_shell_control::WindowIconGeometry>) {
    }
    /// Search results are showing (or not): the compositor hides the
    /// workspace view meanwhile.
    fn set_search(&self, active: bool);
    /// The app grid is showing (or not): the compositor draws the
    /// workspaces as thumbnails along the top meanwhile.
    fn set_app_grid(&self, active: bool);
    /// Open the overview (org.gnome.Shell FocusSearch, ShowApplications).
    fn open_overview(&self);
    /// A window's title.
    fn window_title(&self, id: u64) -> String;
    /// Ask a window to close (the app menu's Quit closes each).
    fn close_window(&self, id: u64);
    /// The focused window (Dash to Dock's click actions).
    fn focused_window(&self) -> Option<u64> {
        None
    }
    /// Window ids, most recently used first.
    fn mru(&self) -> Vec<u64> {
        Vec::new()
    }
    /// Whether raising window `id` stays on the active workspace.
    fn on_this_workspace(&self, _id: u64) -> bool {
        true
    }
    /// `windows` in the order an app's are raised in: those on this
    /// workspace first, each group most recently used first.
    fn raise_order(&self, mut windows: Vec<u64>) -> Vec<u64> {
        let mru = self.mru();
        windows.sort_by_key(|id| mru.iter().position(|m| m == id).unwrap_or(usize::MAX));
        windows
    }
    /// Minimize a window (Dash to Dock's minimize actions).
    fn minimize_window(&self, _id: u64) {}
    /// Switch `step` workspaces down (positive) or up.
    fn switch_workspace(&self, _step: i32) {}
    /// The compositor's outputs as `(connector, primary)`.
    fn outputs(&self) -> Vec<(String, bool)> {
        Vec::new()
    }
}

/// What a dock on another output shows of the dash: its apps, places and
/// Show Apps (Dash to Dock's `multi-monitor` docks; no pinning by drag).
#[derive(Clone)]
struct MirrorItem {
    key: String,
    name: String,
    icon: Option<String>,
    entry: Option<AppEntry>,
    windows: Vec<u64>,
    /// The window-backed app it is without an entry.
    window: Option<WindowApp>,
    uri: Option<String>,
}

/// A pending dock re-placement (`OverviewUi::arm_mirror_retry`): the
/// timer and the compositor outputs it was armed for.
type MirrorRetry = Option<(gtk::glib::SourceId, Vec<(String, bool)>)>;

/// A dock on another output than the dash's.
struct Mirror {
    connector: String,
    window: gtk::ApplicationWindow,
    row: gtk::Box,
    dock: Rc<crate::dock::Dock>,
}

/// What activating an app does: gnome-shell 51's `AppIcon.activate`
/// (js/ui/appDisplay.js:3053-3071), which the grid, folder, dash
/// (`DashIcon` inherits it) and search result tiles all share.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Activation {
    /// A stopped app: `app.activate()` launches it.
    Launch,
    /// A running app asked for another window (Ctrl or the middle
    /// button) that `can_open_new_window` allows: `open_new_window`.
    NewWindow,
    /// A running app otherwise: `app.activate()` raises its window.
    Raise(u64),
}

impl Activation {
    /// `openNewWindow = can_open_new_window() && state === RUNNING &&
    /// (isCtrlPressed || isMiddleButton)`, else `app.activate()`.
    fn plan(window: Option<u64>, new_window_requested: bool, can_open_new_window: bool) -> Self {
        match window {
            None => Self::Launch,
            Some(_) if new_window_requested && can_open_new_window => Self::NewWindow,
            Some(window) => Self::Raise(window),
        }
    }

    /// `animateLaunch()` runs only for a stopped app or a new window: a
    /// raised window does not zoom.
    fn zooms(self) -> bool {
        !matches!(self, Self::Raise(_))
    }
}

/// The running window `entry` raises: the lowest window ID among those
/// on this workspace, else among all, as activating one elsewhere
/// switches there. The app ID selects a route; the compositor validates
/// the window token.
fn running_window(actions: &dyn OverviewActions, entry: &AppEntry) -> Option<u64> {
    let app_id = entry
        .app_id
        .strip_suffix(".desktop")
        .unwrap_or(&entry.app_id);
    actions
        .running()
        .into_iter()
        .filter(|(_, app)| !app_id.is_empty() && app.as_deref() == Some(app_id))
        .map(|(id, _)| id)
        .min_by_key(|id| (!actions.on_this_workspace(*id), *id))
}

/// `AppIcon.activate`: launch a stopped app, open another window of a
/// running one when asked and allowed, else raise its window; then
/// `activated` (the tile's launch zoom) and close the overview. Resolve
/// the window at activation time, not while building a possibly stale
/// tile; this uses the latest local snapshot and does not acknowledge
/// actual focus. A failed spawn keeps the overview open.
fn activate_app(
    actions: &dyn OverviewActions,
    entry: &AppEntry,
    new_window_requested: bool,
    spawn: impl FnOnce(&AppEntry, Activation) -> std::io::Result<()>,
    activated: impl FnOnce(Activation),
) -> std::io::Result<Activation> {
    let activation = Activation::plan(
        running_window(actions, entry),
        new_window_requested,
        entry.can_open_new_window(),
    );
    match activation {
        // Do not spawn a replacement after a stale/denied activation request.
        Activation::Raise(window) => actions.activate_window(window),
        Activation::Launch | Activation::NewWindow => {
            spawn(entry, activation)?;
            actions.launch_started(&entry.app_id);
        }
    }
    activated(activation);
    actions.close_overview();
    Ok(activation)
}

/// The spawn behind [`activate_app`]: `shell_app_launch` for a stopped
/// app, `shell_app_open_new_window` for another window.
fn spawn_app(entry: &AppEntry, activation: Activation) -> std::io::Result<()> {
    match activation {
        Activation::Launch => tuna_shell_host::apps::launch(entry).map(drop),
        Activation::NewWindow => tuna_shell_host::apps::open_new_window(entry).map(drop),
        Activation::Raise(_) => Ok(()),
    }
}

/// AppIcon.activate's `isCtrlPressed`: Control held on the seat's
/// keyboard as the tile activates (a click, or a key on a focused tile).
fn control_held(widget: &impl IsA<gtk::Widget>) -> bool {
    widget
        .display()
        .default_seat()
        .and_then(|seat| seat.keyboard())
        .is_some_and(|keyboard| {
            keyboard
                .modifier_state()
                .contains(gtk::gdk::ModifierType::CONTROL_MASK)
        })
}

/// Activate `entry` from `tile` as GNOME's AppIcon does: its St.Button
/// takes the primary and the middle button (`button_mask: PRIMARY |
/// MIDDLE`, appDisplay.js:1854; `vfunc_clicked(button)` →
/// `activate(button)`, :3007), and Ctrl or the middle button asks for a
/// new window. A launch zooms the tile out, then `closing` runs before
/// the overview closes.
fn connect_app_activation(
    tile: &gtk::Button,
    actions: Rc<dyn OverviewActions>,
    entry: AppEntry,
    closing: impl Fn() + 'static,
) {
    connect_live_app_activation(tile, actions, move || entry.clone(), closing);
}

/// [`connect_app_activation`] for a tile that outlives rebuilds (the
/// dash's): `entry` gives the app as it is when the tile activates.
fn connect_live_app_activation(
    tile: &gtk::Button,
    actions: Rc<dyn OverviewActions>,
    entry: impl Fn() -> AppEntry + 'static,
    closing: impl Fn() + 'static,
) {
    let activate = Rc::new(move |tile: &gtk::Button, new_window_requested: bool| {
        let entry = entry();
        let result = activate_app(
            actions.as_ref(),
            &entry,
            new_window_requested,
            spawn_app,
            |activation| {
                if activation.zooms() {
                    crate::grid_animation::launch_zoom(tile);
                }
                closing();
            },
        );
        if let Err(e) = result {
            eprintln!("tuna-shell-gtk: launch {}: {e}", entry.app_id);
        }
    });
    {
        let activate = activate.clone();
        tile.connect_clicked(move |tile| activate(tile, control_held(tile)));
    }
    let middle = gtk::GestureClick::new();
    middle.set_button(gtk::gdk::BUTTON_MIDDLE);
    let weak = tile.downgrade();
    middle.connect_released(move |gesture, _, x, y| {
        let Some(tile) = weak.upgrade() else { return };
        // St.Button clicks on a release over the button.
        if tile.contains(x, y) {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            activate(&tile, true);
        }
    });
    tile.add_controller(middle);
}

/// The dash's background around `row`, its items. The background's
/// padding is the row's margin (style.css `.dash-content`), as GTK 4.22
/// leaves a parent's padding out of accessible bounds.
fn dash_background(row: &gtk::Box) -> gtk::Box {
    row.add_css_class("dash-content");
    let background = gtk::Box::new(row.orientation(), 0);
    background.add_css_class("overview-dash");
    background.set_halign(gtk::Align::Center);
    background.append(row);
    background
}

/// One dash item (`#dash .overview-tile`): the 64px icon in a 76px
/// rounded tile, with GNOME's running dot under it while it runs, and
/// the app's launcher-entry badge and progress on the icon.
fn dash_tile(
    name: &str,
    icon: Option<&str>,
) -> (
    gtk::Button,
    gtk::Image,
    gtk::Widget,
    crate::launcher_entry::Decor,
) {
    let tile = gtk::Overlay::new();
    let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
    frame.add_css_class("overview-icon");
    let image = gtk::Image::new();
    set_app_icon(&image, icon);
    image.set_pixel_size(64);
    image.set_halign(gtk::Align::Center);
    image.set_valign(gtk::Align::Center);
    let (decorated, decor) = crate::launcher_entry::Decor::wrap(&image);
    frame.append(&crate::dash_motion::IconScale::new(&decorated, &image));
    tile.set_child(Some(&frame));
    let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    dot.add_css_class("app-grid-running-dot");
    dot.set_halign(gtk::Align::Center);
    dot.set_valign(gtk::Align::End);
    dot.set_visible(false);
    tile.add_overlay(&dot);
    let button = gtk::Button::builder().child(&tile).build();
    button.add_css_class("dash-tile");
    button.update_property(&[gtk::accessible::Property::Label(name)]);
    decor.set_button(&button);
    (button, image, dot.upcast(), decor)
}

/// An app's icon: a file path, a themed name, or the generic one.
fn set_app_icon(image: &gtk::Image, icon: Option<&str>) {
    match icon {
        Some(icon) if icon.starts_with('/') => image.set_from_file(Some(icon)),
        Some(icon) => image.set_icon_name(Some(icon)),
        None => image.set_icon_name(Some("application-x-executable")),
    }
}

fn app_icon(entry: &AppEntry, size: i32) -> gtk::Image {
    let image = gtk::Image::new();
    set_app_icon(&image, entry.icon.as_deref());
    image.set_pixel_size(size);
    image
}

/// One app or window-backed item in the dash.
struct DashSlot {
    item: crate::dash_motion::DashItem,
    button: gtk::Button,
    image: gtk::Image,
    dot: gtk::Widget,
    /// Its launcher-entry badge and progress.
    decor: crate::launcher_entry::Decor,
    /// The app it activates; a window-backed item raises its window.
    entry: Option<Rc<RefCell<AppEntry>>>,
    /// Its windows, for their minimize targets.
    windows: Vec<u64>,
}

/// What the dash should show for one item.
struct DashWant {
    key: String,
    name: String,
    icon: Option<String>,
    entry: Option<AppEntry>,
    windows: Vec<u64>,
    /// The window-backed app it is without an entry.
    window: Option<WindowApp>,
    /// A place (Dash to Dock's trash or a mount) the item opens.
    uri: Option<String>,
}

/// The dash's drag and drop, traced for the proof (`TUNA_DASH_TRACE`).
fn dnd_trace(what: std::fmt::Arguments) {
    if std::env::var_os("TUNA_DASH_TRACE").is_some() {
        eprintln!("tuna-shell-gtk: dash dnd {what}");
    }
}

/// GNOME's dash drag and drop (dash.js `handleDragOver` and `acceptDrop`,
/// with the Show Apps item as the unpin target, `ShowAppsIcon`): an app
/// dragged from the grid or the dash makes a placeholder where it would
/// pin, a drop there pins it (or moves it among the favorites), and a
/// favorite dropped on Show Apps, which then reads "Unpin", is unpinned.
/// Each change is written to `favorite-apps` through [`AppFavorites`].
struct DashDnd {
    favorites: Rc<AppFavorites>,
    row: gtk::Box,
    items: Rc<RefCell<Vec<DashSlot>>>,
    separator: gtk::Separator,
    /// The app being dragged, as a desktop id.
    dragged: RefCell<Option<String>>,
    /// The placeholder item and the slot it holds.
    placeholder: RefCell<Option<(crate::dash_motion::DashItem, usize)>>,
    /// Placeholders still fading out: none is made meanwhile.
    animating: Rc<Cell<usize>>,
    show_apps: RefCell<Option<(crate::dash_motion::DashItem, gtk::ToggleButton)>>,
    /// Runs once the drag has ended (rebuilds that would pull the
    /// dragged tile from under it).
    after_drag: RefCell<Vec<Box<dyn FnOnce()>>>,
    /// The dash runs down a side of the screen (a left or right dock):
    /// drops place along its height.
    vertical: Cell<bool>,
    /// Show Apps leads the dash (Dash to Dock's `show-apps-at-top`).
    apps_first: Cell<bool>,
}

/// What a drag over the dash would do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Aim {
    /// Not a drop target (nothing dragged, the key is read-only, or the
    /// pointer is over Show Apps).
    Refuse,
    /// Over the dragged favorite's own place: a drop changes nothing.
    InPlace,
    /// The placeholder's slot among the dash's items.
    Slot(usize),
}

impl DashDnd {
    fn new(
        favorites: Rc<AppFavorites>,
        row: gtk::Box,
        items: Rc<RefCell<Vec<DashSlot>>>,
        separator: gtk::Separator,
    ) -> Rc<Self> {
        Rc::new(Self {
            favorites,
            row,
            items,
            separator,
            dragged: RefCell::new(None),
            placeholder: RefCell::new(None),
            animating: Rc::default(),
            show_apps: RefCell::new(None),
            after_drag: RefCell::new(Vec::new()),
            vertical: Cell::new(false),
            apps_first: Cell::new(false),
        })
    }

    fn dragging(&self) -> bool {
        self.dragged.borrow().is_some()
    }

    /// An app tile starts a drag (`item-drag-begin`).
    fn begin(&self, desktop_id: String) {
        *self.dragged.borrow_mut() = Some(desktop_id);
    }

    /// The drag is over, dropped or not (`item-drag-end`,
    /// `item-drag-cancelled`): the placeholder and the Unpin label go.
    fn end(self: &Rc<Self>) {
        *self.dragged.borrow_mut() = None;
        self.clear_placeholder();
        self.show_unpin(false);
        let pending: Vec<_> = self.after_drag.borrow_mut().drain(..).collect();
        for run in pending {
            gtk::glib::idle_add_local_once(run);
        }
    }

    /// Run `f` now, or when the drag in progress has ended.
    fn after_drag(&self, f: impl FnOnce() + 'static) {
        if self.dragging() {
            self.after_drag.borrow_mut().push(Box::new(f));
        } else {
            gtk::glib::idle_add_local_once(f);
        }
    }

    /// The dash's items that are shown, in order, with the desktop id of
    /// the app each is (none for a window-backed one).
    fn shown_items(&self) -> Vec<(crate::dash_motion::DashItem, Option<String>)> {
        self.items
            .borrow()
            .iter()
            .filter(|slot| slot.item.shown())
            .map(|slot| {
                let id = slot
                    .entry
                    .as_ref()
                    .map(|entry| crate::app_favorites::desktop_id(&entry.borrow().app_id));
                (slot.item.clone(), id)
            })
            .collect()
    }

    /// What a drag at (`x`, `y`) of the row would do.
    fn aim(&self, x: f64, y: f64) -> Aim {
        let Some(dragged) = self.dragged.borrow().clone() else {
            return Aim::Refuse;
        };
        if !self.favorites.writable() {
            return Aim::Refuse;
        }
        // Show Apps is not in the dash's box: over it nothing pins.
        let show_apps = self.show_apps.borrow().clone();
        if show_apps.as_ref().is_some_and(|(item, _)| {
            item.compute_bounds(&self.row)
                .is_some_and(|b| b.contains_point(&gtk::graphene::Point::new(x as f32, y as f32)))
        }) {
            return Aim::Refuse;
        }
        let favorites = self.favorites.ids();
        let items = self.shown_items();
        // The box's length without Show Apps, the placeholder and the
        // separator, which are not items: its width, or its height down
        // a side dock.
        let vertical = self.vertical.get();
        let length = |widget: &gtk::Widget| {
            f64::from(if vertical {
                widget.height()
            } else {
                widget.width()
            })
        };
        let mut width = length(self.row.upcast_ref());
        if let Some((item, _)) = &show_apps {
            width -= length(item.upcast_ref());
        }
        if let Some((item, _)) = self.placeholder.borrow().as_ref() {
            width -= length(item.upcast_ref());
        }
        if self.separator.parent().is_some() {
            width -= length(self.separator.upcast_ref());
        }
        // Items start after Show Apps when it leads.
        let lead = if self.apps_first.get() {
            show_apps
                .as_ref()
                .map_or(0.0, |(item, _)| length(item.upcast_ref()))
        } else {
            0.0
        };
        let slot = crate::app_favorites::placeholder_slot(
            if vertical { y } else { x } - lead,
            width,
            items.len(),
            favorites.len(),
            items.is_empty(),
        );
        let at = favorites.iter().position(|id| *id == dragged);
        if crate::app_favorites::beside_itself(slot, at) {
            Aim::InPlace
        } else {
            Aim::Slot(slot)
        }
    }

    /// `handleDragOver`: show the placeholder for `aim`; whether the
    /// drop is accepted.
    fn over(self: &Rc<Self>, x: f64, y: f64) -> bool {
        match self.aim(x, y) {
            Aim::Refuse | Aim::InPlace => {
                self.clear_placeholder();
                false
            }
            Aim::Slot(slot) => {
                let current = self.placeholder.borrow().as_ref().map(|(_, at)| *at);
                if current != Some(slot) && self.animating.get() == 0 {
                    self.place(slot);
                }
                self.placeholder.borrow().is_some()
            }
        }
    }

    /// A placeholder at `slot`: moved if one shows, else faded in.
    fn place(&self, slot: usize) {
        dnd_trace(format_args!("placeholder slot={slot}"));
        let moved = self.placeholder.borrow_mut().take();
        let fade_in = moved.is_none();
        if let Some((old, _)) = moved {
            old.unparent();
        }
        let space = gtk::Box::new(gtk::Orientation::Vertical, 0);
        space.add_css_class("dash-placeholder");
        let (width, height) = crate::dash_motion::placeholder_size(self.vertical.get());
        space.set_size_request(width, height);
        let item = crate::dash_motion::DashItem::new("placeholder", &space, "");
        let before = self
            .shown_items()
            .get(slot.wrapping_sub(1))
            .map(|(item, _)| item.clone());
        self.row.insert_child_after(&item, before.as_ref());
        item.ease(true, fade_in, |_| {});
        *self.placeholder.borrow_mut() = Some((item, slot));
    }

    /// `_clearDragPlaceholder`: the placeholder fades out.
    fn clear_placeholder(&self) {
        let Some((item, _)) = self.placeholder.borrow_mut().take() else {
            return;
        };
        let animating = self.animating.clone();
        animating.set(animating.get() + 1);
        item.ease(false, true, move |item| {
            animating.set(animating.get().saturating_sub(1));
            item.unparent();
        });
    }

    /// `acceptDrop`: pin the dragged app at the placeholder's position
    /// among the favorites, or move it there. A drop on its own place
    /// is accepted and changes nothing.
    fn accept(self: &Rc<Self>, x: f64, y: f64) -> bool {
        let slot = match self.aim(x, y) {
            Aim::Refuse => return false,
            Aim::InPlace => return true,
            Aim::Slot(slot) => slot,
        };
        let Some(dragged) = self.dragged.borrow().clone() else {
            return false;
        };
        let favorites = self.favorites.ids();
        let ids: Vec<Option<String>> = self.shown_items().into_iter().map(|(_, id)| id).collect();
        let pos = crate::app_favorites::drop_position(&ids, slot, &favorites, &dragged);
        let is_favorite = favorites.contains(&dragged);
        dnd_trace(format_args!("drop {dragged} slot={slot} position={pos}"));
        let store = self.favorites.clone();
        // Laters.BEFORE_REDRAW: after the drop returns.
        gtk::glib::idle_add_local_once(move || {
            if is_favorite {
                store.move_to(&dragged, pos);
            } else {
                store.add_at(&dragged, Some(pos));
            }
        });
        true
    }

    /// Whether Show Apps would take the app being dragged
    /// (`_canRemoveApp`): a favorite, with the key writable.
    fn can_unpin(&self) -> bool {
        self.favorites.writable()
            && self
                .dragged
                .borrow()
                .as_ref()
                .is_some_and(|id| self.favorites.is_favorite(id))
    }

    /// `setDragApp`: Show Apps reads "Unpin" and takes the hover while a
    /// favorite is over it.
    fn show_unpin(&self, on: bool) {
        let Some((item, button)) = self.show_apps.borrow().clone() else {
            return;
        };
        let text = if on { "Unpin" } else { "Show Apps" };
        item.set_label_text(text);
        button.update_property(&[gtk::accessible::Property::Label(text)]);
        if on {
            button.set_state_flags(gtk::StateFlags::PRELIGHT, false);
        } else {
            button.unset_state_flags(gtk::StateFlags::PRELIGHT);
        }
    }

    /// `ShowAppsIcon.acceptDrop`: unpin the dragged favorite.
    fn unpin_drop(self: &Rc<Self>) -> bool {
        if !self.can_unpin() {
            return false;
        }
        let Some(dragged) = self.dragged.borrow().clone() else {
            return false;
        };
        let store = self.favorites.clone();
        dnd_trace(format_args!("unpin {dragged}"));
        gtk::glib::idle_add_local_once(move || store.remove(&dragged));
        true
    }

    /// The row takes drops of apps dragged over it.
    fn accept_drops_on_row(self: &Rc<Self>) {
        let target = gtk::DropTarget::new(gtk::glib::Type::STRING, gtk::gdk::DragAction::MOVE);
        // The target is the dash's background, so that a drop on its edge
        // still lands; the places are the row's.
        let row = self.row.clone();
        let on = row.parent().unwrap_or_else(|| row.clone().upcast());
        let in_row = {
            let (row, on) = (row.downgrade(), on.downgrade());
            move |x: f64, y: f64| {
                row.upgrade()
                    .zip(on.upgrade())
                    .and_then(|(row, on)| {
                        on.compute_point(&row, &gtk::graphene::Point::new(x as f32, y as f32))
                    })
                    .map_or((x, y), |p| (f64::from(p.x()), f64::from(p.y())))
            }
        };
        {
            let (dnd, in_row) = (self.clone(), in_row.clone());
            target.connect_motion(move |_, x, y| {
                let (x, y) = in_row(x, y);
                if dnd.over(x, y) {
                    gtk::gdk::DragAction::MOVE
                } else {
                    gtk::gdk::DragAction::empty()
                }
            });
        }
        {
            let dnd = self.clone();
            target.connect_leave(move |_| dnd.clear_placeholder());
        }
        {
            let dnd = self.clone();
            target.connect_drop(move |_, _, x, y| {
                let (x, y) = in_row(x, y);
                dnd.accept(x, y)
            });
        }
        on.add_controller(target);
    }

    /// Show Apps takes a dragged favorite to unpin it.
    fn accept_unpin_on(self: &Rc<Self>, toggle: &gtk::ToggleButton) {
        let target = gtk::DropTarget::new(gtk::glib::Type::STRING, gtk::gdk::DragAction::MOVE);
        {
            let dnd = self.clone();
            target.connect_motion(move |_, _, _| {
                if dnd.can_unpin() {
                    dnd.show_unpin(true);
                    gtk::gdk::DragAction::MOVE
                } else {
                    gtk::gdk::DragAction::empty()
                }
            });
        }
        {
            let dnd = self.clone();
            target.connect_leave(move |_| dnd.show_unpin(false));
        }
        {
            let dnd = self.clone();
            target.connect_drop(move |_, _, _, _| dnd.unpin_drop());
        }
        toggle.add_controller(target);
    }
}

/// A dash item is dragged as GNOME's `DashIcon` is (its scale-and-fade
/// is disabled, dash.js:31-36): the icon follows the pointer.
fn dash_drag_source(button: &gtk::Button, image: &gtk::Image, app_id: String, dnd: &Rc<DashDnd>) {
    let source = gtk::DragSource::new();
    source.set_actions(gtk::gdk::DragAction::MOVE);
    source.set_content(Some(&gtk::gdk::ContentProvider::for_value(
        &format!("dash-app:{app_id}").to_value(),
    )));
    let desktop_id = crate::app_favorites::desktop_id(&app_id);
    {
        let (dnd, image) = (dnd.clone(), image.downgrade());
        source.connect_drag_begin(move |source, _| {
            if let Some(image) = image.upgrade() {
                let paintable = gtk::WidgetPaintable::new(Some(&image)).current_image();
                source.set_icon(Some(&paintable), image.width() / 2, image.height() / 2);
            }
            dnd.begin(desktop_id.clone());
        });
    }
    {
        let dnd = dnd.clone();
        source.connect_drag_end(move |_, _, _| dnd.end());
    }
    button.add_controller(source);
}

/// The windows a dash item stands for, in
/// [`OverviewActions::raise_order`]: its app's, or those of a
/// window-backed app.
fn item_windows(
    actions: &dyn OverviewActions,
    entry: Option<&Rc<RefCell<AppEntry>>>,
    window: Option<&WindowApp>,
) -> Vec<u64> {
    let windows: Vec<u64> = match entry {
        Some(entry) => {
            let app_id = entry.borrow().app_id.clone();
            let app_id = app_id
                .strip_suffix(".desktop")
                .unwrap_or(&app_id)
                .to_owned();
            actions
                .running()
                .into_iter()
                .filter(|(_, app)| !app_id.is_empty() && app.as_deref() == Some(app_id.as_str()))
                .map(|(id, _)| id)
                .collect()
        }
        None => window.map_or_else(Vec::new, |app| app.windows(&actions.running())),
    };
    actions.raise_order(windows)
}

/// Dash to Dock's click and scroll actions on a dock item: in capture,
/// before GNOME's activation, which runs whenever the action plans it
/// ([`crate::dock::Plan::Default`]) or the dock is off.
fn dock_actions(
    button: &gtk::Button,
    dock: &Rc<crate::dock::Dock>,
    actions: &Rc<dyn OverviewActions>,
    previews: &Rc<crate::dock_previews::DockPreviews>,
    entry: Option<Rc<RefCell<AppEntry>>>,
    window: Option<WindowApp>,
) {
    use crate::dock::Plan;
    let click = gtk::GestureClick::new();
    click.set_button(0);
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    {
        let (dock, actions, entry) = (dock.clone(), actions.clone(), entry.clone());
        let (previews, window) = (previews.clone(), window.clone());
        let tile = button.downgrade();
        click.connect_released(move |gesture, _, x, y| {
            let prefs = dock.prefs();
            if !prefs.enabled {
                return;
            }
            let Some(tile) = tile.upgrade() else { return };
            if !tile.contains(x, y) {
                return;
            }
            let state = gesture.current_event_state();
            let shift = state.contains(gtk::gdk::ModifierType::SHIFT_MASK);
            let action = match (gesture.current_button(), shift) {
                (gtk::gdk::BUTTON_PRIMARY, false) => prefs.click_action,
                (gtk::gdk::BUTTON_PRIMARY, true) => prefs.shift_click_action,
                (gtk::gdk::BUTTON_MIDDLE, false) => prefs.middle_click_action,
                (gtk::gdk::BUTTON_MIDDLE, true) => prefs.shift_middle_click_action,
                _ => return,
            };
            let windows = item_windows(actions.as_ref(), entry.as_ref(), window.as_ref());
            let how = crate::dock::Click {
                plain: gesture.current_button() == gtk::gdk::BUTTON_PRIMARY
                    && !state.intersects(
                        gtk::gdk::ModifierType::SHIFT_MASK | gtk::gdk::ModifierType::CONTROL_MASK,
                    ),
                overview: dock.in_overview(),
                urgent: previews.urgent(&windows),
            };
            let focused = dock.focused(actions.focused_window());
            let plan = crate::dock::plan_click(action, &windows, focused, how);
            crate::dock::trace(format_args!(
                "click {action:?} windows={windows:?} -> {plan:?}"
            ));
            match plan {
                Plan::Default => return,
                Plan::Launch => {
                    let Some(entry) = entry.as_ref().map(|entry| entry.borrow().clone()) else {
                        return;
                    };
                    actions.launch_started(&entry.app_id);
                    if let Err(e) = tuna_shell_host::apps::launch(&entry) {
                        eprintln!("tuna-shell-gtk: launch {}: {e}", entry.app_id);
                    }
                    actions.close_overview();
                }
                Plan::Activate(id) => {
                    dock.note_minimized(&windows, false);
                    actions.activate_window(id);
                    actions.close_overview();
                }
                Plan::Minimize(ids) => {
                    dock.note_minimized(&ids, true);
                    ids.into_iter().for_each(|id| actions.minimize_window(id));
                }
                Plan::Close(ids) => ids.into_iter().for_each(|id| actions.close_window(id)),
                Plan::Overview => actions.open_overview(),
                Plan::Previews => {
                    let key = match (&entry, &window) {
                        (Some(entry), _) => format!("app:{}", entry.borrow().app_id),
                        (None, window) => window.as_ref().map(WindowApp::key).unwrap_or_default(),
                    };
                    let (actions, entry) = (actions.clone(), entry.clone());
                    let window = window.clone();
                    previews.toggle(
                        &dock,
                        &tile,
                        key,
                        Rc::new(move || {
                            item_windows(actions.as_ref(), entry.as_ref(), window.as_ref())
                        }),
                    );
                }
            }
            gesture.set_state(gtk::EventSequenceState::Claimed);
        });
    }
    button.add_controller(click);
    let scroll = gtk::EventControllerScroll::new(
        gtk::EventControllerScrollFlags::VERTICAL | gtk::EventControllerScrollFlags::DISCRETE,
    );
    let (dock, actions) = (dock.clone(), actions.clone());
    scroll.connect_scroll(move |_, _, dy| {
        let prefs = dock.prefs();
        if !prefs.enabled || prefs.scroll_action != crate::dock::ScrollAction::CycleWindows {
            return glib::Propagation::Proceed;
        }
        let windows = item_windows(actions.as_ref(), entry.as_ref(), window.as_ref());
        let focused = dock.focused(actions.focused_window());
        match crate::dock::plan_scroll(prefs.scroll_action, &windows, focused, dy) {
            crate::dock::ScrollPlan::Activate(id) => {
                dock.note_minimized(&windows, false);
                actions.activate_window(id);
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    });
    button.add_controller(scroll);
}

fn app_button(entry: &AppEntry, icon_size: i32, with_label: bool) -> gtk::Button {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 6);
    column.append(&app_icon(entry, icon_size));
    if with_label {
        let label = gtk::Label::new(Some(&entry.name));
        label.set_max_width_chars(12);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        column.append(&label);
    }
    let button = gtk::Button::builder()
        .child(&crate::grid_animation::Zoom::new(&column))
        .build();
    button.add_css_class("flat");
    button.add_css_class("overview-app");
    button.update_property(&[gtk::accessible::Property::Label(&entry.name)]);
    button.set_tooltip_text(Some(&entry.name));
    button
}

fn result_tile(name: &str, icon_name: &str, widget_name: &str) -> gtk::Button {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let icon = gtk::Image::from_icon_name(icon_name);
    icon.set_pixel_size(96);
    column.append(&icon);
    let label = gtk::Label::new(Some(name));
    label.set_max_width_chars(12);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    column.append(&label);
    let button = gtk::Button::builder().child(&column).build();
    button.add_css_class("flat");
    button.add_css_class("overview-app");
    button.update_property(&[gtk::accessible::Property::Label(name)]);
    button.set_tooltip_text(Some(name));
    fit_tile_label(&button);
    button.set_size_request(145, 145);
    button.set_widget_name(widget_name);
    button
}

/// Keep a grid tile at GNOME's 113px: its label ellipsizes inside the
/// 89px icon box instead of widening the tile.
fn fit_tile_label(button: &gtk::Button) {
    // A folder's collage has descendants before its sibling label.
    // Walk every branch, rather than following only the first child.
    let mut pending = vec![button.clone().upcast::<gtk::Widget>()];
    while let Some(widget) = pending.pop() {
        if let Some(label) = widget.downcast_ref::<gtk::Label>() {
            label.set_max_width_chars(1);
            label.set_hexpand(true);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            pending.push(widget);
        }
    }
    button.set_size_request(113, 113);
}

/// One grid page's tiles (app and folder buttons), in grid order.
fn page_tiles(pager: &crate::grid_pager::GridPager, page: u32) -> Vec<gtk::Widget> {
    let Some(flow) = pager.nth_page(page).and_downcast::<gtk::FlowBox>() else {
        return Vec::new();
    };
    (0..)
        .map_while(|index| flow.child_at_index(index))
        .filter_map(|child| child.child())
        .collect()
}

/// The search surface's resting gap below the top bar, in px.
const SEARCH_TOP_MARGIN: i32 = 12;
/// The overview dash's resting gap above the bottom edge, in px.
const DASH_BOTTOM_MARGIN: i32 = 12;

fn layer_window(app: &gtk::Application, namespace: &str, css: &str) -> gtk::ApplicationWindow {
    let window = gtk::ApplicationWindow::new(app);
    window.add_css_class(css);
    window.init_layer_shell();
    window.set_layer(Layer::Top);
    window.set_namespace(Some(namespace));
    window
}

/// The overview's shell surfaces.
/// What a swipe's phase does to the search entry and dash while the
/// overview is not yet open.
#[derive(Debug, Clone, Copy, PartialEq)]
enum SwipeChrome {
    Show,
    /// Once the release has eased back over this many milliseconds.
    Hide(f64),
    Keep,
}

fn swipe_chrome(state: f64, settle_ms: Option<f64>) -> SwipeChrome {
    match settle_ms {
        None if state > 0.0 => SwipeChrome::Show,
        Some(ms) if state < 1.0 => SwipeChrome::Hide(ms),
        _ => SwipeChrome::Keep,
    }
}

pub struct OverviewUi {
    search: gtk::ApplicationWindow,
    entry: gtk::SearchEntry,
    /// The results and the provider sections, which fade as one.
    results_area: gtk::Box,
    /// "No results.", under the results.
    search_status: crate::search_status::SearchStatus,
    results_fade: Rc<crate::search_fade::SearchFade>,
    /// The app grid's fade under search.
    grid_search_fade: Rc<crate::search_fade::SearchFade>,
    results: gtk::Box,
    /// One section per search provider with hits, in provider order.
    provider_box: gtk::Box,
    /// Providers on the session bus, once it connects.
    remotes: Rc<RefCell<Vec<providers::Remote>>>,
    /// `org.gnome.desktop.search-providers`, kept so its `changed`
    /// reloads the providers.
    _provider_settings: Option<gio::Settings>,
    /// Extensions' results, once their host exists.
    extension_search: RefCell<Option<Rc<crate::extension_search::ExtensionSearch>>>,
    start_tour: RefCell<Option<StartTour>>,
    system_actions: RefCell<Option<Rc<SystemActionsHost>>>,
    /// Cancels the in-flight provider search on the next keystroke.
    search_cancel: RefCell<Option<gio::Cancellable>>,
    /// Whether the compositor was last told search is active.
    search_active: std::cell::Cell<bool>,
    public_diagnostic: RefCell<Option<crate::public_search_diagnostic::Capture>>,
    /// First provider hit, for Enter when no app matches.
    first_remote_hit: Rc<RefCell<Option<(providers::Remote, String)>>>,
    /// GNOME's default result and the keys' way through the results.
    selection: Rc<crate::search_nav::Selection>,
    dash: gtk::ApplicationWindow,
    dash_row: gtk::Box,
    /// Holds the dash's width to its tiles' (`fit_dash`).
    dash_scroll: gtk::ScrolledWindow,
    dash_signature: Vec<(u64, Option<String>, Option<String>)>,
    /// The dash's items in row order, with any still animating out.
    dash_items: Rc<RefCell<Vec<DashSlot>>>,
    /// Between the favorites and the other running apps.
    dash_separator: gtk::Separator,
    /// Show Apps, the dash's last item, once built, with its `toggled`
    /// handler.
    show_apps: Option<(gtk::ToggleButton, gtk::glib::SignalHandlerId)>,
    /// The items' hover labels.
    dash_labels: Rc<crate::dash_motion::Labels>,
    /// Dash to Dock: the dash kept on screen outside the overview.
    dock: Rc<crate::dock::Dock>,
    /// The docks' window-preview menu.
    dock_previews: Rc<crate::dock_previews::DockPreviews>,
    /// Show Apps' icon, sized with the dock's icons.
    show_apps_image: Option<gtk::Image>,
    /// The dash's dim while a window preview is dragged (wire 0.67).
    dash_drag_fade: Rc<crate::dash_motion::DragFade>,
    dash_icons: Vec<(Vec<u64>, gtk::Image)>,
    dash_layout: Option<(gtk::gdk::Surface, gtk::glib::SignalHandlerId)>,
    icon_publication_pending: Rc<std::cell::Cell<bool>>,
    published_icons: Vec<tuna_shell_control::WindowIconGeometry>,
    grid: gtk::ApplicationWindow,
    apps: Rc<LiveApps>,
    favorites: Rc<AppFavorites>,
    folder_watch: crate::folders::FolderWatch,
    grid_dragging: Rc<Cell<bool>>,
    grid_external_dragging: Rc<Cell<bool>>,
    actions: Rc<dyn OverviewActions>,
    /// The app-icon menus of the dash, the grid and the search results.
    menus: Rc<AppMenus>,
    /// Dragging apps onto, within and off the dash.
    dash_dnd: Rc<DashDnd>,
    open: bool,
    /// Open on the app grid once the overview opens (ShowApplications).
    want_apps: std::cell::Cell<bool>,
    /// The session's first overview has played GNOME's startup animation.
    startup_played: std::cell::Cell<bool>,
    /// A swipe mapped the search entry and dash before the overview opened.
    swipe_revealed: Cell<bool>,
    /// Outdates the pending hide of an earlier swipe's release.
    swipe_generation: Cell<u64>,
    /// The startup animation's frame callback while it runs.
    startup_tick: Rc<RefCell<Option<gtk::TickCallbackId>>>,
    /// GNOME's app folder dialog.
    folder_dialog: Rc<crate::folder_dialog::FolderDialog>,
    /// Docks on the other outputs (`multi-monitor`), by connector.
    mirrors: RefCell<Vec<Mirror>>,
    /// The outputs the docks were last placed for.
    dock_outputs: RefCell<Vec<(String, bool)>>,
    /// The pending re-placement for outputs GTK has not resolved yet,
    /// with the compositor outputs it was armed for.
    mirror_retry: RefCell<MirrorRetry>,
    app: gtk::Application,
    /// Whether the grid is shown (it may still be fading out).
    apps_shown: Cell<bool>,
    /// The grid's fade in and out (animateSwitch).
    grid_fade: Rc<crate::grid_animation::Slot>,
    /// Show Apps' slide of the grid, apart from its fades so that a search
    /// typed or cleared mid-slide leaves it running.
    grid_slide: Rc<crate::grid_slide::GridSlide>,
    /// Whether the running slide also draws the opacity (a reversal from a
    /// part-faded grid); a search fade takes it over.
    slide_fades: Rc<Cell<bool>>,
    /// The next Show Apps toggle is a swipe's release: the grid eases
    /// over this many milliseconds instead of fading.
    swipe_settle: Cell<Option<f64>>,
    /// Which overview surface the keyboard navigates (GNOME's focus chain
    /// from the search entry into the grid or the window picker).
    keynav: Cell<Keynav>,
    /// The window previews' chrome, which the window picker's keyboard
    /// navigation moves through.
    previews: RefCell<Option<Rc<crate::preview_chrome::PreviewChrome>>>,
}

/// Where the overview's keyboard navigation is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Keynav {
    /// The search entry (or its results) holds the keys.
    #[default]
    Search,
    /// An app grid tile has the focus; the grid holds the keyboard.
    Grid,
    /// A window preview has the focus; the chrome holds the keyboard.
    Previews,
    /// A dash item has the focus; the dash holds the keyboard.
    Dash,
}

/// One step of keyboard navigation in the paged app grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridStep {
    /// Focus this tile: (page, index on the page).
    Tile(u32, u32),
    /// Back to the search entry (up from the first row, or back from the
    /// first tile), as GNOME's focus trap keeps the entry in the path.
    Search,
    /// Nowhere to go: the focus stays.
    Stay,
}

/// GNOME's IconGrid arrow and Tab navigation across pages: `count(page)`
/// tiles per page, `columns` per row. Right and Tab run on to the next
/// page's first tile, Left and Shift+Tab back to the previous page's
/// last; Up from the first row and Shift+Tab from the very first tile
/// leave for the search entry.
pub fn grid_step(
    (page, index): (u32, u32),
    pages: u32,
    columns: u32,
    count: impl Fn(u32) -> u32,
    key: gtk::gdk::Key,
) -> GridStep {
    use gtk::gdk::Key;
    let here = count(page);
    match key {
        Key::Right | Key::KP_Right | Key::Tab | Key::KP_Tab => {
            if index + 1 < here {
                GridStep::Tile(page, index + 1)
            } else if page + 1 < pages && count(page + 1) > 0 {
                GridStep::Tile(page + 1, 0)
            } else {
                GridStep::Stay
            }
        }
        Key::Left | Key::KP_Left | Key::ISO_Left_Tab => {
            if index > 0 {
                GridStep::Tile(page, index - 1)
            } else if page > 0 && count(page - 1) > 0 {
                GridStep::Tile(page - 1, count(page - 1) - 1)
            } else if key == Key::ISO_Left_Tab {
                GridStep::Search
            } else {
                GridStep::Stay
            }
        }
        Key::Down | Key::KP_Down => {
            if index + columns < here {
                GridStep::Tile(page, index + columns)
            } else {
                GridStep::Stay
            }
        }
        Key::Up | Key::KP_Up => {
            if index >= columns {
                GridStep::Tile(page, index - columns)
            } else {
                GridStep::Search
            }
        }
        _ => GridStep::Stay,
    }
}

/// A key that types text: GNOME's search entry intercepts it from
/// anywhere in the overview and starts a search with it. Space stays
/// with the focused tile or preview, which it activates.
pub fn typed_text(key: gtk::gdk::Key, state: gtk::gdk::ModifierType) -> Option<char> {
    use gtk::gdk::ModifierType as M;
    if state.intersects(M::CONTROL_MASK | M::ALT_MASK | M::SUPER_MASK | M::META_MASK) {
        return None;
    }
    key.to_unicode()
        .filter(|c| !c.is_control() && !c.is_whitespace())
}

impl OverviewUi {
    /// Build the (hidden) surfaces.
    pub fn new(
        app: &gtk::Application,
        apps: Rc<LiveApps>,
        favorites: Rc<AppFavorites>,
        switcheroo: Rc<Switcheroo>,
        actions: Rc<dyn OverviewActions>,
    ) -> Rc<RefCell<Self>> {
        // Search: top center, below the panel.
        let search = layer_window(app, OVERVIEW_NAMESPACE, "tuna-overview-search");
        search.set_anchor(Edge::Top, true);
        search.set_margin(Edge::Top, SEARCH_TOP_MARGIN);
        search.set_title(Some("Search"));
        let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let entry = gtk::SearchEntry::new();
        entry.set_placeholder_text(Some("Type to search"));
        entry.add_css_class("idle");
        entry.connect_search_changed(|e| {
            if e.text().is_empty() {
                e.add_css_class("idle");
            } else {
                e.remove_css_class("idle");
            }
        });
        entry.set_width_request(370);
        entry.set_halign(gtk::Align::Center);
        entry.update_property(&[gtk::accessible::Property::Label("Search")]);
        let results = gtk::Box::new(gtk::Orientation::Horizontal, 30);
        results.add_css_class("overview-results");
        results.set_halign(gtk::Align::Center);
        results.set_visible(false);
        let provider_box = gtk::Box::new(gtk::Orientation::Vertical, 12);
        provider_box.add_css_class("overview-providers");
        provider_box.set_halign(gtk::Align::Center);
        provider_box.set_visible(false);
        let results_area = gtk::Box::new(gtk::Orientation::Vertical, 12);
        results_area.set_visible(false);
        results_area.append(&results);
        results_area.append(&provider_box);
        let search_status = crate::search_status::SearchStatus::new(&results, &provider_box);
        results_area.append(search_status.widget());
        column.append(&entry);
        column.append(&results_area);
        search.set_child(Some(&column));

        // Search providers: bound when the bus is up, and loaded again
        // when GNOME's provider keys change or an app is installed or
        // removed (remoteSearch.js `_reloadRemoteProviders`).
        let remotes = Rc::new(RefCell::new(Vec::new()));
        let bus: Rc<RefCell<Option<gio::DBusConnection>>> = Rc::default();
        let reload_providers = {
            let (remotes, apps, bus) = (remotes.clone(), apps.clone(), bus.clone());
            providers::Coalesce::new(move || {
                let Some(conn) = bus.borrow().clone() else {
                    return;
                };
                let found = providers::discover(&providers::data_dirs());
                let chosen = providers::select(found, &providers::ProviderSettings::load(), |id| {
                    providers::provider_app(&apps.get(), id).is_some()
                });
                eprintln!(
                    "tuna-shell-gtk: search providers: {}",
                    chosen
                        .iter()
                        .map(|p| p.desktop_id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                *remotes.borrow_mut() = chosen
                    .into_iter()
                    .map(|info| providers::Remote::new(info, &conn))
                    .collect();
            })
        };
        {
            let (bus, reload) = (bus.clone(), reload_providers.clone());
            gio::bus_get(
                gio::BusType::Session,
                None::<&gio::Cancellable>,
                move |conn| {
                    let Ok(conn) = conn else {
                        return;
                    };
                    *bus.borrow_mut() = Some(conn);
                    reload.request();
                },
            );
        }
        {
            let reload = reload_providers.clone();
            apps.connect_changed(move || reload.request());
        }
        let provider_settings = {
            let reload = reload_providers.clone();
            providers::watch_settings(move || reload.request())
        };

        // Dash: bottom center, as wide as its tiles (GNOME's dash is as
        // wide as its icons); past the monitor's width they scroll. A
        // full-width strip would have the compositor blend its
        // transparent sides every overview frame (#503). Resizing on
        // window changes leaks no pool: the compositor releases shm
        // buffers once uploaded (#1084), so GDK never forgets one it
        // still holds (S-GROWTH, #307).
        let dash = layer_window(
            app,
            tuna_shell_control::DASH_NAMESPACE,
            "tuna-overview-dash",
        );
        dash.set_anchor(Edge::Bottom, true);
        dash.set_margin(Edge::Bottom, DASH_BOTTOM_MARGIN);
        dash.set_keyboard_mode(KeyboardMode::None);
        dash.set_title(Some("Dash"));
        let dash_row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let dash_background = dash_background(&dash_row);
        let dash_scroll = gtk::ScrolledWindow::new();
        dash_scroll.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Never);
        dash_scroll.set_propagate_natural_width(true);
        dash_scroll.set_child(Some(&dash_background));
        dash.set_child(Some(&dash_scroll));
        let dock = crate::dock::Dock::new(&dash);

        // App grid: between search and dash, over the previews.
        let grid = layer_window(
            app,
            tuna_shell_control::APP_GRID_NAMESPACE,
            "tuna-overview-grid",
        );
        crate::grid_animation::observe_page_clock(&grid);
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            grid.set_anchor(edge, true);
        }
        // GNOME's apps scroll view: 232..673 on 1280x800, below the
        // workspace thumbnails and above the dash. The top follows the
        // monitor's height with the compositor's strip (`app_grid_margin`).
        grid.set_margin(Edge::Top, app_grid_margin(primary_monitor_size().1));
        // The surface reaches the monitor's bottom, so the grid can slide
        // in from below it, behind the dash (the compositor stacks the dash
        // above it); the content keeps `GRID_BOTTOM` clear and only
        // the area above takes input, leaving the dash its clicks.
        grid.connect_realize(|grid| {
            if let Some(surface) = grid.surface() {
                surface.connect_layout(|surface, width, height| {
                    let height = crate::grid_slide::input_height(height);
                    surface.set_input_region(Some(&gtk::cairo::Region::create_rectangle(
                        &gtk::cairo::RectangleInt::new(0, 0, width, height),
                    )));
                });
            }
        });
        grid.set_keyboard_mode(KeyboardMode::None);
        grid.set_title(Some("App Grid"));

        let dash_items: Rc<RefCell<Vec<DashSlot>>> = Rc::default();
        let dash_separator = {
            let separator = gtk::Separator::new(gtk::Orientation::Vertical);
            separator.add_css_class("dash-separator");
            separator.set_valign(gtk::Align::Center);
            separator
        };
        let dash_dnd = DashDnd::new(
            favorites.clone(),
            dash_row.clone(),
            dash_items.clone(),
            dash_separator.clone(),
        );
        dash_dnd.accept_drops_on_row();
        let menus = AppMenus::new(actions.clone(), favorites.clone(), switcheroo);
        let selection = Rc::new(crate::search_nav::Selection::new(
            vec![results.clone().upcast(), provider_box.clone().upcast()],
            search.clone().upcast(),
            entry.clone(),
        ));
        let ui = Rc::new(RefCell::new(Self {
            search,
            entry,
            results_area,
            search_status,
            results_fade: crate::search_fade::SearchFade::new("search-results"),
            grid_search_fade: crate::search_fade::SearchFade::new("search-grid"),
            results,
            provider_box,
            remotes,
            _provider_settings: provider_settings,
            extension_search: RefCell::new(None),
            start_tour: RefCell::new(None),
            system_actions: RefCell::new(None),
            search_cancel: RefCell::new(None),
            search_active: std::cell::Cell::new(false),
            public_diagnostic: RefCell::new(crate::public_search_diagnostic::Capture::new()),
            first_remote_hit: Rc::new(RefCell::new(None)),
            selection,
            dash,
            dash_row,
            dash_scroll,
            dash_signature: Vec::new(),
            dash_items,
            dash_separator,
            show_apps: None,
            dash_labels: Rc::default(),
            dock,
            dock_previews: crate::dock_previews::DockPreviews::new(actions.clone()),
            show_apps_image: None,
            dash_drag_fade: Rc::default(),
            dash_icons: Vec::new(),
            dash_layout: None,
            icon_publication_pending: Rc::new(std::cell::Cell::new(false)),
            published_icons: Vec::new(),
            grid,
            apps,
            favorites,
            folder_watch: crate::folders::FolderWatch::new(),
            grid_dragging: Rc::new(Cell::new(false)),
            grid_external_dragging: Rc::new(Cell::new(false)),
            actions,
            menus,
            dash_dnd,
            open: false,
            want_apps: std::cell::Cell::new(false),
            // Absent when the session starts on the desktop: the login
            // animation belongs to the startup overview alone, not to the
            // first overview opened by hand.
            startup_played: std::cell::Cell::new(!crate::startup_animation::session_startup()),
            swipe_revealed: Cell::new(false),
            swipe_generation: Cell::new(0),
            startup_tick: Rc::default(),
            mirrors: RefCell::new(Vec::new()),
            dock_outputs: RefCell::new(Vec::new()),
            mirror_retry: RefCell::new(None),
            app: app.clone(),
            folder_dialog: crate::folder_dialog::FolderDialog::new(
                app,
                Rc::new(crate::folders::rename),
            ),
            apps_shown: Cell::new(false),
            grid_fade: Rc::new(crate::grid_animation::Slot::default()),
            grid_slide: Rc::default(),
            slide_fades: Rc::default(),
            swipe_settle: Cell::new(None),
            keynav: Cell::new(Keynav::Search),
            previews: RefCell::new(None),
        }));
        // A folder setting change applies without waiting for the
        // compositor, which sends nothing while its state is unchanged.
        {
            let weak = Rc::downgrade(&ui);
            ui.borrow().folder_watch.on_change(move || {
                if let Some(ui) = weak.upgrade() {
                    let open = ui.borrow().open;
                    Self::set_open(&ui, open);
                }
            });
        }
        {
            let dash = ui.borrow().dash.clone();
            let weak = Rc::downgrade(&ui);
            dash.connect_map(move |dash| {
                let weak = weak.clone();
                let dash = dash.clone();
                gtk::glib::idle_add_local_once(move || {
                    let Some(ui) = weak.upgrade() else {
                        return;
                    };
                    if let Some((surface, handler)) = ui.borrow_mut().dash_layout.take() {
                        surface.disconnect(handler);
                    }
                    if let Some(surface) = dash.surface() {
                        let weak = Rc::downgrade(&ui);
                        let handler = surface.connect_layout(move |_, _, _| {
                            let weak = weak.clone();
                            gtk::glib::idle_add_local_once(move || {
                                if let Some(ui) = weak.upgrade() {
                                    Self::publish_dash_icons(&ui);
                                }
                            });
                        });
                        ui.borrow_mut().dash_layout = Some((surface, handler));
                    }
                    Self::publish_dash_icons(&ui);
                });
            });
        }
        // An app dragged out of a folder's dialog leaves the folder.
        {
            let weak = Rc::downgrade(&ui);
            ui.borrow()
                .folder_dialog
                .set_on_remove(Rc::new(move |folder, app| {
                    crate::folders::remove_app(&folder, &app);
                    let weak = weak.clone();
                    gtk::glib::idle_add_local_once(move || {
                        if let Some(ui) = weak.upgrade() {
                            Self::refresh_grid(&ui);
                        }
                    });
                }));
        }
        // `AppFavorites` `changed`: the dash and the grid (which leaves the
        // favorites out) show the new favorites once any drag that could
        // be pulling its tile from under it is over.
        {
            let weak = Rc::downgrade(&ui);
            let (favorites, dnd) = {
                let me = ui.borrow();
                (me.favorites.clone(), me.dash_dnd.clone())
            };
            favorites.connect_changed(move || {
                let weak = weak.clone();
                dnd.after_drag(move || {
                    let Some(ui) = weak.upgrade() else { return };
                    if !ui.borrow().open {
                        // The dash is filled afresh when the overview opens.
                        return;
                    }
                    Self::rebuild_dash(&ui, true);
                    Self::refresh_grid(&ui);
                });
            });
        }
        Self::wire(&ui);
        // Dash to Dock: a key change lays the dash out again.
        {
            let weak = Rc::downgrade(&ui);
            ui.borrow().dock.on_prefs(Rc::new(move || {
                let weak = weak.clone();
                // After the change's own signal returns: the relayout
                // rebuilds widgets the signal's caller may hold.
                gtk::glib::idle_add_local_once(move || {
                    if let Some(ui) = weak.upgrade() {
                        Self::relayout_dock(&ui);
                    }
                });
            }));
        }
        // Its places (trash, mounts) and workspace scrolling.
        {
            let weak = Rc::downgrade(&ui);
            ui.borrow().dock.on_places(Rc::new(move || {
                let Some(ui) = weak.upgrade() else { return };
                let shown = ui.borrow().open || ui.borrow().dock.active();
                if shown {
                    Self::rebuild_dash(&ui, true);
                }
            }));
            let actions = ui.borrow().actions.clone();
            ui.borrow()
                .dock
                .on_workspace_scroll(Rc::new(move |step| actions.switch_workspace(step)));
        }
        // GDK learns of an output after the compositor reports it: place
        // the docks again once it does.
        if let Some(display) = gtk::gdk::Display::default() {
            let weak = Rc::downgrade(&ui);
            display.monitors().connect_items_changed(move |_, _, _, _| {
                let weak = weak.clone();
                gtk::glib::idle_add_local_once(move || {
                    let Some(ui) = weak.upgrade() else { return };
                    let docked = ui.borrow().dock.active();
                    if docked {
                        Self::rebuild_dash(&ui, false);
                    }
                });
            });
        }
        // Unity launcher entries: badges and progress on the app icons.
        crate::launcher_entry::attach();
        Self::relayout_dock(&ui);
        ui
    }

    fn wire(ui: &Rc<RefCell<Self>>) {
        let me = ui.borrow();
        {
            let ui = ui.clone();
            me.entry.connect_search_changed(move |entry| {
                ui.borrow().show_results(&entry.text());
            });
        }
        {
            let ui = ui.clone();
            me.entry.connect_activate(move |entry| {
                // `activateDefault`: the default result, as a click.
                let default = ui.borrow().selection.default_result();
                if let Some(button) = default.and_downcast::<gtk::Button>() {
                    button.emit_clicked();
                    return;
                }
                let first = {
                    let me = ui.borrow();
                    let apps = me.apps.get();
                    let first =
                        crate::logic::rank_apps(apps.apps(), &entry.text(), 1, fuzzy_app_search())
                            .first()
                            .map(|e| (*e).clone());
                    first
                };
                if let Some(app) = first {
                    ui.borrow().launch(&app);
                } else {
                    // No app matched: Enter opens the first provider hit.
                    let me = ui.borrow();
                    let hit = me.first_remote_hit.borrow().clone();
                    if let Some((remote, id)) = hit {
                        remote.activate(&id, providers::terms(&entry.text()));
                        me.actions.close_overview();
                    }
                }
            });
        }
        // `highlightDefault`: the default result is selected while the
        // entry holds the keys (searchController.js key-focus-in/out).
        {
            let focus = gtk::EventControllerFocus::new();
            let selection = me.selection.clone();
            focus.connect_enter(move |_| selection.highlight(true));
            let selection = me.selection.clone();
            focus.connect_leave(move |_| selection.highlight(false));
            me.entry.add_controller(focus);
        }
        // GNOME's focus chain out of the search entry (searchController.js,
        // overviewControls.js `vfunc_navigate_focus`): with no search
        // running, Tab or Down moves into the window picker's previews or
        // the app grid, Shift+Tab to their last item. A running search
        // moves the keys through its results (`search_keys`).
        {
            let keys = gtk::EventControllerKey::new();
            keys.set_propagation_phase(gtk::PropagationPhase::Capture);
            let weak = Rc::downgrade(ui);
            keys.connect_key_pressed(move |_, key, _, state| {
                use gtk::gdk::{Key, ModifierType as M};
                let Some(ui) = weak.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                if ui.borrow().search_active.get() {
                    return ui.borrow().search_keys(key, state);
                }
                if state.intersects(M::CONTROL_MASK | M::ALT_MASK | M::SUPER_MASK) {
                    return glib::Propagation::Proceed;
                }
                let backward = match key {
                    Key::Tab | Key::KP_Tab | Key::Down | Key::KP_Down => false,
                    Key::ISO_Left_Tab => true,
                    _ => return glib::Propagation::Proceed,
                };
                if Self::enter_keynav(&ui, backward) {
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            });
            me.search.add_controller(keys);
        }
        // Arrows and Tab walk the grid's tiles across its pages; typing
        // goes back to search with the typed text.
        {
            let keys = gtk::EventControllerKey::new();
            keys.set_propagation_phase(gtk::PropagationPhase::Capture);
            let weak = Rc::downgrade(ui);
            keys.connect_key_pressed(move |_, key, _, state| {
                let Some(ui) = weak.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                if ui.borrow().keynav.get() != Keynav::Grid {
                    return glib::Propagation::Proceed;
                }
                if let Some(c) = typed_text(key, state) {
                    Self::leave_keynav(&ui, Some(c));
                    return glib::Propagation::Stop;
                }
                let step = ui.borrow().grid_step_from_focus(key);
                match step {
                    Some(GridStep::Tile(page, index)) => {
                        ui.borrow().focus_grid_tile(page, index);
                        glib::Propagation::Stop
                    }
                    Some(GridStep::Search) => {
                        Self::leave_keynav(&ui, None);
                        glib::Propagation::Stop
                    }
                    Some(GridStep::Stay) => {
                        // Past the last row or tile: on to the dash.
                        if matches!(
                            key,
                            gtk::gdk::Key::Down
                                | gtk::gdk::Key::KP_Down
                                | gtk::gdk::Key::Tab
                                | gtk::gdk::Key::KP_Tab
                        ) {
                            Self::enter_dash(&ui);
                        }
                        glib::Propagation::Stop
                    }
                    None => glib::Propagation::Proceed,
                }
            });
            me.grid.add_controller(keys);
        }
        // Typing in the dash goes back to search; Up leaves it, as Up
        // from the grid's first row does. The arrows and Tab walk its
        // items as GTK's focus does.
        {
            let keys = gtk::EventControllerKey::new();
            keys.set_propagation_phase(gtk::PropagationPhase::Capture);
            let weak = Rc::downgrade(ui);
            keys.connect_key_pressed(move |_, key, _, state| {
                use gtk::gdk::Key;
                let Some(ui) = weak.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                if ui.borrow().keynav.get() != Keynav::Dash {
                    return glib::Propagation::Proceed;
                }
                if let Some(c) = typed_text(key, state) {
                    Self::leave_keynav(&ui, Some(c));
                    return glib::Propagation::Stop;
                }
                if matches!(key, Key::Up | Key::KP_Up) {
                    Self::leave_keynav(&ui, None);
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            me.dash.add_controller(keys);
        }
    }

    /// The dash's background box (GNOME's `.dash-background`), which the
    /// opt-in shell blur makes translucent.
    pub fn dash_background(&self) -> gtk::Widget {
        self.dash_row.parent().expect("the dash's background")
    }

    /// Hand the window picker's keyboard navigation the preview chrome;
    /// it returns here (to search, with any typed text) when it lets go.
    pub fn set_previews(ui: &Rc<RefCell<Self>>, chrome: Rc<crate::preview_chrome::PreviewChrome>) {
        let weak = Rc::downgrade(ui);
        chrome.set_on_leave(Rc::new(move |typed| {
            if let Some(ui) = weak.upgrade() {
                Self::leave_keynav(&ui, typed);
            }
        }));
        *ui.borrow().previews.borrow_mut() = Some(chrome);
    }

    /// Move the keyboard from the search entry into the app grid (when it
    /// shows) or the window picker's previews: the first item, or the
    /// last going `backward`. False when there is nothing to focus.
    fn enter_keynav(ui: &Rc<RefCell<Self>>, backward: bool) -> bool {
        let me = ui.borrow();
        if me.apps_shown.get() {
            let Some(pager) = me.grid_pager() else {
                return false;
            };
            let page = pager.page();
            let count = page_tiles(&pager, page).len() as u32;
            if count == 0 {
                return false;
            }
            me.keynav.set(Keynav::Grid);
            me.grid.set_keyboard_mode(KeyboardMode::Exclusive);
            me.grid.set_focus_visible(true);
            me.focus_grid_tile(page, if backward { count - 1 } else { 0 });
            return true;
        }
        let chrome = me.previews.borrow().clone();
        match chrome {
            Some(chrome) if chrome.enter_keynav(backward) => {
                me.keynav.set(Keynav::Previews);
                true
            }
            _ => false,
        }
    }

    /// Give the keyboard back to the search entry, appending `typed` to
    /// it (GNOME's entry intercepts typing anywhere in the overview).
    fn leave_keynav(ui: &Rc<RefCell<Self>>, typed: Option<char>) {
        let me = ui.borrow();
        me.reset_keynav();
        if me.open {
            me.entry.grab_focus();
            if let Some(c) = typed {
                let mut text = me.entry.text().to_string();
                text.push(c);
                me.entry.set_text(&text);
                me.entry.set_position(-1);
            }
        }
    }

    /// Drop any grid or preview keyboard navigation: their surfaces stop
    /// asking for the keyboard, so the compositor parks it on search.
    fn reset_keynav(&self) {
        match self.keynav.replace(Keynav::Search) {
            Keynav::Search => {}
            Keynav::Grid => self.grid.set_keyboard_mode(KeyboardMode::None),
            Keynav::Dash => self.dash.set_keyboard_mode(KeyboardMode::None),
            Keynav::Previews => {
                if let Some(chrome) = self.previews.borrow().as_ref() {
                    chrome.leave_keynav();
                }
            }
        }
    }

    /// Down off the grid's last row, or Tab past its last tile, goes on
    /// to the dash (GNOME's focus chain runs on from the app grid to the
    /// dash): its first item takes the keys, which the dash holds until
    /// they come back to search.
    fn enter_dash(ui: &Rc<RefCell<Self>>) -> bool {
        let me = ui.borrow();
        let first = me
            .dash_items
            .borrow()
            .iter()
            .find(|slot| slot.item.shown())
            .map(|slot| slot.button.clone().upcast::<gtk::Widget>())
            .or_else(|| {
                me.show_apps
                    .as_ref()
                    .map(|(toggle, _)| toggle.clone().upcast::<gtk::Widget>())
            });
        let Some(first) = first else {
            return false;
        };
        me.reset_keynav();
        me.keynav.set(Keynav::Dash);
        me.dash.set_keyboard_mode(KeyboardMode::Exclusive);
        me.dash.set_focus_visible(true);
        first.grab_focus();
        true
    }

    /// The app grid's pager, if the grid is built.
    fn grid_pager(&self) -> Option<crate::grid_pager::GridPager> {
        let mut pending = vec![self.grid.child()?];
        while let Some(widget) = pending.pop() {
            if let Ok(pager) = widget.clone().downcast::<crate::grid_pager::GridPager>() {
                return Some(pager);
            }
            let mut child = widget.first_child();
            while let Some(next) = child {
                child = next.next_sibling();
                pending.push(next);
            }
        }
        None
    }

    /// Where `key` takes the grid's focus from the focused tile; `None`
    /// for keys the grid leaves to GTK (Enter, Space, Page Up/Down).
    fn grid_step_from_focus(&self, key: gtk::gdk::Key) -> Option<GridStep> {
        use gtk::gdk::Key;
        if !matches!(
            key,
            Key::Left
                | Key::Right
                | Key::Up
                | Key::Down
                | Key::KP_Left
                | Key::KP_Right
                | Key::KP_Up
                | Key::KP_Down
                | Key::Tab
                | Key::KP_Tab
                | Key::ISO_Left_Tab
        ) {
            return None;
        }
        let pager = self.grid_pager()?;
        let page = pager.page();
        let tiles = page_tiles(&pager, page);
        let focus = gtk::prelude::GtkWindowExt::focus(&self.grid);
        let index = tiles
            .iter()
            .position(|tile| {
                focus
                    .as_ref()
                    .is_some_and(|f| f.is_ancestor(tile) || f == tile)
            })
            .unwrap_or(0) as u32;
        let columns = pager
            .nth_page(page)
            .and_downcast::<gtk::FlowBox>()
            .map_or(1, |flow| flow.max_children_per_line().max(1));
        Some(grid_step(
            (page, index),
            pager.n_pages(),
            columns,
            |page| page_tiles(&pager, page).len() as u32,
            key,
        ))
    }

    /// Focus one grid tile, turning the pager to its page first.
    fn focus_grid_tile(&self, page: u32, index: u32) {
        let Some(pager) = self.grid_pager() else {
            return;
        };
        if pager.page() != page {
            pager.scroll_to(page, true);
        }
        if let Some(tile) = page_tiles(&pager, page).get(index as usize) {
            tile.grab_focus();
        }
    }

    /// Enter: GNOME's `activateDefault` activates the first result's
    /// AppIcon, which zooms out of its tile when it launches.
    fn launch(&self, entry: &AppEntry) {
        let tile = self
            .results
            .first_child()
            .filter(|tile| self.results.is_visible() && tile.widget_name() == entry.app_id)
            .and_downcast::<gtk::Button>();
        let result = activate_app(
            self.actions.as_ref(),
            entry,
            control_held(&self.entry),
            spawn_app,
            |activation| {
                if let (true, Some(tile)) = (activation.zooms(), tile) {
                    crate::grid_animation::launch_zoom(&tile);
                }
            },
        );
        if let Err(e) = result {
            eprintln!("tuna-shell-gtk: launch {}: {e}", entry.app_id);
        }
    }

    /// A key while a search runs, as GNOME 51 takes it. From the entry
    /// (searchController.js `_onKeyPress`): Tab, Shift+Tab, Down, and the
    /// next arrow with the cursor at the end of the text move the focus
    /// into the results (search.js `navigateFocus`), Escape clears the
    /// search (`reset`); the entry keeps every other key. On a result
    /// (St's focus manager on the results, the entry's input interceptor
    /// and the stage's Escape): the arrows move the focus without
    /// wrapping, Tab and Shift+Tab past either end go back to the entry
    /// (the focus trap), typing goes to the entry, Escape clears.
    fn search_keys(&self, key: gtk::gdk::Key, state: gtk::gdk::ModifierType) -> glib::Propagation {
        use crate::search_nav::{entry_passes, key_direction};
        use gtk::gdk::{Key, ModifierType as M};
        if state.intersects(M::CONTROL_MASK | M::ALT_MASK | M::SUPER_MASK | M::META_MASK) {
            return glib::Propagation::Proceed;
        }
        if key == Key::Escape {
            self.entry.set_text("");
            self.entry.grab_focus();
            return glib::Propagation::Stop;
        }
        let direction = key_direction(key);
        let Some(focused) = self.selection.focused_result() else {
            // The entry (or nothing) has the keys.
            let rtl = self.entry.direction() == gtk::TextDirection::Rtl;
            let at_end = self.entry.position() == self.entry.text().chars().count() as i32;
            if let Some(direction) = direction.filter(|d| entry_passes(*d, at_end, rtl)) {
                self.selection.navigate(None, direction, false);
                return glib::Propagation::Stop;
            }
            return glib::Propagation::Proceed;
        };
        if let Some(direction) = direction {
            let tab = matches!(
                direction,
                crate::search_nav::Direction::TabForward
                    | crate::search_nav::Direction::TabBackward
            );
            if self
                .selection
                .navigate(Some(&focused), direction, false)
                .is_none()
                && tab
            {
                self.entry.grab_focus();
                self.entry.set_position(-1);
            }
            return glib::Propagation::Stop;
        }
        let typed = typed_text(key, state);
        if typed.is_some() || key == Key::BackSpace {
            self.entry.grab_focus();
            let mut text = self.entry.text().to_string();
            match typed {
                Some(c) => text.push(c),
                None => {
                    text.pop();
                }
            }
            self.entry.set_text(&text);
            self.entry.set_position(-1);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    }

    /// Clear an active search query without holding a borrow on `ui`.
    fn clear_search(ui: &Rc<RefCell<Self>>) {
        let entry = {
            let me = ui.borrow();
            me.search_active.get().then(|| me.entry.clone())
        };
        if let Some(entry) = entry {
            entry.set_text("");
        }
    }

    /// Fade the app grid out without dropping Show Apps state, so search
    /// results sit cleanly on the overview background and clearing search
    /// restores the grid. It takes no input while it fades, and is hidden
    /// once gone.
    fn suspend_grid_for_search(&self) {
        self.folder_dialog.close_now();
        self.menus.close();
        if self.keynav.get() == Keynav::Grid {
            self.reset_keynav();
        }
        // Another keystroke leaves a running fade alone.
        if !self.grid.is_visible() || self.grid_search_fade.leaving() {
            return;
        }
        self.grid_fade.stop();
        let Some(content) = self.grid.child() else {
            self.grid.set_visible(false);
            return;
        };
        content.set_can_target(false);
        content.set_can_focus(false);
        self.slide_fades.set(false);
        let grid = self.grid.downgrade();
        let slide = self.grid_slide.clone();
        self.grid_search_fade.start(
            &self.grid,
            content.opacity(),
            false,
            grid_opacity(&self.grid),
            move || {
                slide.finish();
                if let Some(grid) = grid.upgrade() {
                    grid.set_visible(false);
                    reset_grid_content(&grid);
                }
            },
        );
    }

    /// Search cleared with Show Apps still on: the grid fades back from
    /// where it is drawn.
    fn restore_grid_after_search(&self) {
        let Some(content) = self.grid.child() else {
            self.grid.set_visible(true);
            return;
        };
        let from = if self.grid.is_visible() {
            content.opacity()
        } else {
            0.0
        };
        self.grid_fade.stop();
        content.set_opacity(from);
        content.set_can_target(true);
        content.set_can_focus(true);
        self.slide_fades.set(false);
        if !self.grid_slide.running() {
            set_grid_slide(&content, 0.0);
        }
        self.grid.set_visible(true);
        self.grid_search_fade
            .start(&self.grid, from, true, grid_opacity(&self.grid), || {});
    }

    /// Search started: the results fade in, from where a fade-out they
    /// interrupt left them.
    fn show_results_area(&self) {
        let from = if self.results_area.is_visible() {
            self.results_fade.drawn()
        } else {
            0.0
        };
        self.selection.resume();
        self.results_area.set_can_target(true);
        self.results_area.set_can_focus(true);
        self.results_area.set_opacity(from);
        self.results_area.set_visible(true);
        let area = self.results_area.downgrade();
        self.results_fade.start(
            &self.results_area,
            from,
            true,
            move |opacity| {
                if let Some(area) = area.upgrade() {
                    area.set_opacity(opacity);
                }
            },
            || {},
        );
    }

    /// Search cleared: the old results stay drawn while they fade out,
    /// taking no input, and are dropped once gone.
    fn fade_out_results(&self) {
        if let Some(search) = self.search_cancel.borrow_mut().take() {
            search.cancel();
        }
        *self.first_remote_hit.borrow_mut() = None;
        if let Some(diagnostic) = self.public_diagnostic.borrow_mut().as_mut() {
            diagnostic.withhold();
        }
        self.menus.close();
        self.selection.search("");
        if self.selection.focused_result().is_some() {
            self.entry.grab_focus();
        }
        self.selection.suspend();
        self.results_area.set_can_target(false);
        self.results_area.set_can_focus(false);
        let from = self.results_fade.drawn();
        let area = self.results_area.downgrade();
        let apply = move |opacity| {
            if let Some(area) = area.upgrade() {
                area.set_opacity(opacity);
            }
        };
        let area = self.results_area.clone();
        let lists = [self.results.clone(), self.provider_box.clone()];
        let extensions = self.extension_search.borrow().clone();
        let selection = self.selection.clone();
        self.results_fade
            .start(&self.results_area, from, false, apply, move || {
                if let Some(extensions) = extensions {
                    extensions.query("");
                }
                drop_results(&area, &lists);
                selection.resume();
                selection.refresh();
            });
    }

    fn show_results(&self, query: &str) {
        let active = !query.trim().is_empty();
        let was_active = self.search_active.replace(active);
        if was_active != active {
            self.actions.set_search(active);
        }
        let grid_action = grid_action_for_search(
            self.open,
            self.apps_shown.get(),
            self.grid.is_visible(),
            was_active,
            active,
        );
        if grid_action == GridSearchAction::Hide {
            self.suspend_grid_for_search();
        }
        // A cleared search keeps its tiles until they have faded out.
        if !active && (was_active || self.results_fade.leaving()) {
            if was_active {
                self.fade_out_results();
            }
            if grid_action == GridSearchAction::Restore {
                self.restore_grid_after_search();
            }
            return;
        }
        if active && !was_active {
            self.show_results_area();
        }
        while let Some(child) = self.results.first_child() {
            self.results.remove(&child);
        }
        let apps = self.apps.get();
        let hits = crate::logic::rank_apps(apps.apps(), query, MAX_RESULTS, fuzzy_app_search());
        for hit in &hits {
            let button = app_button(hit, 96, true);
            // GNOME's 145px result tile; the first is the default
            // (`search_nav::Selection`), Enter's target.
            fit_tile_label(&button);
            button.set_size_request(145, 145);
            // Enter finds its tile by the app it shows.
            button.set_widget_name(&hit.app_id);
            connect_app_activation(&button, self.actions.clone(), (*hit).clone(), || {});
            let entry = (*hit).clone();
            self.menus
                .attach(&button, gtk::PositionType::Right, move || Subject {
                    entry: Some(entry.clone()),
                    window: None,
                });
            self.results.append(&button);
        }
        let tours = self.append_system_action_tiles(query) + self.append_tour_tiles(query);
        self.results.set_visible(!hits.is_empty() || tours > 0);
        if let Some(diagnostic) = self.public_diagnostic.borrow_mut().as_mut() {
            diagnostic.sample(
                query,
                apps.apps(),
                &hits,
                (self.search.is_visible(), self.results.is_visible()),
                || self.actions.public_navigation_unlocked(),
            );
        }
        self.selection.search(query);
        self.search_providers(query);
        self.selection.refresh();
        if grid_action == GridSearchAction::Restore {
            self.restore_grid_after_search();
        }
    }

    pub fn attach_tours(&self, start: impl Fn(crate::layout_mode::Layout) + 'static) {
        *self.start_tour.borrow_mut() = Some(Rc::new(start));
    }

    pub fn attach_system_actions(&self, host: SystemActionsHost) {
        *self.system_actions.borrow_mut() = Some(Rc::new(host));
    }

    fn append_system_action_tiles(&self, query: &str) -> usize {
        let Some(host) = self.system_actions.borrow().clone() else {
            return 0;
        };
        let locked = (host.orientation_locked)();
        let found = crate::system_actions::matching(query, |action| (host.available)(action));
        for action in &found {
            let widget_name = format!("system-action-{action:?}");
            let button = result_tile(&action.title(locked), action.icon(locked), &widget_name);
            let (host, actions, action) = (host.clone(), self.actions.clone(), *action);
            button.connect_clicked(move |_| {
                actions.close_overview();
                (host.activate)(action);
            });
            self.results.append(&button);
        }
        found.len()
    }

    fn append_tour_tiles(&self, query: &str) -> usize {
        let Some(start) = self.start_tour.borrow().clone() else {
            return 0;
        };
        let tours = crate::layout_mode::tours_found(query);
        for layout in &tours {
            let button = result_tile(
                layout.tour_name(),
                layout.icon(),
                &format!("tour-{}", layout.tour_name()),
            );
            let (start, actions, layout) = (start.clone(), self.actions.clone(), *layout);
            button.connect_clicked(move |_| {
                actions.close_overview();
                start(layout);
            });
            self.results.append(&button);
        }
        tours.len()
    }

    /// List the results of `host`'s extensions beside the providers'.
    pub fn attach_extension_search(&self, host: Rc<crate::extensions::Host>) {
        let actions = self.actions.clone();
        *self.extension_search.borrow_mut() = Some(crate::extension_search::ExtensionSearch::new(
            host,
            self.provider_box.clone(),
            self.selection.clone(),
            self.search_status.clone(),
            Rc::new(move || actions.close_overview()),
        ));
    }

    /// Tell the extensions the query addresses; `""` ends their search.
    /// GNOME's `disable-external` turns them off with every other
    /// provider.
    fn search_extensions(&self, query: &str) {
        let off = self
            ._provider_settings
            .as_ref()
            .is_some_and(|s| s.boolean("disable-external"));
        let search = self.extension_search.borrow().clone();
        if let Some(search) = search {
            search.query(if off { "" } else { query });
        }
    }

    /// Ask every provider, in order; each fills its own section when it
    /// answers. A newer query cancels this one.
    fn search_providers(&self, query: &str) {
        if let Some(old) = self.search_cancel.borrow_mut().take() {
            old.cancel();
        }
        while let Some(child) = self.provider_box.first_child() {
            self.provider_box.remove(&child);
        }
        *self.first_remote_hit.borrow_mut() = None;
        // Shown again by whatever puts a result in it.
        self.provider_box.set_visible(false);
        // First: the query names the extension it is for.
        self.search_extensions(query);
        let terms = providers::terms(query);
        if terms.is_empty() {
            self.search_status.start(0);
            return;
        }
        let actions = self.actions.clone();
        crate::speech_search::append(
            &self.provider_box,
            &terms,
            &self.selection,
            Rc::new(move || actions.close_overview()),
        );
        let cancel = gio::Cancellable::new();
        *self.search_cancel.borrow_mut() = Some(cancel.clone());
        self.search_status.start(self.remotes.borrow().len());
        for remote in self.remotes.borrow().iter() {
            // Sections exist up front so answers keep provider order.
            let section = gtk::Box::new(gtk::Orientation::Horizontal, 18);
            section.add_css_class("provider-section");
            section.set_visible(false);
            self.provider_box.append(&section);
            let (section2, box2) = (section.clone(), self.provider_box.clone());
            let (remote2, terms2) = (remote.clone(), terms.clone());
            let app = providers::provider_app(&self.apps.get(), &remote.info.desktop_id).cloned();
            let actions = self.actions.clone();
            let first = self.first_remote_hit.clone();
            let selection = self.selection.clone();
            let (status, cancelled) = (self.search_status.clone(), cancel.clone());
            remote.search(terms.clone(), &cancel, move |metas| {
                // A newer query counts its own answers.
                if cancelled.is_cancelled() {
                    return;
                }
                if metas.is_empty() {
                    status.answered();
                    return;
                }
                fill_section(&section2, &remote2, app.as_ref(), &metas, &terms2, actions);
                section2.set_visible(true);
                box2.set_visible(true);
                status.answered();
                selection.refresh();
                let mut first = first.borrow_mut();
                if first.is_none() {
                    *first = Some((remote2.clone(), metas[0].id.clone()));
                }
            });
        }
    }

    /// One bounded layout observer per rebuild; steady state has no frame callback.
    fn publish_dash_icons(ui: &Rc<RefCell<Self>>) {
        let me = ui.borrow();
        if me.icon_publication_pending.replace(true) {
            return;
        }
        let pending = me.icon_publication_pending.clone();
        let dash = me.dash.clone();
        drop(me);
        let weak = Rc::downgrade(ui);
        let attempts = std::cell::Cell::new(0usize);
        let last_size = std::cell::Cell::new((0, 0));
        dash.add_tick_callback(move |dash, _| {
            let attempt = attempts.get() + 1;
            attempts.set(attempt);
            let Some(ui) = weak.upgrade() else {
                pending.set(false);
                return gtk::glib::ControlFlow::Break;
            };
            let Ok(mut me) = ui.try_borrow_mut() else {
                return if attempt < 30 {
                    gtk::glib::ControlFlow::Continue
                } else {
                    pending.set(false);
                    gtk::glib::ControlFlow::Break
                };
            };
            // Tick precedes allocation; allow a completed frame before sampling.
            if attempt < 2 {
                return gtk::glib::ControlFlow::Continue;
            }
            // The dash is sized to its tiles (`fit_dash`), so its surface
            // resizes through a compositor round trip. Sample only once
            // that size has held for a tick, or the monitor-centered
            // origin below is computed from a stale width.
            // A size that merely held for a tick can still be the stale
            // one while the compositor's configure is in flight, so also
            // require the width `fit_dash` asked for.
            let size = (dash.width(), dash.height());
            let prefs = me.dock.prefs();
            let vertical = prefs.enabled && prefs.position.vertical();
            let wanted = if vertical {
                me.dash_scroll.min_content_height()
            } else {
                me.dash_scroll.min_content_width()
            };
            let along = if vertical { size.1 } else { size.0 };
            let settled = last_size.replace(size) == size && (wanted < 0 || along == wanted);
            if !settled && attempt < 30 {
                return gtk::glib::ControlFlow::Continue;
            }
            let monitor = dash.surface().and_then(|surface| {
                gtk::prelude::WidgetExt::display(dash).monitor_at_surface(&surface)
            });
            let Some(monitor) = monitor else {
                if attempt < 30 {
                    return gtk::glib::ControlFlow::Continue;
                }
                pending.set(false);
                return gtk::glib::ControlFlow::Break;
            };
            let monitor = monitor.geometry();
            let mut geometries = Vec::new();
            for (ids, image) in &me.dash_icons {
                let Some(bounds) = image.compute_bounds(dash) else {
                    continue;
                };
                if bounds.width() <= 0.0 || bounds.height() <= 0.0 {
                    continue;
                }
                let screen = (monitor.x(), monitor.y(), monitor.width(), monitor.height());
                let surface = (dash.width(), dash.height());
                let (x, y) = if prefs.enabled {
                    let (x, y) = crate::dock::surface_origin(
                        screen,
                        surface,
                        prefs.position,
                        prefs.extend_height,
                    );
                    (x + bounds.x().round() as i32, y + bounds.y().round() as i32)
                } else {
                    dash_icon_origin(screen, surface, (bounds.x(), bounds.y()))
                };
                for id in ids {
                    geometries.push(tuna_shell_control::WindowIconGeometry {
                        window: *id,
                        x,
                        y,
                        width: bounds.width().round() as i32,
                        height: bounds.height().round() as i32,
                    });
                }
            }
            geometries.sort_by_key(|g| g.window);
            geometries.truncate(tuna_shell_control::MAX_WINDOW_ICON_GEOMETRIES);
            if geometries != me.published_icons {
                me.actions.set_window_icon_geometries(geometries.clone());
                me.published_icons = geometries;
            }
            pending.set(false);
            gtk::glib::ControlFlow::Break
        });
    }

    /// GNOME's `Dash._redisplay` (dash.js:677-840): favorites, then
    /// running apps that are not favorites after a separator, then Show
    /// Apps. Items persist across redisplays: an app joining the dash
    /// zooms in and one leaving zooms out (`animate`: the dash is on
    /// screen and this is not the overview's initial fill), each from
    /// where it is drawn.
    fn rebuild_dash(ui: &Rc<RefCell<Self>>, animate: bool) {
        let mut me = ui.borrow_mut();
        // Running apps in the order their windows appeared.
        let mut running = me.actions.running();
        running.sort_by_key(|(id, _)| *id);
        let live_apps = me.apps.clone();
        let apps = live_apps.get();
        let windows_of = |entry: &AppEntry| -> Vec<u64> {
            running
                .iter()
                .filter(|(_, app)| {
                    app.as_deref() == Some(entry.app_id.trim_end_matches(".desktop"))
                })
                .map(|(id, _)| *id)
                .collect()
        };
        // Dash to Dock's show-favorites and show-running.
        let dock = me.dock.prefs();
        let favorite_ids = if dock.enabled && !dock.show_favorites {
            Vec::new()
        } else {
            me.favorites.ids()
        };
        let mut shown: Vec<AppEntry> = Vec::new();
        for id in &favorite_ids {
            if let Some(entry) = providers::provider_app(&apps, id) {
                if !shown.iter().any(|e| e.app_id == entry.app_id) {
                    shown.push(entry.clone());
                }
            }
        }
        let favorites = shown.len();
        // Running windows no installed app claims become window-backed
        // apps with the window icon: one per app id, where GNOME's
        // WindowTracker makes one per window.
        let mut orphans: Vec<WindowApp> = Vec::new();
        let others = if dock.enabled && !dock.show_running {
            &[][..]
        } else {
            &running[..]
        };
        for (window, app) in others {
            match app
                .as_deref()
                .and_then(|app| providers::window_entry(&apps, app))
            {
                Some(entry) => {
                    if !shown.iter().any(|e| e.app_id == entry.app_id) {
                        shown.push(entry.clone());
                    }
                }
                None => {
                    let orphan = WindowApp::of(*window, app.as_deref());
                    if !orphans.contains(&orphan) {
                        orphans.push(orphan);
                    }
                }
            }
        }
        let wants: Vec<DashWant> = shown
            .into_iter()
            .map(|entry| DashWant {
                key: format!("app:{}", entry.app_id),
                name: entry.name.clone(),
                icon: entry.icon.clone(),
                windows: windows_of(&entry),
                entry: Some(entry),
                window: None,
                uri: None,
            })
            .chain(orphans.into_iter().map(|orphan| {
                let windows = orphan.windows(&running);
                DashWant {
                    key: orphan.key(),
                    icon: windows
                        .iter()
                        .find_map(|window| me.actions.window_icon(*window))
                        .or_else(|| Some("application-x-executable".to_owned())),
                    name: match &orphan {
                        WindowApp::Named(app_id) => app_id.clone(),
                        WindowApp::Window(_) => orphan.key(),
                    },
                    entry: None,
                    windows,
                    window: Some(orphan),
                    uri: None,
                }
            }))
            // Dash to Dock's trash and mounted volumes, after the apps.
            .chain(
                if dock.enabled {
                    crate::dock::places(dock)
                } else {
                    Vec::new()
                }
                .into_iter()
                .map(|place| DashWant {
                    key: place.key,
                    name: place.name,
                    icon: place.icon,
                    entry: None,
                    windows: Vec::new(),
                    window: None,
                    uri: Some(place.uri),
                }),
            )
            .collect();
        drop(apps);
        let mirror_items: Vec<MirrorItem> = wants
            .iter()
            .map(|want| MirrorItem {
                key: want.key.clone(),
                name: want.name.clone(),
                icon: want.icon.clone(),
                entry: want.entry.clone(),
                windows: want.windows.clone(),
                window: want.window.clone(),
                uri: want.uri.clone(),
            })
            .collect();
        let show_apps = Self::show_apps_item(ui, &mut me);
        // Dash to Dock's icon size: its largest, or smaller until the
        // dock fits its edge; GNOME's 64 px in the overview's own dash.
        let separated = favorites > 0 && favorites < wants.len();
        let show_apps_shown = !dock.enabled || dock.show_show_apps_button;
        show_apps.set_visible(show_apps_shown);
        let icon = if dock.enabled {
            let monitor = gtk::gdk::Display::default()
                .and_then(|d| d.monitors().item(0))
                .and_downcast::<gtk::gdk::Monitor>()
                .map_or((1280, 800), |m| {
                    (m.geometry().width(), m.geometry().height())
                });
            let length = if dock.position.vertical() {
                monitor.1 - tuna_shell_control::PANEL_HEIGHT as i32
            } else {
                monitor.0
            };
            crate::dock::icon_size(
                dock,
                wants.len() + usize::from(show_apps_shown),
                if separated { 9 } else { 0 },
                crate::dock::max_length(dock, length),
            )
        } else {
            64
        };
        if let Some(image) = me.show_apps_image.as_ref() {
            image.set_pixel_size(icon);
        }
        let vertical = dock.enabled && dock.position.vertical();
        if vertical {
            me.dash_separator.set_size_request(icon, -1);
        } else {
            me.dash_separator
                .set_size_request(-1, if dock.enabled { icon } else { -1 });
        }
        // Running dots on the screen-edge side of a dock's icons.
        let (dot_h, dot_v) = match (dock.enabled, dock.position) {
            (true, crate::dock::Position::Left) => (gtk::Align::Start, gtk::Align::Center),
            (true, crate::dock::Position::Right) => (gtk::Align::End, gtk::Align::Center),
            (true, crate::dock::Position::Top) => (gtk::Align::Center, gtk::Align::Start),
            _ => (gtk::Align::Center, gtk::Align::End),
        };
        let items = me.dash_items.clone();
        let mut slots = items.borrow_mut();
        // An item leaving stays where it stands, after the item before it.
        let mut leaving: Vec<(Option<String>, DashSlot)> = Vec::new();
        let mut kept: std::collections::HashMap<String, DashSlot> = Default::default();
        let mut before: Option<String> = None;
        for slot in slots.drain(..) {
            let key = slot.item.key();
            if wants.iter().any(|want| want.key == key) {
                before = Some(key.clone());
                kept.insert(key, slot);
            } else {
                leaving.push((before.clone(), slot));
            }
        }
        let mut eases: Vec<(crate::dash_motion::DashItem, bool)> = Vec::new();
        for (_, slot) in &leaving {
            // animateOutAndDestroy; one already on its way out goes on
            // unless the dash fills unanimated.
            if slot.item.shown() || !animate {
                eases.push((slot.item.clone(), false));
            }
        }
        let take_leaving = |after: Option<&str>,
                            leaving: &mut Vec<(Option<String>, DashSlot)>,
                            slots: &mut Vec<DashSlot>,
                            order: &mut Vec<gtk::Widget>| {
            while let Some(index) = leaving
                .iter()
                .position(|(before, _)| before.as_deref() == after)
            {
                let (_, slot) = leaving.remove(index);
                order.push(slot.item.clone().upcast());
                slots.push(slot);
            }
        };
        let mut order: Vec<gtk::Widget> = Vec::new();
        let mut icons = Vec::new();
        take_leaving(None, &mut leaving, &mut slots, &mut order);
        for (index, want) in wants.into_iter().enumerate() {
            let mut slot = match kept.remove(&want.key) {
                Some(slot) => {
                    // Back while it was leaving, or still settling while
                    // the dash fills unanimated: ease it in.
                    if !slot.item.shown() || (!animate && slot.item.look() != (1.0, 1.0)) {
                        eases.push((slot.item.clone(), true));
                    }
                    slot
                }
                None => {
                    let slot = Self::dash_slot(&me, &want);
                    eases.push((slot.item.clone(), true));
                    slot
                }
            };
            // The app as it is now: a reinstalled desktop file renames it.
            slot.button
                .update_property(&[gtk::accessible::Property::Label(&want.name)]);
            slot.item.set_label_text(&want.name);
            set_app_icon(&slot.image, want.icon.as_deref());
            slot.image.set_pixel_size(icon);
            slot.decor
                .set_app(want.entry.as_ref().map(|e| e.app_id.as_str()), &want.name);
            if (slot.dot.halign(), slot.dot.valign()) != (dot_h, dot_v) {
                slot.dot.set_halign(dot_h);
                slot.dot.set_valign(dot_v);
                // GTK 4.14's overlay keeps an overlay child where it was
                // allocated until the overlay itself reallocates.
                if let Some(overlay) = slot.dot.parent() {
                    overlay.queue_allocate();
                }
            }
            let running = !want.windows.is_empty();
            crate::dock::mark_running(
                &slot.dot,
                &want.key,
                dock.enabled.then_some((dock.indicator, dock.position)),
                want.windows.len(),
            );
            slot.dot.set_visible(running);
            if running {
                slot.button.add_css_class("running");
            } else {
                slot.button.remove_css_class("running");
            }
            if let (Some(current), Some(entry)) = (slot.entry.as_ref(), want.entry) {
                *current.borrow_mut() = entry;
            }
            slot.windows = want.windows;
            icons.push((slot.windows.clone(), slot.image.clone()));
            order.push(slot.item.clone().upcast());
            slots.push(slot);
            take_leaving(Some(&want.key), &mut leaving, &mut slots, &mut order);
            if separated && index + 1 == favorites {
                order.push(me.dash_separator.clone().upcast());
            }
        }
        // Anything left had no item before it that stays.
        for (_, slot) in leaving.drain(..) {
            order.push(slot.item.clone().upcast());
            slots.push(slot);
        }
        if dock.enabled && dock.show_apps_at_top {
            order.insert(0, show_apps.upcast());
        } else {
            order.push(show_apps.upcast());
        }
        me.dash_dnd
            .apps_first
            .set(dock.enabled && dock.show_apps_at_top);
        let row = me.dash_row.clone();
        let mut previous: Option<gtk::Widget> = None;
        for widget in &order {
            if widget.parent().as_ref() == Some(row.upcast_ref()) {
                row.reorder_child_after(widget, previous.as_ref());
            } else {
                row.insert_child_after(widget, previous.as_ref());
            }
            previous = Some(widget.clone());
        }
        if !separated && me.dash_separator.parent().is_some() {
            row.remove(&me.dash_separator);
        }
        me.dash_icons = icons;
        drop(slots);
        me.fit_dash();
        me.sync_mirrors(ui, &mirror_items, icon, show_apps_shown);
        drop(me);
        // Ease once nothing is borrowed: an unanimated ease lands at once.
        let weak = Rc::downgrade(ui);
        for (item, shown) in eases {
            let weak = weak.clone();
            let items = items.clone();
            item.ease(shown, animate, move |item| {
                if !shown {
                    // animateOutAndDestroy's onComplete.
                    items.borrow_mut().retain(|slot| slot.item != *item);
                    item.unparent();
                }
                // The settled icons are the minimize targets.
                gtk::glib::idle_add_local_once(move || {
                    if let Some(ui) = weak.upgrade() {
                        // The tiles measured mid-ease when the dash was
                        // first fitted; refit so a settled tile is not
                        // clipped out of a too-narrow dash.
                        if let Ok(me) = ui.try_borrow() {
                            me.fit_dash();
                        }
                        Self::publish_dash_icons(&ui);
                    }
                });
            });
        }
        Self::publish_dash_icons(ui);
    }

    /// A new dash item for `want` (`_createAppItem`, dash.js:505-524):
    /// its tile, hover label and activation.
    fn dash_slot(me: &Self, want: &DashWant) -> DashSlot {
        let (button, image, dot, decor) = dash_tile(&want.name, want.icon.as_deref());
        let item = crate::dash_motion::DashItem::new(&want.key, &button, &want.name);
        item.follow_icon(&image);
        me.dash_labels.hook(&item, &button);
        // A place opens in its handler (the file manager); it has no app
        // menu and is never pinned.
        if let Some(uri) = want.uri.clone() {
            let actions = me.actions.clone();
            button.connect_clicked(move |_| {
                crate::dock::open_place(&uri);
                actions.close_overview();
            });
            return DashSlot {
                item,
                button,
                image,
                dot,
                decor,
                entry: None,
                windows: Vec::new(),
            };
        }
        let entry = want.entry.clone().map(|entry| Rc::new(RefCell::new(entry)));
        match (&entry, &want.window) {
            // DashIcon inherits AppIcon.activate (dash.js:22).
            (Some(entry), _) => {
                let entry = entry.clone();
                connect_live_app_activation(
                    &button,
                    me.actions.clone(),
                    move || entry.borrow().clone(),
                    || {},
                );
            }
            // A window-backed app is always running: activate raises its
            // most recent window.
            (None, Some(window)) => {
                let (actions, window) = (me.actions.clone(), window.clone());
                button.connect_clicked(move |_| {
                    let windows = item_windows(actions.as_ref(), None, Some(&window));
                    if let Some(id) = windows.first() {
                        actions.activate_window(*id);
                    }
                    actions.close_overview();
                });
            }
            (None, None) => {}
        }
        // DashIcon is an AppIcon, so it has the app menu (dash.js:22,
        // `popupMenuSide: BOTTOM`: the menu opens above the dash), and a
        // desktop app can be dragged to reorder or unpin it. A
        // window-backed app is neither pinned nor dragged.
        let window = want.window.clone();
        let (subject, subject_window) = (entry.clone(), window.clone());
        me.menus
            .attach(&button, gtk::PositionType::Top, move || Subject {
                entry: subject.as_ref().map(|entry| entry.borrow().clone()),
                window: subject_window.clone(),
            });
        if let Some(entry) = &entry {
            dash_drag_source(&button, &image, entry.borrow().app_id.clone(), &me.dash_dnd);
        }
        dock_actions(
            &button,
            &me.dock,
            &me.actions,
            &me.dock_previews,
            entry.clone(),
            window,
        );
        DashSlot {
            item,
            button,
            image,
            dot,
            decor,
            entry,
            windows: want.windows.clone(),
        }
    }

    /// GNOME's ShowAppsIcon: the dash's last item, built once and shown
    /// without animating (dash.js:354-356), with its own label.
    fn show_apps_item(ui: &Rc<RefCell<Self>>, me: &mut Self) -> crate::dash_motion::DashItem {
        if let Some(item) = me
            .show_apps
            .as_ref()
            .and_then(|(toggle, _)| toggle.parent())
            .and_downcast::<crate::dash_motion::DashItem>()
        {
            return item;
        }
        let show_apps = gtk::ToggleButton::builder()
            .child(&{
                let icon = gtk::Box::new(gtk::Orientation::Vertical, 0);
                icon.add_css_class("overview-icon");
                // GNOME draws the 16px grid glyph at the full 64px.
                let image = gtk::Image::from_icon_name("view-app-grid-symbolic");
                image.set_pixel_size(64);
                icon.append(&image);
                me.show_apps_image = Some(image);
                icon
            })
            .build();
        show_apps.add_css_class("dash-tile");
        show_apps.update_property(&[gtk::accessible::Property::Label("Show Apps")]);
        let toggled = {
            let ui = ui.clone();
            show_apps.connect_toggled(move |t| {
                let active = t.is_active();
                // On the dock outside the overview: Dash to Dock opens
                // the overview on the app grid.
                if active && !ui.borrow().open {
                    let me = ui.borrow();
                    if let Some((toggle, toggled)) = me.show_apps.as_ref() {
                        toggle.block_signal(toggled);
                        toggle.set_active(false);
                        toggle.unblock_signal(toggled);
                    }
                    me.want_apps.set(true);
                    me.actions.open_overview();
                    return;
                }
                // The grid's tiles are built when it shows, here, and
                // dropped when the overview closes: fresh from the app
                // list and from GSettings, which tools outside this
                // process edit too. Before the fade, which eases the
                // grid's content.
                if active {
                    Self::clear_search(&ui);
                    Self::rebuild_grid(&ui);
                }
                {
                    let me = ui.borrow();
                    match me.swipe_settle.take() {
                        Some(settle_ms) => me.settle_grid(active, settle_ms),
                        None => me.fade_grid(active),
                    }
                    me.actions.set_app_grid(active);
                }
                if !active {
                    Self::clear_search(&ui);
                }
            })
        };
        let item = crate::dash_motion::DashItem::new("show-apps", &show_apps, "Show Apps");
        me.dash_labels.hook(&item, &show_apps);
        item.ease(true, false, |_| {});
        me.dash_dnd.accept_unpin_on(&show_apps);
        *me.dash_dnd.show_apps.borrow_mut() = Some((item.clone(), show_apps.clone()));
        me.show_apps = Some((show_apps, toggled));
        item
    }

    /// Lay the dash out for Dash to Dock's settings: as a dock on its
    /// edge, running across or down the screen and kept on screen
    /// outside the overview, or as the overview's own dash.
    fn relayout_dock(ui: &Rc<RefCell<Self>>) {
        let (active, open) = {
            let me = ui.borrow();
            let prefs = me.dock.prefs();
            let active = prefs.enabled;
            let vertical = active && prefs.position.vertical();
            if active {
                me.dock.place();
            } else {
                me.dock.unplace();
            }
            let (along, across) = if vertical {
                (gtk::Orientation::Vertical, gtk::Orientation::Horizontal)
            } else {
                (gtk::Orientation::Horizontal, gtk::Orientation::Vertical)
            };
            // The items' box and the background around it, together.
            let dash: Vec<gtk::Widget> = [Some(me.dash_row.clone().upcast()), me.dash_row.parent()]
                .into_iter()
                .flatten()
                .collect();
            for part in dash.iter().filter_map(|w| w.downcast_ref::<gtk::Box>()) {
                part.set_orientation(along);
            }
            me.dash_separator.set_orientation(across);
            me.dash_dnd.vertical.set(vertical);
            if vertical {
                me.dash_scroll
                    .set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
            } else {
                me.dash_scroll
                    .set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Never);
            }
            // An extended dock fills its edge, its icons from the start.
            let extended = active && prefs.extend_height;
            for part in &dash {
                part.set_halign(if extended && !vertical {
                    gtk::Align::Fill
                } else {
                    gtk::Align::Center
                });
                part.set_valign(if extended && vertical {
                    gtk::Align::Fill
                } else {
                    gtk::Align::Center
                });
                part.set_hexpand(extended && !vertical);
                part.set_vexpand(extended && vertical);
            }
            (active, me.open)
        };
        if open || active {
            Self::rebuild_dash(ui, false);
        }
        let me = ui.borrow();
        // Out of the overview a dock shows or hides itself.
        if !open && !active {
            me.dash.set_visible(false);
        }
        me.dock.update();
    }

    /// The compositor's `DockOverlap` for `output`.
    pub fn set_dock_overlap(&self, output: String, overlap: crate::dock::Overlap) {
        for mirror in self.mirrors.borrow().iter() {
            mirror.dock.set_overlap(output.clone(), overlap);
        }
        self.dock.set_overlap(output, overlap);
    }

    /// The compositor's `DockPressure` for `output`.
    pub fn dock_pressure(&self, output: &str) {
        self.dock.pressure(output);
        for mirror in self.mirrors.borrow().iter() {
            mirror.dock.pressure(output);
        }
    }

    /// The docks' window-preview menu.
    pub fn dock_previews(&self) -> Rc<crate::dock_previews::DockPreviews> {
        self.dock_previews.clone()
    }

    /// Run `f` whenever the dock's preferences change.
    pub fn watch_dock_prefs(&self, f: Rc<dyn Fn()>) {
        self.dock.watch_prefs(f);
    }

    /// The pressure threshold the docks ask of the compositor.
    pub fn dock_pressure_threshold(&self) -> u32 {
        crate::dock::pressure_threshold(self.dock.prefs())
    }

    /// Place the dash on its output and a dock on each other output
    /// `multi-monitor` asks for (Dash to Dock's `docking.js`
    /// `DockManager._createDocks`), each showing `items`.
    fn sync_mirrors(
        &self,
        ui: &Rc<RefCell<Self>>,
        items: &[MirrorItem],
        icon: i32,
        show_apps: bool,
    ) {
        let prefs = self.dock.prefs();
        let outputs = self.actions.outputs();
        let targets = if prefs.enabled {
            crate::dock::dock_outputs(
                prefs.multi_monitor,
                &self.dock.preferred_connector(),
                &outputs,
            )
        } else {
            Vec::new()
        };
        let display = gtk::prelude::WidgetExt::display(&self.dash);
        let monitor = |connector: &str| {
            let monitors = display.monitors();
            (0..monitors.n_items())
                .filter_map(|i| monitors.item(i).and_downcast::<gtk::gdk::Monitor>())
                .find(|m| m.connector().as_deref() == Some(connector))
        };
        // The compositor can report a plugged output before GTK has its
        // monitor. Until every target has one, keep the outputs unrecorded
        // so the next refresh places the docks again. That refresh is not
        // guaranteed to come: GTK can resolve the monitor in place a
        // roundtrip later without an `items_changed` on the monitor list,
        // and an idle session rebuilds nothing, so the deferral also arms
        // the poll in `arm_mirror_retry`.
        let missing: Vec<&String> = targets.iter().filter(|c| monitor(c).is_none()).collect();
        let resolved = missing.is_empty();
        if resolved {
            if let Some((id, _)) = self.mirror_retry.borrow_mut().take() {
                id.remove();
            }
        } else {
            self.arm_mirror_retry(ui, &outputs);
        }
        if !resolved {
            let monitors = display.monitors();
            let known: Vec<String> = (0..monitors.n_items())
                .filter_map(|i| monitors.item(i).and_downcast::<gtk::gdk::Monitor>())
                .map(|m| {
                    let g = m.geometry();
                    format!(
                        "{:?} at {},{} {}x{}",
                        m.connector(),
                        g.x(),
                        g.y(),
                        g.width(),
                        g.height()
                    )
                })
                .collect();
            eprintln!("tuna-shell-gtk: dock waits for GTK monitors {missing:?}; GTK has {known:?}");
        }
        *self.dock_outputs.borrow_mut() = if resolved {
            outputs.clone()
        } else {
            Vec::new()
        };
        // The dash goes where the first target is; unbound (the
        // compositor's primary) when that output is not known yet.
        let first = targets.first().and_then(|c| monitor(c));
        self.dock.set_monitor(first.as_ref());
        let mut mirrors = self.mirrors.borrow_mut();
        mirrors.retain(|mirror| {
            let keep = targets.iter().skip(1).any(|c| *c == mirror.connector);
            if !keep {
                mirror.dock.retire();
                mirror.window.destroy();
            }
            keep
        });
        for connector in targets.iter().skip(1) {
            let Some(monitor) = monitor(connector) else {
                continue;
            };
            if !mirrors.iter().any(|m| m.connector == *connector) {
                eprintln!("tuna-shell-gtk: dock mirror on {connector}");
                mirrors.push(self.new_mirror(connector, &monitor));
            }
        }
        for mirror in mirrors.iter() {
            mirror.dock.place();
            let vertical = prefs.position.vertical();
            if let Some(background) = mirror.row.parent().and_downcast::<gtk::Box>() {
                background.set_orientation(if vertical {
                    gtk::Orientation::Vertical
                } else {
                    gtk::Orientation::Horizontal
                });
            }
            mirror.row.set_orientation(if vertical {
                gtk::Orientation::Vertical
            } else {
                gtk::Orientation::Horizontal
            });
            while let Some(child) = mirror.row.first_child() {
                mirror.row.remove(&child);
            }
            let (dot_h, dot_v) = match prefs.position {
                crate::dock::Position::Left => (gtk::Align::Start, gtk::Align::Center),
                crate::dock::Position::Right => (gtk::Align::End, gtk::Align::Center),
                crate::dock::Position::Top => (gtk::Align::Center, gtk::Align::Start),
                crate::dock::Position::Bottom => (gtk::Align::Center, gtk::Align::End),
            };
            let mut tiles: Vec<gtk::Widget> = Vec::new();
            for item in items {
                let (button, image, dot, decor) = dash_tile(&item.name, item.icon.as_deref());
                image.set_pixel_size(icon);
                decor.set_app(item.entry.as_ref().map(|e| e.app_id.as_str()), &item.name);
                dot.set_halign(dot_h);
                dot.set_valign(dot_v);
                crate::dock::mark_running(
                    &dot,
                    &format!("{}@{}", item.key, mirror.connector),
                    Some((prefs.indicator, prefs.position)),
                    item.windows.len(),
                );
                dot.set_visible(!item.windows.is_empty());
                let actions = self.actions.clone();
                if let Some(uri) = item.uri.clone() {
                    button.connect_clicked(move |_| {
                        crate::dock::open_place(&uri);
                        actions.close_overview();
                    });
                } else {
                    let entry = item.entry.clone().map(|e| Rc::new(RefCell::new(e)));
                    let window = item.window.clone();
                    dock_actions(
                        &button,
                        &mirror.dock,
                        &self.actions,
                        &self.dock_previews,
                        entry.clone(),
                        window.clone(),
                    );
                    // GNOME's activation for whatever the actions leave.
                    let actions = self.actions.clone();
                    button.connect_clicked(move |_| {
                        let windows =
                            item_windows(actions.as_ref(), entry.as_ref(), window.as_ref());
                        if let Some(id) = windows.first() {
                            actions.activate_window(*id);
                            actions.close_overview();
                        } else if let Some(entry) = entry.as_ref().map(|e| e.borrow().clone()) {
                            actions.launch_started(&entry.app_id);
                            if let Err(e) = tuna_shell_host::apps::launch(&entry) {
                                eprintln!("tuna-shell-gtk: launch {}: {e}", entry.app_id);
                            }
                            actions.close_overview();
                        }
                    });
                }
                tiles.push(button.upcast());
            }
            if show_apps {
                let button = gtk::Button::new();
                button.add_css_class("dash-tile");
                let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
                frame.add_css_class("overview-icon");
                let image = gtk::Image::from_icon_name("view-app-grid-symbolic");
                image.set_pixel_size(icon);
                frame.append(&image);
                button.set_child(Some(&frame));
                button.update_property(&[gtk::accessible::Property::Label("Show Apps")]);
                let actions = self.actions.clone();
                button.connect_clicked(move |_| actions.open_overview());
                if prefs.show_apps_at_top {
                    tiles.insert(0, button.upcast());
                } else {
                    tiles.push(button.upcast());
                }
            }
            for tile in tiles {
                mirror.row.append(&tile);
            }
            mirror.window.set_default_size(1, 1);
            mirror.dock.update();
        }
        if !mirrors.is_empty() || prefs.multi_monitor {
            crate::dock::trace(format_args!(
                "outputs {:?} docks {:?}",
                outputs.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(),
                targets
            ));
        }
    }

    /// Re-run the placement `sync_mirrors` deferred until GTK resolves
    /// every target's monitor. One timer at a time, armed for one outputs
    /// set: a later deferral for the same set leaves it, for another set
    /// replaces it. The timer ends the poll when the outputs have moved
    /// on (another refresh owns the new set) and otherwise rebuilds,
    /// which re-arms it while a target is still missing.
    fn arm_mirror_retry(&self, ui: &Rc<RefCell<Self>>, outputs: &[(String, bool)]) {
        {
            let mut retry = self.mirror_retry.borrow_mut();
            match retry.as_ref() {
                Some((_, armed)) if armed.as_slice() == outputs => return,
                _ => {}
            }
            if let Some((id, _)) = retry.take() {
                id.remove();
            }
        }
        let armed: Vec<(String, bool)> = outputs.to_vec();
        let weak = Rc::downgrade(ui);
        let id =
            gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(150), move || {
                let Some(ui) = weak.upgrade() else { return };
                ui.borrow().mirror_retry.borrow_mut().take();
                if !ui.borrow().dock.active() {
                    return;
                }
                if ui.borrow().actions.outputs() != armed {
                    return;
                }
                Self::rebuild_dash(&ui, false);
            });
        *self.mirror_retry.borrow_mut() = Some((id, outputs.to_vec()));
    }

    /// A dock on `monitor`, the dash's look without its overview duties.
    fn new_mirror(&self, connector: &str, monitor: &gtk::gdk::Monitor) -> Mirror {
        let window = layer_window(
            &self.app,
            tuna_shell_control::DASH_NAMESPACE,
            "tuna-overview-dash",
        );
        window.set_keyboard_mode(KeyboardMode::None);
        window.set_title(Some("Dock"));
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let background = dash_background(&row);
        background.set_valign(gtk::Align::Center);
        window.set_child(Some(&background));
        let dock = crate::dock::Dock::new(&window);
        dock.set_monitor(Some(monitor));
        Mirror {
            connector: connector.to_owned(),
            window,
            row,
            dock,
        }
    }

    /// Size the dash's surface to its tiles, up to the monitor's width.
    /// Both bounds: a layer surface is sized to its minimum, and a
    /// scroller's own minimum is nothing.
    fn fit_dash(&self) {
        let monitor = gtk::gdk::Display::default()
            .and_then(|d| d.monitors().item(0))
            .and_downcast::<gtk::gdk::Monitor>()
            .map_or((1280, 800), |m| {
                (m.geometry().width(), m.geometry().height())
            });
        let prefs = self.dock.prefs();
        let vertical = prefs.enabled && prefs.position.vertical();
        let extended = prefs.enabled && prefs.extend_height;
        let scroll = &self.dash_scroll;
        // Keep min <= max on the way.
        let set_width = |width: i32| {
            if scroll.max_content_width() != width || scroll.min_content_width() != width {
                scroll.set_min_content_width(-1);
                scroll.set_max_content_width(width);
                scroll.set_min_content_width(width);
            }
        };
        let set_height = |height: i32| {
            if scroll.max_content_height() != height || scroll.min_content_height() != height {
                scroll.set_min_content_height(-1);
                scroll.set_max_content_height(height);
                scroll.set_min_content_height(height);
            }
        };
        // A dock's natural sizes both ways: its surface follows the tiles
        // as they shrink as well as grow.
        scroll.set_propagate_natural_width(true);
        scroll.set_propagate_natural_height(prefs.enabled);
        // Across the dock, the scroller is exactly as thick as the tiles,
        // so a smaller icon size shrinks the surface (a layer surface
        // keeps its size until its minimum changes).
        let thickness = |orientation| {
            let (_, natural, _, _) = self.dash_background().measure(orientation, -1);
            natural
        };
        if prefs.enabled {
            // GTK keeps a window at the largest size it was configured
            // to; a dock shrinks to its minimum instead.
            self.dash.set_default_size(1, 1);
        }
        if !prefs.enabled {
            set_height(-1);
        } else if vertical {
            set_width(thickness(gtk::Orientation::Horizontal));
        } else {
            set_height(thickness(gtk::Orientation::Vertical));
        }
        if extended {
            // The surface spans its edge; the scroller fills it.
            if vertical {
                set_height(-1);
            } else {
                set_width(-1);
            }
            return;
        }
        if vertical {
            let length = monitor.1 - tuna_shell_control::PANEL_HEIGHT as i32;
            let (_, natural, _, _) = self
                .dash_background()
                .measure(gtk::Orientation::Vertical, -1);
            set_height(dash_fit_width(
                natural,
                crate::dock::max_length(prefs, length),
            ));
        } else {
            let limit = if prefs.enabled {
                crate::dock::max_length(prefs, monitor.0)
            } else {
                monitor.0
            };
            let (_, natural, _, _) = self
                .dash_background()
                .measure(gtk::Orientation::Horizontal, -1);
            set_width(dash_fit_width(natural, limit));
        }
    }

    /// Rebuild the grid's tiles if it has any: after a change to the
    /// folders or the saved order while it shows.
    fn refresh_grid(ui: &Rc<RefCell<Self>>) {
        let built = ui.borrow().grid.child().is_some();
        if built {
            Self::rebuild_grid(ui);
        }
    }

    fn rebuild_grid(ui: &Rc<RefCell<Self>>) {
        let me = ui.borrow();
        // The icons the menu hangs from are rebuilt.
        me.menus.close();
        // GNOME's paged icon grid: its mode (columns x rows) from the
        // area's shape, 113px tiles 12px apart, 24px below the top.
        let (mon_w, mon_h) = primary_monitor_size();
        // The monitor may have changed since the grid was placed.
        me.grid.set_margin(Edge::Top, app_grid_margin(mon_h));
        // The grid sits between the search entry and the dash.
        let (columns, rows) = crate::logic::grid_mode(mon_w, mon_h - 250);
        let per_page = columns * rows;
        let new_page = move || {
            let flow = gtk::FlowBox::new();
            flow.set_selection_mode(gtk::SelectionMode::None);
            flow.set_homogeneous(true);
            flow.set_max_children_per_line(columns as u32);
            flow.set_min_children_per_line(columns as u32);
            flow.set_column_spacing(12);
            flow.set_row_spacing(12);
            flow.set_halign(gtk::Align::Center);
            flow.set_valign(gtk::Align::Start);
            flow.set_margin_top(24);
            flow.set_hexpand(true);
            flow.set_vexpand(true);
            // All columns even when fewer apps fill them: GNOME's grid
            // starts at the same column however many apps there are.
            flow.set_size_request(columns as i32 * 113 + (columns as i32 - 1) * 12, -1);
            flow.add_css_class("icon-grid");
            flow
        };
        // GNOME's app-folders: folders and loose apps share one
        // alphabetical grid; a folder opens its apps in a popover.
        let apps = me.apps.get();
        crate::folders::ensure_defaults(apps.apps());
        me.folder_watch.take_dirty();
        let folders = me.folder_watch.load();
        let (filled, loose) = crate::folders::arrange(&folders, apps.apps(), &me.favorites.ids());
        enum Item<'a> {
            Folder(crate::folders::Folder, Vec<&'a AppEntry>),
            App(&'a AppEntry),
        }
        // Keyed as app-picker-layout keys them: desktop ids, folder ids.
        let unordered: Vec<(String, String, Item)> = filled
            .into_iter()
            .map(|(f, members)| (f.id.clone(), f.name.clone(), Item::Folder(f, members)))
            .chain(loose.into_iter().map(|a| {
                (
                    format!("{}.desktop", a.app_id),
                    a.name.clone(),
                    Item::App(a),
                )
            }))
            .collect();
        // GNOME's order: the saved layout, then the rest by name.
        let keys: Vec<(&str, &str)> = unordered
            .iter()
            .map(|(id, name, _)| (id.as_str(), name.as_str()))
            .collect();
        let layout =
            crate::logic::grid_layout_pages(&keys, &crate::folders::picker_layout(), per_page);
        let pages: Vec<gtk::FlowBox> = layout.iter().map(|_| new_page()).collect();
        let reflow = Rc::new(GridReflow {
            order: RefCell::new(layout.clone()),
            original: RefCell::new(None),
            widgets: RefCell::new(std::collections::HashMap::new()),
            pages: RefCell::new(pages.iter().map(|page| page.downgrade()).collect()),
            carousel: RefCell::new(None),
            new_page: Rc::new(new_page),
            columns,
            per_page,
            slots: RefCell::new(std::collections::HashMap::new()),
        });
        let add = |id: &str, widget: &gtk::Widget| {
            widget.set_widget_name(id);
            reflow
                .widgets
                .borrow_mut()
                .insert(id.to_owned(), widget.downgrade());
            let index = layout
                .iter()
                .position(|page| page.iter().any(|key| key == id))
                .unwrap_or(0);
            pages[index].insert(widget, -1);
        };
        let ranks = crate::logic::grid_order(&keys, &crate::folders::picker_layout());
        let mut slots: Vec<Option<(String, String, Item)>> =
            unordered.into_iter().map(Some).collect();
        let items: Vec<(String, Item)> = ranks
            .into_iter()
            .filter_map(|i| slots[i].take())
            .map(|(id, _, item)| (id, item))
            .collect();
        let weak_ui = Rc::downgrade(ui);
        // GNOME's drop between tiles moves the dragged item there and
        // saves the grid (app-picker-layout).
        let reorder = {
            let (reflow, weak_ui) = (reflow.clone(), weak_ui.clone());
            Rc::new(
                move |text: &str, target: &str, edge: crate::logic::DropEdge| {
                    let source = match text.split_once(':') {
                        Some(("app", id)) => format!("{id}.desktop"),
                        Some(("folder", id)) => id.to_owned(),
                        _ => return None,
                    };
                    reflow.move_item(&source, target, edge);
                    reflow.commit();
                    Some(weak_ui.clone())
                },
            )
        };
        let live_apps = me.apps.clone();
        let (dnd, menus) = (me.dash_dnd.clone(), me.menus.clone());
        let launch_button = |entry: &AppEntry, size: i32, actions: Rc<dyn OverviewActions>| {
            let key = format!("{}.desktop", entry.app_id);
            let button = app_button(entry, size, true);
            button.add_css_class("grid-tile");
            fit_tile_label(&button);
            grid_hover(&button, key.clone(), reflow.clone());
            // GNOME's grid edits: drag an app onto another to make a
            // folder of the two.
            let drag = drag_source(&button, format!("app:{}", entry.app_id));
            {
                let reflow = reflow.clone();
                drag.connect_drag_end(move |_, _, _| reflow.cancel());
            }
            // The dash takes the dragged app to pin it.
            {
                let (dnd, id) = (dnd.clone(), key.clone());
                drag.connect_drag_begin(move |_, _| dnd.begin(id.clone()));
            }
            {
                let dnd = dnd.clone();
                drag.connect_drag_end(move |_, _, _| dnd.end());
            }
            // AppIcon's menu: the grid's opens to the icon's right
            // (`popupMenuSide` LEFT is where its arrow points).
            {
                let entry = entry.clone();
                menus.attach(&button, gtk::PositionType::Right, move || Subject {
                    entry: Some(entry.clone()),
                    window: None,
                });
            }
            {
                let (target, weak_ui, live_apps, reorder) = (
                    entry.clone(),
                    weak_ui.clone(),
                    live_apps.clone(),
                    reorder.clone(),
                );
                let reflow = reflow.clone();
                on_drop(&button, move |text, edge| {
                    if edge != crate::logic::DropEdge::OnIcon {
                        return reorder(text, &key, edge);
                    }
                    let dragged = text.strip_prefix("app:")?.to_owned();
                    if dragged == target.app_id {
                        // Live reflow may put the dragged tile underneath
                        // the pointer. Its own center accepts that move.
                        return reorder(text, &key, crate::logic::DropEdge::Start);
                    }
                    let apps = live_apps.get();
                    let other = apps.apps().iter().find(|a| a.app_id == dragged)?;
                    let folder = crate::folders::create(&[&target, other])?;
                    reflow.commit();
                    // The folder takes the target's place in a saved grid.
                    let pages = crate::logic::grid_pages_replace(
                        &crate::folders::picker_layout(),
                        &key,
                        &folder,
                        &format!("{dragged}.desktop"),
                    );
                    if let Some(pages) = pages {
                        crate::folders::save_picker_layout(&pages);
                    }
                    Some(weak_ui.clone())
                });
            }
            connect_app_activation(&button, actions, entry.clone(), || {});
            button
        };
        for (key, item) in items {
            match item {
                Item::App(entry) => {
                    add(
                        &key,
                        launch_button(entry, 64, me.actions.clone()).upcast_ref(),
                    );
                }
                Item::Folder(folder, members) => {
                    // GNOME's createFolderIcon: a 64px square of four
                    // 32px cells, the first apps' icons at 40% (25px).
                    let collage = gtk::Grid::builder()
                        .row_homogeneous(true)
                        .column_homogeneous(true)
                        .halign(gtk::Align::Center)
                        .build();
                    collage.add_css_class("folder-collage");
                    for i in 0..4 {
                        let cell = gtk::Box::new(gtk::Orientation::Vertical, 0);
                        cell.set_size_request(32, 32);
                        if let Some(entry) = members.get(i) {
                            let icon = app_icon(entry, 25);
                            icon.set_halign(gtk::Align::Center);
                            icon.set_valign(gtk::Align::Center);
                            icon.set_vexpand(true);
                            cell.append(&icon);
                        }
                        collage.attach(&cell, (i % 2) as i32, (i / 2) as i32, 1, 1);
                    }
                    let column = gtk::Box::new(gtk::Orientation::Vertical, 6);
                    column.append(&collage);
                    column.append(&gtk::Label::new(Some(&folder.name)));
                    let button = gtk::Button::builder()
                        .child(&crate::grid_animation::Zoom::new(&column))
                        .valign(gtk::Align::Start)
                        .build();
                    button.add_css_class("flat");
                    button.add_css_class("overview-app");
                    button.add_css_class("app-folder");
                    button.set_tooltip_text(Some(&folder.name));
                    button.add_css_class("grid-tile");
                    fit_tile_label(&button);
                    button.update_property(&[gtk::accessible::Property::Label(&folder.name)]);
                    grid_hover(&button, folder.id.clone(), reflow.clone());
                    // An app dropped on a folder joins it; between tiles,
                    // folders move like apps.
                    let drag = drag_source(&button, format!("folder:{}", folder.id));
                    {
                        let reflow = reflow.clone();
                        drag.connect_drag_end(move |_, _, _| reflow.cancel());
                    }
                    {
                        let (fid, weak_ui, reorder) =
                            (folder.id.clone(), weak_ui.clone(), reorder.clone());
                        let reflow = reflow.clone();
                        on_drop(&button, move |text, edge| {
                            if text.strip_prefix("folder:") == Some(fid.as_str()) {
                                return reorder(text, &fid, crate::logic::DropEdge::Start);
                            }
                            if edge != crate::logic::DropEdge::OnIcon {
                                return reorder(text, &fid, edge);
                            }
                            let dragged = text.strip_prefix("app:")?;
                            reflow.commit();
                            crate::folders::add_app(&fid, dragged);
                            Some(weak_ui.clone())
                        });
                    }
                    // GNOME's folder dialog with the apps as large tiles.
                    {
                        let dialog = me.folder_dialog.clone();
                        let actions = me.actions.clone();
                        let members: Vec<AppEntry> = members.iter().map(|e| (*e).clone()).collect();
                        let (id, name) = (folder.id.clone(), folder.name.clone());
                        let dragging = me.grid_dragging.clone();
                        button.connect_clicked(move |button| {
                            let tiles = members
                                .iter()
                                .map(|entry| {
                                    let tile = app_button(entry, 96, true);
                                    tile.add_css_class("folder-tile");
                                    // Dragged out onto the shade, it leaves.
                                    let source = drag_source(
                                        &tile,
                                        format!("folder-app:{id}:{}", entry.app_id),
                                    );
                                    guard_drag_source(&source, &dragging);
                                    let dialog = dialog.clone();
                                    // The zoom clones the tile before the
                                    // dialog closes under it.
                                    connect_app_activation(
                                        &tile,
                                        actions.clone(),
                                        entry.clone(),
                                        move || dialog.close_now(),
                                    );
                                    tile.upcast::<gtk::Widget>()
                                })
                                .collect();
                            dialog.open(&id, &name, tiles, button.upcast_ref());
                        });
                    }
                    add(&key, button.upcast_ref());
                }
            }
        }
        let content = crate::grid_animation::Zoom::new(&paged_grid(
            pages,
            reflow,
            me.grid_dragging.clone(),
            me.grid_external_dragging.clone(),
        ));
        content.set_margin_bottom(crate::grid_slide::GRID_BOTTOM);
        // A rebuild during the grid's fade keeps the fade's opacity and
        // a swipe's slide.
        if let Some(old) = me.grid.child() {
            if let Some(old) = old.downcast_ref::<crate::grid_animation::Zoom>() {
                content.set_shift(old.shift());
            }
            content.set_opacity(old.opacity());
            content.set_can_target(old.can_target());
        }
        me.grid.set_child(Some(&content));
        crate::grid_animation::trace(
            "grid-build",
            format_args!("tiles={}", layout.iter().map(Vec::len).sum::<usize>()),
        );
        // A rebuild under keyboard navigation (the app list changed)
        // keeps the keyboard in the grid, on its first tile.
        if me.keynav.get() == Keynav::Grid {
            if let Some(pager) = me.grid_pager() {
                me.focus_grid_tile(pager.page(), 0);
            }
        }
    }

    /// Who to tell when the folder dialog shades the overview.
    pub fn set_folder_shade(ui: &Rc<RefCell<Self>>, f: crate::folder_dialog::OnShade) {
        ui.borrow().folder_dialog.set_on_shade(f);
    }

    /// GNOME's `Main.overview.showApps()`: the overview on its app grid.
    pub fn show_apps(ui: &Rc<RefCell<Self>>) {
        let me = ui.borrow();
        if me.open {
            let toggle = me.show_apps.as_ref().map(|(toggle, _)| toggle.clone());
            drop(me);
            Self::clear_search(ui);
            if let Some(toggle) = toggle {
                toggle.set_active(true);
            }
        } else {
            me.want_apps.set(true);
            me.actions.open_overview();
        }
    }

    /// Whether the open overview shows the app grid.
    pub fn shows_apps(ui: &Rc<RefCell<Self>>) -> bool {
        let me = ui.borrow();
        me.open && me.apps_shown.get()
    }

    /// GNOME's toggle-application-view: the app grid, or out of the
    /// overview when the grid already shows.
    pub fn toggle_apps(ui: &Rc<RefCell<Self>>) {
        let showing = {
            let me = ui.borrow();
            me.open && me.apps_shown.get() && !me.search_active.get()
        };
        if showing {
            ui.borrow().actions.close_overview();
        } else {
            Self::show_apps(ui);
        }
    }

    /// GNOME's `Main.overview.focusSearch()`: the overview with the
    /// search entry focused.
    pub fn focus_search(ui: &Rc<RefCell<Self>>) {
        let me = ui.borrow();
        if me.open {
            if let Some((toggle, _)) = me.show_apps.as_ref() {
                toggle.set_active(false);
            }
            me.entry.grab_focus();
        } else {
            me.actions.open_overview();
        }
    }

    /// Whether the overview is open: its Ctrl+Alt+Tab groups are mapped.
    pub fn is_open(ui: &Rc<RefCell<Self>>) -> bool {
        ui.borrow().open
    }

    /// The search entry's left edge on a monitor `monitor_width` wide
    /// (the search surface is centred), which orders the Search group
    /// among the others in the Ctrl+Alt+Tab popup.
    pub fn search_entry_x(ui: &Rc<RefCell<Self>>, monitor_width: i32) -> f64 {
        let me = ui.borrow();
        let width = me.entry.width().max(me.entry.width_request());
        f64::from((monitor_width - width).max(0)) / 2.0
    }

    /// GNOME's Ctrl+Alt+Tab focus callbacks for the overview's groups:
    /// the Dash and Search take the focus as St's `navigate_focus` gives
    /// it (the first item, the entry); Apps checks Show Apps and Windows
    /// unchecks it, then the first icon or window preview takes the focus
    /// (overviewControls.js).
    pub fn focus_group(ui: &Rc<RefCell<Self>>, group: crate::ctrl_alt_tab::Group) {
        use crate::ctrl_alt_tab::Group;
        if !ui.borrow().open {
            return;
        }
        match group {
            Group::Dash => {
                Self::enter_dash(ui);
            }
            Group::Search => {
                let me = ui.borrow();
                me.reset_keynav();
                me.entry.grab_focus();
            }
            Group::Apps | Group::OverviewWindows => {
                let apps = group == Group::Apps;
                let toggle = ui.borrow().show_apps.as_ref().map(|(t, _)| t.clone());
                if apps {
                    Self::clear_search(ui);
                }
                if let Some(toggle) = toggle {
                    if toggle.is_active() != apps {
                        toggle.set_active(apps);
                    }
                }
                if !apps {
                    Self::clear_search(ui);
                }
                ui.borrow().reset_keynav();
                ui.borrow().entry.grab_focus();
                // Once the grid is rebuilt, or the window picker's
                // previews are placed again after the grid: try for a
                // five seconds (a loaded session rebuilds the grid or places
                // the previews slowly), the entry keeping the focus meanwhile.
                let weak = Rc::downgrade(ui);
                let tries = Cell::new(0u32);
                glib::timeout_add_local(std::time::Duration::from_millis(50), move || {
                    let Some(ui) = weak.upgrade() else {
                        return glib::ControlFlow::Break;
                    };
                    let still_wanted = {
                        let me = ui.borrow();
                        me.open && me.apps_shown.get() == apps && me.keynav.get() == Keynav::Search
                    };
                    tries.set(tries.get() + 1);
                    if !still_wanted || Self::enter_keynav(&ui, false) || tries.get() >= 100 {
                        return glib::ControlFlow::Break;
                    }
                    glib::ControlFlow::Continue
                });
            }
            Group::Windows | Group::TopBar => {}
        }
    }

    /// GNOME's overview swipe across the app grid at controls `state` (0
    /// desktop, 1 window picker, 2 app grid; overviewControls.js:757-797):
    /// while the fingers hold it above the window picker the grid shows
    /// that far along (`_updateAppDisplayVisibility`, :576-586; sliding
    /// with the fingers under every motion policy, at full opacity under
    /// full motion and fading in without it). The release (`settle_ms`) sets Show Apps
    /// for the app grid (`gestureEnd`, :781-786) and eases the grid there
    /// out-cubic over the compositor's settle time.
    pub fn follow_swipe(ui: &Rc<RefCell<Self>>, state: f64, settle_ms: Option<f64>) {
        let mut me = ui.borrow();
        if !me.open {
            drop(me);
            Self::follow_swipe_chrome(ui, state, settle_ms);
            return;
        }
        let Some(settle_ms) = settle_ms else {
            if me.search_active.get() {
                return;
            }
            let shown = (state - 1.0).clamp(0.0, 1.0);
            // The fingers bring the grid in before Show Apps is set.
            if shown > 0.0 && me.grid.child().is_none() {
                drop(me);
                Self::rebuild_grid(ui);
                me = ui.borrow();
            }
            me.hold_grid(shown);
            return;
        };
        let grid = state >= 2.0;
        if !grid && !me.grid.is_visible() {
            // Settled short of the app grid it never showed.
            return;
        }
        let Some(toggle) = me.show_apps.as_ref().map(|(toggle, _)| toggle.clone()) else {
            return;
        };
        if toggle.is_active() == grid {
            if !me.search_active.get() {
                me.settle_grid(grid, settle_ms);
            }
            return;
        }
        me.swipe_settle.set(Some(settle_ms));
        drop(me);
        toggle.set_active(grid);
    }

    /// The search entry and dash while a swipe holds a not yet open
    /// overview: GNOME 51 shows the overview from the first non-zero
    /// progress (overview.js `_gestureUpdate`) with both at their places
    /// in every state (overviewControls.js `vfunc_allocate`). Neither
    /// takes the keyboard until the overview opens.
    fn follow_swipe_chrome(ui: &Rc<RefCell<Self>>, state: f64, settle_ms: Option<f64>) {
        match swipe_chrome(state, settle_ms) {
            SwipeChrome::Show => {
                {
                    let me = ui.borrow();
                    me.swipe_generation.set(me.swipe_generation.get() + 1);
                    if me.swipe_revealed.replace(true) {
                        return;
                    }
                }
                let docked = ui.borrow().dock.active();
                if !docked {
                    Self::rebuild_dash(ui, false);
                }
                let me = ui.borrow();
                // The chrome is on screen: no startup fall over it later.
                me.startup_played.set(true);
                me.entry.set_text("");
                me.results.set_visible(false);
                me.search.set_keyboard_mode(KeyboardMode::None);
                me.search.set_default_size(1, 1);
                me.search.present();
                if !docked {
                    me.dash.present();
                }
            }
            SwipeChrome::Hide(settle_ms) => {
                let me = ui.borrow();
                if !me.swipe_revealed.get() {
                    return;
                }
                let generation = me.swipe_generation.get() + 1;
                me.swipe_generation.set(generation);
                let weak = Rc::downgrade(ui);
                glib::timeout_add_local_once(
                    std::time::Duration::from_secs_f64(settle_ms.max(0.0) / 1000.0),
                    move || {
                        let Some(ui) = weak.upgrade() else {
                            return;
                        };
                        let me = ui.borrow();
                        if me.open
                            || me.swipe_generation.get() != generation
                            || !me.swipe_revealed.replace(false)
                        {
                            return;
                        }
                        me.search.set_visible(false);
                        if !me.dock.active() {
                            me.dash.set_visible(false);
                        }
                    },
                );
            }
            SwipeChrome::Keep => {}
        }
    }

    /// The grid surface's height, down to the monitor's bottom: how far
    /// below its resting place a swipe or Show Apps starts the grid.
    fn grid_height(&self) -> f64 {
        let height = f64::from(self.grid.height());
        if height > 0.0 {
            height
        } else {
            crate::grid_slide::travel(primary_monitor_size().1, self.grid.margin(Edge::Top))
        }
    }

    /// Fingers hold the grid `shown` of the way in (0 hidden, 1 shown).
    fn hold_grid(&self, shown: f64) {
        if self.search_active.get() {
            return;
        }
        let Some(content) = self.grid.child() else {
            return;
        };
        let hold = crate::grid_slide::swipe_hold(
            shown,
            self.grid_height(),
            crate::grid_animation::motion(),
        );
        if hold.visible && !self.grid.is_visible() {
            content.set_opacity(hold.opacity);
            content.set_can_target(false);
            self.grid.set_visible(true);
        }
        if self.grid.is_visible() {
            self.grid_fade.stop();
            self.grid_slide.stop();
            self.grid_search_fade.stop();
            content.set_can_focus(true);
            content.set_opacity(hold.opacity);
            set_grid_slide(&content, hold.dy);
            crate::grid_animation::trace(
                "grid-swipe-held",
                format_args!(
                    "opacity={:.3} dy={:.1} height={:.1}",
                    content.opacity(),
                    hold.dy,
                    self.grid_height()
                ),
            );
        }
    }

    /// GNOME's overview state keys: session -> picker -> apps and back.
    pub fn shift(ui: &Rc<RefCell<Self>>, up: bool) {
        let (open, apps) = {
            let me = ui.borrow();
            (me.open, me.apps_shown.get())
        };
        match (open, apps, up) {
            (false, _, true) | (true, true, false) => Self::focus_search(ui),
            (true, false, true) => Self::show_apps(ui),
            (true, false, false) => ui.borrow().actions.close_overview(),
            _ => {}
        }
    }

    /// Follow the compositor's overview state.
    /// A window preview drag started or ended in the overview (wire
    /// 0.67): the dash fades to half and back, as GNOME's does.
    pub fn set_window_drag(ui: &Rc<RefCell<Self>>, dragging: bool) {
        let (fade, dash) = {
            let me = ui.borrow();
            (me.dash_drag_fade.clone(), me.dash.clone())
        };
        fade.set(&dash, dragging);
    }

    pub fn set_open(ui: &Rc<RefCell<Self>>, open: bool) {
        {
            let me = ui.borrow();
            let mut slot = me.public_diagnostic.borrow_mut();
            if let Some(diagnostic) = slot.as_mut() {
                if !open || !me.actions.public_navigation_unlocked() {
                    diagnostic.withhold();
                }
            }
        }
        // Changes never rebuild the dash or reset search/visibility. Retain
        // dirty state during a drag so its live source tree survives until end.
        let refresh_folders = {
            let me = ui.borrow();
            me.folder_watch.reconcile();
            me.folder_watch.take_dirty_if(
                open && me.open,
                me.grid_dragging.get() || me.grid_external_dragging.get(),
            )
        };
        if refresh_folders {
            Self::refresh_grid(ui);
        }
        let signature = {
            let me = ui.borrow();
            me.actions
                .running()
                .into_iter()
                .map(|(id, app)| (id, app, me.actions.window_icon(id)))
                .collect::<Vec<_>>()
        };
        let docked = ui.borrow().dock.active();
        ui.borrow().dock.set_overview(open);
        for mirror in ui.borrow().mirrors.borrow().iter() {
            mirror.dock.set_overview(open);
        }
        // An output came or went: the docks follow (Dash to Dock's
        // monitors-changed).
        let outputs_changed = {
            let me = ui.borrow();
            docked && *me.dock_outputs.borrow() != me.actions.outputs()
        };
        if outputs_changed && !open {
            Self::rebuild_dash(ui, false);
        }
        if ui.borrow().open == open {
            // A dock outside the overview follows the running apps too.
            if (open || docked) && ui.borrow().dash_signature != signature {
                ui.borrow_mut().dash_signature = signature;
                // Dash._redisplay with the dash on screen: items animate.
                Self::rebuild_dash(ui, true);
            }
            return;
        }
        ui.borrow_mut().dash_signature = signature;
        ui.borrow_mut().open = open;
        {
            // Opening or closing takes the chrome over from a swipe.
            let me = ui.borrow();
            me.swipe_revealed.set(false);
            me.swipe_generation.set(me.swipe_generation.get() + 1);
        }
        if open {
            // The initial fill does not animate (dash.js:784-798); a dock
            // already on screen does.
            Self::rebuild_dash(ui, docked);
            let me = ui.borrow();
            // The compositor resets search on close; start clean.
            me.search_active.set(false);
            me.entry.set_text("");
            me.results.set_visible(false);
            me.results_area.set_visible(false);
            me.search.set_keyboard_mode(KeyboardMode::Exclusive);
            // Ask for the content's size on every open: a layer surface
            // keeps the 200x200 size gtk4-layer-shell first asks for
            // until it is asked for its natural one, so without this the
            // search bar's surface stays 200x200 and the startup
            // animation's fall starts from the wrong place (the proof's
            // `search not above monitor`).
            me.search.set_default_size(1, 1);
            me.search.present();
            me.dash.present();
            me.entry.grab_focus();
            if !me.startup_played.replace(true) {
                me.play_startup(docked);
            }
            if me.want_apps.replace(false) {
                drop(me);
                Self::show_apps(ui);
            }
        } else {
            let mut me = ui.borrow();
            me.folder_dialog.close_now();
            me.menus.close();
            me.reset_keynav();
            me.selection.search("");
            // The overview's `hiding`: no label waits or stays.
            let show_apps = me
                .show_apps
                .as_ref()
                .and_then(|(toggle, _)| toggle.parent())
                .and_downcast::<crate::dash_motion::DashItem>();
            me.dash_labels.reset(
                me.dash_items
                    .borrow()
                    .iter()
                    .map(|slot| &slot.item)
                    .chain(show_apps.as_ref()),
            );
            // The next overview opens on the window picker with Show Apps
            // off, without telling anyone the grid hid: it closes here.
            if let Some((toggle, toggled)) = me.show_apps.as_ref() {
                toggle.block_signal(toggled);
                toggle.set_active(false);
                toggle.unblock_signal(toggled);
            }
            // Closed mid-startup: everything lands where it belongs.
            me.stop_startup();
            me.search.set_keyboard_mode(KeyboardMode::None);
            me.search.set_visible(false);
            // Dash to Dock: the dash stays as the dock, refreshed.
            if docked {
                drop(me);
                Self::rebuild_dash(ui, true);
                me = ui.borrow();
            } else {
                me.dash.set_visible(false);
                me.dash_drag_fade.set(&me.dash, false);
            }
            me.grid_fade.stop();
            me.grid_slide.stop();
            me.grid_search_fade.stop();
            me.results_fade.stop();
            me.apps_shown.set(false);
            me.search_active.set(false);
            me.grid.set_visible(false);
            reset_grid_content(&me.grid);
            // A tile per installed app (button, icon, label, drag and
            // hover controllers) is rebuilt whenever the grid shows, so
            // none outlives the overview. A drag keeps its source tree
            // until it ends.
            if me.grid.child().is_some()
                && !(me.grid_dragging.get() || me.grid_external_dragging.get())
            {
                me.grid.set_child(gtk::Widget::NONE);
                crate::grid_animation::trace("grid-drop", format_args!("on close"));
            }
            // Likewise the search results, and provider answers still on
            // their way: they would fill sections nobody sees.
            if let Some(search) = me.search_cancel.borrow_mut().take() {
                search.cancel();
            }
            me.search_extensions("");
            drop_results(
                &me.results_area,
                &[me.results.clone(), me.provider_box.clone()],
            );
            me.selection.resume();
            *me.first_remote_hit.borrow_mut() = None;
        }
    }

    /// GNOME's `runStartupAnimation` (overviewControls.js:798-860) on the
    /// session's first overview: the search and dash contents fade in,
    /// the search surface falls from above the monitor and the dash rises
    /// from below it, sampled on [`crate::anim_clock`] (see
    /// [`crate::startup_animation`]). A dash placed as Dash to Dock's dock
    /// keeps its place and only fades.
    fn play_startup(&self, docked: bool) {
        use crate::startup_animation as startup;
        self.stop_startup();
        if docked {
            // The dock's show-fade started on the desktop before this
            // overview opened; stop it writing the dash opacity now
            // that the startup animation owns it.
            self.dock.cancel_fade();
        }
        let natural = |window: &gtk::ApplicationWindow| {
            window
                .child()
                .map_or(0, |child| child.measure(gtk::Orientation::Vertical, -1).1)
                as f64
        };
        let search_from = startup::search_start(
            f64::from(tuna_shell_control::PANEL_HEIGHT) + f64::from(SEARCH_TOP_MARGIN),
            natural(&self.search),
        );
        let dash_from = if docked {
            0.0
        } else {
            startup::dash_start(natural(&self.dash), f64::from(DASH_BOTTOM_MARGIN))
        };
        let started = crate::anim_clock::now();
        let search = self.search.downgrade();
        let dash = self.dash.downgrade();
        let apply = move |frame: startup::Frame| {
            if let Some(search) = search.upgrade() {
                search.set_margin(Edge::Top, SEARCH_TOP_MARGIN + frame.search_y.round() as i32);
                if let Some(child) = search.child() {
                    child.set_opacity(mapped_opacity(frame.opacity));
                }
            }
            if let Some(dash) = dash.upgrade() {
                if !docked {
                    dash.set_margin(
                        Edge::Bottom,
                        DASH_BOTTOM_MARGIN - frame.dash_y.round() as i32,
                    );
                }
                if let Some(child) = dash.child() {
                    child.set_opacity(mapped_opacity(frame.opacity));
                }
            }
        };
        let sample = move || {
            let elapsed = crate::anim_clock::now()
                .saturating_sub(started)
                .as_secs_f64()
                * 1000.0;
            startup::frame(elapsed, crate::motion::current(), search_from, dash_from)
        };
        let last_traced = Cell::new(None::<(i32, i32, i32)>);
        let trace_frame = move |frame: startup::Frame| {
            let key = (
                (frame.opacity * 10_000.0).round() as i32,
                frame.search_y.round() as i32,
                frame.dash_y.round() as i32,
            );
            let changed = last_traced.replace(Some(key)) != Some(key);
            if changed {
                crate::grid_animation::trace(
                    "startup",
                    format_args!(
                        "frame opacity={:.4} search_y={:.2} dash_y={:.2}",
                        frame.opacity, frame.search_y, frame.dash_y
                    ),
                );
            }
            changed
        };
        let first = sample();
        apply(first);
        crate::grid_animation::trace(
            "startup",
            format_args!(
                "start search_from={search_from:.0} dash_from={dash_from:.0} motion={}",
                crate::motion::current().level.as_str()
            ),
        );
        trace_frame(first);
        if first.done {
            crate::grid_animation::trace("startup", format_args!("instant"));
            return;
        }
        let slot = Rc::downgrade(&self.startup_tick);
        let id = self.search.add_tick_callback(move |_, _| {
            let frame = sample();
            if trace_frame(frame) || frame.done {
                apply(frame);
            }
            if !frame.done {
                return glib::ControlFlow::Continue;
            }
            crate::grid_animation::trace("startup", format_args!("settle"));
            if let Some(slot) = slot.upgrade() {
                // Returning Break removes the callback; forget its id.
                if let Some(id) = slot.borrow_mut().take() {
                    std::mem::forget(id);
                }
            }
            glib::ControlFlow::Break
        });
        *self.startup_tick.borrow_mut() = Some(id);
    }

    /// End a running startup animation with everything in place.
    fn stop_startup(&self) {
        let Some(id) = self.startup_tick.borrow_mut().take() else {
            return;
        };
        id.remove();
        self.search.set_margin(Edge::Top, SEARCH_TOP_MARGIN);
        if !self.dock.active() {
            self.dash.set_margin(Edge::Bottom, DASH_BOTTOM_MARGIN);
        }
        for window in [&self.search, &self.dash] {
            if let Some(child) = window.child() {
                child.set_opacity(1.0);
            }
        }
    }

    /// Show Apps and back: GNOME slides the app display (`slide_grid`).
    /// Without motion (Reduced Motion) the grid fades instead, AppDisplay
    /// animateSwitch's way: in over 400 ms, ease-out-quad, 100 ms after the
    /// switch starts, and out over 400 ms before it hides.
    fn fade_grid(&self, shown: bool) {
        use crate::grid_animation as anim;
        let policy = anim::motion();
        let drawn = self
            .grid
            .child()
            .filter(|_| self.grid.is_visible())
            .map(|content| (content.opacity(), grid_slide(&content)));
        if let Some(slide) = crate::grid_slide::plan(
            shown,
            policy,
            self.grid.is_mapped(),
            drawn,
            self.grid_height(),
        ) {
            self.slide_grid(shown, slide);
            return;
        }
        let timing = if shown {
            anim::GRID_FADE_IN
        } else {
            anim::GRID_FADE_OUT
        };
        let total = if shown || self.grid.is_mapped() {
            timing.end_ms(policy)
        } else {
            0.0
        };
        let name = if shown {
            "grid-fade-in"
        } else {
            "grid-fade-out"
        };
        self.ease_grid(shown, name, total, move |elapsed| {
            timing.at(elapsed, policy)
        });
    }

    /// The grid rises from below the monitor to its place, or goes back,
    /// at full opacity, from wherever it is drawn
    /// ([`crate::grid_slide::plan`]).
    fn slide_grid(&self, shown: bool, slide: crate::grid_slide::Slide) {
        self.apps_shown.set(shown);
        self.reset_keynav();
        let Some(content) = self.grid.child() else {
            self.grid.set_visible(shown);
            return;
        };
        self.grid_fade.stop();
        self.grid_slide.stop();
        self.grid_search_fade.stop();
        self.slide_fades.set(slide.fades());
        content.set_opacity(slide.from_opacity);
        set_grid_slide(&content, slide.from_dy);
        content.set_can_focus(true);
        content.set_can_target(shown);
        if shown {
            // Visible first: the slide needs frames to run on.
            self.grid.set_visible(true);
        }
        // The grid's content, not this one: a rebuild mid-slide swaps it.
        let grid = self.grid.downgrade();
        let fades = self.slide_fades.clone();
        let apply = move |dy, t| {
            if let Some(content) = grid.upgrade().and_then(|grid| grid.child()) {
                set_grid_slide(&content, dy);
                if fades.get() {
                    content.set_opacity(slide.opacity(t));
                }
            }
        };
        let grid = self.grid.downgrade();
        self.grid_slide
            .start(&self.grid, slide.from_dy, slide.to_dy, apply, move || {
                let Some(grid) = grid.upgrade() else {
                    return;
                };
                if !shown {
                    grid.set_visible(false);
                    reset_grid_content(&grid);
                }
                if let Some(content) = grid.child() {
                    crate::grid_animation::trace(
                        "grid-slide-rest",
                        format_args!(
                            "shown={shown} opacity={:.3} dy={:.1}",
                            content.opacity(),
                            grid_slide(&content)
                        ),
                    );
                }
            });
    }

    /// A swipe's release: the grid eases out-cubic from where the fingers
    /// left it over the compositor's `settle_ms` (already scaled by the
    /// motion policy, 0 with animations off).
    fn settle_grid(&self, shown: bool, settle_ms: f64) {
        use crate::grid_animation as anim;
        let total = if shown || self.grid.is_mapped() {
            settle_ms
        } else {
            0.0
        };
        let name = if shown {
            "grid-swipe-in"
        } else {
            "grid-swipe-out"
        };
        let drawn = self
            .grid
            .child()
            .filter(|_| self.grid.is_visible())
            .map(|content| (content.opacity(), grid_slide(&content)));
        let settle =
            crate::grid_slide::swipe_settle(shown, anim::motion(), drawn, self.grid_height());
        anim::trace(
            "grid-swipe-release",
            format_args!(
                "shown={shown} from_opacity={:.3} to_opacity={:.3} from_dy={:.1} to_dy={:.1} height={:.1}",
                settle.from_opacity,
                settle.to_opacity,
                settle.from_dy,
                settle.to_dy,
                self.grid_height()
            ),
        );
        self.ease_grid_slide(shown, name, total, settle, true, move |elapsed| {
            if settle_ms > 0.0 {
                anim::Curve::OutCubic.at(elapsed / settle_ms)
            } else {
                1.0
            }
        });
    }

    /// Show or hide the grid over `total_ms`, its opacity eased by `at`
    /// (elapsed ms to 0..1 of the way).
    fn ease_grid(
        &self,
        shown: bool,
        name: &'static str,
        total: f64,
        at: impl Fn(f64) -> f64 + 'static,
    ) {
        let from_opacity = self
            .grid
            .child()
            .filter(|_| self.grid.is_visible())
            .map_or(0.0, |content| content.opacity());
        let settle = crate::grid_slide::SwipeSettle {
            slide: false,
            from_opacity,
            to_opacity: if shown { 1.0 } else { 0.0 },
            from_dy: 0.0,
            to_dy: 0.0,
        };
        self.ease_grid_slide(shown, name, total, settle, false, at);
    }

    /// `ease_grid`; with `settle.slide` (a swipe's release) the curve
    /// also takes the grid from where the fingers left it to below the
    /// monitor (hidden) or its place.
    fn ease_grid_slide(
        &self,
        shown: bool,
        name: &'static str,
        total: f64,
        settle: crate::grid_slide::SwipeSettle,
        trace_rest: bool,
        at: impl Fn(f64) -> f64 + 'static,
    ) {
        self.apps_shown.set(shown);
        // Switching between the window picker and the grid starts again
        // from the search entry.
        self.reset_keynav();
        let Some(content) = self.grid.child() else {
            self.grid.set_visible(shown);
            return;
        };
        self.grid_slide.stop();
        // A fade does not slide: whatever a slide left drawn goes home at
        // once.
        if !settle.slide {
            set_grid_slide(&content, 0.0);
        }
        if shown {
            self.grid.set_visible(true);
        }
        self.grid_search_fade.stop();
        content.set_can_focus(true);
        content.set_can_target(shown);
        // The grid's content, not this one: a rebuild mid-fade swaps it.
        let step = {
            let grid = self.grid.downgrade();
            move |elapsed: f64| {
                if let Some(content) = grid.upgrade().and_then(|grid| grid.child()) {
                    let (opacity, dy) = settle.at(at(elapsed));
                    content.set_opacity(opacity);
                    if settle.slide {
                        set_grid_slide(&content, dy);
                    }
                }
            }
        };
        let grid = self.grid.downgrade();
        self.grid_fade
            .start(&self.grid, name, total, step, move || {
                if let (false, Some(grid)) = (shown, grid.upgrade()) {
                    grid.set_visible(false);
                    if let Some(content) = grid.child() {
                        content.set_opacity(1.0);
                        content.set_can_target(true);
                        set_grid_slide(&content, 0.0);
                    }
                }
                let content = grid.upgrade().and_then(|grid| grid.child());
                if let (true, Some(content)) = (trace_rest, content) {
                    crate::grid_animation::trace(
                        "grid-swipe-rest",
                        format_args!(
                            "shown={shown} opacity={:.3} dy={:.1}",
                            content.opacity(),
                            grid_slide(&content)
                        ),
                    );
                }
            });
    }
}

/// Draws a fade's opacity on the grid's content, whichever it is by then
/// (a rebuild mid-fade swaps it, and the new one takes no input either).
fn grid_opacity(grid: &gtk::ApplicationWindow) -> impl Fn(f64) + 'static {
    let weak = grid.downgrade();
    move |opacity| {
        if let Some(content) = weak.upgrade().and_then(|grid| grid.child()) {
            content.set_opacity(opacity);
        }
    }
}

/// The grid's content as it is when nothing fades or slides it.
fn reset_grid_content(grid: &gtk::ApplicationWindow) {
    if let Some(content) = grid.child() {
        content.set_opacity(1.0);
        content.set_can_target(true);
        content.set_can_focus(true);
        set_grid_slide(&content, 0.0);
    }
}

/// Empty and hide the search results.
fn drop_results(area: &gtk::Box, lists: &[gtk::Box]) {
    for list in lists {
        while let Some(child) = list.first_child() {
            list.remove(&child);
        }
        list.set_visible(false);
    }
    area.set_visible(false);
    area.set_opacity(1.0);
    area.set_can_target(true);
    area.set_can_focus(true);
}

/// How far down the grid's content is drawn (a swipe's slide).
fn grid_slide(content: &gtk::Widget) -> f64 {
    content
        .downcast_ref::<crate::grid_animation::Zoom>()
        .map_or(0.0, |zoom| zoom.shift().1)
}

fn set_grid_slide(content: &gtk::Widget, dy: f64) {
    if let Some(zoom) = content.downcast_ref::<crate::grid_animation::Zoom>() {
        zoom.set_shift((0.0, dy));
    }
}

/// One provider's results: its app on the left (opens the app on the
/// search), result rows on the right (each opens itself).
fn fill_section(
    section: &gtk::Box,
    remote: &providers::Remote,
    app: Option<&AppEntry>,
    metas: &[providers::ResultMeta],
    terms: &[String],
    actions: Rc<dyn OverviewActions>,
) {
    let name = app
        .map(|a| a.name.clone())
        .unwrap_or_else(|| remote.info.desktop_id.clone());
    let provider = match app {
        Some(app) => app_button(app, 48, true),
        None => gtk::Button::with_label(&name),
    };
    provider.add_css_class("provider-app");
    provider.set_valign(gtk::Align::Start);
    {
        let (remote, terms, actions) = (remote.clone(), terms.to_vec(), actions.clone());
        provider.connect_clicked(move |_| {
            remote.launch_search(terms.clone());
            actions.close_overview();
        });
    }
    section.append(&provider);
    let rows = gtk::Box::new(gtk::Orientation::Vertical, 4);
    for meta in metas {
        let icon = match &meta.icon {
            Some(icon) => gtk::Image::from_gicon(icon),
            None => gtk::Image::from_icon_name("text-x-generic"),
        };
        let button = result_row(&icon, &meta.name, meta.description.as_deref());
        let (remote, terms, actions, id) = (
            remote.clone(),
            terms.to_vec(),
            actions.clone(),
            meta.id.clone(),
        );
        button.connect_clicked(move |_| {
            remote.activate(&id, terms.clone());
            actions.close_overview();
        });
        rows.append(&button);
    }
    section.append(&rows);
}

/// One result: its icon, its name, and a line about it.
pub fn result_row(icon: &gtk::Image, name: &str, description: Option<&str>) -> gtk::Button {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    icon.set_pixel_size(32);
    row.append(icon);
    let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let title = gtk::Label::new(Some(name));
    title.set_halign(gtk::Align::Start);
    title.add_css_class("provider-result-name");
    text.append(&title);
    if let Some(description) = description {
        let d = gtk::Label::new(Some(description));
        d.set_halign(gtk::Align::Start);
        d.add_css_class("caption");
        d.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        d.set_max_width_chars(48);
        text.append(&d);
    }
    row.append(&text);
    let button = gtk::Button::builder().child(&row).build();
    button.add_css_class("provider-result");
    button.update_property(&[gtk::accessible::Property::Label(name)]);
    button
}

struct GridReflow {
    order: RefCell<Vec<Vec<String>>>,
    original: RefCell<Option<Vec<Vec<String>>>>,
    widgets: RefCell<std::collections::HashMap<String, glib::WeakRef<gtk::Widget>>>,
    pages: RefCell<Vec<glib::WeakRef<gtk::FlowBox>>>,
    carousel: RefCell<Option<glib::WeakRef<crate::grid_pager::GridPager>>>,
    new_page: Rc<dyn Fn() -> gtk::FlowBox>,
    columns: usize,
    per_page: usize,
    /// Each tile's reflow, by id.
    slots: RefCell<std::collections::HashMap<String, Rc<crate::grid_animation::Slot>>>,
}

impl GridReflow {
    fn move_item(&self, source: &str, target: &str, edge: crate::logic::DropEdge) {
        let current = self.order.borrow().clone();
        let Some(moved) = crate::logic::grid_move_in_pages(
            &current,
            source,
            target,
            edge,
            self.columns,
            self.per_page,
        ) else {
            return;
        };
        if self.original.borrow().is_none() {
            *self.original.borrow_mut() = Some(current.clone());
        }
        *self.order.borrow_mut() = moved;
        self.arrange();
        self.animate_reflow(&current);
    }

    fn commit(&self) {
        crate::folders::save_picker_layout(&crate::logic::grid_save_pages(&self.order.borrow()));
        self.original.borrow_mut().take();
    }

    fn cancel(&self) {
        let original = self.original.borrow_mut().take();
        if let Some(original) = original {
            let current = std::mem::replace(&mut *self.order.borrow_mut(), original);
            self.arrange();
            self.animate_reflow(&current);
        }
    }

    /// GNOME's icon reflow (iconGrid.js animateIconPosition): each tile
    /// that changed place on its page slides from its old cell, ease-out
    /// quad, 10 ms after the one before.
    fn animate_reflow(&self, old: &[Vec<String>]) {
        use crate::grid_animation as anim;
        let policy = anim::motion();
        let rtl = gtk::Widget::default_direction() == gtk::TextDirection::Rtl;
        let order = self.order.borrow().clone();
        let widgets = self.widgets.borrow().clone();
        let mut changed = 0.0;
        for (page, ids) in order.iter().enumerate() {
            for (to, id) in ids.iter().enumerate() {
                let Some(from) = old
                    .get(page)
                    .and_then(|ids| ids.iter().position(|old| old == id))
                else {
                    continue;
                };
                if from == to {
                    continue;
                }
                let Some(widget) = widgets.get(id).and_then(|w| w.upgrade()) else {
                    continue;
                };
                let Some(zoom) = widget.first_child().and_downcast::<anim::Zoom>() else {
                    continue;
                };
                // A cell is the tile's slot plus the grid's 12px spacing.
                let cell = widget.parent().unwrap_or_else(|| widget.clone());
                let (cols, rows) = anim::reflow_shift(from, to, self.columns);
                let pitch_x = f64::from(cell.width().max(widget.width()) + 12);
                let pitch_y = f64::from(cell.height().max(widget.height()) + 12);
                let now = zoom.shift();
                let start = (
                    now.0 + if rtl { -cols } else { cols } * pitch_x,
                    now.1 + rows * pitch_y,
                );
                let timing = anim::REFLOW.delayed(changed * anim::REFLOW_STAGGER_MS);
                changed += 1.0;
                let slot = self
                    .slots
                    .borrow_mut()
                    .entry(id.clone())
                    .or_default()
                    .clone();
                let weak = zoom.downgrade();
                let total = if widget.is_mapped() {
                    timing.end_ms(policy)
                } else {
                    0.0
                };
                slot.start(
                    &zoom,
                    "reflow",
                    total,
                    move |elapsed| {
                        if let Some(zoom) = weak.upgrade() {
                            let t = timing.at(elapsed, policy);
                            zoom.set_shift((
                                anim::lerp(start.0, 0.0, t),
                                anim::lerp(start.1, 0.0, t),
                            ));
                        }
                    },
                    || {},
                );
            }
        }
    }

    fn arrange(&self) {
        let order = self.order.borrow().clone();
        let mut pages: Vec<_> = self
            .pages
            .borrow()
            .iter()
            .filter_map(|page| page.upgrade())
            .collect();
        let carousel = self
            .carousel
            .borrow()
            .as_ref()
            .and_then(|carousel| carousel.upgrade());
        while pages.len() < order.len() {
            let page = (self.new_page)();
            if let Some(carousel) = carousel.as_ref() {
                carousel.append(&page);
            }
            self.pages.borrow_mut().push(page.downgrade());
            pages.push(page);
        }
        let widgets = self.widgets.borrow().clone();
        for (page_index, ids) in order.iter().enumerate() {
            let page = &pages[page_index];
            for id in ids {
                let Some(widget) = widgets.get(id).and_then(|widget| widget.upgrade()) else {
                    continue;
                };
                let parent = widget.parent().and_downcast::<gtk::FlowBoxChild>();
                let previous = parent
                    .as_ref()
                    .and_then(|child| child.parent())
                    .and_downcast::<gtk::FlowBox>();
                if previous.as_ref() != Some(page) {
                    if let (Some(previous), Some(parent)) = (previous, parent) {
                        parent.set_child(gtk::Widget::NONE);
                        previous.remove(&parent);
                    }
                    page.insert(&widget, -1);
                }
            }
            let ranks: std::collections::HashMap<String, usize> = ids
                .iter()
                .enumerate()
                .map(|(rank, id)| (id.clone(), rank))
                .collect();
            page.set_sort_func(move |a, b| {
                let rank = |child: &gtk::FlowBoxChild| {
                    child
                        .child()
                        .and_then(|widget| ranks.get(widget.widget_name().as_str()).copied())
                        .unwrap_or(usize::MAX)
                };
                rank(a).cmp(&rank(b)).into()
            });
        }
        while pages.len() > order.len() {
            let page = pages.pop().unwrap();
            if let Some(carousel) = carousel.as_ref() {
                carousel.remove(&page);
            }
            self.pages.borrow_mut().pop();
        }
    }
}

/// Read drag data without claiming the drop (the existing target still
/// handles folders and final persistence). A tile edge reflows at 200ms.
fn grid_hover(widget: &impl IsA<gtk::Widget>, target: String, reflow: Rc<GridReflow>) {
    struct Hover {
        text: RefCell<Option<String>>,
        edge: Cell<crate::logic::DropEdge>,
        timer: RefCell<Option<glib::SourceId>>,
        generation: Cell<u64>,
        applied: Cell<bool>,
        target: String,
        reflow: Rc<GridReflow>,
    }
    impl Hover {
        fn stop(&self) {
            if let Some(timer) = self.timer.borrow_mut().take() {
                timer.remove();
            }
        }
        fn motion(self: &Rc<Self>, edge: crate::logic::DropEdge) {
            if self.edge.replace(edge) != edge {
                self.stop();
                self.applied.set(false);
            }
            if edge == crate::logic::DropEdge::OnIcon
                || self.timer.borrow().is_some()
                || self.applied.get()
            {
                return;
            }
            let Some(text) = self.text.borrow().clone() else {
                return;
            };
            let source = match text.split_once(':') {
                Some(("app", id)) => format!("{id}.desktop"),
                Some(("folder", id)) => id.to_owned(),
                _ => return,
            };
            let weak = Rc::downgrade(self);
            *self.timer.borrow_mut() = Some(glib::timeout_add_local_once(
                std::time::Duration::from_millis(200),
                move || {
                    if let Some(hover) = weak.upgrade() {
                        hover.timer.borrow_mut().take();
                        hover.applied.set(true);
                        if std::env::var_os("TUNA_GRID_TRACE").is_some() {
                            eprintln!("tuna-shell-gtk: grid hover timer fired edge={edge:?}");
                        }
                        hover.reflow.move_item(&source, &hover.target, edge);
                    }
                },
            ));
        }
    }
    let hover = Rc::new(Hover {
        text: RefCell::new(None),
        edge: Cell::new(crate::logic::DropEdge::OnIcon),
        timer: RefCell::new(None),
        generation: Cell::new(0),
        applied: Cell::new(false),
        target,
        reflow,
    });
    let motion = gtk::DropControllerMotion::new();
    {
        let hover = hover.clone();
        motion.connect_enter(move |motion, _, _| {
            hover.generation.set(hover.generation.get() + 1);
            let generation = hover.generation.get();
            let x = drop_enter_x(motion);
            let width = motion.widget().map_or(0, |w| w.width());
            if std::env::var_os("TUNA_GRID_TRACE").is_some() {
                eprintln!("tuna-shell-gtk: grid hover entered x={x:?} width={width}");
            }
            // Until the position is known, no edge: motion supplies it.
            let edge = x.map_or(crate::logic::DropEdge::OnIcon, |x| {
                crate::logic::drop_edge(x, f64::from(width))
            });
            hover.motion(edge);
            if let Some(drop) = motion.drop() {
                let hover = hover.clone();
                drop.read_value_async(
                    glib::Type::STRING,
                    glib::Priority::DEFAULT,
                    gio::Cancellable::NONE,
                    move |result| {
                        if hover.generation.get() != generation {
                            return;
                        }
                        *hover.text.borrow_mut() =
                            result.ok().and_then(|value| value.get::<String>().ok());
                        if std::env::var_os("TUNA_GRID_TRACE").is_some() {
                            eprintln!(
                                "tuna-shell-gtk: grid hover data ready={} edge={:?}",
                                hover.text.borrow().is_some(),
                                hover.edge.get()
                            );
                        }
                        hover.motion(hover.edge.get());
                    },
                );
            }
        });
    }
    {
        let hover = hover.clone();
        motion.connect_motion(move |motion, x, _| {
            hover.motion(crate::logic::drop_edge(
                x,
                f64::from(motion.widget().map_or(0, |w| w.width())),
            ))
        });
    }
    motion.connect_leave(move |_| {
        hover.stop();
        hover.generation.set(hover.generation.get() + 1);
        hover.text.borrow_mut().take();
        hover.applied.set(false);
    });
    widget.add_controller(motion);
}

/// GNOME's paged app grid (appDisplay.js): the pages side by side,
/// flipped by the wheel, a swipe, PageUp/PageDown, the side arrows or
/// the indicators; arrows and indicators only with more than one page.
mod page_hint {
    use std::cell::RefCell;

    use gtk::prelude::*;
    use gtk::subclass::prelude::*;
    use gtk4 as gtk;

    /// Children at explicit positions, like GtkFixed, measured by the
    /// size request alone. GtkFixed's layout manager measures its
    /// children's extents and overrides any measure vfunc, so actors
    /// sliding in from outside the clip widened the 10% hint across the
    /// grid, where it caught the pointer and turned the page.
    #[derive(Default)]
    pub struct PageHint {
        pub(super) children: RefCell<Vec<(gtk::Widget, f64, f64)>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PageHint {
        const NAME: &'static str = "TunaPageHint";
        type Type = super::PageHint;
        type ParentType = gtk::Widget;
    }
    impl ObjectImpl for PageHint {
        fn dispose(&self) {
            for (child, _, _) in self.children.take() {
                child.unparent();
            }
        }
    }
    impl WidgetImpl for PageHint {
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            // GTK raises both sizes to the size request.
            (0, 0, -1, -1)
        }

        fn size_allocate(&self, _: i32, _: i32, _: i32) {
            for (child, x, y) in self.children.borrow().iter() {
                let (_, natural) = child.preferred_size();
                let at = gtk::graphene::Point::new(*x as f32, *y as f32);
                child.allocate(
                    natural.width(),
                    natural.height(),
                    -1,
                    Some(gtk::gsk::Transform::new().translate(&at)),
                );
            }
        }
    }
}

glib::wrapper! {
    pub struct PageHint(ObjectSubclass<page_hint::PageHint>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl PageHint {
    fn put(&self, child: &impl IsA<gtk::Widget>, x: f64, y: f64) {
        child.set_parent(self);
        self.imp()
            .children
            .borrow_mut()
            .push((child.clone().upcast(), x, y));
        self.queue_allocate();
    }

    fn move_(&self, child: &impl IsA<gtk::Widget>, x: f64, y: f64) {
        let child = child.upcast_ref::<gtk::Widget>();
        if let Some(entry) = self
            .imp()
            .children
            .borrow_mut()
            .iter_mut()
            .find(|(widget, _, _)| widget == child)
        {
            (entry.1, entry.2) = (x, y);
        }
        self.queue_allocate();
    }

    fn remove(&self, child: &impl IsA<gtk::Widget>) {
        let child = child.upcast_ref::<gtk::Widget>();
        self.imp()
            .children
            .borrow_mut()
            .retain(|(widget, _, _)| widget != child);
        child.unparent();
    }
}

fn paged_grid(
    pages: Vec<gtk::FlowBox>,
    reflow: Rc<GridReflow>,
    dragging: Rc<Cell<bool>>,
    external_dragging: Rc<Cell<bool>>,
) -> gtk::Widget {
    let carousel = crate::grid_pager::GridPager::new();
    *reflow.carousel.borrow_mut() = Some(carousel.downgrade());
    let n = pages.len();
    for page in &pages {
        carousel.append(page);
    }
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&carousel));
    column.append(&overlay);
    // Track local sources on single-page grids too (they have no pager).
    for page in &pages {
        let mut pending = vec![page.clone().upcast::<gtk::Widget>()];
        while let Some(widget) = pending.pop() {
            let mut child = widget.first_child();
            while let Some(next) = child {
                child = next.next_sibling();
                pending.push(next);
            }
            let controllers = widget.observe_controllers();
            for i in 0..controllers.n_items() {
                let Some(source) = controllers.item(i).and_downcast::<gtk::DragSource>() else {
                    continue;
                };
                guard_drag_source(&source, &dragging);
            }
        }
    }
    let motion = gtk::DropControllerMotion::new();
    let active = external_dragging.clone();
    motion.connect_enter(move |_, _, _| active.set(true));
    let active = external_dragging.clone();
    motion.connect_motion(move |_, _, _| active.set(true));
    motion.connect_leave(move |_| external_dragging.set(false));
    // The local source guard remains true when a drag leaves this overlay.
    // External drag presence is independent of the pager's hint lifetime.
    // Leave ends only external presence, never an active local drag.
    overlay.add_controller(motion);
    if n <= 1 {
        return column.upcast();
    }
    // The page indicators (pageIndicators.js): 10px dots whose scale and
    // opacity follow where the pages are drawn (setCurrentPosition): the
    // inactive ones at 2/3 size and half opacity, opaque while hovered,
    // half size while pressed.
    let indicators = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    indicators.add_css_class("page-indicators");
    indicators.set_halign(gtk::Align::Center);
    let dots: Vec<gtk::Button> = (0..n)
        .map(|i| {
            let dot = gtk::Box::new(gtk::Orientation::Vertical, 0);
            dot.add_css_class("page-indicator-icon");
            let look = crate::grid_animation::Zoom::new(&dot);
            let button = gtk::Button::builder().child(&look).build();
            button.add_css_class("page-indicator");
            button.update_property(&[gtk::accessible::Property::Label(&format!("Page {}", i + 1))]);
            let _ = sync_page_dot(&button, i, carousel.position());
            let pager = carousel.downgrade();
            button.connect_state_flags_changed(move |button, _| {
                if let Some(pager) = pager.upgrade() {
                    let _ = sync_page_dot(button, i, pager.position());
                }
            });
            let carousel = carousel.clone();
            button.connect_clicked(move |_| carousel.scroll_to(i as u32, true));
            indicators.append(&button);
            button
        })
        .collect();
    {
        // Carousel owns this callback: weak dots, as for `sync` below.
        let dots: Vec<_> = dots.iter().map(|dot| dot.downgrade()).collect();
        carousel.connect_position_changed(move |position| {
            let tracing = crate::grid_animation::tracing();
            let mut samples = Vec::new();
            for (i, dot) in dots.iter().enumerate() {
                let Some(dot) = dot.upgrade() else { continue };
                let Some((scale, opacity, hover, pressed)) = sync_page_dot(&dot, i, position)
                else {
                    continue;
                };
                if tracing {
                    samples.push(format!(
                        "{i}:{scale:.6}:{opacity:.6}:{}:{}",
                        u8::from(hover),
                        u8::from(pressed)
                    ));
                }
            }
            if tracing {
                crate::grid_animation::trace(
                    "page-dots",
                    format_args!("position={position:.6} dots={}", samples.join(",")),
                );
            }
        });
    }
    column.append(&indicators);
    // The side arrows (page-navigation-arrow).
    let arrow = |icon: &str, label: &str, align: gtk::Align, step: i32| {
        let button = gtk::Button::from_icon_name(icon);
        button.add_css_class("page-navigation-arrow");
        button.set_halign(align);
        button.set_valign(gtk::Align::Center);
        button.update_property(&[gtk::accessible::Property::Label(label)]);
        let carousel = carousel.clone();
        button.connect_clicked(move |_| carousel.step(step));
        overlay.add_overlay(&button);
        button
    };
    let previous = arrow(
        "go-previous-symbolic",
        "Previous Page",
        gtk::Align::Start,
        -1,
    );
    let next = arrow("go-next-symbolic", "Next Page", gtk::Align::End, 1);
    // GNOME's page hints (.page-navigation-hint): while an item is
    // dragged they take the arrows' place at the sides, a tenth of the
    // grid wide each, lit (.dnd) while the drag is over them.
    let hint = |side: &str, align: gtk::Align| {
        let hint = glib::Object::new::<PageHint>();
        hint.set_overflow(gtk::Overflow::Hidden);
        hint.set_vexpand(true);
        hint.set_accessible_role(gtk::AccessibleRole::Group);
        hint.update_property(&[gtk::accessible::Property::Label(if side == "previous" {
            "Previous page preview"
        } else {
            "Next page preview"
        })]);
        hint.add_css_class("page-navigation-hint");
        hint.add_css_class(side);
        hint.set_halign(align);
        hint.set_can_target(false);
        hint.set_visible(false);
        overlay.add_overlay(&hint);
        hint
    };
    let pager = Rc::new(DragPager {
        carousel: carousel.clone(),
        previous_hint: hint("previous", gtk::Align::Start),
        next_hint: hint("next", gtk::Align::End),
        previous: previous.clone(),
        next: next.clone(),
        dragging: Cell::new(false),
        fades: Default::default(),
        initial: RefCell::new(None),
        repeat: RefCell::new(None),
        overshoot: Cell::new(-1.0),
    });
    // A drag begun inside a tile does not necessarily cross the overlay's
    // drop controller before its preview is needed. Own local hint lifetime
    // from the actual DragSource signals; motion still handles external drops.
    for page in &pages {
        let mut pending = vec![page.clone().upcast::<gtk::Widget>()];
        while let Some(widget) = pending.pop() {
            let mut child = widget.first_child();
            while let Some(next) = child {
                child = next.next_sibling();
                pending.push(next);
            }
            let controllers = widget.observe_controllers();
            for index in 0..controllers.n_items() {
                let Some(source) = controllers.item(index).and_downcast::<gtk::DragSource>() else {
                    continue;
                };
                let weak = Rc::downgrade(&pager);
                let area = overlay.downgrade();
                source.connect_drag_begin(move |_, _| {
                    if let (Some(pager), Some(area)) = (weak.upgrade(), area.upgrade()) {
                        pager.begin(area.width());
                    }
                });
                let weak = Rc::downgrade(&pager);
                source.connect_drag_end(move |_, _, _| {
                    if let Some(pager) = weak.upgrade() {
                        pager.end();
                    }
                });
            }
        }
    }
    let sync = {
        // Carousel owns this callback. Indicator click callbacks and the
        // pager reference Carousel, so strong captures would retain the grid.
        let pager = Rc::downgrade(&pager);
        move |page: u32| {
            if let Some(pager) = pager.upgrade() {
                pager.sync(page);
            }
        }
    };
    sync(0);
    carousel.connect_page_changed(sync);
    let motion = gtk::DropControllerMotion::new();
    {
        let pager = pager.clone();
        motion.connect_enter(move |m, _, _| {
            let width = m.widget().map_or(0, |w| w.width());
            pager.begin(width);
            // A drag entering at an edge bumps it at once, as a motion
            // there would; never at the (0, 0) GTK reports for enter.
            if let Some(x) = drop_enter_x(m) {
                pager.motion(x, width);
            }
        });
    }
    {
        let pager = pager.clone();
        motion.connect_motion(move |m, x, _| {
            let width = m.widget().map_or(0, |w| w.width());
            // A drop can start over a descendant before this overlay
            // observes its initial crossing. Motion still proves that
            // a drag is present, so initialize the page hints here too.
            if !pager.dragging.get() {
                pager.begin(width);
            }
            pager.motion(x, width);
        });
    }
    motion.connect_leave(move |_| pager.end());
    overlay.add_controller(motion);
    // PageUp / PageDown, as GNOME's grid binds them. In the capture
    // phase: a page's FlowBox binds these keys to its own cursor.
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    {
        let carousel = carousel.clone();
        keys.connect_key_pressed(move |_, key, _, _| match key {
            gtk::gdk::Key::Page_Down => {
                carousel.step(1);
                gtk::glib::Propagation::Stop
            }
            gtk::gdk::Key::Page_Up => {
                carousel.step(-1);
                gtk::glib::Propagation::Stop
            }
            // Home / End: the first / last page (appDisplay.js).
            gtk::gdk::Key::Home | gtk::gdk::Key::End => {
                let last = carousel.n_pages().saturating_sub(1);
                carousel.scroll_to(edge_page(key, last), true);
                gtk::glib::Propagation::Stop
            }
            _ => gtk::glib::Propagation::Proceed,
        });
    }
    column.add_controller(keys);
    column.upcast()
}

/// The page Home or End jumps to, given the index of the last page.
fn edge_page(key: gtk::gdk::Key, last: u32) -> u32 {
    if key == gtk::gdk::Key::Home {
        0
    } else {
        last
    }
}

/// GNOME's page switching during a drag (appDisplay.js): bumping the
/// pointer within 20px of the grid's edge turns the page at once, and
/// hovering a page hint turns it after a second; either repeats every
/// second while the pointer stays.
struct DragPager {
    carousel: crate::grid_pager::GridPager,
    previous_hint: PageHint,
    next_hint: PageHint,
    previous: gtk::Button,
    next: gtk::Button,
    dragging: Cell<bool>,
    /// The arrows' and hints' fades: previous, next, previous hint,
    /// next hint.
    fades: [Rc<crate::grid_animation::Slot>; 4],
    initial: RefCell<Option<glib::SourceId>>,
    repeat: RefCell<Option<glib::SourceId>>,
    /// Where the pointer last bumped the edge (-1: not since leaving).
    overshoot: Cell<f64>,
}

/// `DRAG_PAGE_SWITCH_IMMEDIATELY_THRESHOLD_PX`.
const DRAG_EDGE_PX: f64 = 20.0;
/// `DRAG_PAGE_SWITCH_INITIAL_TIMEOUT` and `_REPEAT_TIMEOUT`.
const DRAG_PAGE_SWITCH: std::time::Duration = std::time::Duration::from_millis(1000);

impl DragPager {
    fn page(&self) -> u32 {
        self.carousel.page()
    }

    /// Arrows outside a drag, hints (where a page lies) during one,
    /// each fading in and out over 200 ms (_syncPageIndicatorsVisibility).
    fn sync(&self, page: u32) {
        use crate::grid_animation::fade_visible;
        let before = page > 0;
        let after = page + 1 < self.carousel.n_pages();
        let dragging = self.dragging.get();
        if std::env::var_os("TUNA_GRID_TRACE").is_some() {
            eprintln!(
                "tuna-grid: pager sync page={page} pages={} dragging={dragging} before={before} after={after}",
                self.carousel.n_pages()
            );
        }
        let [previous, next, previous_hint, next_hint] = &self.fades;
        fade_visible(
            self.previous.upcast_ref(),
            previous,
            "page-arrow",
            before && !dragging,
            true,
        );
        fade_visible(
            self.next.upcast_ref(),
            next,
            "page-arrow",
            after && !dragging,
            true,
        );
        fade_visible(
            self.previous_hint.upcast_ref(),
            previous_hint,
            "page-hint",
            before && dragging,
            false,
        );
        fade_visible(
            self.next_hint.upcast_ref(),
            next_hint,
            "page-hint",
            after && dragging,
            false,
        );
        if dragging {
            if before {
                self.preview(&self.previous_hint, page - 1, -1.0);
            }
            if after {
                self.preview(&self.next_hint, page + 1, 1.0);
            }
        }
    }

    fn preview(&self, hint: &PageHint, page: u32, direction: f64) {
        while let Some(child) = hint.first_child() {
            hint.remove(&child);
        }
        let Some(flow) = self
            .carousel
            .nth_page(page)
            .and_then(|page| page.downcast::<gtk::FlowBox>().ok())
        else {
            return;
        };
        let width = hint.width().max(hint.width_request());
        let mut tiles = Vec::new();
        let mut child = flow.first_child();
        while let Some(tile) = child {
            child = tile.next_sibling();
            let Some(widget) = tile
                .downcast::<gtk::FlowBoxChild>()
                .ok()
                .and_then(|tile| tile.child())
            else {
                continue;
            };
            let Some(point) = widget.compute_point(&flow, &gtk::graphene::Point::new(0.0, 0.0))
            else {
                continue;
            };
            tiles.push((widget, point));
        }
        // FlowBox centers its columns, leaving a gutter wider than the
        // 10% hint. Crop from the first/last actual tile, rather than
        // showing that empty page margin instead of neighboring icons.
        let crop = if direction < 0.0 {
            tiles.iter().fold(0.0_f64, |edge, (widget, point)| {
                edge.max(f64::from(point.x()) + f64::from(widget.width()))
            }) - f64::from(width)
        } else {
            tiles
                .iter()
                .map(|(_, point)| f64::from(point.x()))
                .reduce(f64::min)
                .unwrap_or(0.0)
        }
        .max(0.0);
        // The hint slides in: pure motion, so fade-only snaps it too.
        let enabled = crate::motion::current().allows_motion();
        let mut actors = Vec::new();
        for (widget, point) in tiles {
            let x = f64::from(point.x()) - crop;
            let y = f64::from(point.y());
            if x + f64::from(widget.width()) <= 0.0 || x >= f64::from(width) {
                continue;
            }
            let picture = gtk::Picture::for_paintable(&gtk::WidgetPaintable::new(Some(&widget)));
            picture.set_size_request(widget.width(), widget.height());
            picture.set_can_target(false);
            if let Some(name) = widget.tooltip_text() {
                picture.update_property(&[gtk::accessible::Property::Label(&name)]);
            }
            hint.put(
                &picture,
                x + if enabled {
                    direction * f64::from(width)
                } else {
                    0.0
                },
                y,
            );
            actors.push((picture, x, y));
        }
        if !enabled {
            return;
        }
        let hint = hint.clone();
        let started = std::time::Instant::now();
        glib::timeout_add_local(std::time::Duration::from_millis(16), move || {
            if !hint.is_visible() {
                return glib::ControlFlow::Break;
            }
            let policy = crate::motion::current();
            let progress = if policy.allows_motion() {
                (started.elapsed().as_secs_f64() * 1000.0 / policy.adjust_ms(150.0)).min(1.0)
            } else {
                1.0
            };
            let remaining = (1.0 - progress).powi(3);
            for (actor, x, y) in &actors {
                if actor.parent().as_ref() != Some(hint.upcast_ref()) {
                    return glib::ControlFlow::Break;
                }
                hint.move_(actor, x + direction * f64::from(width) * remaining, *y);
            }
            if progress == 1.0 {
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }

    fn begin(&self, width: i32) {
        if std::env::var_os("TUNA_GRID_TRACE").is_some() {
            eprintln!("tuna-shell-gtk: grid pager drag entered width={width}");
        }
        // The pager's own swipes and wheel paging would compete with
        // the drag pager during a tile DnD, moving to the neighboring
        // page while the user is only dragging across tiles and
        // changing which hint is shown. They return once the drag ends;
        // edge paging while dragging is owned by this pager below.
        self.carousel.set_interactive(false);
        // A tenth of the grid each (PAGE_PREVIEW_RATIO / 2).
        let w = (f64::from(width) * 0.1) as i32;
        self.previous_hint.set_size_request(w, -1);
        self.next_hint.set_size_request(w, -1);
        self.dragging.set(true);
        self.sync(self.page());
    }

    fn end(&self) {
        if std::env::var_os("TUNA_GRID_TRACE").is_some() {
            eprintln!("tuna-shell-gtk: grid pager drag left");
        }
        self.reset();
        self.dragging.set(false);
        self.carousel.set_interactive(true);
        self.previous_hint.remove_css_class("dnd");
        self.next_hint.remove_css_class("dnd");
        self.sync(self.page());
    }

    fn reset(&self) {
        if let Some(id) = self.initial.borrow_mut().take() {
            id.remove();
        }
        if let Some(id) = self.repeat.borrow_mut().take() {
            id.remove();
        }
        self.overshoot.set(-1.0);
    }

    fn turn_and_repeat(self: &Rc<Self>, step: i32) {
        self.carousel.step(step);
        if let Some(id) = self.repeat.borrow_mut().take() {
            id.remove();
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local(DRAG_PAGE_SWITCH, move || match weak.upgrade() {
            Some(pager) => {
                pager.carousel.step(step);
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
        *self.repeat.borrow_mut() = Some(id);
    }

    fn motion(self: &Rc<Self>, x: f64, width: i32) {
        if std::env::var_os("TUNA_GRID_TRACE").is_some() {
            eprintln!(
                "tuna-grid: pager motion x={x:.0} width={width} page={}",
                self.page()
            );
        }
        let width = f64::from(width);
        // 1) The edge: at once (_dragMaybeSwitchPageImmediately).
        if x > DRAG_EDGE_PX && x < width - DRAG_EDGE_PX {
            let last = self.overshoot.get();
            if last >= 0.0 && (last - x).abs() > DRAG_EDGE_PX {
                self.reset();
            }
        } else if let Some(step) = drag_edge_transition(self.overshoot.get(), x, width) {
            self.reset();
            self.turn_and_repeat(step);
            self.overshoot.set(x);
            return;
        } else {
            return;
        }
        // 2) A hint: after a second (_maybeSetupDragPageSwitchInitialTimeout).
        let over_previous =
            self.previous_hint.is_visible() && x < f64::from(self.previous_hint.width());
        let over_next =
            self.next_hint.is_visible() && x > width - f64::from(self.next_hint.width());
        for (hint, over) in [
            (&self.previous_hint, over_previous),
            (&self.next_hint, over_next),
        ] {
            if over {
                hint.add_css_class("dnd");
            } else {
                hint.remove_css_class("dnd");
            }
        }
        if !over_previous && !over_next {
            if self.overshoot.get() < 0.0 {
                self.reset();
            }
            return;
        }
        if self.initial.borrow().is_some() || self.repeat.borrow().is_some() {
            return;
        }
        let step = if over_previous { -1 } else { 1 };
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(DRAG_PAGE_SWITCH, move || {
            if let Some(pager) = weak.upgrade() {
                pager.initial.borrow_mut().take();
                pager.turn_and_repeat(step);
            }
        });
        *self.initial.borrow_mut() = Some(id);
    }
}

// Motion events may jump directly between edges. In that case the old
// repeating timer must change direction even without an interior event.
fn drag_edge_transition(previous: f64, x: f64, width: f64) -> Option<i32> {
    let edge = |position: f64| {
        if position <= DRAG_EDGE_PX {
            Some(-1)
        } else if position >= width - DRAG_EDGE_PX {
            Some(1)
        } else {
            None
        }
    };
    let next = edge(x)?;
    if previous < 0.0 || edge(previous) != Some(next) {
        Some(next)
    } else {
        None
    }
}

/// Shared local-drag ownership includes tiles created in the folder dialog.
fn guard_drag_source(source: &gtk::DragSource, dragging: &Rc<Cell<bool>>) {
    let active = dragging.clone();
    source.connect_drag_begin(move |_, _| active.set(true));
    let active = dragging.clone();
    source.connect_drag_end(move |_, _, _| active.set(false));
}

/// The pointer's x in the widget of `motion` when a drag enters it.
/// GDK emits every drag-enter event at (0, 0) (`gdk_drop_emit_enter_event`),
/// so DropControllerMotion's enter coordinates are not the pointer's;
/// read the drop device's position, which Wayland's wl_data_device.enter
/// set. `None` while that position belongs to another surface.
fn drop_enter_x(motion: &gtk::DropControllerMotion) -> Option<f64> {
    let widget = motion.widget()?;
    let native = widget.native()?;
    let (surface, x, y) = motion.drop()?.device().surface_at_position();
    if surface? != native.surface()? {
        return None;
    }
    let (dx, dy) = native.surface_transform();
    let point = gtk::graphene::Point::new((x - dx) as f32, (y - dy) as f32);
    Some(f64::from(native.compute_point(&widget, &point)?.x()))
}
/// Make `widget` a drag source of `text`, the widget itself as the
/// icon (GNOME drags the tile).
fn drag_source(widget: &impl IsA<gtk::Widget>, text: String) -> gtk::DragSource {
    let source = gtk::DragSource::new();
    source.set_actions(gtk::gdk::DragAction::MOVE);
    source.set_content(Some(&gtk::gdk::ContentProvider::for_value(
        &text.to_value(),
    )));
    // The widget owns its controller; the callback must not own the widget.
    let w = widget.clone().upcast::<gtk::Widget>().downgrade();
    let slot = Rc::new(crate::grid_animation::Slot::default());
    {
        let slot = slot.clone();
        source.connect_drag_begin(move |source, _| {
            let Some(w) = w.upgrade() else { return };
            if std::env::var_os("TUNA_GRID_TRACE").is_some() {
                eprintln!("tuna-shell-gtk: app tile drag started");
            }
            // The icon is the tile as it was: the tile itself fades.
            let paintable = gtk::WidgetPaintable::new(Some(&w)).current_image();
            source.set_icon(Some(&paintable), w.width() / 2, w.height() / 2);
            scale_and_fade(&w, &slot, true);
        });
    }
    let w = widget.clone().upcast::<gtk::Widget>().downgrade();
    source.connect_drag_end(move |_, _, _| {
        if let Some(w) = w.upgrade() {
            scale_and_fade(&w, &slot, false);
        }
    });
    widget.add_controller(source.clone());
    source
}

/// GNOME's scaleAndFade (a dragged icon shrinks to half and fades from
/// its place) and undoScaleAndFade.
fn scale_and_fade(tile: &gtk::Widget, slot: &Rc<crate::grid_animation::Slot>, away: bool) {
    use crate::grid_animation as anim;
    let Some(zoom) = tile.first_child().and_downcast::<anim::Zoom>() else {
        return;
    };
    let policy = anim::motion();
    let (from_scale, from_alpha) = (zoom.scale().0, zoom.alpha());
    let (to_scale, to_alpha) = if away { (0.5, 0.0) } else { (1.0, 1.0) };
    let total = if tile.is_mapped() {
        anim::ICON_SCALE
            .end_ms(policy)
            .max(anim::ICON_FADE.end_ms(policy))
    } else {
        0.0
    };
    let weak = zoom.downgrade();
    slot.start(
        &zoom,
        if away {
            "scale-and-fade"
        } else {
            "undo-scale-and-fade"
        },
        total,
        move |elapsed| {
            if let Some(zoom) = weak.upgrade() {
                zoom.set_look(
                    anim::lerp(from_scale, to_scale, anim::ICON_SCALE.at(elapsed, policy)),
                    anim::lerp(from_alpha, to_alpha, anim::ICON_FADE.at(elapsed, policy)),
                );
            }
        },
        || {},
    );
}

/// pageIndicators.js _updateIndicator on page dot `index` with the
/// pages drawn at `position`: its stored (scale, opacity, hover, pressed).
/// A disposed button with no drawing child has no sample.
fn sync_page_dot(
    button: &gtk::Button,
    index: usize,
    position: f64,
) -> Option<(f64, f64, bool, bool)> {
    let flags = button.state_flags();
    let hover = flags.contains(gtk::StateFlags::PRELIGHT);
    let pressed = flags.contains(gtk::StateFlags::ACTIVE);
    let (scale, opacity) = crate::grid_animation::page_dot_look(position, index, hover, pressed);
    let look = button
        .child()
        .and_downcast::<crate::grid_animation::Zoom>()?;
    look.set_look(scale, opacity);
    // Trace what snapshot() will read, not the intended values: a setter
    // defect must not be hidden by logging its inputs.
    Some((look.scale().0, look.alpha(), hover, pressed))
}

/// Accept a dropped string on `widget`: `act` edits the folders and
/// returns the overview to rebuild (or `None` to refuse the drop).
fn on_drop(
    widget: &impl IsA<gtk::Widget>,
    act: impl Fn(&str, crate::logic::DropEdge) -> Option<std::rc::Weak<RefCell<OverviewUi>>> + 'static,
) {
    let target = gtk::DropTarget::new(gtk::glib::Type::STRING, gtk::gdk::DragAction::MOVE);
    target.connect_drop(move |t, value, x, _| {
        let Ok(text) = value.get::<String>() else {
            return false;
        };
        let width = t.widget().map_or(0, |w| w.width());
        let edge = crate::logic::drop_edge(x, f64::from(width));
        let Some(ui) = act(&text, edge) else {
            return false;
        };
        // Rebuilt after the drop finishes: the tiles go away with it.
        gtk::glib::idle_add_local_once(move || {
            if let Some(ui) = ui.upgrade() {
                OverviewUi::rebuild_grid(&ui);
            }
        });
        true
    });
    widget.add_controller(target);
}

/// The first monitor's logical size (1280x800 before one is known).
fn primary_monitor_size() -> (i32, i32) {
    gtk::gdk::Display::default()
        .and_then(|d| d.monitors().item(0))
        .and_downcast::<gtk::gdk::Monitor>()
        .map(|m| (m.geometry().width(), m.geometry().height()))
        .unwrap_or((1280, 800))
}

/// The app grid layer's top margin below the bar on a monitor
/// `monitor_height` tall: under the compositor's workspace strip, which
/// grows with the work area (GNOME 51's `SMALL_WORKSPACE_RATIO`).
fn app_grid_margin(monitor_height: i32) -> i32 {
    let work_height = monitor_height - tuna_shell_control::PANEL_HEIGHT as i32;
    tuna_shell_control::app_grid::grid_top(work_height)
}

/// The content-wide dash (#503): its surface is as wide as its tiles, up
/// to the monitor's width, rather than spanning the monitor.
fn dash_fit_width(natural: i32, monitor_width: i32) -> i32 {
    natural.min(monitor_width)
}

/// Where a dash icon at `icon` (relative to the dash) is on screen. The
/// dash's bottom-anchored layer surface is centered on its `monitor`
/// (x, y, width, height) 12 px above the bottom edge, so a dash narrower
/// than the monitor starts at half the difference.
fn dash_icon_origin(
    monitor: (i32, i32, i32, i32),
    dash: (i32, i32),
    icon: (f32, f32),
) -> (i32, i32) {
    let (monitor_x, monitor_y, monitor_width, monitor_height) = monitor;
    (
        monitor_x + (monitor_width - dash.0) / 2 + icon.0.round() as i32,
        monitor_y + monitor_height - dash.1 - 12 + icon.1.round() as i32,
    )
}

/// `org.tuna.shell.search fuzzy-app-search`: Fuzzy Application Search's
/// ranking (docs/extension-ports.md). Off by default, as GNOME has none;
/// an image such as Ohio turns it on for its Dakota heritage. Read live,
/// so a change applies to the next query.
fn fuzzy_app_search() -> bool {
    thread_local! {
        static SETTINGS: Option<gio::Settings> = crate::settings("org.tuna.shell.search");
    }
    SETTINGS.with(|s| s.as_ref().is_some_and(|s| s.boolean("fuzzy-app-search")))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GridSearchAction {
    None,
    Hide,
    Restore,
}

/// Whether search suspends a visible app grid or clearing search restores it.
/// Any active query fades the grid out (from wherever an in-flight fade left
/// it); clearing the query while Show Apps stays active fades it back in,
/// also part way through the fade-out.
fn grid_action_for_search(
    open: bool,
    apps_shown: bool,
    grid_visible: bool,
    was_searching: bool,
    search_active: bool,
) -> GridSearchAction {
    if search_active {
        if grid_visible || apps_shown {
            GridSearchAction::Hide
        } else {
            GridSearchAction::None
        }
    } else if open && apps_shown && (was_searching || !grid_visible) {
        GridSearchAction::Restore
    } else {
        GridSearchAction::None
    }
}

#[cfg(test)]
mod dash_fit_tests {
    use super::{app_grid_margin, dash_fit_width, dash_icon_origin};

    #[test]
    fn the_app_grid_starts_below_the_workspace_strip() {
        // GNOME 51's 232 on 1280x800 (32 px bar + 200).
        assert_eq!(app_grid_margin(800), 200);
        // himachal, 1920x1200 at scale 1: the compositor's strip ends at
        // 277, so the grid starts at 292, not 232 under it.
        assert_eq!(app_grid_margin(1200), 260);
        // Short screens: the strip shrinks and the grid moves up.
        assert_eq!(app_grid_margin(720), 188);
        assert_eq!(app_grid_margin(768), 195);
    }

    #[test]
    fn the_dash_is_as_wide_as_its_tiles_up_to_the_monitor() {
        assert_eq!(dash_fit_width(100, 1280), 100);
        assert_eq!(dash_fit_width(420, 1280), 420);
        assert_eq!(dash_fit_width(1600, 1280), 1280);
    }

    #[test]
    fn icons_of_a_content_wide_dash_sit_in_the_centered_surface() {
        // A 100 px dash (Show Apps alone) on a 1280x800 monitor right of a
        // 1920 px one: the surface starts 590 px into the monitor.
        assert_eq!(
            dash_icon_origin((1920, 0, 1280, 800), (100, 76), (12.4, 8.6)),
            (1920 + 590 + 12, 800 - 76 - 12 + 9)
        );
        // A dash as wide as the monitor starts at its left edge.
        assert_eq!(
            dash_icon_origin((0, 0, 1280, 800), (1280, 76), (640.0, 8.0)),
            (640, 720)
        );
    }
}

#[cfg(test)]
mod search_surface_tests {
    use super::*;

    /// The startup animation sizes the search fall from the search
    /// column's natural height (`play_startup`), while the layer
    /// surface takes its minimum height (`set_default_size(1, 1)` on
    /// open). The two agree only if the column's minimum height is
    /// its natural height: a single-line entry's height is fixed, so
    /// it is, but a theme or widget change that made them differ would
    /// put the 0 ms frame back below the monitor (the proof's
    /// `search not above monitor`).
    #[test]
    fn the_search_columns_minimum_height_is_its_natural_height() {
        if !crate::grid_animation::gtk_zoom_tests::grid_zoom_admitted() {
            return;
        }
        assert!(std::env::var_os("WAYLAND_DISPLAY").is_none());
        gtk::init().expect("actual GTK display required");
        let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let entry = gtk::SearchEntry::new();
        entry.set_placeholder_text(Some("Type to search"));
        entry.set_width_request(370);
        entry.set_halign(gtk::Align::Center);
        let results = gtk::Box::new(gtk::Orientation::Horizontal, 30);
        results.set_halign(gtk::Align::Center);
        results.set_visible(false);
        let provider_box = gtk::Box::new(gtk::Orientation::Vertical, 12);
        provider_box.set_halign(gtk::Align::Center);
        provider_box.set_visible(false);
        column.append(&entry);
        column.append(&results);
        column.append(&provider_box);
        let (min_h, nat_h, _, _) = column.measure(gtk::Orientation::Vertical, -1);
        assert_eq!(
            min_h, nat_h,
            "search column height: minimum must be natural"
        );
        assert!(nat_h > 0, "search column has a height");
        let (min_w, _, _, _) = column.measure(gtk::Orientation::Horizontal, -1);
        assert_eq!(min_w, 370, "search column width follows the entry request");
    }
}

#[cfg(test)]
mod gtk_page_dot_tests {
    use super::*;

    #[test]
    fn actual_gtk_page_dot_samples_observe_stored_look() {
        if !crate::grid_animation::gtk_zoom_tests::grid_zoom_admitted() {
            return;
        }
        assert!(std::env::var_os("WAYLAND_DISPLAY").is_none());
        gtk::init().expect("actual GTK display required");
        for index in 0..2 {
            let look =
                crate::grid_animation::Zoom::new(&gtk::Box::new(gtk::Orientation::Vertical, 0));
            let button = gtk::Button::builder().child(&look).build();
            for flags in [
                gtk::StateFlags::NORMAL,
                gtk::StateFlags::PRELIGHT,
                gtk::StateFlags::PRELIGHT | gtk::StateFlags::ACTIVE,
            ] {
                button.unset_state_flags(gtk::StateFlags::PRELIGHT | gtk::StateFlags::ACTIVE);
                button.set_state_flags(flags, false);
                for position in [0.0, 0.15, 0.5, 0.875, 1.0] {
                    let (scale, opacity, hover, pressed) =
                        sync_page_dot(&button, index, position).expect("live page dot");
                    let expected =
                        crate::grid_animation::page_dot_look(position, index, hover, pressed);
                    assert_eq!((scale, opacity), expected, "dot {index} at {position}");
                    assert_eq!(look.scale(), (scale, scale), "observed stored scale");
                    assert_eq!(look.alpha(), opacity, "observed stored opacity");
                }
            }
            button.set_child(gtk::Widget::NONE);
            assert_eq!(sync_page_dot(&button, index, 0.5), None);
        }
        println!("GRID-PAGE-DOTS pass samples observe stored scale/opacity through page, hover and pressed updates; no sample for disposed drawing");
    }
}

#[cfg(test)]
mod swipe_chrome_tests {
    use super::{swipe_chrome, SwipeChrome};

    /// GNOME shows the overview, its search entry and dash at full from
    /// the first non-zero progress (overview.js `_gestureUpdate`), and
    /// hides it when a release has eased back to the desktop.
    #[test]
    fn a_held_swipe_shows_the_search_entry_and_dash() {
        for state in [0.001, 0.2, 0.4, 1.0] {
            assert_eq!(swipe_chrome(state, None), SwipeChrome::Show, "{state}");
        }
        assert_eq!(swipe_chrome(0.0, None), SwipeChrome::Keep);
        assert_eq!(swipe_chrome(0.0, Some(250.0)), SwipeChrome::Hide(250.0));
        // Released into the overview: opening it takes over.
        assert_eq!(swipe_chrome(1.0, Some(250.0)), SwipeChrome::Keep);
    }
}

#[cfg(test)]
mod drag_edge_tests {
    use super::drag_edge_transition;

    #[test]
    fn direct_opposite_edge_motion_retargets_the_repeat() {
        assert_eq!(drag_edge_transition(0.0, 1274.0, 1280.0), Some(1));
        assert_eq!(drag_edge_transition(1274.0, 0.0, 1280.0), Some(-1));
    }

    #[test]
    fn first_edge_starts_once_and_same_edge_keeps_its_timer() {
        assert_eq!(drag_edge_transition(-1.0, 0.0, 1280.0), Some(-1));
        assert_eq!(drag_edge_transition(-1.0, 1274.0, 1280.0), Some(1));
        assert_eq!(drag_edge_transition(0.0, 6.0, 1280.0), None);
        assert_eq!(drag_edge_transition(1274.0, 1279.0, 1280.0), None);
    }

    #[test]
    fn interior_motion_does_not_start_edge_paging() {
        assert_eq!(drag_edge_transition(-1.0, 640.0, 1280.0), None);
        assert_eq!(drag_edge_transition(0.0, 640.0, 1280.0), None);
    }
}

#[cfg(test)]
mod app_activation_tests {
    use super::{activate_app, item_windows, Activation, AppEntry, OverviewActions, WindowApp};
    use std::cell::RefCell;
    use tuna_shell_host::model::{ShellModel, WindowEntry};

    #[derive(Default)]
    struct Actions {
        windows: RefCell<Vec<(u64, Option<String>)>>,
        events: RefCell<Vec<String>>,
        /// `launch_started` calls: the event before each, and the app id.
        started: RefCell<Vec<(Option<String>, String)>>,
        /// The workspaces and focus history, for the tests that use them.
        model: RefCell<ShellModel>,
    }
    impl OverviewActions for Actions {
        fn on_this_workspace(&self, id: u64) -> bool {
            self.model.borrow().is_here(id)
        }
        fn raise_order(&self, windows: Vec<u64>) -> Vec<u64> {
            self.model.borrow().raise_order(windows)
        }
        fn mru(&self) -> Vec<u64> {
            self.model.borrow().mru_order().to_vec()
        }
        fn running(&self) -> Vec<(u64, Option<String>)> {
            self.windows.borrow().clone()
        }
        fn activate_window(&self, id: u64) {
            self.events.borrow_mut().push(format!("activate:{id}"));
        }
        fn close_overview(&self) {
            self.events.borrow_mut().push("close".into());
        }
        fn launch_started(&self, app_id: &str) {
            let before = self.events.borrow().last().cloned();
            self.started.borrow_mut().push((before, app_id.to_owned()));
        }
        fn set_search(&self, _: bool) {}
        fn set_app_grid(&self, _: bool) {}
        fn open_overview(&self) {}
        fn window_title(&self, _: u64) -> String {
            String::new()
        }
        fn close_window(&self, id: u64) {
            self.events.borrow_mut().push(format!("close-window:{id}"));
        }
    }
    impl Actions {
        fn push(&self, event: &str) {
            self.events.borrow_mut().push(event.into());
        }
        fn take(&self) -> Vec<String> {
            std::mem::take(&mut *self.events.borrow_mut())
        }
    }
    fn entry(id: &str) -> AppEntry {
        AppEntry {
            app_id: id.into(),
            name: "Disks".into(),
            generic_name: None,
            keywords: Vec::new(),
            argv: vec!["gnome-disks".into()],
            icon: None,
            categories: Vec::new(),
            new_window: Default::default(),
            terminal: false,
            startup_wm_class: None,
        }
    }
    /// Activate with a spawn that records what it was asked for and a
    /// tile that records its launch zoom.
    fn activate(
        actions: &Actions,
        entry: &AppEntry,
        new_window_requested: bool,
    ) -> std::io::Result<Activation> {
        activate_app(
            actions,
            entry,
            new_window_requested,
            |actual, activation| {
                assert_eq!(actual.argv, [std::ffi::OsString::from("gnome-disks")]);
                actions.push(match activation {
                    Activation::Launch => "launch",
                    Activation::NewWindow => "new-window",
                    Activation::Raise(_) => panic!("a raise must not spawn"),
                });
                Ok(())
            },
            |activation| {
                if activation.zooms() {
                    actions.push("zoom");
                }
            },
        )
    }
    const DISKS: &str = "org.gnome.DiskUtility.desktop";

    #[test]
    fn the_plan_follows_app_icon_activate() {
        // STOPPED: app.activate() launches, Ctrl or not.
        assert_eq!(Activation::plan(None, false, true), Activation::Launch);
        assert_eq!(Activation::plan(None, true, true), Activation::Launch);
        assert_eq!(Activation::plan(None, true, false), Activation::Launch);
        // RUNNING: raise, unless Ctrl/middle asks for a window it can open.
        assert_eq!(Activation::plan(Some(3), false, true), Activation::Raise(3));
        assert_eq!(Activation::plan(Some(3), true, true), Activation::NewWindow);
        assert_eq!(Activation::plan(Some(3), true, false), Activation::Raise(3));
        // Only a launch or a new window zooms (animateLaunch).
        assert!(Activation::Launch.zooms());
        assert!(Activation::NewWindow.zooms());
        assert!(!Activation::Raise(3).zooms());
    }

    #[test]
    fn a_stopped_app_launches_with_the_zoom_even_with_ctrl() {
        let actions = Actions::default();
        for new_window in [false, true] {
            let result = activate(&actions, &entry(DISKS), new_window).unwrap();
            assert_eq!(result, Activation::Launch);
            assert_eq!(actions.take(), ["launch", "zoom", "close"]);
        }
    }

    #[test]
    fn exact_running_app_activates_before_close_without_spawning_or_zooming() {
        let actions = Actions::default();
        *actions.windows.borrow_mut() = vec![
            (4, Some("org.tuna.VmInput".into())),
            (1, Some("org.gnome.DiskUtility".into())),
        ];
        for id in [DISKS, "org.gnome.DiskUtility"] {
            let result = activate(&actions, &entry(id), false).unwrap();
            assert_eq!(result, Activation::Raise(1));
            assert_eq!(actions.take(), ["activate:1", "close"]);
        }
    }

    #[test]
    fn ctrl_or_middle_on_a_running_app_opens_a_new_window_with_the_zoom() {
        let actions = Actions::default();
        *actions.windows.borrow_mut() = vec![(1, Some("org.gnome.DiskUtility".into()))];
        let result = activate(&actions, &entry(DISKS), true).unwrap();
        assert_eq!(result, Activation::NewWindow);
        assert_eq!(actions.take(), ["new-window", "zoom", "close"]);
    }

    #[test]
    fn ctrl_on_a_running_single_main_window_app_raises_it() {
        let actions = Actions::default();
        *actions.windows.borrow_mut() = vec![(1, Some("org.gnome.DiskUtility".into()))];
        let mut single = entry(DISKS);
        single.new_window.single_main_window = Some(true);
        let result = activate(&actions, &single, true).unwrap();
        assert_eq!(result, Activation::Raise(1));
        assert_eq!(actions.take(), ["activate:1", "close"]);
        // SingleMainWindow=false still opens one.
        single.new_window.single_main_window = Some(false);
        let result = activate(&actions, &single, true).unwrap();
        assert_eq!(result, Activation::NewWindow);
        assert_eq!(actions.take(), ["new-window", "zoom", "close"]);
    }

    #[test]
    fn removed_or_mismatched_app_falls_back_only_to_original_launcher() {
        let actions = Actions::default();
        for windows in [
            vec![],
            vec![(1, None)],
            vec![(1, Some("org.gnome.DiskUtility.Other".into()))],
            vec![(1, Some("org.gnome.diskutility".into()))],
            vec![(1, Some("Disks".into()))],
        ] {
            *actions.windows.borrow_mut() = windows;
            activate_app(
                &actions,
                &entry(DISKS),
                false,
                |actual, activation| {
                    assert_eq!(activation, Activation::Launch);
                    assert_eq!(actual.app_id, DISKS);
                    assert_eq!(actual.argv, [std::ffi::OsString::from("gnome-disks")]);
                    actions.push("launch");
                    Ok(())
                },
                |_| {},
            )
            .unwrap();
            assert_eq!(actions.take(), ["launch", "close"]);
        }
    }

    #[test]
    fn next_activation_uses_fresh_window_snapshot_not_render_time_identity() {
        let actions = Actions::default();
        let entry = entry(DISKS);
        for id in [1, 7] {
            *actions.windows.borrow_mut() = vec![(id, Some("org.gnome.DiskUtility".into()))];
            activate(&actions, &entry, false).unwrap();
        }
        actions.windows.borrow_mut().clear();
        activate(&actions, &entry, false).unwrap();
        assert_eq!(
            actions.take(),
            [
                "activate:1",
                "close",
                "activate:7",
                "close",
                "launch",
                "zoom",
                "close"
            ]
        );
    }

    #[test]
    fn multiple_exact_matches_use_the_same_lowest_id_as_the_dash() {
        let actions = Actions::default();
        *actions.windows.borrow_mut() = vec![
            (7, Some("org.gnome.DiskUtility".into())),
            (1, Some("org.gnome.DiskUtility".into())),
        ];
        activate(&actions, &entry(DISKS), false).unwrap();
        assert_eq!(actions.take(), ["activate:1", "close"]);
    }

    /// Files has window 3 on workspace 1, used last, and window 5 on the
    /// active workspace 0.
    fn split_across_workspaces() -> Actions {
        let actions = Actions::default();
        let app = Some("org.gnome.DiskUtility".to_owned());
        *actions.windows.borrow_mut() = vec![(3, app.clone()), (5, app)];
        actions.model.borrow_mut().apply_window_list(
            vec![
                WindowEntry::new(3, "away", false).with_workspace(1),
                WindowEntry::new(5, "here", false),
            ],
            vec![0, 1],
        );
        assert_eq!(actions.mru(), [3, 5]);
        actions
    }

    #[test]
    fn a_tile_raises_the_window_on_the_active_workspace() {
        let actions = split_across_workspaces();
        activate(&actions, &entry(DISKS), false).unwrap();
        assert_eq!(actions.take(), ["activate:5", "close"]);
        // With none here, activating goes to the window.
        actions.model.borrow_mut().set_active_workspace(2);
        activate(&actions, &entry(DISKS), false).unwrap();
        assert_eq!(actions.take(), ["activate:3", "close"]);
    }

    #[test]
    fn a_dash_item_lists_the_active_workspace_windows_first() {
        let actions = split_across_workspaces();
        let app = WindowApp::of(3, Some("org.gnome.DiskUtility"));
        assert_eq!(item_windows(&actions, None, Some(&app)), [5, 3]);
        actions.model.borrow_mut().set_active_workspace(2);
        assert_eq!(item_windows(&actions, None, Some(&app)), [3, 5]);
    }

    #[test]
    fn windows_without_an_app_share_an_item_by_app_id() {
        let actions = Actions::default();
        *actions.windows.borrow_mut() = vec![
            (1, Some("tool".into())),
            (2, None),
            (3, Some("tool".into())),
            (4, Some(String::new())),
            (5, Some("other".into())),
        ];
        let items = |window, app_id| {
            let app = WindowApp::of(window, app_id);
            (app.key(), item_windows(&actions, None, Some(&app)))
        };
        let tool = ("windows:tool".to_owned(), vec![1, 3]);
        assert_eq!(items(1, Some("tool")), tool);
        assert_eq!(items(3, Some("tool")), tool);
        // Nothing says that windows without an app id belong together.
        assert_eq!(items(2, None), ("window:2".to_owned(), vec![2]));
        assert_eq!(items(4, Some("")), ("window:4".to_owned(), vec![4]));
        // The item follows its windows as they come and go.
        let tool = WindowApp::of(1, Some("tool"));
        actions.windows.borrow_mut().remove(0);
        assert_eq!(item_windows(&actions, None, Some(&tool)), [3]);
    }

    #[test]
    fn empty_or_repeated_desktop_suffix_does_not_activate_an_unrelated_window() {
        let actions = Actions::default();
        *actions.windows.borrow_mut() = vec![
            (1, Some(String::new())),
            (2, Some("org.gnome.DiskUtility".into())),
        ];
        for id in ["", ".desktop", "org.gnome.DiskUtility.desktop.desktop"] {
            activate(&actions, &entry(id), false).unwrap();
            assert_eq!(actions.take(), ["launch", "zoom", "close"]);
        }
    }

    #[test]
    fn failed_spawn_keeps_overview_open_without_the_zoom() {
        let actions = Actions::default();
        let fail = |_: &AppEntry, _| {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "missing launcher",
            ))
        };
        let result = activate_app(&actions, &entry(DISKS), false, fail, |_| {
            actions.push("zoom")
        });
        assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::NotFound);
        // A failed new window, too.
        *actions.windows.borrow_mut() = vec![(1, Some("org.gnome.DiskUtility".into()))];
        let result = activate_app(&actions, &entry(DISKS), true, fail, |_| {
            actions.push("zoom")
        });
        assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::NotFound);
        assert!(actions.events.borrow().is_empty());
        assert!(
            actions.started.borrow().is_empty(),
            "no startup sequence for a launch that never happened"
        );
    }

    /// #1193: a launch or a new window begins the app's startup sequence
    /// (the compositor's busy cursor) right after its spawn, under the
    /// desktop id; raising a running window begins none.
    #[test]
    fn launches_and_new_windows_begin_a_startup_sequence_raises_do_not() {
        let actions = Actions::default();
        activate(&actions, &entry(DISKS), false).unwrap();
        *actions.windows.borrow_mut() = vec![(1, Some("org.gnome.DiskUtility".into()))];
        activate(&actions, &entry(DISKS), true).unwrap();
        activate(&actions, &entry(DISKS), false).unwrap();
        assert_eq!(
            actions.take(),
            [
                "launch",
                "zoom",
                "close",
                "new-window",
                "zoom",
                "close",
                "activate:1",
                "close"
            ]
        );
        assert_eq!(
            actions.started.take(),
            [
                (Some("launch".to_owned()), DISKS.to_owned()),
                (Some("new-window".to_owned()), DISKS.to_owned()),
            ]
        );
    }
}

#[cfg(test)]
mod keynav_tests {
    use super::{edge_page, grid_step, typed_text, GridStep};
    use gtk4::gdk::{Key, ModifierType};

    #[test]
    fn home_and_end_jump_to_the_first_and_last_page() {
        assert_eq!(edge_page(Key::Home, 3), 0);
        assert_eq!(edge_page(Key::End, 3), 3);
        assert_eq!(edge_page(Key::End, 0), 0);
    }

    /// Two pages of a 3-column grid: 7 tiles, then 2.
    fn step(at: (u32, u32), key: Key) -> GridStep {
        grid_step(at, 2, 3, |page| [7, 2][page as usize], key)
    }

    #[test]
    fn arrows_and_tab_walk_the_grid_across_pages_like_gnome() {
        assert_eq!(step((0, 0), Key::Right), GridStep::Tile(0, 1));
        assert_eq!(step((0, 1), Key::Tab), GridStep::Tile(0, 2));
        assert_eq!(step((0, 1), Key::Down), GridStep::Tile(0, 4));
        assert_eq!(step((0, 4), Key::Up), GridStep::Tile(0, 1));
        // The short last row: nothing below, the focus stays.
        assert_eq!(step((0, 5), Key::Down), GridStep::Stay);
        // Off a page's last tile onto the next page's first, and back.
        assert_eq!(step((0, 6), Key::Right), GridStep::Tile(1, 0));
        assert_eq!(step((1, 0), Key::Left), GridStep::Tile(0, 6));
        assert_eq!(step((1, 0), Key::ISO_Left_Tab), GridStep::Tile(0, 6));
        assert_eq!(step((1, 1), Key::Tab), GridStep::Stay);
        assert_eq!(step((0, 0), Key::Left), GridStep::Stay);
    }

    #[test]
    fn the_search_entry_is_up_from_the_first_row_and_back_from_the_first_tile() {
        assert_eq!(step((0, 2), Key::Up), GridStep::Search);
        assert_eq!(step((1, 1), Key::Up), GridStep::Search);
        assert_eq!(step((0, 0), Key::ISO_Left_Tab), GridStep::Search);
        // Keys the grid leaves alone.
        assert_eq!(step((0, 0), Key::Return), GridStep::Stay);
    }

    #[test]
    fn printable_keys_type_into_search_but_space_and_shortcuts_do_not() {
        let none = ModifierType::empty();
        assert_eq!(typed_text(Key::a, none), Some('a'));
        assert_eq!(typed_text(Key::A, ModifierType::SHIFT_MASK), Some('A'));
        assert_eq!(typed_text(Key::space, none), None);
        assert_eq!(typed_text(Key::Tab, none), None);
        assert_eq!(typed_text(Key::Return, none), None);
        assert_eq!(typed_text(Key::a, ModifierType::CONTROL_MASK), None);
        assert_eq!(typed_text(Key::a, ModifierType::ALT_MASK), None);
    }
}

#[cfg(test)]
mod grid_search_tests {
    use super::{grid_action_for_search, GridSearchAction};

    #[test]
    fn typing_in_app_grid_hides_grid_and_clearing_restores_it() {
        assert_eq!(
            grid_action_for_search(true, true, true, false, true),
            GridSearchAction::Hide
        );
        assert_eq!(
            grid_action_for_search(true, true, false, false, true),
            GridSearchAction::Hide
        );
        assert_eq!(
            grid_action_for_search(true, true, false, false, false),
            GridSearchAction::Restore
        );
        assert_eq!(
            grid_action_for_search(true, true, true, false, false),
            GridSearchAction::None
        );
    }

    #[test]
    fn clearing_mid_fade_brings_the_still_visible_grid_back() {
        assert_eq!(
            grid_action_for_search(true, true, true, true, false),
            GridSearchAction::Restore
        );
    }

    #[test]
    fn mid_fade_out_grid_hides_on_search_and_stays_hidden_without_show_apps() {
        assert_eq!(
            grid_action_for_search(true, false, true, false, true),
            GridSearchAction::Hide
        );
        assert_eq!(
            grid_action_for_search(true, false, false, false, false),
            GridSearchAction::None
        );
        assert_eq!(
            grid_action_for_search(false, true, false, false, false),
            GridSearchAction::None
        );
    }
}

/// The opacity the startup animation gives the search and dash content.
/// GTK keeps a widget's opacity as an 8-bit alpha and draws nothing for a
/// child whose alpha rounds to 0, so a window holding only that child
/// produces no render node and never attaches a buffer: its layer surface
/// stays unmapped at gtk4-layer-shell's 200x200 request and the startup
/// animation never shows (the proof's `search not above monitor at 0 ms:
/// [540, -40, 200, 200]`). Clutter still maps a transparent actor. The
/// floor is one alpha step, reached only before the fade starts, while
/// both surfaces are still off the monitor.
fn mapped_opacity(opacity: f64) -> f64 {
    opacity.max(MIN_MAPPED_OPACITY)
}

/// One 8-bit alpha step: the least opacity GTK still draws.
const MIN_MAPPED_OPACITY: f64 = 1.0 / 255.0;
