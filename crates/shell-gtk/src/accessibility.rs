//! GNOME accessibility indicator, keyboard focus visibility preference, and
//! screen reader announcements.
use crate::gtk;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

const FOCUS_KEY: &str = "keyboard-focus-visible-timeout";
const BOOLEAN_ITEMS: &[(&str, &str, &str)] = &[
    (
        "High Contrast",
        "org.gnome.desktop.a11y.interface",
        "high-contrast",
    ),
    (
        "Zoom",
        "org.gnome.desktop.a11y.applications",
        "screen-magnifier-enabled",
    ),
    (
        "Screen Reader",
        "org.gnome.desktop.a11y.applications",
        "screen-reader-enabled",
    ),
    (
        "Screen Keyboard",
        "org.gnome.desktop.a11y.applications",
        "screen-keyboard-enabled",
    ),
    (
        "Visual Alerts",
        "org.gnome.desktop.wm.preferences",
        "visual-bell",
    ),
    (
        "Sticky Keys",
        "org.gnome.desktop.a11y.keyboard",
        "stickykeys-enable",
    ),
    (
        "Slow Keys",
        "org.gnome.desktop.a11y.keyboard",
        "slowkeys-enable",
    ),
    (
        "Bounce Keys",
        "org.gnome.desktop.a11y.keyboard",
        "bouncekeys-enable",
    ),
    (
        "Mouse Keys",
        "org.gnome.desktop.a11y.keyboard",
        "mousekeys-enable",
    ),
    // Tuna's colour-vision filter (#1643), beyond GNOME 51's ten rows:
    // the compositor draws the screen through `filter` while it is on.
    (
        "Color Filter",
        tuna_shell_control::gsettings::COLOR_FILTER_SCHEMA,
        "enabled",
    ),
];
fn has_key(settings: &gio::Settings, key: &str) -> bool {
    settings.settings_schema().is_some_and(|s| s.has_key(key))
}
fn indicator_visible(always: bool, mut active: impl Iterator<Item = bool>) -> bool {
    always || active.any(|a| a)
}

/// Speak `message` through the screen reader without moving its focus.
/// gnome-shell reaches Orca through ATK roles GTK 4 lacks (a banner's
/// `NOTIFICATION`, the switcher's selected-item focus that Orca's
/// gnome-shell script follows); GTK's AT-SPI announcement is the event
/// Orca presents for them here.
pub fn announce(widget: &impl IsA<gtk::Accessible>, message: &str) {
    announce_at(widget, message, gtk::AccessibleAnnouncementPriority::Medium);
}

/// [`announce`] at `priority`, and only where a screen reader can hear
/// it ([`reaches_screen_reader`]).
pub fn announce_at(
    widget: &impl IsA<gtk::Accessible>,
    message: &str,
    priority: gtk::AccessibleAnnouncementPriority,
) {
    if !message.is_empty() && reaches_screen_reader() {
        widget.announce(message, priority);
    }
}

/// Whether the shell's AT contexts talk to an accessibility bus. When
/// none answers (no at-spi2-core in the session), GTK gives every widget
/// its test AT context instead (`gtkatcontext.c` `gtk_at_context_create`),
/// whose class has no `announce`: `gtk_accessible_announce` then calls a
/// NULL function (GTK 4.14 through main) and the shell dies by SIGSEGV,
/// as drm-smoke's two-output leg saw on the screenshot banner. Without a
/// bus no screen reader could hear the announcement anyway.
///
/// `GTK_A11Y=none` gives widgets no context at all, and a widget in
/// destruction answers none either, where `AccessibleExt::at_context`
/// assumes one; so the backend is read from a fresh probe widget, which
/// GTK hands the same backend as every other widget on the display.
fn reaches_screen_reader() -> bool {
    if std::env::var("GTK_A11Y").is_ok_and(|backend| backend.eq_ignore_ascii_case("none")) {
        return false;
    }
    let context = gtk::Label::new(None).at_context();
    glib::Type::from_name("GtkTestATContext").is_none_or(|test| !context.type_().is_a(test))
}

pub fn open_settings() {
    if let Err(error) = tuna_shell_host::apps::application_command("gnome-control-center")
        .arg("universal-access")
        .spawn()
    {
        eprintln!("tuna-shell-gtk: accessibility settings: {error}");
    }
}

