//! The toggles of quick settings, and icons of the top bar, that belong to the desktop rather than
//! to a system service: airplane mode, the keyboard's backlight, window layouts, Caffeine, cloud
//! drives, updates and printers. What each means is the GTK shell's own code.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;
use tuna_shell_control::gsettings::settings;
use tuna_shell_host::apps;

use crate::caffeine::{self, DbusInhibitor};
use crate::cloud_drives::CloudDrives;
use crate::cloud_state::{self, Review, Service};
use crate::indicators::{Place, Status};
use crate::kbd_backlight::{self, KeyboardState};
use crate::layout_guide::Answer;
use crate::layout_mode::{self, Layout};
use crate::notify::NotifyUi;
use crate::printers::{self, CupsClient, CupsError, Snapshot};
use crate::rfkill::{self, RfkillState};
use crate::services::{Ask, Props, set, watch};
use crate::session::{Cmd, Quick, QuickMenu, QuickRow, QuickSlide, Slides};
use crate::updates::{self, Source, Summary};
use crate::words::{tr, trs};
use crate::{store, strip_choices, strip_focus_mode, strip_position};

/// How often printers are asked for while quick settings are open.
const PRINTERS: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq)]
pub enum Extra {
    Airplane(bool),
    /// In percent.
    Keyboard(i32),
    Layout(Layout),
    LayoutSettings,
    Caffeine(bool),
    /// For so many seconds; 0 is for as long as the user likes.
    CaffeineFor(u32),
    /// Pauses the cloud drives, or resumes them.
    CloudPause,
    /// Their menu opens.
    CloudRead,
    /// Opens a drive.
    CloudFolder(PathBuf),
    /// Asks about the files held in this one.
    CloudReview(PathBuf),
    Store,
    ReadNotifications(bool),
    /// Faster, or slower.
    ReadingSpeed(bool),
}

/// Shows a notification: its title and its text.
type Notify = Box<dyn Fn(&str, &str)>;

pub struct Extras {
    changed: Rc<dyn Fn()>,
    /// Shows an icon and words over everything for a moment.
    notify: Notify,
    bus: RefCell<Option<gio::DBusConnection>>,
    airplane: Cell<RfkillState>,
    keyboard: Cell<KeyboardState>,
    /// The last brightness of the keyboard that wasn't none.
    lit: Cell<i32>,
    layout: Option<gio::Settings>,
    strip: Option<gio::Settings>,
    caffeine: Option<Caffeine>,
    speech: Option<gio::Settings>,
    pub cloud: Rc<CloudDrives>,
    updates: Option<Updates>,
    printers: Printers,
}

struct Caffeine {
    settings: gio::Settings,
    core: RefCell<caffeine::Core<DbusInhibitor>>,
    ticker: RefCell<Option<glib::SourceId>>,
    /// Settings of the extension it comes from have been read.
    ready: Cell<bool>,
}

struct Updates {
    settings: gio::Settings,
    waiting: Cell<Summary>,
    checking: Cell<bool>,
    timer: RefCell<Option<glib::SourceId>>,
    monitors: RefCell<Vec<gio::FileMonitor>>,
}

#[derive(Default)]
struct Printers {
    known: RefCell<Option<Result<Snapshot, CupsError>>>,
    asking: Cell<bool>,
    timer: RefCell<Option<glib::SourceId>>,
}

fn stop(timer: &RefCell<Option<glib::SourceId>>) {
    timer.take().into_iter().for_each(|t| t.remove());
}

