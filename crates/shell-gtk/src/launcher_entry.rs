//! Unity LauncherEntry badges and progress on the dash's and the dock's
//! app icons, as Dash to Dock draws them (`launcherAPI.js`'s
//! `LauncherEntryRemoteModel` and `appIconIndicators.js`'s
//! `UnityIndicator`).
//!
//! Apps send `com.canonical.Unity.LauncherEntry.Update(s app_uri, a{sv})`
//! with `count`, `count-visible`, `progress`, `progress-visible` and
//! `urgent` for `application://<desktop-id>`. Every sender keeps its own
//! entry per app; the one that sent last is what the icon shows, and a
//! sender leaving the bus takes its entries with it. The first update from
//! an object the shell has not heard from asks its `Query` for the full
//! state, so properties sent before the shell started are not lost.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4::{gio, glib};

pub const IFACE: &str = "com.canonical.Unity.LauncherEntry";
/// Owned as Dash to Dock does, so apps that look for a Unity launcher
/// before they send updates find one.
pub const UNITY_NAME: &str = "com.canonical.Unity";

/// The properties an icon shows, with launcherAPI.js's defaults.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Entry {
    pub count: i64,
    pub count_visible: bool,
    pub progress: f64,
    pub progress_visible: bool,
    pub urgent: bool,
}

/// One property of an update, as far as Tuna reads it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Property {
    Count(i64),
    CountVisible(bool),
    Progress(f64),
    ProgressVisible(bool),
    Urgent(bool),
}

impl Property {
    /// Bit per property, for which ones a sender set itself.
    fn bit(self) -> u8 {
        match self {
            Self::Count(_) => 1,
            Self::CountVisible(_) => 2,
            Self::Progress(_) => 4,
            Self::ProgressVisible(_) => 8,
            Self::Urgent(_) => 16,
        }
    }

    fn apply(self, entry: &mut Entry) {
        match self {
            Self::Count(v) => entry.count = v,
            Self::CountVisible(v) => entry.count_visible = v,
            Self::Progress(v) => entry.progress = v,
            Self::ProgressVisible(v) => entry.progress_visible = v,
            Self::Urgent(v) => entry.urgent = v,
        }
    }
}

fn number(value: &glib::Variant) -> Option<f64> {
    value
        .get::<f64>()
        .or_else(|| value.get::<i64>().map(|v| v as f64))
        .or_else(|| value.get::<i32>().map(f64::from))
        .or_else(|| value.get::<u32>().map(f64::from))
        .or_else(|| value.get::<u64>().map(|v| v as f64))
        .or_else(|| value.get::<i16>().map(f64::from))
        .or_else(|| value.get::<u16>().map(f64::from))
        .or_else(|| value.get::<u8>().map(f64::from))
}

fn integer(value: &glib::Variant) -> Option<i64> {
    value
        .get::<i64>()
        .or_else(|| value.get::<i32>().map(i64::from))
        .or_else(|| value.get::<u32>().map(i64::from))
        .or_else(|| {
            value
                .get::<u64>()
                .map(|v| i64::try_from(v).unwrap_or(i64::MAX))
        })
        .or_else(|| value.get::<i16>().map(i64::from))
        .or_else(|| value.get::<u16>().map(i64::from))
        .or_else(|| value.get::<u8>().map(i64::from))
}

/// The properties of an `a{sv}` Tuna reads; others (`quicklist`,
/// `updating`) and ill-typed values are skipped.
fn properties(dict: &glib::Variant) -> Vec<Property> {
    if !dict.is_type(glib::VariantTy::VARDICT) {
        return Vec::new();
    }
    dict.iter()
        .filter_map(|pair| {
            let name = pair.child_value(0).str()?.to_owned();
            let value = pair.child_value(1).as_variant()?;
            match name.as_str() {
                "count" => integer(&value).map(Property::Count),
                "count-visible" => value.get::<bool>().map(Property::CountVisible),
                "progress" => number(&value).map(Property::Progress),
                "progress-visible" => value.get::<bool>().map(Property::ProgressVisible),
                "urgent" => value.get::<bool>().map(Property::Urgent),
                _ => None,
            }
        })
        .collect()
}