pub fn menu() -> gtk::MenuButton {
    let popover = crate::transient::MenuPopover::new_popover();
    let column = gtk::Box::new(gtk::Orientation::Vertical, 8);
    column.set_halign(gtk::Align::Start);
    column.set_margin_top(12);
    column.set_margin_bottom(12);
    column.set_margin_start(12);
    column.set_margin_end(12);
    let mut items = Vec::new();
    let mut retained = Vec::new();
    for (label, schema, key) in BOOLEAN_ITEMS {
        let item = gtk::CheckButton::with_label(label);
        if let Some(settings) = crate::settings(schema).filter(|s| has_key(s, key)) {
            settings.bind(key, &item, "active").build();
            retained.push(settings);
        } else {
            item.set_sensitive(false);
        }
        column.append(&item);
        items.push(item);
    }
    let large = gtk::CheckButton::with_label("Large Text");
    // GNOME places Large Text between Zoom and Screen Reader.
    column.insert_child_after(&large, Some(&items[1]));
    if let Some(settings) = crate::settings(crate::INTERFACE_SCHEMA) {
        large.set_active(settings.double("text-scaling-factor") > 1.0);
        settings.bind_writable("text-scaling-factor", &large, "sensitive", false);
        let updating = Rc::new(Cell::new(false));
        let changed = large.downgrade();
        let sync = updating.clone();
        settings.connect_changed(Some("text-scaling-factor"), move |s, _| {
            if let Some(item) = changed.upgrade() {
                sync.set(true);
                item.set_active(s.double("text-scaling-factor") > 1.0);
                sync.set(false);
            }
        });
        let target = settings.clone();
        large.connect_toggled(move |item| {
            if !updating.get() {
                if item.is_active() {
                    let _ = target.set_double("text-scaling-factor", 1.25);
                } else {
                    target.reset("text-scaling-factor");
                }
            }
        });
        retained.push(settings);
    } else {
        large.set_sensitive(false);
    }
    items.push(large);
    let read_aloud = gtk::CheckButton::with_label("Read Aloud");
    match crate::settings(tuna_read_aloud::settings::SCHEMA)
        .filter(|s| has_key(s, tuna_read_aloud::settings::SHORTCUTS_ENABLED))
    {
        Some(settings) => {
            settings
                .bind(
                    tuna_read_aloud::settings::SHORTCUTS_ENABLED,
                    &read_aloud,
                    "active",
                )
                .build();
            retained.push(settings);
        }
        None => read_aloud.set_sensitive(false),
    }
    column.insert_child_after(&read_aloud, Some(&items[2]));
    column.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    let settings_button = gtk::Button::with_label("Accessibility Settings");
    settings_button.connect_clicked(|_| open_settings());
    column.append(&settings_button);
    popover.set_child(Some(&column));
    let icon = gtk::Image::from_icon_name("accessibility-menu-symbolic");
    icon.add_css_class("system-status-icon");
    let button = crate::panel_menu_button(&icon, "Accessibility", &popover);
    let always = crate::settings("org.gnome.desktop.a11y");
    let sync: Rc<dyn Fn()> = {
        let button = button.downgrade();
        let items: Vec<_> = items.iter().map(|item| item.downgrade()).collect();
        let always = always.as_ref().map(|s| s.downgrade());
        Rc::new(move || {
            if let Some(button) = button.upgrade() {
                let visible = indicator_visible(
                    always
                        .as_ref()
                        .and_then(|s| s.upgrade())
                        .is_some_and(|s| s.boolean("always-show-universal-access-status")),
                    items
                        .iter()
                        .filter_map(|i| i.upgrade())
                        .map(|i| i.is_active()),
                );
                // Hiding the button closes an open menu unanimated
                // (PanelMenu.Button.vfunc_hide, transient::MenuPopover).
                button.set_visible(visible);
            }
        })
    };
    for item in items {
        let sync = sync.clone();
        item.connect_toggled(move |_| sync());
    }
    if let Some(always) = always {
        let update = sync.clone();
        always.connect_changed(Some("always-show-universal-access-status"), move |_, _| {
            update()
        });
        retained.push(always);
    }
    sync();
    // Keep backend watches alive exactly as long as this menu.
    button.connect_destroy(move |_| {
        let _ = &retained;
    });
    button
}

