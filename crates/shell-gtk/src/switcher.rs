//! Alt-Tab switcher, GNOME 51's AppSwitcher (`switch-applications`): a
//! centered list of app tiles in most-recently-used order, one per app,
//! each a 96px icon (smaller when many) over the app's name, the
//! selection highlighted, an arrow under apps with several windows.
//! With `switch-windows` it is GNOME's WindowSwitcher: a square item per
//! window around its 128px preview, the app's 48px icon over the
//! preview's bottom-right corner, and one title under the list, the
//! selected window's. The compositor owns the keys and the selection
//! (control model `switcher_*`); this module only draws it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::live_apps::LiveApps;
use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tuna_shell_control::SwitcherThumbnail;
use tuna_shell_host::apps::{AppEntry, AppProvider};
use tuna_shell_host::model::ShellModel;

/// Layer namespace (matches the legacy shell's switcher surface).
pub use tuna_shell_control::SWITCHER_NAMESPACE as NAMESPACE;

type SwitcherItem = (u64, String, Option<String>, usize, Option<String>);

/// The desktop entry of a window's app, as `ShellModel::window_app` gives it.
pub fn app_entry<'a>(apps: &'a AppProvider, app_id: Option<&str>) -> Option<&'a AppEntry> {
    crate::providers::window_entry(apps, app_id?)
}

/// A window's app icon: its desktop entry's, the window's own without an
/// entry, or the generic one.
pub fn app_image(entry: Option<&AppEntry>, window_icon: Option<&str>) -> gtk::Image {
    let icon = match entry {
        Some(entry) => entry.icon.as_deref(),
        None => window_icon.filter(|icon| crate::usable_window_icon(icon)),
    };
    match icon {
        Some(icon) if icon.starts_with('/') => gtk::Image::from_file(icon),
        Some(icon) => gtk::Image::from_icon_name(icon),
        None => gtk::Image::from_icon_name("application-x-executable"),
    }
}

/// What is on screen, to rebuild only on change.
#[derive(PartialEq, Default, Clone)]
struct Shown {
    /// (representative window, title, app id, the app's window count).
    items: Vec<SwitcherItem>,
    selected: Option<u64>,
    all_windows: bool,
}

/// GNOME's ThumbnailSwitcher under the selected app: its windows' frames
/// and titles, the focused one highlighted.
#[derive(PartialEq, Default, Clone)]
struct Thumbs {
    /// (window, title), most recent first.
    windows: Vec<(u64, String)>,
    focused: Option<usize>,
}

/// GNOME pops the thumbnails up this long after an app with several
/// windows is selected (`THUMBNAIL_POPUP_TIME`).
const THUMBNAIL_POPUP: Duration = Duration::from_millis(500);
/// A thumbnail frame's width and largest height (`THUMBNAIL_DEFAULT_SIZE`).
const THUMBNAIL_SIZE: i32 = 256;
/// Between the app list and the thumbnails (`.switcher-popup` spacing).
const POPUP_SPACING: i32 = 24;
/// The `.switcher-list` margin the windows keep for the shadow.
const LIST_MARGIN: i32 = 16;
/// `.switcher-list` padding on each side.
const LIST_PAD: i32 = 12;
/// `.switcher-list` border on each side (`%osd_panel`).
const LIST_BORDER: i32 = 1;
/// A window's preview box in the window switcher (altTab.js
/// `WINDOW_PREVIEW_SIZE`); the compositor fits the window into it.
const WINDOW_PREVIEW_SIZE: i32 = 128;
/// The app icon over a preview's corner (`APP_ICON_SIZE_SMALL`).
const APP_ICON_SIZE_SMALL: i32 = 48;
/// GNOME's arrow under an app with several windows: a third of the
/// list's bottom padding high, twice that wide (AppSwitcher
/// `vfunc_allocate`).
const ARROW_HEIGHT: i32 = LIST_PAD / 3;
/// Between a frame and its title (`.thumbnail-box` spacing).
const BOX_SPACING: i32 = 6;
/// The popup's fade-out, the thumbnails' fade in and out, and the
/// strip's scroll to the focused window (`POPUP_FADE_OUT_TIME`,
/// `THUMBNAIL_FADE_TIME`, `POPUP_SCROLL_TIME`), all ease-out-quad.
const FADE_MS: f64 = 100.0;

/// Where the thumbnail strip sits and how tall its frames are, in the
/// monitor's logical pixels (altTab.js `vfunc_allocate` and `addClones`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StripLayout {
    /// The list's visible box, without the margins kept for its shadow.
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    /// Each frame's height: 256 with room to spare, less to fit.
    frame_height: i32,
    /// Shadow room kept under the list: none when it reaches the bottom.
    shadow_bottom: i32,
}

/// The strip on a `monitor` (width, height) under an app list whose
/// visible bottom edge is `list_bottom`, centred on `center` as far as
/// the monitor allows. `content_width` is the list's natural width and
/// `overhead` its height less one frame (paddings, spacing, title).
/// GNOME shrinks the frames until the list fits the space under the app
/// row and keeps the list's width to the monitor, scrolling the rest; the
/// `.switcher-popup` has no padding, so the list may meet the monitor's
/// edges (its shadow beyond them).
fn strip_layout(
    monitor: (i32, i32),
    list_bottom: i32,
    center: i32,
    content_width: i32,
    overhead: i32,
) -> StripLayout {
    let (mon_w, mon_h) = monitor;
    let width = content_width.clamp(0, mon_w.max(0));
    let x = (center - width / 2).clamp(0, (mon_w - width).max(0));
    let y = list_bottom + POPUP_SPACING;
    // addClones: with its border, GNOME's sums bring the list down to
    // the monitor's bottom edge.
    let frame_height = (mon_h - y - overhead).clamp(1, THUMBNAIL_SIZE);
    let height = overhead + frame_height;
    StripLayout {
        x,
        y,
        width,
        height,
        frame_height,
        shadow_bottom: (mon_h - y - height).clamp(0, LIST_MARGIN),
    }
}