/// The app an `app_uri` names, as its desktop id without `.desktop`:
/// launcherAPI.js drops the scheme (`application://`); senders and Tuna's
/// app list each spell the id with or without the suffix.
pub fn app_id(uri: &str) -> Option<String> {
    let rest = match uri.split_once("//") {
        Some((scheme, rest))
            if scheme.is_empty()
                || (scheme.ends_with(':')
                    && scheme[..scheme.len() - 1]
                        .chars()
                        .all(|c| c.is_alphanumeric() || c == '_')) =>
        {
            rest
        }
        _ => uri,
    };
    let id = app_key(rest);
    (!id.is_empty()).then(|| id.to_owned())
}

/// A desktop id without `.desktop`, as the model keys apps.
pub fn app_key(id: &str) -> &str {
    id.strip_suffix(".desktop").unwrap_or(id)
}

/// Dash to Dock's `_notificationBadgeCountToText`.
pub fn count_text(count: i64) -> String {
    let count = count as f64;
    if count <= 9999.0 {
        format!("{count}")
    } else if count < 1e5 {
        format!("{:.1}k", count / 1e3)
    } else if count < 1e6 {
        format!("{:.0}k", count / 1e3)
    } else if count < 1e8 {
        format!("{:.1}M", count / 1e6)
    } else if count < 1e9 {
        format!("{:.0}M", count / 1e6)
    } else {
        format!("{:.1}B", count / 1e9)
    }
}

impl Entry {
    /// The badge's text: a visible count above zero.
    pub fn badge(&self) -> Option<String> {
        (self.count_visible && self.count > 0).then(|| count_text(self.count))
    }

    /// The bar's fill, 0 to 1: a visible, non-negative progress
    /// (`setProgress(progressVisible ? progress : -1)`).
    pub fn bar(&self) -> Option<f64> {
        (self.progress_visible && self.progress >= 0.0 && self.progress.is_finite())
            .then(|| self.progress.min(1.0))
    }
}

/// One sender's entry for one app, and which properties it set itself
/// (a `Query` reply fills in only the others).
#[derive(Clone, Debug, Default)]
struct Remote {
    entry: Entry,
    set: u8,
}

/// launcherAPI.js's model: per app, a stack of senders' entries whose top
/// (the last to send) the icon shows.
#[derive(Default)]
pub struct Model {
    stacks: HashMap<String, Vec<(String, Remote)>>,
}

impl Model {
    /// The entry `app_id`'s icon shows.
    pub fn get(&self, app_id: &str) -> Entry {
        self.stacks
            .get(app_id)
            .and_then(|stack| stack.last())
            .map(|(_, remote)| remote.entry)
            .unwrap_or_default()
    }

    /// An `Update` from `sender`: its entry for the app takes the
    /// properties and goes on top. Whether the shown entry changed.
    pub fn update(&mut self, sender: &str, app_id: &str, props: &glib::Variant) -> bool {
        self.merge(sender, app_id, &properties(props), false)
    }

    /// A `Query` reply from `sender`: fills the properties its updates
    /// have not set, without moving its entry.
    pub fn queried(&mut self, sender: &str, app_id: &str, props: &glib::Variant) -> bool {
        self.merge(sender, app_id, &properties(props), true)
    }

    fn merge(&mut self, sender: &str, app_id: &str, props: &[Property], query: bool) -> bool {
        let before = self.get(app_id);
        let stack = self.stacks.entry(app_id.to_owned()).or_default();
        let index = stack.iter().position(|(s, _)| s == sender);
        let mut remote = match index {
            Some(i) if query => {
                let remote = &mut stack[i].1;
                for p in props {
                    if remote.set & p.bit() == 0 {
                        p.apply(&mut remote.entry);
                    }
                }
                return self.get(app_id) != before;
            }
            Some(i) => stack.remove(i).1,
            None => Remote::default(),
        };
        for p in props {
            p.apply(&mut remote.entry);
            if !query {
                remote.set |= p.bit();
            }
        }
        if query {
            // Nothing from this sender for the app yet: below the others.
            stack.insert(0, (sender.to_owned(), remote));
        } else {
            stack.push((sender.to_owned(), remote));
        }
        self.get(app_id) != before
    }