fn duration_seconds(value: i32) -> Option<u64> {
    match value {
        0 => None,
        v if v < 0 => Some(3),
        v => Some(v as u64),
    }
}

pub fn start_focus_policy() {
    let Some(settings) =
        crate::settings(crate::A11Y_INTERFACE_SCHEMA).filter(|s| has_key(s, FOCUS_KEY))
    else {
        return;
    };
    install_focus_policy(settings);
}

fn install_focus_policy(settings: gio::Settings) {
    let Some(toolkit) = gtk::Settings::default() else {
        return;
    };
    if toolkit
        .find_property("gtk-keyboard-focus-visible-timeout")
        .is_some()
    {
        settings
            .bind(FOCUS_KEY, &toolkit, "gtk-keyboard-focus-visible-timeout")
            .flags(gio::SettingsBindFlags::GET)
            // GNOME accepts every negative value; GTK's property minimum is -1.
            .mapping(|value, _| value.get::<i32>().map(|v| v.max(-1).to_value()))
            .build();
        // Toolkit owns keyboard/mouse handling and timers on GTK >= 4.23.3.
        return;
    }
    // Older GTK has a fixed three-second timer. Refresh it while the
    // requested duration is alive, using a weak window and no input grabs.
    let windows = gtk::Window::toplevels();
    // Once per window: `keep_last_toplevel` re-appends the panel, which
    // the list reports as an added item again.
    let installed: RefCell<Vec<glib::WeakRef<gtk::Window>>> = RefCell::new(Vec::new());
    let install: Rc<dyn Fn(gtk::Window)> = Rc::new(move |window| {
        {
            let mut installed = installed.borrow_mut();
            installed.retain(|w| w.upgrade().is_some());
            if installed
                .iter()
                .any(|w| w.upgrade().as_ref() == Some(&window))
            {
                return;
            }
            installed.push(window.downgrade());
        }
        let last = Rc::new(Cell::new(window.gets_focus_visible().then(Instant::now)));
        let key = gtk::EventControllerKey::new();
        key.set_propagation_phase(gtk::PropagationPhase::Capture);
        let pressed = last.clone();
        key.connect_key_pressed(move |_, _, _, _| {
            pressed.set(Some(Instant::now()));
            glib::Propagation::Proceed
        });
        window.add_controller(key);
        let visible = last.clone();
        window.connect_focus_visible_notify(move |w| {
            if w.gets_focus_visible() {
                if visible.get().is_none() {
                    visible.set(Some(Instant::now()));
                }
            } else {
                visible.set(None);
            }
        });
        let weak = window.downgrade();
        let prefs = settings.clone();
        glib::timeout_add_local(Duration::from_millis(100), move || {
            let Some(window) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if window.gets_focus_visible() {
                if let Some(start) = last.get() {
                    if duration_seconds(prefs.int(FOCUS_KEY))
                        .is_none_or(|s| start.elapsed() < Duration::from_secs(s))
                    {
                        window.set_focus_visible(true);
                    } else {
                        window.set_focus_visible(false);
                    }
                }
            }
            glib::ControlFlow::Continue
        });
    });
    for i in 0..windows.n_items() {
        if let Some(w) = windows.item(i).and_downcast::<gtk::Window>() {
            install(w);
        }
    }
    windows.connect_items_changed(move |windows, position, _, added| {
        for i in position..position + added {
            if let Some(w) = windows.item(i).and_downcast::<gtk::Window>() {
                install(w);
            }
        }
    });
}