impl Extras {
    /// `changed` runs whenever something here may differ. `own` tells of the cloud drives.
    pub fn start(
        changed: impl Fn() + 'static,
        notify: impl Fn(&str, &str) + 'static,
        own: Rc<NotifyUi>,
    ) -> Rc<Self> {
        let changed: Rc<dyn Fn()> = Rc::new(changed);
        let cloud = CloudDrives::new(own, changed.clone());
        let strip = settings("org.tuna.shell.strip");
        let has = |s: &gio::Settings| {
            [
                strip_position::KEY_POSITION,
                strip_focus_mode::KEY_FOCUS_MODE,
                strip_choices::KEY_SHOW,
            ]
            .iter()
            .all(|key| crate::core::has(s, key))
        };
        let caffeine = settings(caffeine::SCHEMA).map(|settings| Caffeine {
            core: RefCell::new(caffeine::Core::new(DbusInhibitor::new(), chosen(&settings))),
            settings,
            ticker: RefCell::default(),
            ready: Cell::default(),
        });
        let updates = settings(updates::SCHEMA).map(|settings| Updates {
            settings,
            waiting: Cell::default(),
            checking: Cell::default(),
            timer: RefCell::default(),
            monitors: RefCell::default(),
        });
        let extras = Rc::new(Self {
            changed,
            notify: Box::new(notify),
            bus: RefCell::default(),
            airplane: Cell::default(),
            keyboard: Cell::default(),
            lit: Cell::new(100),
            layout: layout_mode::settings(),
            strip: strip.filter(has),
            caffeine,
            speech: tuna_read_aloud::settings::open(),
            cloud,
            updates,
            printers: Printers::default(),
        });
        for s in extras
            .layout
            .iter()
            .chain(&extras.strip)
            .chain(&extras.speech)
        {
            let changed = extras.changed.clone();
            s.connect_changed(None, move |_, _| changed());
        }
        extras.follow_daemons();
        extras.start_caffeine();
        extras.start_updates();
        extras.cloud.state.attach();
        extras
    }

    // Airplane mode and the keyboard's light: GNOME's settings daemon has them.

    fn follow_daemons(self: &Rc<Self>) {
        let extras = self.clone();
        glib::spawn_future_local(async move {
            let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await else {
                return;
            };
            *extras.bus.borrow_mut() = Some(bus.clone());
            let e = extras.clone();
            watch(&bus, &[rfkill::BUS_NAME], move |bus| {
                let e = e.clone();
                async move {
                    let (name, path) = (rfkill::BUS_NAME, rfkill::OBJECT_PATH);
                    let all = Props::of(&bus, name, path, rfkill::IFACE).await;
                    let state = all.map(|p| RfkillState::from_props(&p.0));
                    let state = state.unwrap_or_default();
                    if e.airplane.replace(state) != state {
                        (e.changed)();
                    }
                }
            });
            watch(&bus, &[kbd_backlight::BUS_NAME], move |bus| {
                let e = extras.clone();
                async move {
                    let (name, path) = (kbd_backlight::BUS_NAME, kbd_backlight::OBJECT_PATH);
                    let all = Props::of(&bus, name, path, kbd_backlight::IFACE).await;
                    let state = all.map(|p| KeyboardState::from_props(&p.0));
                    let state = state.unwrap_or_default();
                    let lit = kbd_backlight::saved_brightness(e.lit.get(), state);
                    e.lit.set(lit);
                    if e.keyboard.replace(state) != state {
                        (e.changed)();
                    }
                }
            });
        });
    }

    // Caffeine.

    fn start_caffeine(self: &Rc<Self>) {
        let Some(c) = &self.caffeine else { return };
        let extras = Rc::downgrade(self);
        c.settings.connect_changed(None, move |settings, key| {
            let Some(extras) = extras.upgrade() else {
                return;
            };
            let Some(c) = &extras.caffeine else { return };
            match key {
                "countdown-timer" if chosen(settings) != c.core.borrow().duration() => {
                    c.core.borrow_mut().set_duration(chosen(settings));
                    extras.count_down();
                }
                "user-enabled" if c.ready.get() => extras.caffeinate(settings.boolean(key)),
                _ => {}
            }
            (extras.changed)();
        });
        let extras = Rc::downgrade(self);
        caffeine::migrate(&c.settings, move || {
            let Some(extras) = extras.upgrade() else {
                return;
            };
            let Some(c) = &extras.caffeine else { return };
            c.ready.set(true);
            let restored = {
                let mut core = c.core.borrow_mut();
                core.set_duration(chosen(&c.settings));
                let on = |key| c.settings.boolean(key);
                core.restore(on("user-enabled"), on("restore-state"))
            };
            match restored {
                true => extras.count_down(),
                false => _ = c.settings.set_boolean("user-enabled", false),
            }
            (extras.changed)();
        });
    }

    fn caffeinate(self: &Rc<Self>, on: bool) {
        let Some(c) = &self.caffeine else { return };
        let changed = c.core.borrow_mut().set_on(on);
        if changed {
            self.caffeinated();
        }
    }