    /// `NameOwnerChanged(name, old, new)` as launcherAPI.js reads it: the
    /// entries of `old` move to `new`, or go when there is no new owner.
    /// The apps whose shown entry changed.
    pub fn owner_changed(&mut self, old: &str, new: &str) -> Vec<String> {
        if old.is_empty() {
            return Vec::new();
        }
        let renamed = !new.is_empty()
            && !self
                .stacks
                .values()
                .any(|stack| stack.iter().any(|(s, _)| s == new));
        let mut changed = Vec::new();
        for (app, stack) in &mut self.stacks {
            let Some(i) = stack.iter().position(|(s, _)| s == old) else {
                continue;
            };
            if renamed {
                stack[i].0 = new.to_owned();
            } else {
                let top = i + 1 == stack.len();
                let before = stack[i].1.entry;
                stack.remove(i);
                let after = stack.last().map(|(_, r)| r.entry).unwrap_or_default();
                if top && after != before {
                    changed.push(app.clone());
                }
            }
        }
        self.stacks.retain(|_, stack| !stack.is_empty());
        changed.sort();
        changed
    }
}

/// The decorations on one app icon: the count badge, the progress bar and
/// the urgent mark.
#[derive(Clone)]
pub struct Decor(Rc<DecorInner>);

struct DecorInner {
    overlay: glib::WeakRef<gtk::Overlay>,
    image: glib::WeakRef<gtk::Image>,
    badge: glib::WeakRef<gtk::Label>,
    bar: glib::WeakRef<gtk::DrawingArea>,
    button: RefCell<Option<glib::WeakRef<gtk::Button>>>,
    fill: Rc<Cell<f64>>,
    app: RefCell<Option<String>>,
    name: RefCell<String>,
    shown: Cell<Option<Entry>>,
}

/// Dash to Dock's default `dash-max-icon-size`, which the badge's font
/// scales against.
const DEFAULT_ICON: f64 = 48.0;

/// `_updateNotificationBadgeStyle`: the badge's font scale for an icon.
pub fn badge_scale(icon: i32) -> f64 {
    let icon = f64::from(icon.max(1));
    let multiplier = if icon < DEFAULT_ICON {
        (icon + icon * 0.3).clamp(24.0, DEFAULT_ICON) / DEFAULT_ICON
    } else {
        icon / DEFAULT_ICON
    };
    0.9 * multiplier
}

/// The accessible name of an icon with a count:
/// `_updateNotificationAccessibility`.
pub fn accessible_name(name: &str, count: i64) -> String {
    match count {
        c if c <= 0 => name.to_owned(),
        1 => format!("{name}, 1 unread notification"),
        c => format!("{name}, {c} unread notifications"),
    }
}

impl Decor {
    /// Put `image` in an overlay carrying its decorations; the overlay
    /// takes the image's place in the tile.
    pub fn wrap(image: &gtk::Image) -> (gtk::Overlay, Self) {
        let overlay = gtk::Overlay::new();
        overlay.add_css_class("launcher-entry");
        overlay.set_halign(image.halign());
        overlay.set_valign(image.valign());
        overlay.set_child(Some(image));
        let fill = Rc::new(Cell::new(0.0));
        let bar = gtk::DrawingArea::new();
        bar.add_css_class("launcher-progress");
        bar.set_can_target(false);
        bar.set_visible(false);
        {
            let fill = fill.clone();
            bar.set_draw_func(move |area, cr, w, h| {
                let rtl = area.direction() == gtk::TextDirection::Rtl;
                draw_progress(cr, f64::from(w.min(h)), w, h, fill.get(), rtl);
            });
        }
        overlay.add_overlay(&bar);
        let badge = gtk::Label::new(None);
        badge.add_css_class("launcher-badge");
        badge.set_halign(gtk::Align::End);
        badge.set_valign(gtk::Align::Start);
        badge.set_can_target(false);
        badge.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        badge.set_visible(false);
        overlay.add_overlay(&badge);
        let decor = Self(Rc::new(DecorInner {
            overlay: overlay.downgrade(),
            image: image.downgrade(),
            badge: badge.downgrade(),
            bar: bar.downgrade(),
            button: RefCell::new(None),
            fill,
            app: RefCell::new(None),
            name: RefCell::new(String::new()),
            shown: Cell::new(None),
        }));
        register(&decor);
        (overlay, decor)
    }

    /// The button whose accessible name carries the count.
    pub fn set_button(&self, button: &gtk::Button) {
        *self.0.button.borrow_mut() = Some(button.downgrade());
    }

    /// The app the icon is for (`None` for a place or a window without an
    /// app) and its name; shows its entry.
    pub fn set_app(&self, app_id: Option<&str>, name: &str) {
        let app_id = app_id.map(app_key);
        *self.0.app.borrow_mut() = app_id.map(str::to_owned);
        *self.0.name.borrow_mut() = name.to_owned();
        self.0.shown.set(None);
        let entry = app_id.map_or_else(Entry::default, |id| {
            ENTRIES.with(|e| e.model.borrow().get(id))
        });
        self.show(entry);
    }