/// Keep `window`, which stays mapped for the shell's whole life (the
/// panel), the last toplevel GTK lists.
///
/// GTK before 4.25 answers `GetChildAtIndex` on the AT-SPI application
/// root for an index past the visible toplevels with the last toplevel
/// it knows, whatever its state (`gtkatspiroot.c`; GNOME/gtk#8444, fixed
/// by !10440). A hidden window has no accessible object path (its AT
/// context is unrealized on unmap), so the reply is built from NULL: a
/// `g_variant_new_object_path` critical, then a segfault. Any reader
/// whose child count is one hide out of date asks for such an index: a
/// screen reader walking the tree while the window menu, a banner, the
/// switcher or the overview closes. With a mapped window last the stale
/// index is answered with a live object instead (the panel a second
/// time), which a reader tolerates. The tree is otherwise unchanged
/// except that the panel is the application's last child rather than
/// its first; that holds on every GTK version, fixed or not, so the
/// order does not depend on the toolkit.
pub fn keep_last_toplevel(window: &impl IsA<gtk::Window>) {
    // GTK's toplevel list is a GListStore; without one there is nothing
    // to reorder.
    let Ok(store) = gtk::Window::toplevels().downcast::<gio::ListStore>() else {
        return;
    };
    let weak = window.as_ref().downgrade();
    move_last(&store, window.as_ref().upcast_ref());
    let moving = Cell::new(false);
    // In the handler, not an idle: a D-Bus call already queued in this
    // main-loop turn would be answered before the idle ran.
    store.connect_items_changed(move |store, _, _, added| {
        if added == 0 || moving.replace(true) {
            return;
        }
        if let Some(window) = weak.upgrade() {
            move_last(store, window.upcast_ref());
        }
        moving.set(false);
    });
}

/// Keep hidden toplevels out of the place AT-SPI clients give a visible one.
///
/// GTK's AT-SPI cache (`GetItems`, `gtkatspicache.c`) lists a hidden
/// toplevel whose AT context is realized, which a focus or focusable change
/// in it is enough for. Its index in the application counts the visible
/// toplevels before it, so it is the index of the next visible one, too.
/// A client keeps whichever of the two the reply names last, and that
/// order is a hash table's: Orca, started while such a window exists,
/// could hold it (unnamed, 0x0) instead of the top bar for its whole run,
/// and mouse review then found no window there (#3898). With the panel last
/// (`keep_last_toplevel`) every hidden toplevel precedes a visible one.
///
/// While hidden, a toplevel therefore names an accessible parent that is
/// in no window and in no tree. A client files it there, and GTK gives
/// the parent itself index -1, which clients do not file at all.
pub fn park_hidden_toplevels() {
    // Once per window: `keep_last_toplevel` re-appends the panel, which
    // the list reports as an added item again.
    let parked: RefCell<Vec<glib::WeakRef<gtk::Window>>> = RefCell::new(Vec::new());
    let park = move |window: gtk::Window| {
        {
            let mut parked = parked.borrow_mut();
            parked.retain(|w| w.upgrade().is_some());
            if parked.iter().any(|w| w.upgrade().as_ref() == Some(&window)) {
                return;
            }
            parked.push(window.downgrade());
        }
        // A new parent for each window each time. One parent for all has a
        // realized AT context once a client has asked about it, and GTK then
        // realizes the context of a window as it is given that parent. A
        // window realized before it was ever shown does not send
        // `window:activate`, so Orca did not take the lock screen for the
        // active window.
        let limbo: RefCell<Option<gtk::Widget>> = RefCell::new(None);
        let place = move |window: &gtk::Window| {
            let parent = (!window.is_visible())
                .then(|| gtk::Box::new(gtk::Orientation::Horizontal, 0).upcast());
            window.set_accessible_parent(parent.as_ref(), None::<&gtk::Widget>);
            // GTK keeps only a weak pointer to it.
            limbo.replace(parent);
        };
        place(&window);
        window.connect_visible_notify(place);
    };
    let windows = gtk::Window::toplevels();
    // The whole list, not the positions the signal names: by the time this
    // hears of a new window, `keep_last_toplevel` has moved the panel behind
    // it, and the window is no longer where it was added (#3898).
    let park_all = move |windows: &gio::ListModel| {
        for window in windows.iter::<glib::Object>().flatten() {
            if let Ok(window) = window.downcast::<gtk::Window>() {
                park(window);
            }
        }
    };
    park_all(&windows);
    windows.connect_items_changed(move |windows, _, _, added| {
        if added > 0 {
            park_all(windows);
        }
    });
}