    /// Caffeine went on or off.
    fn caffeinated(self: &Rc<Self>) {
        let Some(c) = &self.caffeine else { return };
        let on = c.core.borrow().is_on();
        if c.settings.boolean("user-enabled") != on {
            let _ = c.settings.set_boolean("user-enabled", on);
        }
        self.count_down();
        if c.settings.boolean("show-notifications") {
            match on {
                true => (self.notify)(caffeine::ICON_ON, "Caffeine enabled"),
                false => (self.notify)(caffeine::ICON_OFF, "Caffeine disabled"),
            }
        }
        (self.changed)();
    }

    /// (Re)starts the seconds of a chosen duration.
    fn count_down(self: &Rc<Self>) {
        let Some(c) = &self.caffeine else { return };
        stop(&c.ticker);
        if c.core.borrow().remaining().is_none() {
            return;
        }
        let extras = Rc::downgrade(self);
        let tick = move || {
            let Some(extras) = extras.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let Some(c) = &extras.caffeine else {
                return glib::ControlFlow::Break;
            };
            if c.core.borrow_mut().tick() {
                // It ends here, and isn't to be removed.
                c.ticker.take();
                extras.caffeinated();
                return glib::ControlFlow::Break;
            }
            (extras.changed)();
            glib::ControlFlow::Continue
        };
        *c.ticker.borrow_mut() = Some(glib::timeout_add_seconds_local(1, tick));
    }

    // Updates.

    fn start_updates(self: &Rc<Self>) {
        let Some(u) = &self.updates else { return };
        let extras = Rc::downgrade(self);
        u.settings.connect_changed(None, move |_, key| {
            if let Some(extras) = extras.upgrade() {
                extras.check_in(match key {
                    "check-interval" => extras.check_interval(),
                    _ => Duration::ZERO,
                });
            }
        });
        let monitor = |path| {
            let none = (gio::FileMonitorFlags::NONE, gio::Cancellable::NONE);
            let monitor = gio::File::for_path(path)
                .monitor_file(none.0, none.1)
                .ok()?;
            let extras = Rc::downgrade(self);
            monitor.connect_changed(move |_, _, _, _| {
                if let Some(extras) = extras.upgrade() {
                    extras.check_in(updates::AFTER_CHANGE);
                }
            });
            Some(monitor)
        };
        let all = updates::changed_files().into_iter().filter_map(monitor);
        u.monitors.borrow_mut().extend(all);
        self.check_in(updates::FIRST_CHECK);
    }

    fn check_interval(&self) -> Duration {
        let minutes = self.updates.as_ref();
        let minutes = minutes.map_or(1, |u| u.settings.uint("check-interval").max(1));
        Duration::from_secs(u64::from(minutes) * 60)
    }

    fn check_in(self: &Rc<Self>, wait: Duration) {
        let Some(u) = &self.updates else { return };
        stop(&u.timer);
        if !u.settings.boolean("enabled") {
            u.waiting.take();
            return (self.changed)();
        }
        let extras = Rc::downgrade(self);
        let check = move || {
            if let Some(extras) = extras.upgrade() {
                extras.updates.iter().for_each(|u| _ = u.timer.take());
                extras.check();
            }
        };
        *u.timer.borrow_mut() = Some(glib::timeout_add_local_once(wait, check));
    }