    /// Show `entry`, sized for the image's icon.
    fn show(&self, entry: Entry) {
        let inner = &self.0;
        let icon = inner.image.upgrade().map_or(64, |i| i.pixel_size());
        let same = inner.shown.get().unwrap_or_default() == entry;
        if let Some(badge) = inner.badge.upgrade() {
            match entry.badge() {
                Some(text) => {
                    badge.set_text(&text);
                    let attrs = gtk::pango::AttrList::new();
                    attrs.insert(gtk::pango::AttrFloat::new_scale(badge_scale(icon)));
                    badge.set_attributes(Some(&attrs));
                    badge.set_visible(true);
                }
                None => badge.set_visible(false),
            }
        }
        if let Some(bar) = inner.bar.upgrade() {
            match entry.bar() {
                Some(fill) => {
                    inner.fill.set(fill);
                    bar.set_visible(true);
                    bar.queue_draw();
                }
                None => bar.set_visible(false),
            }
        }
        if let Some(overlay) = inner.overlay.upgrade() {
            if entry.urgent {
                overlay.add_css_class("launcher-urgent");
            } else {
                overlay.remove_css_class("launcher-urgent");
            }
        }
        if let Some(button) = inner.button.borrow().as_ref().and_then(|b| b.upgrade()) {
            let count = if entry.badge().is_some() {
                entry.count
            } else {
                0
            };
            button.update_property(&[gtk::accessible::Property::Label(&accessible_name(
                &inner.name.borrow(),
                count,
            ))]);
        }
        if !same {
            if let Some(app) = inner.app.borrow().as_deref() {
                crate::dock::trace(format_args!(
                    "launcher-entry {app} badge={:?} progress={:?} urgent={}",
                    entry.badge(),
                    entry.bar(),
                    entry.urgent
                ));
            }
        }
        inner.shown.set(Some(entry));
    }

    fn alive(&self) -> bool {
        self.0.overlay.upgrade().is_some()
    }
}

/// Dash to Dock's `_drawProgressOverlay` in a `w`×`h` area holding an
/// `icon`-sized icon at its centre: a rounded track along the icon's
/// bottom and the finished part over it, from the right in RTL.
fn draw_progress(cr: &gtk::cairo::Context, icon: f64, w: i32, h: i32, fill: f64, rtl: bool) {
    let mut x = ((f64::from(w) - icon) / 2.0).floor();
    let mut y = ((f64::from(h) - icon) / 2.0).floor();
    let h_pad = icon * 0.05;
    let v_pad = icon * 0.05;
    let mut width = icon - 2.0 * h_pad;
    let mut height = (18.0f64).min(0.2 * icon).floor();
    x += h_pad;
    y += icon - height - v_pad;
    let line = 1.0;
    cr.set_line_width(line);
    // The track: #404040 to #595959 between 0.4 and 0.9 of its height,
    // edged with white at 10% to 40%.
    x += line;
    y += line;
    width -= 2.0 * line;
    height -= 2.0 * line;
    let gradient = |stops: [(f64, (f64, f64, f64, f64)); 2]| {
        let g = gtk::cairo::LinearGradient::new(0.0, y, 0.0, y + height);
        for (offset, (r, gr, b, a)) in stops {
            g.add_color_stop_rgba(offset, r / 255.0, gr / 255.0, b / 255.0, a / 255.0);
        }
        g
    };
    let track_fill = gradient([
        (0.4, (64.0, 64.0, 64.0, 255.0)),
        (0.9, (89.0, 89.0, 89.0, 255.0)),
    ]);
    let track_edge = gradient([
        (0.5, (128.0, 128.0, 128.0, 26.0)),
        (0.9, (204.0, 204.0, 204.0, 102.0)),
    ]);
    rounded_line(
        cr,
        x + line / 2.0,
        y + line / 2.0,
        width,
        height,
        &track_edge,
        &track_fill,
    );
    // The finished part: #cccccc edged with #e6e6e6.
    x += line;
    y += line;
    width -= 2.0 * line;
    height -= 2.0 * line;
    let done = (fill.clamp(0.0, 1.0) * width).ceil();
    if done <= 0.0 {
        return;
    }
    let bar_fill = gtk::cairo::SolidPattern::from_rgb(0.8, 0.8, 0.8);
    let bar_edge = gtk::cairo::SolidPattern::from_rgb(0.9, 0.9, 0.9);
    let start = if rtl { x + width - done } else { x };
    rounded_line(
        cr,
        start + line / 2.0,
        y + line / 2.0,
        done,
        height,
        &bar_edge,
        &bar_fill,
    );
}