/// Ease-out-quad progress `elapsed_ms` into an animation lasting
/// `duration_ms`; done at once when that is zero (motion policy off).
fn ease_progress(elapsed_ms: f64, duration_ms: f64) -> f64 {
    let p = if duration_ms > 0.0 {
        (elapsed_ms / duration_ms).clamp(0.0, 1.0)
    } else {
        1.0
    };
    1.0 - (1.0 - p).powi(2)
}

/// A fade's opacity `elapsed_ms` into it.
fn fade_at(from: f64, to: f64, elapsed_ms: f64, duration_ms: f64) -> f64 {
    from + (to - from) * ease_progress(elapsed_ms, duration_ms)
}

/// A fade's length under the motion policy: GNOME's 100 ms times the
/// slow-down factor, kept under Reduced Motion, zero with animations off.
fn fade_ms(policy: tuna_shell_control::MotionPolicy) -> f64 {
    if policy.allows_fades() {
        policy.adjust_ms(FADE_MS)
    } else {
        0.0
    }
}

/// The strip's scroll is motion: Reduced Motion snaps it.
fn scroll_ms(policy: tuna_shell_control::MotionPolicy) -> f64 {
    if policy.allows_motion() {
        policy.adjust_ms(FADE_MS)
    } else {
        0.0
    }
}

/// The first monitor's logical size (1280×800 before one is known).
fn monitor_size() -> (i32, i32) {
    gtk::gdk::Display::default()
        .and_then(|d| d.monitors().item(0))
        .and_downcast::<gtk::gdk::Monitor>()
        .map_or((1280, 800), |m| {
            (m.geometry().width(), m.geometry().height())
        })
}

fn clear(row: &gtk::Box) {
    while let Some(child) = row.first_child() {
        row.remove(&child);
    }
}

/// Format the entire diagnostic before locking stderr. Each fade event
/// must remain one short record, including its newline, when several
/// processes share the proof log. Reject labels that could forge a second
/// record; the production labels are fixed strings (popup-out, thumbnails-in and thumbnails-out).
fn fade_record(name: &str, animated: Option<bool>) -> Option<String> {
    if name.contains(['\n', '\r']) {
        return None;
    }
    Some(match animated {
        Some(enabled) => {
            format!("tuna-shell-gtk: switcher fade {name} start animated={enabled}\n")
        }
        None => format!("tuna-shell-gtk: switcher fade {name} settled\n"),
    })
}

fn log_fade(name: &str, animated: Option<bool>) {
    let Some(record) = fade_record(name, animated) else {
        return;
    };
    let _ = crate::stderr_record(&record);
}

/// Ease `widget`'s opacity to `to` (instantly when the motion policy
/// drops fades),
/// then run `done`. A newer fade or [`stop`] on the same `generation`
/// cancels it. `name` labels the log lines the shell proof reads. Time is
/// the proof's animation clock ([`crate::anim_clock`]), so a frozen clock
/// holds the fade where it stands; `step` runs after each animated frame
/// (the compositor draws the window images at the frames' opacity).
fn fade(
    widget: &impl IsA<gtk::Widget>,
    to: f64,
    generation: &Rc<Cell<u64>>,
    name: &'static str,
    step: Option<Rc<dyn Fn()>>,
    done: impl FnOnce() + 'static,
) {
    let current = generation.get().wrapping_add(1);
    generation.set(current);
    let widget = widget.as_ref().clone();
    let from = widget.opacity();
    let duration = fade_ms(crate::motion::current());
    let enabled = duration > 0.0;
    if from != to {
        log_fade(name, Some(enabled));
    }
    if !enabled || from == to {
        widget.set_opacity(to);
        if from != to {
            log_fade(name, None);
        }
        done();
        return;
    }
    let generation = generation.clone();
    let started = crate::anim_clock::now();
    let mut done = Some(done);
    gtk::glib::timeout_add_local(Duration::from_millis(16), move || {
        if generation.get() != current {
            return gtk::glib::ControlFlow::Break;
        }
        let elapsed = crate::anim_clock::now()
            .saturating_sub(started)
            .as_secs_f64()
            * 1000.0;
        let duration = duration.min(fade_ms(crate::motion::current()));
        widget.set_opacity(fade_at(from, to, elapsed, duration));
        let t = ease_progress(elapsed, duration);
        if t < 1.0 {
            if let Some(step) = &step {
                step();
            }
            return gtk::glib::ControlFlow::Continue;
        }
        log_fade(name, None);
        if let Some(done) = done.take() {
            done();
        }
        if let Some(step) = &step {
            step();
        }
        gtk::glib::ControlFlow::Break
    });
}