    fn check(self: &Rc<Self>) {
        let Some(u) = &self.updates else { return };
        if u.checking.replace(true) {
            return;
        }
        let names: Vec<String> = u
            .settings
            .strv("sources")
            .iter()
            .map(|s| s.to_string())
            .collect();
        let sources = updates::chosen(&names, Path::new("/run/ostree-booted"));
        // Asking costs data.
        let metered = gio::NetworkMonitor::default().is_network_metered();
        let extras = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let ask = || {
                let all = sources.into_iter().map(Source::check);
                all.fold(Summary::default(), Summary::merge)
            };
            let waiting = match metered {
                true => None,
                false => gio::spawn_blocking(ask).await.ok(),
            };
            let Some(extras) = extras.upgrade() else {
                return;
            };
            if let Some(u) = &extras.updates {
                u.checking.set(false);
                waiting.into_iter().for_each(|w| u.waiting.set(w));
            }
            (extras.changed)();
            extras.check_in(extras.check_interval());
        });
    }

    // Printers.

    /// Quick settings were opened or closed: printers are asked for only while they can be seen.
    pub fn shown(self: &Rc<Self>, open: bool) {
        stop(&self.printers.timer);
        if !open {
            return;
        }
        self.ask_printers();
        let extras = Rc::downgrade(self);
        let again = move || match extras.upgrade() {
            Some(extras) => {
                extras.ask_printers();
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        };
        *self.printers.timer.borrow_mut() = Some(glib::timeout_add_local(PRINTERS, again));
    }

    fn ask_printers(self: &Rc<Self>) {
        if self.printers.asking.replace(true) {
            return;
        }
        let extras = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let known = gio::spawn_blocking(|| CupsClient::system().snapshot()).await;
            let Some(extras) = extras.upgrade() else {
                return;
            };
            extras.printers.asking.set(false);
            let known = known.ok();
            if *extras.printers.known.borrow() != known {
                extras.printers.known.replace(known);
                (extras.changed)();
            }
        });
    }

    pub fn ask(self: &Rc<Self>, ask: Extra) {
        match ask {
            Extra::Airplane(on) => {
                if let Some(bus) = &*self.bus.borrow() {
                    let (name, path) = (rfkill::BUS_NAME, rfkill::OBJECT_PATH);
                    set(bus, name, path, rfkill::IFACE, "AirplaneMode", on);
                }
            }
            Extra::Keyboard(percent) => {
                if let Some(bus) = &*self.bus.borrow() {
                    let (name, path) = (kbd_backlight::BUS_NAME, kbd_backlight::OBJECT_PATH);
                    set(bus, name, path, kbd_backlight::IFACE, "Brightness", percent);
                }
            }
            Extra::Layout(layout) => {
                self.layout.iter().for_each(|s| layout_mode::set(s, layout));
            }
            Extra::LayoutSettings => layout_settings(),
            Extra::Caffeine(on) => self.caffeinate(on),
            Extra::CaffeineFor(seconds) => {
                let Some(c) = &self.caffeine else { return };
                let was_on = c.core.borrow().is_on();
                c.core.borrow_mut().choose(seconds);
                let saved = i32::try_from(seconds).unwrap_or(0);
                let _ = c.settings.set_int("countdown-timer", saved);
                match was_on {
                    true => self.count_down(),
                    false => self.caffeinated(),
                }
            }
            Extra::ReadNotifications(on) => {
                let key = tuna_read_aloud::settings::READ_NOTIFICATIONS;
                self.speech.iter().for_each(|s| _ = s.set_boolean(key, on));
            }
            Extra::ReadingSpeed(faster) => {
                let key = tuna_read_aloud::settings::RATE;
                if let Some(s) = &self.speech {
                    let rate = tuna_read_aloud::settings::stepped_rate(s.double(key), faster);
                    let _ = s.set_double(key, rate);
                }
            }
            Extra::CloudPause => self.cloud.state.clicked(),
            Extra::CloudRead => self.cloud.state.read_folders(),
            Extra::CloudFolder(root) => cloud_state::open_folder(&root),
            Extra::CloudReview(root) => self.cloud.review(&root),
            Extra::Store => {
                let Some(store) = store::store_app() else {
                    return eprintln!("runa-tuna: there is no app for updates");
                };
                let context = apps::application_launch_context();
                if let Err(e) = store.launch(&[], Some(&context)) {
                    eprintln!("runa-tuna: the app for updates did not start: {e}");
                }
            }
        }
    }

    pub fn printers(&self) -> Quick {
        let known = self.printers.known.borrow();
        printers_quick(known.as_ref())
    }

    /// The toggles that come after GNOME's own.
    pub fn quick(&self) -> Vec<Quick> {
        let keyboard = keyboard(self.keyboard.get(), self.lit.get());
        let airplane = airplane(self.airplane.get());
        let layout = self.layout.as_ref().map(|s| {
            layout_mode::remember(s);
            layout(layout_mode::current(s), layout_mode::after_press(s))
        });
        let caffeine = self.caffeine.as_ref().and_then(|c| {
            let shown = c.settings.boolean("show-toggle");
            shown.then(|| {
                let presets: Vec<i32> = c.settings.get("duration-timer-list");
                let timer = c.settings.boolean("show-timer");
                awake(&c.core.borrow(), &presets, timer)
            })
        });
        let reading = self.speech.as_ref().and_then(read_aloud);
        let updates = self.updates.as_ref().and_then(|u| updates(u.waiting.get()));
        let reviews = self.cloud.reviews();
        let cloud = cloud(&self.cloud.state.service.borrow(), &reviews);
        [
            keyboard, airplane, layout, caffeine, cloud, updates, reading,
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    pub fn strip_choices(&self) -> BTreeMap<&'static str, String> {
        let Some(strip) = &self.strip else {
            return BTreeMap::new();
        };
        [&strip_position::CHOICES, &strip_focus_mode::CHOICES]
            .into_iter()
            .map(|choices| (choices.key, strip_choices::current(strip, choices)))
            .collect()
    }

    pub fn choose_strip(&self, key: &str, nick: &str) {
        let choices = [&strip_position::CHOICES, &strip_focus_mode::CHOICES]
            .into_iter()
            .find(|choices| choices.key == key);
        if let (Some(strip), Some(choices)) = (&self.strip, choices) {
            strip_choices::choose(strip, choices, nick);
        }
    }

    pub fn status(&self) -> Vec<Status> {
        let mut icons = Vec::new();
        if self.airplane.get().indicator_visible() {
            icons.push(Status::new(
                Place::Airplane,
                rfkill::ICON,
                tr(rfkill::TITLE),
            ));
        }
        if let Some(c) = &self.caffeine {
            let on = c.core.borrow().is_on();
            let show = caffeine::ShowIndicator::parse(&c.settings.string("show-indicator"));
            if show.visible(on) {
                icons.push(match on {
                    true => Status::new(Place::Caffeine, caffeine::ICON_ON, "Caffeine is on"),
                    false => Status::new(Place::Caffeine, caffeine::ICON_OFF, "Caffeine is off"),
                });
            }
        }
        if let (Some(strip), Some(layout)) = (&self.strip, &self.layout) {
            let (shown, icon, label) = strip_position::indicator(strip, layout);
            icons.extend(shown.then(|| Status::new(Place::NewWindows, icon, label)));
            let (shown, icon, label) = strip_focus_mode::indicator(strip, layout);
            icons.extend(shown.then(|| Status::new(Place::FocusedColumn, icon, label)));
        }
        let waiting = self
            .updates
            .as_ref()
            .and_then(|u| u.waiting.get().describe());
        if let Some(what) = waiting {
            let label = format!("Updates available: {what}");
            icons.push(Status::new(Place::Updates, updates::ICON, label));
        }
        icons
    }
}