/// Dash to Dock's `Utils.drawRoundedLine` with both ends rounded.
fn rounded_line(
    cr: &gtk::cairo::Context,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    stroke: &impl AsRef<gtk::cairo::Pattern>,
    fill: &impl AsRef<gtk::cairo::Pattern>,
) {
    if height > width {
        let shift = (height - width) / 2.0;
        return rounded_line_inner(cr, x - shift, y, height, height, stroke, fill);
    }
    rounded_line_inner(cr, x, y, width, height, stroke, fill);
}

fn rounded_line_inner(
    cr: &gtk::cairo::Context,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    stroke: &impl AsRef<gtk::cairo::Pattern>,
    fill: &impl AsRef<gtk::cairo::Pattern>,
) {
    let r = height / 2.0;
    cr.new_path();
    cr.arc(
        x + r,
        y + r,
        r,
        std::f64::consts::FRAC_PI_2,
        3.0 * std::f64::consts::FRAC_PI_2,
    );
    cr.arc(
        x + width - r,
        y + r,
        r,
        -std::f64::consts::FRAC_PI_2,
        std::f64::consts::FRAC_PI_2,
    );
    cr.close_path();
    let _ = cr.set_source(fill.as_ref());
    let _ = cr.fill_preserve();
    let _ = cr.set_source(stroke.as_ref());
    let _ = cr.stroke();
}

/// The shell's launcher entries and the icons showing them.
#[derive(Default)]
struct Entries {
    model: RefCell<Model>,
    decors: RefCell<Vec<Decor>>,
    /// The (sender, path) pairs already asked with `Query`.
    queried: RefCell<HashSet<(String, String)>>,
    attached: Cell<bool>,
}

thread_local! {
    static ENTRIES: Rc<Entries> = Rc::default();
}

fn register(decor: &Decor) {
    ENTRIES.with(|e| {
        let mut decors = e.decors.borrow_mut();
        decors.retain(Decor::alive);
        decors.push(decor.clone());
    });
}

/// Redraw the icons of `app_id`.
fn changed(app_id: &str) {
    let (entry, decors) = ENTRIES.with(|e| {
        let mut decors = e.decors.borrow_mut();
        decors.retain(Decor::alive);
        let mine: Vec<Decor> = decors
            .iter()
            .filter(|d| d.0.app.borrow().as_deref() == Some(app_id))
            .cloned()
            .collect();
        (e.model.borrow().get(app_id), mine)
    });
    for decor in decors {
        decor.show(entry);
    }
}

/// The entry the dash and the docks show for `app_id` (tests, proofs).
#[cfg(test)]
fn current(app_id: &str) -> Entry {
    ENTRIES.with(|e| e.model.borrow().get(app_id))
}

/// Follow the launcher entries on the session bus, once.
pub fn attach() {
    if ENTRIES.with(|e| e.attached.replace(true)) {
        return;
    }
    gio::bus_get(
        gio::BusType::Session,
        None::<&gio::Cancellable>,
        |conn| match conn {
            Ok(conn) => watch(&conn),
            Err(e) => eprintln!("tuna-shell-gtk: no session bus, no launcher entries: {e}"),
        },
    );
}

