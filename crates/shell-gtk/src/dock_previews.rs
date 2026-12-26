//! Dash to Dock's window-preview menu (`windowPreview.js`
//! `WindowPreviewMenu`), opened by the dock's `*previews` click actions:
//! a popover beside the app's icon, opening toward the inside of the
//! screen, with a live image, the title and a close button for each of
//! the app's windows. Clicking an item activates its window.
//!
//! The shell lays out empty frames and the compositor draws the windows
//! into them, over everything, as it does for Alt+Tab's thumbnails
//! ([`crate::switcher`]). Both use the one `SetSwitcherThumbnails` list,
//! so the menu closes when the switcher opens. The compositor's images
//! would cover a button on the preview's corner, where Dash to Dock has
//! its close button; here it is beside the title.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::gtk;
use gtk::glib;
use gtk::prelude::*;
use gtk4_layer_shell::{KeyboardMode, LayerShell};
use tuna_shell_control::SwitcherThumbnail;

use crate::dock::Dock;
use crate::overview::OverviewActions;

/// `PREVIEW_MAX_WIDTH` and `PREVIEW_MAX_HEIGHT`.
const PREVIEW_WIDTH: i32 = 250;
const PREVIEW_HEIGHT: i32 = 150;
/// The most of the monitor's length the menu takes before it scrolls.
const MAX_LENGTH: f64 = 0.9;
/// The press that dismisses the menu comes before the release that asks
/// to toggle it: a menu closed this recently stays closed.
const REOPEN_GUARD: Duration = Duration::from_millis(400);
/// After a change, how often and how many times the frames are read
/// while the popup lays out, moves and fades in.
const SETTLE_STEP: Duration = Duration::from_millis(16);
const SETTLE_STEPS: u32 = 40;

/// The app's windows now.
type Windows = Rc<dyn Fn() -> Vec<u64>>;

/// The open menu.
struct Open {
    popover: gtk::Popover,
    list: gtk::Box,
    scroll: gtk::ScrolledWindow,
    dock: Rc<Dock>,
    tile: glib::WeakRef<gtk::Button>,
    /// The app, for toggling: its icon may be rebuilt meanwhile.
    key: String,
    windows: Windows,
    /// `(id, title)` as listed.
    listed: Vec<(u64, String)>,
    /// Each window's empty frame.
    frames: Vec<(u64, gtk::Box)>,
    /// The top bar's height on the dock's output.
    bar: i32,
    overview: bool,
    /// The dock surface's keyboard mode before, and its unmap handler.
    keyboard: KeyboardMode,
    unmap: Option<glib::SignalHandlerId>,
}

/// The docks' window-preview menu; one is open at a time.
pub struct DockPreviews {
    actions: Rc<dyn OverviewActions>,
    open: RefCell<Option<Open>>,
    closed: RefCell<Option<(String, Instant)>>,
    /// Windows that demand attention or are urgent.
    urgent: RefCell<BTreeSet<u64>>,
    /// Asks for a sync, which sends [`DockPreviews::frames`].
    on_frames: RefCell<Option<Rc<dyn Fn()>>>,
    settling: Cell<u32>,
    last: RefCell<Vec<SwitcherThumbnail>>,
}

/// Whether a frame from `start`, `length` long, lies whole in a scrolled
/// view `view` long.
/// The compositor does not clip its images, so others are not drawn.
fn in_view(start: f32, length: i32, view: i32) -> bool {
    start >= -0.5 && start + length as f32 <= view as f32 + 0.5
}

/// Whether a click on `key`'s icon follows the press that just closed
/// its menu.
fn just_closed(closed: Option<&(String, Instant)>, key: &str, now: Instant) -> bool {
    closed.is_some_and(|(k, at)| k == key && now.saturating_duration_since(*at) < REOPEN_GUARD)
}

impl DockPreviews {
    pub fn new(actions: Rc<dyn OverviewActions>) -> Rc<Self> {
        Rc::new(Self {
            actions,
            open: RefCell::new(None),
            closed: RefCell::new(None),
            urgent: RefCell::default(),
            on_frames: RefCell::new(None),
            settling: Cell::new(0),
            last: RefCell::default(),
        })
    }