fn chosen(settings: &gio::Settings) -> u32 {
    u32::try_from(settings.int("countdown-timer")).unwrap_or(0)
}

/// The page of the Extensions window about window layouts.
fn layout_settings() {
    let page = format!("--extension=builtin:{}", layout_mode::SETTINGS_PAGE);
    let action = apps::DesktopAction {
        id: "show".into(),
        name: "Details".into(),
        argv: vec!["tuna-extensions".into(), page.into()],
        terminal: false,
    };
    if let Err(e) = apps::launch_action("org.tuna.Extensions", &action) {
        eprintln!("runa-tuna: the settings of window layouts: {e}");
    }
}

fn extra(e: Extra) -> Cmd {
    Cmd::Ask(Ask::Extra(e))
}

// What each looks like.

fn airplane(state: RfkillState) -> Option<Quick> {
    state.toggle_visible().then(|| Quick {
        key: "airplane",
        title: trs(rfkill::TITLE),
        subtitle: None,
        icon: rfkill::ICON.into(),
        on: state.toggle_checked(),
        cmd: extra(Extra::Airplane(state.after_click())),
        menu: None,
    })
}

fn keyboard(state: KeyboardState, lit: i32) -> Option<Quick> {
    let brightness = state.brightness.filter(|_| state.visible())?;
    let levels = state.levels();
    let current = kbd_backlight::level_for_brightness(brightness, levels);
    let row = |level: kbd_backlight::Level| QuickRow {
        icon: level.icon().into(),
        label: tr(level.label()),
        checked: current == Some(level),
        cmd: Some(extra(Extra::Keyboard(kbd_backlight::brightness_for_level(
            level, levels,
        )))),
        ..QuickRow::default()
    };
    let slides = state.uses_slider();
    let offered = kbd_backlight::LEVELS
        .into_iter()
        .filter(|l| !slides && l.visible(levels));
    let click = kbd_backlight::click_brightness(state.checked(), lit);
    Some(Quick {
        key: "keyboard-backlight",
        title: trs(kbd_backlight::TITLE),
        subtitle: None,
        icon: kbd_backlight::ICON.into(),
        on: state.checked(),
        cmd: extra(Extra::Keyboard(click)),
        menu: Some(QuickMenu {
            icon: kbd_backlight::ICON.into(),
            title: tr(kbd_backlight::TITLE),
            rows: offered.map(row).collect(),
            slides: slides
                .then(|| QuickSlide {
                    label: tr(kbd_backlight::SLIDER_NAME),
                    percent: f64::from(brightness),
                    what: Slides::Keyboard,
                })
                .into_iter()
                .collect(),
            ..QuickMenu::default()
        }),
    })
}