/// Subscribe on `conn` to `Update` and `NameOwnerChanged`, and own
/// `com.canonical.Unity`. The subscriptions live as long as the shell.
pub fn watch(conn: &gio::DBusConnection) {
    let sub = conn.subscribe_to_signal(
        None,
        Some(IFACE),
        Some("Update"),
        None,
        None,
        gio::DBusSignalFlags::NONE,
        |signal| {
            let params = signal.parameters;
            if !glib::VariantTy::new("(sa{sv})").is_ok_and(|ty| params.is_type(ty)) {
                return;
            }
            let Some(uri) = params.child_value(0).str().map(str::to_owned) else {
                return;
            };
            on_update(
                signal.connection,
                signal.sender_name,
                signal.object_path,
                &uri,
                &params.child_value(1),
            );
        },
    );
    std::mem::forget(sub);
    let sub = conn.subscribe_to_signal(
        Some("org.freedesktop.DBus"),
        Some("org.freedesktop.DBus"),
        Some("NameOwnerChanged"),
        Some("/org/freedesktop/DBus"),
        None,
        gio::DBusSignalFlags::NONE,
        |signal| {
            let Some((_, old, new)) = signal.parameters.get::<(String, String, String)>() else {
                return;
            };
            if old.is_empty() {
                return;
            }
            ENTRIES.with(|e| e.queried.borrow_mut().retain(|(s, _)| *s != old));
            let apps = ENTRIES.with(|e| e.model.borrow_mut().owner_changed(&old, &new));
            for app in apps {
                changed(&app);
            }
        },
    );
    std::mem::forget(sub);
    // Held as long as the shell's bus connection lives. A plain
    // `RequestName` rather than `bus_own_name_on_connection`: GLib calls the
    // name-lost handler with a NULL connection when the bus goes away, and
    // gio-rs unwraps that argument as a `DBusConnection`, so the shell panicked
    // at logout (gio-0.22.11 dbus.rs:19, V-NOPANIC in the Marlin VM lane).
    // Flags: ALLOW_REPLACEMENT (1) | REPLACE_EXISTING (2).
    conn.call(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "RequestName",
        Some(&(UNITY_NAME, 3u32).to_variant()),
        glib::VariantTy::new("(u)").ok(),
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
        |_| {},
    );
}

fn on_update(
    conn: &gio::DBusConnection,
    sender: &str,
    path: &str,
    uri: &str,
    props: &glib::Variant,
) {
    if sender.is_empty() {
        return;
    }
    let Some(app) = app_id(uri) else { return };
    let moved = ENTRIES.with(|e| e.model.borrow_mut().update(sender, &app, props));
    if moved {
        changed(&app);
    }
    let first = ENTRIES.with(|e| {
        e.queried
            .borrow_mut()
            .insert((sender.to_owned(), path.to_owned()))
    });
    if first {
        query(conn, sender, path);
    }
}