/// A GTK opacity as Clutter's 0–255 actor opacity, for the compositor.
fn wire_opacity(opacity: f64) -> u8 {
    (opacity.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Cancel a running fade and show `widget` fully opaque.
fn stop(widget: &impl IsA<gtk::Widget>, generation: &Cell<u64>) {
    generation.set(generation.get().wrapping_add(1));
    widget.as_ref().set_opacity(1.0);
}

/// A switcher list: its row of items over the window switcher's one
/// title (hidden while it lists apps). `role` is the list's accessible
/// role: `Presentation` keeps it and all it holds from screen readers.
fn list_with_title(role: gtk::AccessibleRole) -> (gtk::Box, gtk::Box, gtk::Label) {
    let list = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .accessible_role(role)
        .build();
    list.add_css_class("switcher-list");
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.set_halign(gtk::Align::Center);
    list.append(&row);
    // WindowSwitcher's `_label`: centred, as wide as the list, the
    // selected window's title cut short rather than widening it.
    let title = gtk::Label::new(None);
    title.add_css_class("window-switcher-title");
    title.set_ellipsize(gtk::pango::EllipsizeMode::End);
    title.set_max_width_chars(1);
    title.set_hexpand(true);
    title.set_visible(false);
    list.append(&title);
    (list, row, title)
}

pub struct SwitcherUi {
    window: gtk::ApplicationWindow,
    list: gtk::Box,
    row: gtk::Box,
    /// The window switcher's one title, the selected window's.
    title: gtk::Label,
    /// The window switcher's app icons, on their own surface the
    /// compositor draws over the window images: the same list unpainted,
    /// the same size and so centred in the same place as the popup.
    icons_window: gtk::ApplicationWindow,
    icons_list: gtk::Box,
    icons_row: gtk::Box,
    icons_title: gtk::Label,
    apps: Rc<LiveApps>,
    shown: RefCell<Shown>,
    /// The thumbnails' own surface, placed under the selected icon.
    thumbs_window: gtk::ApplicationWindow,
    thumbs_list: gtk::Box,
    /// Holds the frames; scrolls when they are wider than the monitor.
    thumbs_scroller: gtk::ScrolledWindow,
    thumbs_row: gtk::Box,
    thumbs: RefCell<Thumbs>,
    /// The frames' current height, refitted while shown.
    frame_height: Cell<i32>,
    /// Where the strip is scrolling to (`POPUP_SCROLL_TIME`).
    scroll_target: Cell<Option<f64>>,
    scroll_generation: Rc<Cell<u64>>,
    /// The popup's and the thumbnails' running fades.
    popup_fade: Rc<Cell<u64>>,
    thumbs_fade: Rc<Cell<u64>>,
    /// The frames last laid out, for the compositor to draw into. Kept
    /// while the strip fades out, the windows fading with it.
    frames: Rc<RefCell<Vec<(u64, gtk::Box)>>>,
    window_frames: RefCell<Vec<(u64, gtk::Box)>>,
    /// Whether the popup last shown lists windows (their frames sit in
    /// the popup itself and fade with it).
    window_mode: Cell<bool>,
    /// When the selected app was selected (for the popup delay).
    selected_since: Cell<Option<(u64, Instant)>>,
    /// The tiles by representative window, to place the thumbnails.
    tiles: RefCell<Vec<(u64, gtk::Box)>>,
    /// Runs on every frame while the switcher is open: the popups'
    /// layout, the thumbnails' half-second delay and the strip's scroll
    /// all move with time, not with the compositor's messages.
    frame_hook: RefCell<Option<Rc<dyn Fn()>>>,
    open: Rc<Cell<bool>>,
    ticking: Rc<Cell<bool>>,
}

impl SwitcherUi {
    pub fn new(app: &gtk::Application, apps: Rc<LiveApps>) -> Rc<Self> {
        let window = gtk::ApplicationWindow::new(app);
        window.add_css_class("tuna-switcher");
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some(NAMESPACE));
        window.set_keyboard_mode(KeyboardMode::None);
        // Centred on the whole monitor, top bar included, as GNOME
        // centres its switcher popup.
        window.set_exclusive_zone(-1);
        window.set_title(Some("Switch Windows"));
        // GNOME's AppSwitcher: one rounded list of app tiles.
        let (list, row, title) = list_with_title(gtk::AccessibleRole::Generic);
        window.set_child(Some(&list));
        // GNOME's WindowIcon stacks the app icon on the window's clone;
        // here the compositor draws the window images over every surface
        // but this one, which holds the icons.
        let icons_window = gtk::ApplicationWindow::new(app);
        icons_window.add_css_class("tuna-switcher");
        icons_window.init_layer_shell();
        icons_window.set_layer(Layer::Overlay);
        icons_window.set_namespace(Some(tuna_shell_control::SWITCHER_ICONS_NAMESPACE));
        icons_window.set_keyboard_mode(KeyboardMode::None);
        icons_window.set_exclusive_zone(-1);
        // A picture of the popup's icons: the pointer and screen readers
        // meet the popup itself.
        icons_window.connect_realize(|w| {
            if let Some(surface) = w.surface() {
                surface.set_input_region(Some(&gtk::cairo::Region::create()));
            }
        });
        let (icons_list, icons_row, icons_title) =
            list_with_title(gtk::AccessibleRole::Presentation);
        icons_list.add_css_class("switcher-icons");
        icons_window.set_child(Some(&icons_list));
        // The thumbnails: a second list, anchored top-left and moved by
        // its margins to sit centred under the selected icon.
        let thumbs_window = gtk::ApplicationWindow::new(app);
        thumbs_window.add_css_class("tuna-switcher");
        thumbs_window.init_layer_shell();
        thumbs_window.set_layer(Layer::Overlay);
        thumbs_window.set_namespace(Some(tuna_shell_control::SWITCHER_THUMBNAILS_NAMESPACE));
        thumbs_window.set_keyboard_mode(KeyboardMode::None);
        thumbs_window.set_exclusive_zone(-1);
        thumbs_window.set_anchor(Edge::Top, true);
        thumbs_window.set_anchor(Edge::Left, true);
        thumbs_window.set_title(Some("Switch Windows"));
        let thumbs_list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        thumbs_list.add_css_class("switcher-list");
        thumbs_list.add_css_class("thumbnail-switcher");
        let thumbs_row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        // GNOME's SwitcherList scrolls, without scrollbars, when its
        // items are wider than the monitor.
        let thumbs_scroller = gtk::ScrolledWindow::new();
        thumbs_scroller.set_policy(gtk::PolicyType::External, gtk::PolicyType::Never);
        thumbs_scroller.set_propagate_natural_width(true);
        thumbs_scroller.set_propagate_natural_height(true);
        thumbs_scroller.set_child(Some(&thumbs_row));
        thumbs_list.append(&thumbs_scroller);
        thumbs_window.set_child(Some(&thumbs_list));
        Rc::new(Self {
            window,
            list,
            row,
            title,
            icons_window,
            icons_list,
            icons_row,
            icons_title,
            apps,
            shown: Default::default(),
            thumbs_window,
            thumbs_list,
            thumbs_scroller,
            thumbs_row,
            thumbs: Default::default(),
            frame_height: Cell::new(THUMBNAIL_SIZE),
            scroll_target: Cell::new(None),
            scroll_generation: Default::default(),
            popup_fade: Default::default(),
            thumbs_fade: Default::default(),
            frames: Default::default(),
            window_frames: Default::default(),
            window_mode: Cell::new(false),
            selected_since: Cell::new(None),
            tiles: Default::default(),
            frame_hook: RefCell::new(None),
            open: Default::default(),
            ticking: Default::default(),
        })
    }

    /// Mirror the model: show, hide, or move the highlight.
    pub fn sync(&self, model: &ShellModel) {
        let now = if model.is_switcher_open() {
            Shown {
                items: model
                    .switcher_items()
                    .iter()
                    .filter_map(|id| model.windows().iter().find(|w| w.id == *id))
                    .map(|w| {
                        (
                            w.id,
                            w.title.clone(),
                            model.window_app(w.id),
                            model.app_window_count(w.id),
                            w.icon.clone(),
                        )
                    })
                    .collect(),
                selected: model.switcher_app(),
                all_windows: model.switcher_all_windows(),
            }
        } else {
            Shown::default()
        };
        if *self.shown.borrow() != now {
            if now.items.is_empty() {
                // switcherPopup.js fadeAndDestroy: 100 ms to transparent,
                // the window images and the app icons in it fading along.
                if self.window.is_visible() {
                    let (window, icons) = (self.window.clone(), self.icons_window.clone());
                    let hook = self.frame_hook.borrow().clone();
                    let step: Rc<dyn Fn()> = {
                        let (window, icons) = (window.clone(), icons.clone());
                        Rc::new(move || {
                            icons.set_opacity(window.opacity());
                            if let Some(hook) = &hook {
                                hook();
                            }
                        })
                    };
                    fade(
                        &self.window,
                        0.0,
                        &self.popup_fade,
                        "popup-out",
                        Some(step),
                        move || {
                            window.set_visible(false);
                            window.set_opacity(1.0);
                            icons.set_visible(false);
                            icons.set_opacity(1.0);
                        },
                    );
                }
            } else {
                stop(&self.window, &self.popup_fade);
                self.icons_window.set_opacity(1.0);
                let selected_name = self.rebuild(&now);
                self.window.present();
                if now.all_windows {
                    self.icons_window.present();
                } else {
                    self.icons_window.set_visible(false);
                }
                // Orca's gnome-shell script follows the selected switcher
                // item as its focus; say each newly selected one.
                if now.selected != self.shown.borrow().selected {
                    if let Some(name) = selected_name {
                        crate::accessibility::announce(&self.window, &name);
                    }
                }
            }
            *self.shown.borrow_mut() = now.clone();
        }
        self.sync_thumbnails(model, &now);
        self.open.set(!now.items.is_empty());
        self.tick_while_open();
    }

    /// Run `hook` on every frame while the switcher is open (the shell's
    /// state sync, for [`SwitcherUi::thumbnail_frames`] and the
    /// thumbnails' delay).
    pub fn on_frame(&self, hook: impl Fn() + 'static) {
        *self.frame_hook.borrow_mut() = Some(Rc::new(hook));
    }

    fn tick_while_open(&self) {
        if !self.open.get() || self.ticking.get() {
            return;
        }
        let Some(hook) = self.frame_hook.borrow().clone() else {
            return;
        };
        self.ticking.set(true);
        let (open, ticking) = (self.open.clone(), self.ticking.clone());
        self.window.add_tick_callback(move |_, _| {
            if !open.get() {
                ticking.set(false);
                return gtk::glib::ControlFlow::Break;
            }
            hook();
            gtk::glib::ControlFlow::Continue
        });
    }

    /// GNOME's thumbnails: shown while they hold the focus, or once an
    /// app with several windows has been selected for half a second.
    fn sync_thumbnails(&self, model: &ShellModel, now: &Shown) {
        let app = now.selected;
        let since = match (self.selected_since.get(), app) {
            (Some((id, t)), Some(a)) if id == a => Some(t),
            (_, Some(a)) => {
                let t = Instant::now();
                self.selected_since.set(Some((a, t)));
                Some(t)
            }
            _ => {
                self.selected_since.set(None);
                None
            }
        };
        let windows: Vec<(u64, String)> = app
            .filter(|_| !now.all_windows)
            .map(|a| {
                model
                    .app_windows(a)
                    .into_iter()
                    .filter_map(|id| {
                        let w = model.windows().iter().find(|w| w.id == id)?;
                        Some((id, w.title.clone()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let focused = model.switcher_window();
        let popped = windows.len() > 1 && since.is_some_and(|t| t.elapsed() >= THUMBNAIL_POPUP);
        let wanted = if focused.is_some() || popped {
            Thumbs { windows, focused }
        } else {
            Thumbs::default()
        };
        let current = self.thumbs.borrow().clone();
        if current == wanted {
            if !wanted.windows.is_empty() {
                self.place_thumbnails();
            }
        } else {
            // A window newly focused in the thumbnails is said, as the
            // selected app is.
            let focused_title = wanted
                .focused
                .filter(|_| wanted.focused != current.focused)
                .and_then(|i| wanted.windows.get(i))
                .map(|(_, title)| title.clone());
            if !wanted.windows.is_empty() && current.windows == wanted.windows {
                // Only the focus moved: keep the strip, move the highlight.
                self.highlight_thumbnail(wanted.focused);
                *self.thumbs.borrow_mut() = wanted;
                self.place_thumbnails();
            } else {
                self.rebuild_thumbnails(&wanted);
                *self.thumbs.borrow_mut() = wanted;
            }
            if let Some(title) = focused_title {
                crate::accessibility::announce(&self.thumbs_window, &title);
            }
        }
    }

    fn rebuild_thumbnails(&self, thumbs: &Thumbs) {
        self.scroll_target.set(None);
        self.scroll_generation
            .set(self.scroll_generation.get().wrapping_add(1));
        if thumbs.windows.is_empty() {
            // altTab.js _destroyThumbnails: fade out, then go, the window
            // images fading with their frames.
            let (window, row, frames) = (
                self.thumbs_window.clone(),
                self.thumbs_row.clone(),
                self.frames.clone(),
            );
            if window.is_visible() {
                fade(
                    &self.thumbs_window,
                    0.0,
                    &self.thumbs_fade,
                    "thumbnails-out",
                    self.frame_hook.borrow().clone(),
                    move || {
                        window.set_visible(false);
                        frames.borrow_mut().clear();
                        clear(&row);
                    },
                );
            } else {
                frames.borrow_mut().clear();
                clear(&row);
            }
            return;
        }
        self.frames.borrow_mut().clear();
        clear(&self.thumbs_row);
        let frame_height = self.frame_height.get();
        for (id, title) in &thumbs.windows {
            let item = gtk::Box::new(gtk::Orientation::Vertical, 0);
            item.add_css_class("item-box");
            let thumbnail_box = gtk::Box::new(gtk::Orientation::Vertical, BOX_SPACING);
            thumbnail_box.add_css_class("thumbnail-box");
            let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
            frame.add_css_class("thumbnail");
            frame.set_size_request(THUMBNAIL_SIZE, frame_height);
            thumbnail_box.append(&frame);
            let label = gtk::Label::new(Some(title));
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            label.set_max_width_chars(1);
            label.set_hexpand(true);
            thumbnail_box.append(&label);
            item.append(&thumbnail_box);
            item.set_accessible_role(gtk::AccessibleRole::ListItem);
            item.update_property(&[gtk::accessible::Property::Label(title)]);
            self.thumbs_row.append(&item);
            self.frames.borrow_mut().push((*id, frame));
        }
        self.highlight_thumbnail(thumbs.focused);
        self.thumbs_scroller.hadjustment().set_value(0.0);
        self.place_thumbnails();
        // altTab.js _createThumbnails: fade in from transparent (or back
        // from a fade-out still running).
        if !self.thumbs_window.is_visible() {
            self.thumbs_window.set_opacity(0.0);
        }
        self.thumbs_window.present();
        fade(
            &self.thumbs_window,
            1.0,
            &self.thumbs_fade,
            "thumbnails-in",
            self.frame_hook.borrow().clone(),
            || {},
        );
    }

    /// Mark the focused thumbnail selected, for sight and screen readers.
    fn highlight_thumbnail(&self, focused: Option<usize>) {
        let mut child = self.thumbs_row.first_child();
        let mut i = 0;
        while let Some(item) = child {
            let selected = focused == Some(i);
            if selected {
                item.add_css_class("selected");
            } else {
                item.remove_css_class("selected");
            }
            item.update_state(&[gtk::accessible::State::Selected(Some(selected))]);
            child = item.next_sibling();
            i += 1;
        }
    }

    /// Centred under the selected icon, 24px under the app list, its
    /// frames shrunk to fit the monitor below it and its width kept to
    /// the monitor (altTab.js `vfunc_allocate`, `addClones`). Runs every
    /// tick while shown: the icons may not be laid out when the
    /// thumbnails open.
    fn place_thumbnails(&self) {
        let (mon_w, mon_h) = monitor_size();
        // The app list's size from its content: the window may not be
        // allocated yet on the tick that opens both.
        let (list_w, list_h) = self.window.child().map_or((0, 0), |c| {
            (
                c.measure(gtk::Orientation::Horizontal, -1).1,
                c.measure(gtk::Orientation::Vertical, -1).1,
            )
        });
        let list_x = (mon_w - list_w) / 2;
        let list_bottom = (mon_h - list_h) / 2 + list_h - LIST_MARGIN;
        let row_w = self.thumbs_row.measure(gtk::Orientation::Horizontal, -1).1;
        let row_h = self.thumbs_row.measure(gtk::Orientation::Vertical, -1).1;
        let chrome = 2 * (LIST_PAD + LIST_BORDER);
        let overhead = row_h - self.frame_height.get() + chrome;
        let center = self
            .shown
            .borrow()
            .selected
            .and_then(|sel| {
                self.tiles
                    .borrow()
                    .iter()
                    .find(|(id, _)| *id == sel)
                    .and_then(|(_, tile)| {
                        tile.compute_point(&self.window, &gtk::graphene::Point::new(0.0, 0.0))
                            .map(|p| list_x + p.x() as i32 + tile.width() / 2)
                    })
            })
            .unwrap_or(mon_w / 2);
        let layout = strip_layout(
            (mon_w, mon_h),
            list_bottom,
            center,
            row_w + chrome,
            overhead,
        );
        let mut resized = false;
        if layout.frame_height != self.frame_height.get() {
            self.frame_height.set(layout.frame_height);
            for (_, frame) in self.frames.borrow().iter() {
                frame.set_size_request(THUMBNAIL_SIZE, layout.frame_height);
            }
            resized = true;
        }
        let content = layout.width - chrome;
        if self.thumbs_scroller.max_content_width() != content {
            // Both bounds: the surface is sized to its minimum, and a
            // scroller's own minimum is nothing. Keep min <= max on the way.
            self.thumbs_scroller.set_min_content_width(-1);
            self.thumbs_scroller.set_max_content_width(content);
            self.thumbs_scroller.set_min_content_width(content);
            resized = true;
        }
        if self.thumbs_list.margin_bottom() != layout.shadow_bottom {
            self.thumbs_list.set_margin_bottom(layout.shadow_bottom);
            resized = true;
        }
        if resized {
            // A layer surface keeps its last size unless asked again.
            self.thumbs_window.set_default_size(1, 1);
        }
        if self.thumbs_window.margin(Edge::Left) != layout.x - LIST_MARGIN {
            self.thumbs_window
                .set_margin(Edge::Left, layout.x - LIST_MARGIN);
        }
        if self.thumbs_window.margin(Edge::Top) != layout.y - LIST_MARGIN {
            self.thumbs_window
                .set_margin(Edge::Top, layout.y - LIST_MARGIN);
        }
        self.scroll_to_focused();
    }

    /// Keep the focused thumbnail in view, scrolling 100 ms ease-out-quad
    /// as GNOME's SwitcherList does (`_scrollToLeft`, `_scrollToRight`).
    fn scroll_to_focused(&self) {
        let Some(focused) = self.thumbs.borrow().focused else {
            return;
        };
        let Some(item) = self
            .frames
            .borrow()
            .get(focused)
            // frame -> .thumbnail-box -> .item-box
            .and_then(|(_, frame)| frame.parent()?.parent())
        else {
            return;
        };
        let adjustment = self.thumbs_scroller.hadjustment();
        let page = adjustment.page_size();
        if page <= 0.0 || item.width() == 0 {
            return;
        }
        let Some(at) = item.compute_point(&self.thumbs_row, &gtk::graphene::Point::new(0.0, 0.0))
        else {
            return;
        };
        let (x1, x2) = (
            f64::from(at.x()),
            f64::from(at.x()) + f64::from(item.width()),
        );
        let value = self.scroll_target.get().unwrap_or(adjustment.value());
        let target = if x1 < value {
            x1.max(0.0)
        } else if x2 > value + page {
            (x2 - page).min(adjustment.upper())
        } else {
            return;
        };
        self.scroll_target.set(Some(target));
        let current = self.scroll_generation.get().wrapping_add(1);
        self.scroll_generation.set(current);
        let from = adjustment.value();
        let duration = scroll_ms(crate::motion::current());
        if duration <= 0.0 {
            adjustment.set_value(target);
            return;
        }
        let generation = self.scroll_generation.clone();
        let started = Instant::now();
        gtk::glib::timeout_add_local(Duration::from_millis(16), move || {
            if generation.get() != current {
                return gtk::glib::ControlFlow::Break;
            }
            let elapsed = started.elapsed().as_secs_f64() * 1000.0;
            let t = ease_progress(elapsed, duration.min(scroll_ms(crate::motion::current())));
            adjustment.set_value(from + (target - from) * t);
            if t < 1.0 {
                gtk::glib::ControlFlow::Continue
            } else {
                gtk::glib::ControlFlow::Break
            }
        });
    }

    /// Where the thumbnails' frames sit on screen, once laid out (none
    /// while hidden), and how opaque they are: what the compositor draws
    /// the windows into. Frames stay while their surface fades out, so the
    /// window images fade with them (GNOME's clones are children of the
    /// thumbnail list, itself inside the popup).
    pub fn thumbnail_frames(&self) -> Vec<SwitcherThumbnail> {
        if self.window.is_visible() && self.window_mode.get() {
            let opacity = wire_opacity(self.window.opacity());
            let geometry = gtk::gdk::Display::default()
                .and_then(|d| d.monitors().item(0))
                .and_downcast::<gtk::gdk::Monitor>()
                .map(|m| m.geometry());
            let (width, height) = geometry.map_or((1280, 800), |g| (g.width(), g.height()));
            let x0 = (width - self.window.width()) / 2;
            let y0 = (height - self.window.height()) / 2;
            return self
                .window_frames
                .borrow()
                .iter()
                .filter_map(|(window, frame)| {
                    if frame.width() == 0 || frame.height() == 0 {
                        return None;
                    }
                    let p =
                        frame.compute_point(&self.window, &gtk::graphene::Point::new(0.0, 0.0))?;
                    Some(SwitcherThumbnail {
                        window: *window,
                        x: x0 + p.x() as i32,
                        y: y0 + p.y() as i32,
                        width: frame.width(),
                        height: frame.height(),
                        opacity,
                    })
                })
                .collect();
        }
        if !self.thumbs_window.is_visible() {
            return Vec::new();
        }
        let opacity = wire_opacity(self.thumbs_window.opacity());
        let x0 = self.thumbs_window.margin(Edge::Left);
        let y0 = self.thumbs_window.margin(Edge::Top);
        let view = self.thumbs_scroller.width();
        self.frames
            .borrow()
            .iter()
            .filter_map(|(window, frame)| {
                if frame.width() == 0 {
                    return None;
                }
                // Frames scrolled out of the strip draw nothing.
                let v = frame
                    .compute_point(&self.thumbs_scroller, &gtk::graphene::Point::new(0.0, 0.0))?;
                if v.x() < 0.0 || v.x() as i32 + frame.width() > view {
                    return None;
                }
                let p = frame
                    .compute_point(&self.thumbs_window, &gtk::graphene::Point::new(0.0, 0.0))?;
                Some(SwitcherThumbnail {
                    window: *window,
                    x: x0 + p.x() as i32,
                    y: y0 + p.y() as i32,
                    width: frame.width(),
                    height: frame.height(),
                    opacity,
                })
            })
            .collect()
    }

    /// Rebuild the tiles; the selected tile's accessible name.
    fn rebuild(&self, now: &Shown) -> Option<String> {
        let mut selected_name = None;
        clear(&self.row);
        clear(&self.icons_row);
        self.tiles.borrow_mut().clear();
        self.window_frames.borrow_mut().clear();
        self.window_mode.set(now.all_windows);
        for list in [&self.list, &self.icons_list] {
            if now.all_windows {
                list.add_css_class("window-switcher");
            } else {
                list.remove_css_class("window-switcher");
            }
        }
        // WindowSwitcher's items are square (`super._init(true)`).
        self.row.set_homogeneous(now.all_windows);
        self.icons_row.set_homogeneous(now.all_windows);
        if now.items.len() != self.shown.borrow().items.len() {
            // A layer surface keeps its last size unless asked again; the
            // icons' surface must stay the popup's size.
            self.window.set_default_size(1, 1);
            self.icons_window.set_default_size(1, 1);
        }
        let apps = self.apps.get();
        let width = gtk::gdk::Display::default()
            .and_then(|d| d.monitors().item(0))
            .and_downcast::<gtk::gdk::Monitor>()
            .map(|m| m.geometry().width())
            .unwrap_or(1280);
        let icon_size = crate::logic::switcher_icon_size(now.items.len(), width);
        let mut selected_title = String::new();
        for (id, title, app_id, windows, window_icon) in &now.items {
            let entry = app_entry(&apps, app_id.as_deref());
            let icon = app_image(entry, window_icon.as_deref());
            // The app's name (window-backed apps: their app id), as
            // GNOME labels the tile; a window's title in the window list.
            let name = if now.all_windows {
                title.clone()
            } else {
                entry
                    .map(|e| e.name.clone())
                    .or_else(|| app_id.clone())
                    .unwrap_or_else(|| title.clone())
            };
            let selected = now.selected == Some(*id);
            let tile = gtk::Box::new(gtk::Orientation::Vertical, 0);
            tile.add_css_class("item-box");
            if now.all_windows {
                // WindowIcon (BOTH): the window fitted into a 128px box,
                // which the compositor draws it into, and the app's 48px
                // icon on the box's bottom-right corner, over the window.
                let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
                frame.set_size_request(WINDOW_PREVIEW_SIZE, WINDOW_PREVIEW_SIZE);
                tile.append(&frame);
                self.window_frames.borrow_mut().push((*id, frame));
                // The same item on the icons' surface: its 128px box with
                // the icon in the corner.
                let corner = gtk::Box::new(gtk::Orientation::Vertical, 0);
                corner.set_size_request(WINDOW_PREVIEW_SIZE, WINDOW_PREVIEW_SIZE);
                icon.set_pixel_size(APP_ICON_SIZE_SMALL);
                icon.set_halign(gtk::Align::End);
                icon.set_valign(gtk::Align::End);
                icon.set_vexpand(true);
                corner.append(&icon);
                let twin = gtk::Box::new(gtk::Orientation::Vertical, 0);
                twin.add_css_class("item-box");
                twin.append(&corner);
                self.icons_row.append(&twin);
                if selected {
                    selected_title = title.clone();
                }
            } else {
                icon.set_pixel_size(icon_size);
                tile.set_size_request(icon_size + 31, icon_size + 31);
                let label = gtk::Label::new(Some(&name));
                label.set_ellipsize(gtk::pango::EllipsizeMode::End);
                label.set_max_width_chars(1);
                label.set_hexpand(true);
                tile.append(&icon);
                tile.append(&label);
            }
            self.tiles.borrow_mut().push((*id, tile.clone()));
            if selected {
                tile.add_css_class("selected");
            }
            // Screen readers hear "<app>: <title>"; the selection is
            // marked selected, as GNOME's switcher does.
            let accessible_name = format!("{name}: {title}");
            tile.set_accessible_role(gtk::AccessibleRole::ListItem);
            tile.update_property(&[gtk::accessible::Property::Label(&accessible_name)]);
            tile.update_state(&[gtk::accessible::State::Selected(Some(selected))]);
            if selected {
                selected_name = Some(accessible_name);
            }
            if now.all_windows {
                self.row.append(&tile);
                continue;
            }
            // An app with several windows gets GNOME's arrow under its
            // tile, bright under the selected one.
            let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
            column.append(&tile);
            column.append(&arrow(*windows > 1, selected));
            self.row.append(&column);
        }
        // WindowSwitcher `highlight`: the one title is the selected
        // window's.
        for title in [&self.title, &self.icons_title] {
            title.set_text(&selected_title);
            title.set_visible(now.all_windows);
        }
        selected_name
    }
}

/// GNOME's arrow under an app tile (`drawArrow`, `St.Side.BOTTOM`): an
/// 8x4 triangle pointing down, 80% white, white under the selected app,
/// its room kept when the app has one window.
fn arrow(shown: bool, highlighted: bool) -> gtk::DrawingArea {
    let arrow = gtk::DrawingArea::new();
    arrow.add_css_class("switcher-arrow");
    arrow.set_content_width(2 * ARROW_HEIGHT);
    arrow.set_content_height(ARROW_HEIGHT);
    arrow.set_halign(gtk::Align::Center);
    arrow.set_opacity(if shown { 1.0 } else { 0.0 });
    let alpha = if highlighted { 1.0 } else { 0.8 };
    arrow.set_draw_func(move |_, cr, w, h| {
        let (w, h) = (f64::from(w), f64::from(h));
        cr.set_source_rgba(1.0, 1.0, 1.0, alpha);
        cr.set_line_width(1.0);
        cr.move_to(w, 0.0);
        cr.line_to((w * 0.5).floor(), h);
        cr.line_to(0.0, 0.0);
        let _ = cr.stroke_preserve();
        let _ = cr.fill();
    });
    arrow
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GNOME eased only the opacity of `actor`, at once, over 100 ms
    /// ease-out-quad; Tuna's fade from `from` to `to` draws what it drew.
    fn fades_as_captured(name: &str, actor: &str, from: f64, to: f64) {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/gnome-reference/popup-motion-reference.json"
        ))
        .unwrap();
        let family = &reference["families"][name];
        let transitions = family["transitions"].as_array().unwrap();
        assert_eq!(transitions.len(), 1, "{name}");
        let eased = &transitions[0];
        assert_eq!(eased["actor"], actor, "{name}");
        assert_eq!(eased["property"], "opacity", "{name}");
        assert_eq!(eased["mode"], "EASE_OUT_QUAD", "{name}");
        assert_eq!(eased["duration_ms"], FADE_MS, "{name}");
        assert_eq!(eased["start_ms"], 0, "{name}");
        assert_eq!(eased["delay_ms"], 0, "{name}");
        let samples = family["samples"].as_array().unwrap();
        let times: Vec<_> = samples
            .iter()
            .map(|s| s["t_ms"].as_f64().unwrap())
            .collect();
        assert_eq!(times, [0.0, 25.0, 50.0, 75.0, 100.0], "{name}");
        for (ms, sample) in times.into_iter().zip(samples) {
            let tuna = fade_at(from, to, ms, FADE_MS);
            let gnome = sample[actor]["opacity"].as_f64().unwrap();
            // GNOME cuts its 0-255 opacity short, the wire rounds.
            assert!(
                (f64::from(wire_opacity(tuna)) - gnome).abs() <= 1.0,
                "{name} at {ms} ms: opacity {tuna}, GNOME {gnome}/255"
            );
        }
    }

    #[test]
    fn switcher_thumbnails_fade_in_as_in_the_gnome_51_capture() {
        fades_as_captured("switcher-thumbnails-in", "thumbnails", 0.0, 1.0);
    }

    #[test]
    fn the_switcher_popup_fades_out_as_in_the_gnome_51_capture() {
        fades_as_captured("switcher-popup-out", "popup", 1.0, 0.0);
    }

    #[test]
    fn fade_diagnostics_are_complete_single_line_records() {
        for (animated, suffix) in [
            (Some(true), "start animated=true"),
            (Some(false), "start animated=false"),
            (None, "settled"),
        ] {
            let record = fade_record("popup-out", animated).unwrap();
            assert_eq!(
                record.as_bytes(),
                format!("tuna-shell-gtk: switcher fade popup-out {suffix}\n").as_bytes()
            );
            assert_eq!(record.bytes().filter(|byte| *byte == b'\n').count(), 1);
            assert!(!record.contains('\r'));
            assert!(record.len() < 512); // POSIX minimum PIPE_BUF.
        }
        assert_eq!(
            fade_record("thumbnails-out", None).unwrap(),
            "tuna-shell-gtk: switcher fade thumbnails-out settled\n"
        );
    }

    #[test]
    fn fade_diagnostics_reject_multiline_event_attribution() {
        for name in ["popup\nstart animated=true", "popup\rsettled"] {
            assert!(fade_record(name, Some(true)).is_none());
            assert!(fade_record(name, None).is_none());
        }
    }

    /// `.item-box` and `.thumbnail-box` padding on each side.
    const ITEM_PAD: i32 = 6;
    const BOX_PAD: i32 = 2;
    /// Border, paddings, spacing and a 20px title around one frame.
    const OVERHEAD: i32 =
        2 * (LIST_PAD + LIST_BORDER) + 2 * ITEM_PAD + 2 * BOX_PAD + BOX_SPACING + 20;

    fn inside(layout: &StripLayout, (w, h): (i32, i32)) -> bool {
        layout.x >= 0
            && layout.x + layout.width <= w
            && layout.y >= 0
            && layout.y + layout.height + layout.shadow_bottom <= h
    }

    #[test]
    fn strip_shrinks_to_fit_under_the_app_list_at_1280x800() {
        // GNOME 51 at 1280x800: the app list ends at y=476, the strip
        // starts 24px under it.
        let layout = strip_layout((1280, 800), 476, 500, 2 * 284 + 12 + 26, OVERHEAD);
        assert_eq!(layout.y, 500);
        // GNOME's addClones brings the list, border and all, down to
        // the bottom edge.
        assert_eq!(layout.y + layout.height, 800);
        assert_eq!(layout.frame_height, 800 - 500 - OVERHEAD);
        assert!(layout.frame_height < THUMBNAIL_SIZE);
        assert_eq!(layout.shadow_bottom, 0);
        assert!(inside(&layout, (1280, 800)));
    }

    #[test]
    fn strip_keeps_full_size_frames_with_room() {
        let layout = strip_layout((1920, 1200), 675, 960, 604, OVERHEAD);
        assert_eq!(layout.frame_height, THUMBNAIL_SIZE);
        assert_eq!(layout.shadow_bottom, LIST_MARGIN);
        assert_eq!(layout.x, 960 - 302);
        assert!(inside(&layout, (1920, 1200)));
    }

    #[test]
    fn strip_fits_at_125_percent_scale() {
        // 1280x800 at 125% is 1024x640 logical; a 24px title.
        let monitor = (1024, 640);
        let layout = strip_layout(monitor, 395, 400, 600, OVERHEAD + 4);
        assert!(layout.frame_height < THUMBNAIL_SIZE);
        assert!(inside(&layout, monitor));
    }

    #[test]
    fn many_windows_keep_the_strip_on_the_monitor() {
        // Twelve 284px items are far wider than the monitor: the list
        // takes the monitor's whole width (its shadow off the edges, as
        // altTab.js clamps it) and scrolls.
        let content = 12 * 284 + 11 * 12 + 26;
        let layout = strip_layout((1280, 800), 476, 1200, content, OVERHEAD);
        assert_eq!(layout.width, 1280);
        assert_eq!(layout.x, 0);
        assert!(inside(&layout, (1280, 800)));
    }

    #[test]
    fn strip_centres_under_the_icon_but_clamps_to_the_edges() {
        // altTab.js vfunc_allocate: `.switcher-popup` has no padding, so
        // the list stops at the monitor's edges.
        let left = strip_layout((1280, 800), 476, 10, 600, OVERHEAD);
        assert_eq!(left.x, 0);
        let right = strip_layout((1280, 800), 476, 1270, 600, OVERHEAD);
        assert_eq!(right.x + right.width, 1280);
        let centred = strip_layout((1280, 800), 475, 640, 600, OVERHEAD);
        assert_eq!(centred.x, 340);
    }

    #[test]
    fn window_images_take_their_frames_opacity_as_clutter_does() {
        // Clutter's actor opacity is 0-255: the compositor draws the
        // window images at the GTK frame's opacity on that scale.
        assert_eq!(wire_opacity(0.0), 0);
        assert_eq!(wire_opacity(1.0), 255);
        assert_eq!(wire_opacity(0.5), 128);
        // 50 ms into a 100 ms ease-out-quad fade in.
        assert_eq!(wire_opacity(ease_progress(50.0, 100.0)), 191);
        assert_eq!(wire_opacity(1.5), 255);
        assert_eq!(wire_opacity(-0.2), 0);
    }

    #[test]
    fn fades_are_100_ms_ease_out_quad_or_instant() {
        assert_eq!(ease_progress(0.0, 100.0), 0.0);
        assert_eq!(ease_progress(50.0, 100.0), 0.75);
        assert_eq!(ease_progress(100.0, 100.0), 1.0);
        assert_eq!(ease_progress(250.0, 100.0), 1.0);
        assert_eq!(ease_progress(0.0, 0.0), 1.0);
    }

    #[test]
    fn fades_follow_the_motion_policy() {
        use tuna_shell_control::{MotionLevel, MotionPolicy};
        let full = MotionPolicy::new(MotionLevel::Full, 1.0);
        assert_eq!(fade_ms(full), 100.0);
        assert_eq!(scroll_ms(full), 100.0);
        // Reduced Motion keeps the fades and snaps the scroll.
        let reduced = MotionPolicy::new(MotionLevel::FadeOnly, 1.0);
        assert_eq!(fade_ms(reduced), 100.0);
        assert_eq!(scroll_ms(reduced), 0.0);
        let off = MotionPolicy::new(MotionLevel::Off, 1.0);
        assert_eq!(fade_ms(off), 0.0);
        assert_eq!(scroll_ms(off), 0.0);
        // GNOME_SHELL_SLOWDOWN_FACTOR stretches them.
        assert_eq!(fade_ms(MotionPolicy::new(MotionLevel::Full, 2.0)), 200.0);
    }
}