fn layout(current: Layout, after: Layout) -> Quick {
    let row = |l: Layout| QuickRow {
        icon: l.icon().into(),
        label: l.label().into(),
        checked: l == current,
        cmd: Some(extra(Extra::Layout(l))),
        ..QuickRow::default()
    };
    let tour = |title: &str, apart, layout| QuickRow {
        label: title.into(),
        apart,
        cmd: Some(Cmd::LayoutTour(Answer::Take(layout))),
        ..QuickRow::default()
    };
    let scrolling = tour(layout_mode::TOUR_TITLE, true, Layout::Scrolling);
    let mosaic = tour(layout_mode::MOSAIC_TOUR_TITLE, false, Layout::Mosaic);
    let more = QuickRow {
        label: layout_mode::SETTINGS_TITLE.into(),
        cmd: Some(extra(Extra::LayoutSettings)),
        ..QuickRow::default()
    };
    Quick {
        key: "layout",
        title: layout_mode::TITLE,
        subtitle: Some(current.label().into()),
        icon: current.icon().into(),
        on: current != Layout::Windowed,
        cmd: extra(Extra::Layout(after)),
        menu: Some(QuickMenu {
            icon: current.icon().into(),
            title: layout_mode::TITLE.into(),
            rows: Layout::ALL
                .map(row)
                .into_iter()
                .chain([scrolling, mosaic, more])
                .collect(),
            ..QuickMenu::default()
        }),
    }
}

fn awake<I: caffeine::Inhibitor>(core: &caffeine::Core<I>, presets: &[i32], timer: bool) -> Quick {
    let row = |seconds: u32| QuickRow {
        label: caffeine::duration_label(seconds),
        checked: seconds == core.duration(),
        cmd: Some(extra(Extra::CaffeineFor(seconds))),
        ..QuickRow::default()
    };
    let icon = match core.is_on() {
        true => caffeine::ICON_ON,
        false => caffeine::ICON_OFF,
    };
    Quick {
        key: "caffeine",
        title: caffeine::TITLE,
        subtitle: core.subtitle(timer),
        icon: icon.into(),
        on: core.is_on(),
        cmd: extra(Extra::Caffeine(!core.is_on())),
        menu: Some(QuickMenu {
            icon: caffeine::ICON_ON.into(),
            title: caffeine::MENU_TITLE.into(),
            rows: caffeine::presets(presets).into_iter().map(row).collect(),
            ..QuickMenu::default()
        }),
    }
}

fn read_aloud(speech: &gio::Settings) -> Option<Quick> {
    use tuna_read_aloud::settings::{QUICK_SETTINGS_TOGGLE, RATE, READ_NOTIFICATIONS};
    let opted_in = speech.boolean(QUICK_SETTINGS_TOGGLE);
    let on = speech.boolean(READ_NOTIFICATIONS);
    let speed = |faster, label: &str| QuickRow {
        label: label.into(),
        cmd: Some(extra(Extra::ReadingSpeed(faster))),
        ..QuickRow::default()
    };
    opted_in.then(|| Quick {
        key: crate::tiles::READ_ALOUD,
        title: "Read Aloud",
        subtitle: Some(format!("{:.2}\u{d7}", speech.double(RATE))),
        icon: "audio-speakers-symbolic".into(),
        on,
        cmd: extra(Extra::ReadNotifications(!on)),
        menu: Some(QuickMenu {
            icon: "audio-speakers-symbolic".into(),
            title: "Read Aloud".into(),
            rows: vec![speed(false, "Slower"), speed(true, "Faster")],
            settings: Some(("Speech Settings", "universal-access")),
            ..QuickMenu::default()
        }),
    })
}