/// Ask an emitter's `Query` for its full state. Many emitters (Electron,
/// Chromium) export no object; their error is ignored.
fn query(conn: &gio::DBusConnection, sender: &str, path: &str) {
    let sender_owned = sender.to_owned();
    conn.call(
        Some(sender),
        path,
        IFACE,
        "Query",
        None,
        glib::VariantTy::new("(sa{sv})").ok(),
        gio::DBusCallFlags::NO_AUTO_START,
        2000,
        None::<&gio::Cancellable>,
        move |reply| {
            let Ok(reply) = reply else { return };
            let Some(app) = reply.child_value(0).str().and_then(app_id) else {
                return;
            };
            let moved = ENTRIES.with(|e| {
                e.model
                    .borrow_mut()
                    .queried(&sender_owned, &app, &reply.child_value(1))
            });
            if moved {
                changed(&app);
            }
        },
    );
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use glib::prelude::ToVariant;

    fn props(pairs: &[(&str, glib::Variant)]) -> glib::Variant {
        let dict = glib::VariantDict::new(None);
        for (k, v) in pairs {
            dict.insert_value(k, v);
        }
        dict.end()
    }

    #[test]
    fn app_uris_name_desktop_ids() {
        assert_eq!(
            app_id("application://org.mozilla.Thunderbird.desktop").as_deref(),
            Some("org.mozilla.Thunderbird")
        );
        assert_eq!(app_id("application://signal").as_deref(), Some("signal"));
        assert_eq!(app_id("firefox.desktop").as_deref(), Some("firefox"));
        assert_eq!(app_id("//foo.desktop").as_deref(), Some("foo"));
        assert_eq!(app_id("application://.desktop"), None);
        assert_eq!(app_id("application://"), None);
        assert_eq!(app_id(""), None);
    }

    #[test]
    fn counts_read_as_dash_to_dock_writes_them() {
        assert_eq!(count_text(7), "7");
        assert_eq!(count_text(9999), "9999");
        assert_eq!(count_text(12_345), "12.3k");
        assert_eq!(count_text(123_456), "123k");
        assert_eq!(count_text(1_234_567), "1.2M");
        assert_eq!(count_text(123_456_789), "123M");
        assert_eq!(count_text(1_234_567_890), "1.2B");
    }

    #[test]
    fn only_visible_counts_and_progress_show() {
        let mut e = Entry {
            count: 3,
            ..Entry::default()
        };
        assert_eq!(e.badge(), None);
        e.count_visible = true;
        assert_eq!(e.badge().as_deref(), Some("3"));
        e.count = 0;
        assert_eq!(e.badge(), None);
        e.progress = 1.7;
        assert_eq!(e.bar(), None);
        e.progress_visible = true;
        assert_eq!(e.bar(), Some(1.0));
        e.progress = -1.0;
        assert_eq!(e.bar(), None);
        e.progress = f64::NAN;
        assert_eq!(e.bar(), None);
    }

    #[test]
    fn updates_merge_and_take_lenient_types() {
        let mut model = Model::default();
        let app = "org.example.App.desktop";
        assert!(model.update(
            ":1.5",
            app,
            &props(&[
                ("count", 4i64.to_variant()),
                ("count-visible", true.to_variant()),
                ("quicklist", "/menu".to_variant()),
            ])
        ));
        // An update carries only what changed; an int32 count is read too.
        assert!(model.update(
            ":1.5",
            app,
            &props(&[
                ("count", 5i32.to_variant()),
                ("progress", 0.25f64.to_variant()),
                ("progress-visible", true.to_variant()),
                ("urgent", "yes".to_variant()),
            ])
        ));
        assert_eq!(
            model.get(app),
            Entry {
                count: 5,
                count_visible: true,
                progress: 0.25,
                progress_visible: true,
                urgent: false,
            }
        );
        // Nothing new: unchanged.
        assert!(!model.update(":1.5", app, &props(&[("count", 5i64.to_variant())])));
        // Not a dict: ignored.
        assert!(!model.update(":1.5", app, &7i32.to_variant()));
    }

    #[test]
    fn the_last_sender_shows_and_a_leaving_sender_takes_its_entry() {
        let mut model = Model::default();
        let app = "a.desktop";
        model.update(
            ":1.1",
            app,
            &props(&[
                ("count", 1i64.to_variant()),
                ("count-visible", true.to_variant()),
            ]),
        );
        model.update(":1.2", app, &props(&[("urgent", true.to_variant())]));
        // The top is :1.2's entry alone (launcherAPI.js does not merge).
        assert_eq!(model.get(app).count, 0);
        assert!(model.get(app).urgent);
        // :1.2 leaves: :1.1's shows again.
        assert_eq!(model.owner_changed(":1.2", ""), vec![app.to_owned()]);
        assert_eq!(model.get(app).count, 1);
        // :1.1 renamed: kept, nothing changes.
        assert!(model.owner_changed(":1.1", ":1.9").is_empty());
        assert_eq!(model.get(app).count, 1);
        // :1.9 leaves: nothing left.
        assert_eq!(model.owner_changed(":1.9", ""), vec![app.to_owned()]);
        assert_eq!(model.get(app), Entry::default());
        assert!(model.stacks.is_empty());
        // A name the model never saw changes nothing.
        assert!(model.owner_changed("", ":1.3").is_empty());
        assert!(model.owner_changed(":1.4", "").is_empty());
    }

    #[test]
    fn a_query_reply_fills_only_what_updates_have_not_set() {
        let mut model = Model::default();
        let app = "a.desktop";
        model.update(":1.1", app, &props(&[("count", 9i64.to_variant())]));
        let reply = props(&[
            ("count", 2i64.to_variant()),
            ("count-visible", true.to_variant()),
            ("progress", 0.5f64.to_variant()),
        ]);
        assert!(model.queried(":1.1", app, &reply));
        let e = model.get(app);
        assert_eq!((e.count, e.count_visible, e.progress), (9, true, 0.5));
        // A reply from a sender with nothing yet goes under the others.
        model.queried(":1.2", app, &props(&[("count", 1i64.to_variant())]));
        assert_eq!(model.get(app).count, 9);
        model.owner_changed(":1.1", "");
        assert_eq!(model.get(app).count, 1);
    }

    #[test]
    fn the_badge_scales_with_the_icon_as_dash_to_dock_s() {
        assert!((badge_scale(48) - 0.9).abs() < 1e-9);
        assert!((badge_scale(64) - 1.2).abs() < 1e-9);
        // Small icons keep a legible badge: at least 24/48 of the size.
        assert!((badge_scale(16) - 0.45).abs() < 1e-9);
        assert!((badge_scale(32) - 0.9 * 41.6 / 48.0).abs() < 1e-9);
    }

    #[test]
    fn the_accessible_name_counts_unread_notifications() {
        assert_eq!(accessible_name("Mail", 0), "Mail");
        assert_eq!(accessible_name("Mail", 1), "Mail, 1 unread notification");
        assert_eq!(accessible_name("Mail", 12), "Mail, 12 unread notifications");
    }

    /// A private bus daemon, killed on drop.
    pub(crate) struct Bus(std::process::Child, pub(crate) String);

    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    pub(crate) fn private_bus() -> Option<Bus> {
        use std::io::BufRead;
        let mut child = std::process::Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .ok()?;
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take()?)
            .read_line(&mut line)
            .ok()?;
        Some(Bus(child, line.trim().to_owned()))
    }

    pub(crate) fn connect(address: &str) -> gio::DBusConnection {
        gio::DBusConnection::for_address_sync(
            address,
            gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
            None,
            None::<&gio::Cancellable>,
        )
        .unwrap()
    }

    pub(crate) fn spin_until(what: &str, check: impl Fn() -> bool) {
        let context = glib::MainContext::ref_thread_default();
        let started = std::time::Instant::now();
        while !check() {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(5),
                "{what} never happened"
            );
            context.iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// `(sa{sv})` for the test app.
    fn live(props: glib::Variant) -> glib::Variant {
        glib::Variant::tuple_from_iter([
            "application://org.example.Live.desktop".to_variant(),
            props,
        ])
    }

    const QUERY_XML: &str = r#"<node><interface name="com.canonical.Unity.LauncherEntry">
        <method name="Query"><arg type="s" direction="out"/><arg type="a{sv}" direction="out"/></method>
        <signal name="Update"><arg type="s"/><arg type="a{sv}"/></signal>
      </interface></node>"#;

    /// Over a private bus: the shell owns `com.canonical.Unity`, an
    /// app's `Update` reaches the model, its `Query` fills in the rest,
    /// and its leaving the bus clears its entry. (The icons are drawn in
    /// the gtk-shell proof.)
    #[test]
    fn a_live_app_updates_queries_and_leaves() {
        let Some(bus) = private_bus() else {
            eprintln!("skipped: no dbus-daemon");
            return;
        };
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let shell = connect(&bus.1);
                watch(&shell);
                let app_conn = connect(&bus.1);
                spin_until("com.canonical.Unity owned", || {
                    app_conn
                        .call_sync(
                            Some("org.freedesktop.DBus"),
                            "/org/freedesktop/DBus",
                            "org.freedesktop.DBus",
                            "NameHasOwner",
                            Some(&(UNITY_NAME,).to_variant()),
                            None,
                            gio::DBusCallFlags::NONE,
                            1000,
                            None::<&gio::Cancellable>,
                        )
                        .ok()
                        .and_then(|r| r.child_value(0).get::<bool>())
                        .unwrap_or(false)
                });
                // The app exports Query with a progress the shell has not
                // seen yet.
                let info = gio::DBusNodeInfo::for_xml(QUERY_XML)
                    .unwrap()
                    .lookup_interface(IFACE)
                    .unwrap();
                let _registration = app_conn
                    .register_object("/org/example/Live", &info)
                    .method_call(|_, _, _, _, _, _, invocation| {
                        let reply = live(props(&[
                            ("progress", 0.75f64.to_variant()),
                            ("progress-visible", true.to_variant()),
                            ("count", 99i64.to_variant()),
                        ]));
                        invocation.return_value(Some(&reply));
                    })
                    .build()
                    .unwrap();
                app_conn
                    .emit_signal(
                        None::<&str>,
                        "/org/example/Live",
                        IFACE,
                        "Update",
                        Some(&live(props(&[
                            ("count", 3i64.to_variant()),
                            ("count-visible", true.to_variant()),
                        ]))),
                    )
                    .unwrap();
                let app = "org.example.Live";
                spin_until("the update and the query", || {
                    let e = current(app);
                    e.count == 3 && e.bar() == Some(0.75)
                });
                // The update's count stands over the query's.
                assert_eq!(current(app).badge().as_deref(), Some("3"));
                app_conn
                    .emit_signal(
                        None::<&str>,
                        "/org/example/Live",
                        IFACE,
                        "Update",
                        Some(&live(props(&[("progress-visible", false.to_variant())]))),
                    )
                    .unwrap();
                spin_until("the bar hidden", || current(app).bar().is_none());
                // The app leaves the bus: its entry goes.
                app_conn.close_sync(None::<&gio::Cancellable>).unwrap();
                spin_until("the entry cleared", || current(app) == Entry::default());
            })
            .unwrap();
    }
}