    /// Run `f` when the frames the compositor draws into change.
    pub fn on_frames(&self, f: Rc<dyn Fn()>) {
        *self.on_frames.borrow_mut() = Some(f);
    }

    /// The compositor's `WindowAttention`.
    pub fn set_attention(&self, window: u64, demands: bool) {
        let mut urgent = self.urgent.borrow_mut();
        if demands {
            urgent.insert(window);
        } else {
            urgent.remove(&window);
        }
    }

    /// The first of `windows` that demands attention.
    pub fn urgent(&self, windows: &[u64]) -> Option<u64> {
        let urgent = self.urgent.borrow();
        windows.iter().copied().find(|id| urgent.contains(id))
    }

    /// Open the menu of the app `key` at its icon `tile`, or close it.
    pub fn toggle(
        self: &Rc<Self>,
        dock: &Rc<Dock>,
        tile: &gtk::Button,
        key: String,
        windows: Windows,
    ) {
        let open = self.open.borrow().as_ref().map(|open| open.key.clone());
        self.close();
        if open.as_ref() == Some(&key) {
            return;
        }
        if open.is_none() && just_closed(self.closed.borrow().as_ref(), &key, Instant::now()) {
            return;
        }
        self.show(dock, tile, key, windows);
    }

    fn show(self: &Rc<Self>, dock: &Rc<Dock>, tile: &gtk::Button, key: String, windows: Windows) {
        let window = dock.window().clone();
        let position = dock.prefs().position;
        let popover = crate::transient::MenuPopover::new_popover();
        popover.add_css_class("tuna-shell-popover");
        popover.add_css_class("tuna-dock-previews");
        popover.set_has_arrow(false);
        popover.set_position(position.inward());
        // A row on a horizontal dock, a column on a vertical one.
        let list = gtk::Box::new(
            if position.vertical() {
                gtk::Orientation::Vertical
            } else {
                gtk::Orientation::Horizontal
            },
            0,
        );
        list.set_accessible_role(gtk::AccessibleRole::Menu);
        list.update_property(&[gtk::accessible::Property::Label("Windows")]);
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_child(Some(&list));
        scroll.set_propagate_natural_width(true);
        scroll.set_propagate_natural_height(true);
        let (_, _, width, height) = dock.monitor_rect().unwrap_or((0, 0, 1280, 800));
        let longest = |length: i32| (f64::from(length) * MAX_LENGTH) as i32;
        if position.vertical() {
            scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
            scroll.set_max_content_height(longest(height));
        } else {
            scroll.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Never);
            scroll.set_max_content_width(longest(width));
        }
        for adjustment in [scroll.hadjustment(), scroll.vadjustment()] {
            let previews = Rc::downgrade(self);
            adjustment.connect_value_changed(move |_| {
                if let Some(previews) = previews.upgrade() {
                    previews.settle();
                }
            });
        }
        popover.set_child(Some(&scroll));
        // The dock's surface holds it, not the icon: icons are rebuilt as
        // windows come and go.
        popover.set_parent(&window);
        // The dock takes no keyboard of its own; the open menu does.
        let keyboard = window.keyboard_mode();
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        let unmap = {
            let previews = Rc::downgrade(self);
            window.connect_unmap(move |_| {
                if let Some(previews) = previews.upgrade() {
                    previews.close();
                }
            })
        };
        {
            let previews = Rc::downgrade(self);
            popover.connect_closed(move |popover| {
                let Some(previews) = previews.upgrade() else {
                    return;
                };
                let mine = previews
                    .open
                    .borrow()
                    .as_ref()
                    .is_some_and(|open| open.popover == *popover);
                if mine {
                    previews.close();
                }
            });
        }
        // The bar is on the primary output only.
        let connector = dock.connector();
        let primary = self
            .actions
            .outputs()
            .into_iter()
            .find(|(name, _)| Some(name) == connector.as_ref())
            .is_none_or(|(_, primary)| primary);
        tile.add_css_class("menu-open");
        // The dock stays while its menu is open (`Conditions::held`).
        window.add_css_class("menu-open");
        crate::dock::trace(format_args!("previews open {key}"));
        *self.open.borrow_mut() = Some(Open {
            popover: popover.clone(),
            list,
            scroll,
            dock: dock.clone(),
            tile: tile.downgrade(),
            key,
            windows,
            listed: Vec::new(),
            frames: Vec::new(),
            bar: if primary {
                tuna_shell_control::PANEL_HEIGHT as i32
            } else {
                0
            },
            overview: dock.in_overview(),
            keyboard,
            unmap: Some(unmap),
        });
        self.refresh();
        // Nothing to show: refresh closed it.
        if self.open.borrow().is_some() {
            popover.popup();
        }
    }

    /// Close the menu; its images go with it.
    pub fn close(&self) {
        let Some(mut open) = self.open.borrow_mut().take() else {
            return;
        };
        let window = open.dock.window();
        if let Some(unmap) = open.unmap.take() {
            window.disconnect(unmap);
        }
        window.set_keyboard_mode(open.keyboard);
        window.remove_css_class("menu-open");
        if let Some(tile) = open.tile.upgrade() {
            tile.remove_css_class("menu-open");
        }
        crate::dock::trace(format_args!("previews close {}", open.key));
        self.closed.replace(Some((open.key, Instant::now())));
        open.popover.popdown();
        let popover = open.popover;
        glib::idle_add_local_once(move || popover.unparent());
        self.publish();
    }

    /// Close it for the lock screen, Alt+Tab (whose thumbnails take the
    /// compositor's list) and the overview opening or hiding.
    pub fn sync(&self, locked: bool, switcher: bool, overview: bool) {
        let stale = self
            .open
            .borrow()
            .as_ref()
            .is_some_and(|open| locked || switcher || open.overview != overview);
        if stale {
            self.close();
        }
    }

    /// Follow the app's windows as they open, close and change title.
    pub fn refresh(self: &Rc<Self>) {
        let Some(windows) = self.open.borrow().as_ref().map(|open| open.windows.clone()) else {
            return;
        };
        // A stable order, not the focus order.
        let mut ids = windows();
        ids.sort_unstable();
        ids.truncate(tuna_shell_control::MAX_SWITCHER_THUMBNAILS);
        if ids.is_empty() {
            self.close();
            return;
        }
        let now: Vec<(u64, String)> = ids
            .into_iter()
            .map(|id| (id, self.actions.window_title(id)))
            .collect();
        {
            let mut open = self.open.borrow_mut();
            let Some(open) = open.as_mut() else { return };
            if open.listed == now {
                return;
            }
            while let Some(child) = open.list.first_child() {
                open.list.remove(&child);
            }
            open.frames.clear();
            for (id, title) in &now {
                let (item, frame) = self.item(*id, title);
                open.list.append(&item);
                open.frames.push((*id, frame));
            }
            open.listed = now;
            // The icon moves as the dock grows and shrinks.
            if let Some(tile) = open.tile.upgrade() {
                if let Some(bounds) = tile.compute_bounds(open.dock.window()) {
                    open.popover.set_pointing_to(Some(&gtk::gdk::Rectangle::new(
                        bounds.x() as i32,
                        bounds.y() as i32,
                        bounds.width() as i32,
                        bounds.height() as i32,
                    )));
                }
            }
            crate::dock::trace(format_args!("previews list {} windows", open.listed.len()));
        }
        self.settle();
    }

    /// One window's item: its empty frame, the title under it and the
    /// close button that shows while it is hovered or focused.
    fn item(self: &Rc<Self>, id: u64, title: &str) -> (gtk::Overlay, gtk::Box) {
        let column = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let frame = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        frame.set_size_request(PREVIEW_WIDTH, PREVIEW_HEIGHT);
        column.append(&frame);
        let label = gtk::Label::new(Some(title));
        label.add_css_class("preview-title");
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.set_max_width_chars(1);
        label.set_hexpand(true);
        column.append(&label);
        let button = gtk::Button::builder()
            .child(&column)
            .accessible_role(gtk::AccessibleRole::MenuItem)
            .build();
        button.add_css_class("preview-item");
        button.update_property(&[gtk::accessible::Property::Label(title)]);
        {
            let previews = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(previews) = previews.upgrade() {
                    previews.activate(id);
                }
            });
        }
        let close = gtk::Button::from_icon_name("window-close-symbolic");
        close.add_css_class("preview-close");
        close.set_halign(gtk::Align::End);
        close.set_valign(gtk::Align::End);
        close.update_property(&[gtk::accessible::Property::Label(&format!("Close {title}"))]);
        {
            let previews = Rc::downgrade(self);
            close.connect_clicked(move |_| {
                if let Some(previews) = previews.upgrade() {
                    crate::dock::trace(format_args!("previews close-window {id}"));
                    previews.actions.close_window(id);
                }
            });
        }
        let item = gtk::Overlay::new();
        item.set_child(Some(&button));
        item.add_overlay(&close);
        (item, frame)
    }

    fn activate(&self, id: u64) {
        let dock = self.open.borrow().as_ref().map(|open| open.dock.clone());
        self.close();
        if let Some(dock) = dock {
            dock.note_minimized(&[id], false);
        }
        crate::dock::trace(format_args!("previews activate {id}"));
        self.actions.activate_window(id);
        self.actions.close_overview();
    }

    /// Where the compositor draws the windows: each frame on screen, once
    /// laid out, as opaque as the menu.
    pub fn frames(&self) -> Vec<SwitcherThumbnail> {
        self.open
            .borrow()
            .as_ref()
            .and_then(Open::placed)
            .unwrap_or_default()
    }

    /// Ask for a sync if the frames changed.
    fn publish(&self) {
        let frames = self.frames();
        if *self.last.borrow() == frames {
            return;
        }
        if let Some(first) = frames.first() {
            crate::dock::trace(format_args!(
                "previews frames {} first {},{} {}x{} opacity {}",
                frames.len(),
                first.x,
                first.y,
                first.width,
                first.height,
                first.opacity
            ));
        }
        *self.last.borrow_mut() = frames;
        let changed = self.on_frames.borrow().clone();
        if let Some(changed) = changed {
            changed();
        }
    }

    /// Follow the frames until the popup has settled.
    fn settle(self: &Rc<Self>) {
        if self.settling.replace(SETTLE_STEPS) > 0 {
            return;
        }
        let previews = Rc::downgrade(self);
        glib::timeout_add_local(SETTLE_STEP, move || {
            let Some(previews) = previews.upgrade() else {
                return glib::ControlFlow::Break;
            };
            previews.publish();
            // A slowed-down fade outlasts the count.
            let fading = previews
                .open
                .borrow()
                .as_ref()
                .is_some_and(|open| open.popover.opacity() < 1.0);
            let left = previews.settling.get().saturating_sub(1);
            let left = if fading { left.max(1) } else { left };
            previews.settling.set(left);
            if left == 0 {
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }
}

impl Open {
    fn placed(&self) -> Option<Vec<SwitcherThumbnail>> {
        if !self.popover.is_mapped() {
            return None;
        }
        // The dock's surface on screen, the popup's in it, and the
        // popover in the popup's (its shadow is outside).
        let (dock_x, dock_y) = self.dock.origin(self.bar)?;
        let popup = self.popover.surface()?.downcast::<gtk::gdk::Popup>().ok()?;
        let (tx, ty) = self.popover.surface_transform();
        let x0 = f64::from(dock_x + popup.position_x()) + tx;
        let y0 = f64::from(dock_y + popup.position_y()) + ty;
        let zero = gtk::graphene::Point::new(0.0, 0.0);
        let opacity = (self.popover.opacity().clamp(0.0, 1.0) * 255.0).round() as u8;
        let frames = self
            .frames
            .iter()
            .filter(|(_, frame)| frame.width() > 0 && frame.height() > 0)
            .filter_map(|(window, frame)| {
                let v = frame.compute_point(&self.scroll, &zero)?;
                if !in_view(v.x(), frame.width(), self.scroll.width())
                    || !in_view(v.y(), frame.height(), self.scroll.height())
                {
                    return None;
                }
                let p = frame.compute_point(&self.popover, &zero)?;
                Some(SwitcherThumbnail {
                    window: *window,
                    x: (x0 + f64::from(p.x())).round() as i32,
                    y: (y0 + f64::from(p.y())).round() as i32,
                    width: frame.width(),
                    height: frame.height(),
                    opacity,
                })
            })
            .collect();
        Some(frames)
    }
}

/// The preview menu of a two-window app over a dock on `window`, for the
/// accessible bounds test.
#[cfg(test)]
pub(crate) fn bounds_preview(
    window: &gtk::ApplicationWindow,
) -> (gtk::Popover, Rc<DockPreviews>, Rc<Dock>) {
    struct Actions;
    impl OverviewActions for Actions {
        fn close_overview(&self) {}
        fn activate_window(&self, _: u64) {}
        fn running(&self) -> Vec<(u64, Option<String>)> {
            Vec::new()
        }
        fn set_search(&self, _: bool) {}
        fn set_app_grid(&self, _: bool) {}
        fn open_overview(&self) {}
        fn window_title(&self, id: u64) -> String {
            format!("Window {id}")
        }
        fn close_window(&self, _: u64) {}
    }
    let tile = gtk::Button::with_label("App");
    tile.set_halign(gtk::Align::Center);
    tile.set_valign(gtk::Align::End);
    window.set_child(Some(&tile));
    let dock = Dock::new(window);
    window.present();
    let previews = DockPreviews::new(Rc::new(Actions));
    let windows = Rc::new(|| vec![1, 2]);
    previews.show(&dock, &tile, "app:bounds".to_owned(), windows);
    let popover = previews
        .open
        .borrow()
        .as_ref()
        .expect("open")
        .popover
        .clone();
    (popover, previews, dock)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dock::Position;

    #[derive(Default)]
    struct Actions;
    impl OverviewActions for Actions {
        fn close_overview(&self) {}
        fn activate_window(&self, _: u64) {}
        fn running(&self) -> Vec<(u64, Option<String>)> {
            Vec::new()
        }
        fn set_search(&self, _: bool) {}
        fn set_app_grid(&self, _: bool) {}
        fn open_overview(&self) {}
        fn window_title(&self, _: u64) -> String {
            String::new()
        }
        fn close_window(&self, _: u64) {}
    }

    #[test]
    fn the_menu_opens_toward_the_inside_of_the_screen() {
        for (position, side) in [
            (Position::Bottom, gtk::PositionType::Top),
            (Position::Top, gtk::PositionType::Bottom),
            (Position::Left, gtk::PositionType::Right),
            (Position::Right, gtk::PositionType::Left),
        ] {
            assert_eq!(position.inward(), side);
        }
    }

    #[test]
    fn only_whole_previews_in_view_are_drawn() {
        assert!(in_view(0.0, 250, 250));
        assert!(in_view(268.0, 250, 1152));
        assert!(!in_view(-40.0, 250, 1152));
        assert!(!in_view(1000.0, 250, 1152));
    }

    #[test]
    fn the_press_that_dismisses_the_menu_does_not_reopen_it() {
        let now = Instant::now();
        let closed = ("app:a".to_owned(), now);
        let soon = now + Duration::from_millis(100);
        assert!(just_closed(Some(&closed), "app:a", soon));
        assert!(!just_closed(Some(&closed), "app:b", soon));
        assert!(!just_closed(
            Some(&closed),
            "app:a",
            now + Duration::from_secs(1)
        ));
        assert!(!just_closed(None, "app:a", soon));
    }

    #[test]
    fn attention_marks_a_window_urgent_until_it_clears() {
        let previews = DockPreviews::new(Rc::new(Actions));
        assert_eq!(previews.urgent(&[4, 9]), None);
        previews.set_attention(9, true);
        assert_eq!(previews.urgent(&[4, 9]), Some(9));
        assert_eq!(previews.urgent(&[4]), None);
        previews.set_attention(9, false);
        assert_eq!(previews.urgent(&[4, 9]), None);
        // Closed, it draws nothing.
        assert!(previews.frames().is_empty());
    }
}