fn cloud(service: &Service, reviews: &[Review]) -> Option<Quick> {
    let view = service.view();
    let pause = QuickRow {
        label: service.pause_label().into(),
        cmd: Some(extra(Extra::CloudPause)),
        ..QuickRow::default()
    };
    let held = reviews.iter().map(|review| QuickRow {
        label: cloud_state::review_label(&review.name, review.paths.len()),
        cmd: Some(extra(Extra::CloudReview(review.root.clone()))),
        ..QuickRow::default()
    });
    let open = service.folders.iter().map(|folder| QuickRow {
        label: cloud_state::open_label(folder),
        cmd: Some(extra(Extra::CloudFolder(folder.root.clone()))),
        ..QuickRow::default()
    });
    view.visible.then(|| Quick {
        key: "cloud-drives",
        title: cloud_state::TITLE,
        subtitle: view.subtitle,
        icon: cloud_state::ICON.into(),
        on: view.checked,
        cmd: extra(Extra::CloudPause),
        menu: Some(QuickMenu {
            icon: cloud_state::ICON.into(),
            title: cloud_state::TITLE.into(),
            rows: [pause].into_iter().chain(held).chain(open).collect(),
            opening: Some(extra(Extra::CloudRead)),
            ..QuickMenu::default()
        }),
    })
}

fn updates(waiting: Summary) -> Option<Quick> {
    waiting.any().then(|| Quick {
        key: "updates",
        title: updates::TITLE,
        subtitle: waiting.describe(),
        icon: updates::ICON.into(),
        on: false,
        cmd: extra(Extra::Store),
        menu: None,
    })
}