/// Move `item` to the end of `store` if it is in it and not last already.
fn move_last(store: &gio::ListStore, item: &glib::Object) {
    let count = store.n_items();
    if count == 0 || store.item(count - 1).as_ref() == Some(item) {
        return;
    }
    if let Some(position) = (0..count).find(|&i| store.item(i).as_ref() == Some(item)) {
        // `item` is the caller's reference, so the store dropping its own
        // between the two calls does not dispose the window.
        store.remove(position);
        store.append(item);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn indicator_follows_gnome_enabled_or_requested_rule() {
        assert!(!indicator_visible(false, [false; 11].into_iter()));
        assert!(indicator_visible(true, [false; 11].into_iter()));
        for active in 0..11 {
            assert!(indicator_visible(false, (0..11).map(|i| i == active)));
        }
    }
    #[test]
    fn read_aloud_never_counts_toward_the_indicator() {
        assert!(BOOLEAN_ITEMS
            .iter()
            .all(|(_, schema, _)| *schema != tuna_read_aloud::settings::SCHEMA));
    }
    #[test]
    fn focus_timeout_preserves_forever_and_toolkit_default() {
        assert_eq!(duration_seconds(0), None);
        assert_eq!(duration_seconds(-1), Some(3));
        assert_eq!(duration_seconds(1), Some(1));
        assert_eq!(duration_seconds(i32::MAX), Some(i32::MAX as u64));
    }
    #[test]
    fn the_pinned_item_stays_last_as_others_are_added() {
        let store = gio::ListStore::new::<gio::SimpleAction>();
        let item = |name: &str| gio::SimpleAction::new(name, None);
        let (panel, a, b) = (item("panel"), item("a"), item("b"));
        store.append(&panel);
        store.append(&a);
        let names = |store: &gio::ListStore| -> Vec<String> {
            (0..store.n_items())
                .filter_map(|i| store.item(i).and_downcast::<gio::SimpleAction>())
                .map(|action| action.name().to_string())
                .collect()
        };
        move_last(&store, panel.upcast_ref());
        assert_eq!(names(&store), ["a", "panel"]);
        // Already last: no remove and re-add for the list's observers.
        let changes = Rc::new(Cell::new(0));
        let seen = changes.clone();
        store.connect_items_changed(move |_, _, _, _| seen.set(seen.get() + 1));
        move_last(&store, panel.upcast_ref());
        assert_eq!(changes.get(), 0);
        store.append(&b);
        move_last(&store, panel.upcast_ref());
        assert_eq!(names(&store), ["a", "b", "panel"]);
        // An item the list no longer holds is left alone.
        store.remove(2);
        move_last(&store, panel.upcast_ref());
        assert_eq!(names(&store), ["a", "b"]);
    }
    /// Every object of this process in GTK's AT-SPI cache reply: its path,
    /// parent path, index in the parent and name.
    fn cached_items(bus: &gio::DBusConnection) -> Vec<(String, String, i32, String)> {
        // The process answers the call itself, so it cannot block on it.
        let call = |name: &str, path: &str, interface: &str, method: &str| {
            glib::MainContext::default()
                .block_on(bus.call_future(
                    Some(name),
                    path,
                    interface,
                    method,
                    None,
                    None,
                    gio::DBusCallFlags::NONE,
                    5000,
                ))
                .unwrap()
                .child_value(0)
        };
        let applications = call(
            "org.a11y.atspi.Registry",
            "/org/a11y/atspi/accessible/root",
            "org.a11y.atspi.Accessible",
            "GetChildren",
        );
        assert_eq!(applications.n_children(), 1, "{applications:?}");
        let application = applications.child_value(0).child_value(0);
        let items = call(
            application.str().unwrap(),
            "/org/a11y/atspi/cache",
            "org.a11y.atspi.Cache",
            "GetItems",
        );
        let path = |item: &glib::Variant, field| {
            let reference = item.child_value(field).child_value(1);
            reference.str().unwrap().to_owned()
        };
        items
            .iter()
            .map(|item| {
                let index = item.child_value(3).get().unwrap();
                let name = item.child_value(6).str().unwrap().to_owned();
                (path(&item, 0), path(&item, 2), index, name)
            })
            .collect()
    }
    /// The last part of `live_menu_and_focus_settings`: it needs the same
    /// buses, and pins a panel for the rest of the process.
    fn hidden_toplevels_take_no_visible_ones_place(drain: impl Fn(f64)) {
        const ROOT: &str = "/org/a11y/atspi/accessible/root";
        // A button whose focusable state changes realizes its AT context,
        // and through it the window's, hidden or not.
        let window = || {
            let button = gtk::Button::with_label("inside");
            let window = gtk::Window::new();
            window.set_child(Some(&button));
            (window, button)
        };
        let touch = |button: &gtk::Button| {
            button.set_focusable(false);
            button.set_focusable(true);
        };
        let (before, before_button) = window();
        // In main.rs's order: the reordering first, so each later window's
        // own signal reaches the parking after the panel has moved.
        let panel = gtk::Window::builder().title("Top Bar").build();
        keep_last_toplevel(&panel);
        park_hidden_toplevels();
        panel.present();
        let (never, never_button) = window();
        let (closed, closed_button) = window();
        closed.present();
        drain(0.3);
        closed.set_visible(false);
        for button in [&before_button, &never_button, &closed_button] {
            touch(button);
        }
        drain(0.3);

        let address = std::env::var("AT_SPI_BUS_ADDRESS").unwrap();
        let bus = gio::DBusConnection::for_address_sync(
            &address,
            gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
            None,
            None::<&gio::Cancellable>,
        )
        .unwrap();
        // The first reply realizes the hidden windows, the next lists them.
        cached_items(&bus);
        let items = cached_items(&bus);
        let hidden = items
            .iter()
            .filter(|(path, _, _, name)| {
                name.is_empty() && items.iter().any(|(_, parent, _, _)| parent == path)
            })
            .count();
        assert!(hidden >= 3, "the hidden windows are not listed: {items:?}");
        let at_root: Vec<_> = items
            .iter()
            .filter(|(_, parent, index, _)| parent == ROOT && *index >= 0)
            .map(|(_, _, index, name)| (*index, name.as_str()))
            .collect();
        assert_eq!(at_root, [(0, "Top Bar")], "{items:?}");

        // Both a window shown in the turn that made it, as the lock screen's
        // are, and one parked before it is shown tell a screen reader that
        // they are the active window. The replies above matter: GTK has now
        // given out parents of hidden windows.
        let activated = Rc::new(Cell::new(0));
        let heard = activated.clone();
        let _listening = bus.subscribe_to_signal(
            None,
            Some("org.a11y.atspi.Event.Window"),
            None,
            None,
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                if signal.signal_name.eq_ignore_ascii_case("activate") {
                    heard.set(heard.get() + 1);
                }
            },
        );
        for wait in [0.0, 0.3] {
            activated.set(0);
            let (shown, _) = window();
            drain(wait);
            shown.present();
            drain(0.3);
            assert_eq!(activated.get(), 1, "shown {wait} s after it was made");
            shown.destroy();
            drain(0.1);
        }
        // A window that is shown again is the application's child again.
        closed.set_title(Some("Shown again"));
        closed.present();
        drain(0.3);
        let items = cached_items(&bus);
        let mut at_root: Vec<_> = items
            .iter()
            .filter(|(_, parent, index, _)| parent == ROOT && *index >= 0)
            .map(|(_, _, index, name)| (*index, name.as_str()))
            .collect();
        at_root.sort();
        assert_eq!(at_root, [(0, "Shown again"), (1, "Top Bar")], "{items:?}");
        for window in [before, never, closed, panel] {
            window.destroy();
        }
    }
    #[test]
    #[ignore = "requires private graphical/session/accessibility buses and focus schema fixture"]
    fn live_menu_and_focus_settings() {
        gtk::init().unwrap();
        assert_eq!(std::env::var("GSETTINGS_BACKEND").as_deref(), Ok("memory"));
        let drain = |seconds: f64| {
            let end = Instant::now() + Duration::from_secs_f64(seconds);
            while Instant::now() < end {
                while glib::MainContext::default().iteration(false) {}
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        for (_, schema, key) in BOOLEAN_ITEMS {
            if let Some(s) = crate::settings(schema).filter(|s| has_key(s, key)) {
                s.set_boolean(key, false).unwrap();
            }
        }
        let iface = crate::settings(crate::INTERFACE_SCHEMA).unwrap();
        iface.set_double("text-scaling-factor", 1.0).unwrap();
        let always = crate::settings("org.gnome.desktop.a11y").unwrap();
        always
            .set_boolean("always-show-universal-access-status", false)
            .unwrap();
        let button = menu();
        assert!(!button.is_visible());
        always
            .set_boolean("always-show-universal-access-status", true)
            .unwrap();
        drain(0.1);
        assert!(button.is_visible());
        always
            .set_boolean("always-show-universal-access-status", false)
            .unwrap();
        drain(0.1);
        assert!(!button.is_visible());
        iface.set_double("text-scaling-factor", 1.1).unwrap();
        drain(0.1);
        assert!(button.is_visible());
        let column = button
            .popover()
            .unwrap()
            .child()
            .unwrap()
            .downcast::<gtk::Box>()
            .unwrap();
        let mut child = column.first_child();
        let mut count = 0;
        while let Some(item) = child {
            child = item.next_sibling();
            if let Ok(check) = item.downcast::<gtk::CheckButton>() {
                count += 1;
                if check.label().as_deref() == Some("Large Text") {
                    assert!(check.is_active());
                    check.set_active(false);
                    assert_eq!(
                        iface.double("text-scaling-factor"),
                        iface
                            .default_value("text-scaling-factor")
                            .unwrap()
                            .get::<f64>()
                            .unwrap()
                    );
                    check.set_active(true);
                    assert_eq!(iface.double("text-scaling-factor"), 1.25);
                }
            }
        }
        assert_eq!(count, 12);
        iface.set_double("text-scaling-factor", 1.0).unwrap();
        drain(0.1);
        for (label, schema, key) in BOOLEAN_ITEMS {
            let Some(prefs) = crate::settings(schema).filter(|s| has_key(s, key)) else {
                continue;
            };
            prefs.set_boolean(key, true).unwrap();
            drain(0.1);
            assert!(button.is_visible(), "enabled {label} exposes indicator");
            let mut child = column.first_child();
            let mut found = false;
            while let Some(item) = child {
                child = item.next_sibling();
                if let Ok(check) = item.downcast::<gtk::CheckButton>() {
                    if check.label().as_deref() == Some(label) {
                        assert!(check.is_active());
                        check.set_active(false);
                        assert!(!prefs.boolean(key));
                        found = true;
                        break;
                    }
                }
            }
            assert!(found);
            drain(0.1);
            assert!(
                !button.is_visible(),
                "last enabled feature disabled hides indicator"
            );
        }

        let fixture = std::env::var("TUNA_A11Y_TEST_SCHEMA_DIR").unwrap();
        let source = gio::SettingsSchemaSource::from_directory(
            fixture,
            None::<&gio::SettingsSchemaSource>,
            false,
        )
        .unwrap();
        let schema = source.lookup("org.tuna.FocusPolicy", false).unwrap();
        let prefs = gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None);
        prefs.set_int(FOCUS_KEY, 1).unwrap();
        let existing = gtk::Window::new();
        existing.present();
        drain(0.2);
        existing.set_focus_visible(true);
        prefs.set_int(FOCUS_KEY, 0).unwrap();
        install_focus_policy(prefs.clone());
        drain(3.5);
        assert!(
            existing.gets_focus_visible(),
            "already-visible window remains visible after policy installation"
        );
        let inherited = gtk::Window::new();
        inherited.set_transient_for(Some(&existing));
        inherited.present();
        drain(3.5);
        assert!(
            inherited.gets_focus_visible(),
            "new transient inherits visible focus and honors forever"
        );
        inherited.destroy();
        existing.destroy();
        prefs.set_int(FOCUS_KEY, 1).unwrap();
        let window = gtk::Window::new();
        window.set_child(Some(&button));
        window.present();
        drain(0.2);
        window.set_focus_visible(false);
        window.set_focus_visible(true);
        drain(0.3);
        assert!(window.gets_focus_visible());
        drain(1.0);
        assert!(!window.gets_focus_visible());
        prefs.set_int(FOCUS_KEY, 0).unwrap();
        window.set_focus_visible(true);
        drain(3.5);
        assert!(
            window.gets_focus_visible(),
            "zero survives older GTK's fixed three-second timeout"
        );
        // Pointer-driven clearing stays cleared even with forever enabled.
        window.set_focus_visible(false);
        drain(0.2);
        assert!(!window.gets_focus_visible());
        prefs.set_int(FOCUS_KEY, -1).unwrap();
        window.set_focus_visible(true);
        drain(3.3);
        assert!(!window.gets_focus_visible());
        window.destroy();
        hidden_toplevels_take_no_visible_ones_place(drain);
        if let Ok(path) = std::env::var("TUNA_A11Y_RECEIPT") {
            std::fs::write(path, "PASS actual GTK: ten menu rows; requested/feature visibility; Large Text reset/1.25; focus 1s/forever/default/mouse-clear; hidden toplevels\n").unwrap();
        }
    }
}