fn printers_quick(known: Option<&Result<Snapshot, CupsError>>) -> Quick {
    let settings = Cmd::Ask(Ask::Settings("printers"));
    let entries = match known {
        Some(Ok(snapshot)) => &snapshot.entries[..],
        _ => &[],
    };
    let rows = entries.iter().map(|e| QuickRow {
        label: printers::row_label(&e.printer, &e.jobs),
        cmd: Some(settings.clone()),
        ..QuickRow::default()
    });
    Quick {
        key: "printers",
        title: "Printers",
        subtitle: known.map(printers::tile_subtitle),
        icon: "printer-symbolic".into(),
        on: false,
        cmd: settings.clone(),
        menu: Some(QuickMenu {
            icon: "printer-symbolic".into(),
            title: "Printers".into(),
            rows: rows.collect(),
            empty: match known {
                None => trs("Loading…"),
                Some(Ok(_)) => "No Printers",
                Some(Err(e)) => e.title(),
            },
            settings: Some(("Print Settings", "printers")),
            ..QuickMenu::default()
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_drives_show_with_a_folder_and_a_status() {
        let mut service = Service::default();
        assert!(cloud(&service, &[]).is_none());
        let folder = |name: &str| cloud_state::Folder {
            name: name.into(),
            root: format!("/home/me/{name}").into(),
        };
        service.folders = vec![folder("Work"), folder("Home")];
        assert!(cloud(&service, &[]).is_none());
        let status = |state: &str| {
            Some(cloud_state::Status {
                state: state.into(),
                files: 3,
            })
        };
        service.status = status("syncing");
        let q = cloud(&service, &[]).unwrap();
        assert_eq!((q.on, q.cmd), (true, extra(Extra::CloudPause)));
        assert_eq!(q.subtitle.as_deref(), Some("Syncing 3 files"));
        let menu = q.menu.unwrap();
        assert_eq!(menu.opening, Some(extra(Extra::CloudRead)));
        let labels = |menu: &QuickMenu| {
            menu.rows
                .iter()
                .map(|r| r.label.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(labels(&menu), ["Pause Syncing", "Open Work", "Open Home"]);
        let home = Extra::CloudFolder("/home/me/Home".into());
        assert_eq!(menu.rows[2].cmd, Some(extra(home)));
        let held = Review {
            name: "Work".into(),
            root: "/home/me/Work".into(),
            paths: vec!["/home/me/Work/a".into(), "/home/me/Work/b".into()],
        };
        let menu = cloud(&service, &[held]).unwrap().menu.unwrap();
        assert_eq!(
            labels(&menu)[..2],
            ["Pause Syncing", "Review 2 Held Files in Work"]
        );
        let review = Extra::CloudReview("/home/me/Work".into());
        assert_eq!(menu.rows[1].cmd, Some(extra(review)));
        (service.status, service.pause_reason) = (status("paused"), "metered".into());
        let q = cloud(&service, &[]).unwrap();
        assert_eq!((q.on, q.subtitle.as_deref()), (false, Some("Metered")));
        assert_eq!(labels(&q.menu.unwrap())[0], "Resume Syncing");
    }

    #[test]
    fn airplane_mode_shows_only_where_it_makes_sense() {
        let mut state = RfkillState {
            airplane_mode: true,
            has_airplane_mode: true,
            should_show_airplane_mode: false,
        };
        assert!(airplane(state).is_none());
        state.should_show_airplane_mode = true;
        let q = airplane(state).unwrap();
        assert_eq!((q.on, q.cmd), (true, extra(Extra::Airplane(false))));
    }

    #[test]
    fn a_keyboard_with_few_levels_has_buttons_and_others_a_slider() {
        let state = |brightness, steps| KeyboardState {
            brightness: Some(brightness),
            steps,
        };
        assert!(keyboard(state(-1, 3), 100).is_none());
        let q = keyboard(state(50, 3), 50).unwrap();
        let menu = q.menu.unwrap();
        let rows: Vec<_> = menu
            .rows
            .iter()
            .map(|r| (r.label.as_str(), r.checked))
            .collect();
        assert_eq!(rows, [("Off", false), ("Low", true), ("High", false)]);
        assert!(menu.slides.is_empty());
        // Off again, and back to what it was.
        assert_eq!(q.cmd, extra(Extra::Keyboard(0)));
        let off = keyboard(state(0, 3), 50).unwrap();
        assert_eq!(off.cmd, extra(Extra::Keyboard(50)));
        let menu = keyboard(state(40, 100), 40).unwrap().menu.unwrap();
        assert!(menu.rows.is_empty());
        assert_eq!(menu.slides[0].percent, 40.0);
    }

    #[test]
    fn the_layout_in_force_is_marked() {
        let q = layout(Layout::Mosaic, Layout::Windowed);
        assert_eq!((q.subtitle.as_deref(), q.on), (Some("Mosaic"), true));
        assert_eq!(q.cmd, extra(Extra::Layout(Layout::Windowed)));
        let rows = q.menu.unwrap().rows;
        assert_eq!(rows.iter().filter(|r| r.checked).count(), 1);
        assert_eq!(rows.last().unwrap().label, layout_mode::SETTINGS_TITLE);
        let tour = |layout| Some(Cmd::LayoutTour(Answer::Take(layout)));
        assert_eq!(rows[3].cmd, tour(Layout::Scrolling));
        assert_eq!(rows[4].cmd, tour(Layout::Mosaic));
    }

    #[test]
    fn caffeine_says_how_long_it_stays() {
        struct Nobody;
        impl caffeine::Inhibitor for Nobody {
            fn set_held(&self, _: bool) {}
        }
        let mut core = caffeine::Core::new(Nobody, 0);
        core.choose(900);
        let q = awake(&core, &[900, 1800], true);
        assert_eq!((q.on, q.subtitle.as_deref()), (true, Some("15:00")));
        let menu = q.menu.unwrap();
        let labels: Vec<_> = menu.rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(labels, ["15 minutes", "30 minutes", "Infinite"]);
        assert!(menu.rows[0].checked);
    }

    #[test]
    fn updates_and_printers_say_what_there_is() {
        assert!(updates(Summary::default()).is_none());
        let some = Summary {
            apps: 2,
            ..Summary::default()
        };
        assert_eq!(updates(some).unwrap().subtitle.as_deref(), Some("2 apps"));
        assert_eq!(printers_quick(None).menu.unwrap().empty, "Loading…");
        let none = Ok(Snapshot { entries: vec![] });
        let q = printers_quick(Some(&none));
        assert_eq!(q.subtitle.as_deref(), Some("No Printers"));
        assert_eq!(q.cmd, Cmd::Ask(Ask::Settings("printers")));
    }
}
