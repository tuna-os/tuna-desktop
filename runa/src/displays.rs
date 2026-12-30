//! What the date menu shows below its calendar: the events of a day, world clocks and weather.
//! They come from GNOME's calendar server, GNOME Clocks and GNOME Weather, as in the GTK shell.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::shell;
use gio::prelude::*;
use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;
use rune::*;

use crate::app_integration as apps;
use crate::events::EventSource;
use crate::live_apps::LiveApps;
use crate::logic::{self, CalEvent};
use crate::notify::NotifyUi;
use crate::panel::MenuState;
use crate::session::{Cmd, Session};
use crate::weather::{Forecast, Snapshot, WeatherClient};
use crate::words::tr;

pub const CLOCKS: &str = "org.gnome.clocks";
const WEATHER: &str = "org.gnome.Weather";

/// What the displays show. `None` hides one: there is no calendar, or its app isn't installed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Displays {
    /// Those of the month that is shown. What they say is private, so this has no `Debug`.
    pub events: Option<Vec<CalEvent>>,
    pub clocks: Option<Vec<WorldClock>>,
    pub weather: Option<Snapshot>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorldClock {
    pub city: String,
    pub time: DateTime,
    /// From the local time, such as `+1` and `-3:30`.
    pub offset: String,
}

/// The session thread's side.
pub struct Sources {
    events: Rc<EventSource>,
    range: Cell<(i64, i64)>,
    clocks: Rc<WorldClocks>,
    weather: Rc<WeatherClient>,
}

impl Sources {
    /// Runs `changed` when there is something new to show. `live` has the installed apps.
    pub fn new(live: &Rc<LiveApps>, changed: impl Fn() + Clone + 'static) -> Self {
        live.connect_changed(changed.clone());
        let events = EventSource::new();
        events.connect_changed(changed.clone());
        let weather = WeatherClient::new(live);
        weather.connect_changed(changed.clone());
        Self {
            events,
            range: Cell::default(),
            clocks: WorldClocks::new(changed),
            weather,
        }
    }

    /// Asks for the events of these days.
    pub fn show_days(&self, first: Date, last: Date) {
        let zone = TimeZone::system();
        let begin = logic::day_bounds(first, &zone).0;
        let end = logic::day_bounds(last, &zone).1;
        self.range.set((begin, end));
        self.events.request_range(begin, end);
    }

    /// The menu opens: the weather may be old.
    pub fn open(&self) {
        self.weather.update();
    }

    pub fn read(&self) -> Displays {
        let (begin, end) = self.range.get();
        let events = &self.events;
        Displays {
            events: events
                .has_calendars()
                .then(|| events.events_between(begin, end)),
            clocks: apps::installed_app(&format!("{CLOCKS}.desktop")).map(|_| self.clocks.read()),
            weather: Some(self.weather.snapshot()).filter(|w| w.available),
        }
    }
}

/// GNOME Clocks' world clocks: from the shell's own copy, from the app, or from its settings.
struct WorldClocks {
    world: Option<libgweather::Location>,
    shell: Option<gio::Settings>,
    app: Option<gio::Settings>,
    exported: RefCell<Option<Vec<glib::Variant>>>,
    zones: RefCell<Vec<(String, glib::TimeZone)>>,
}

const LOCATIONS: &str = "locations";
const WORLD_CLOCKS: &str = "world-clocks";

impl WorldClocks {
    fn new(changed: impl Fn() + Clone + 'static) -> Rc<Self> {
        let clocks = Rc::new(Self {
            world: libgweather::Location::world(),
            shell: apps::settings_with_keys("org.gnome.shell.world-clocks", &[LOCATIONS]),
            app: apps::settings_with_keys(CLOCKS, &[WORLD_CLOCKS]),
            exported: RefCell::default(),
            zones: RefCell::default(),
        });
        let again = {
            let clocks = Rc::downgrade(&clocks);
            move || {
                if let Some(clocks) = clocks.upgrade() {
                    clocks.find_zones();
                    changed();
                }
            }
        };
        for settings in [&clocks.shell, &clocks.app].into_iter().flatten() {
            let again = again.clone();
            settings.connect_changed(None, move |_, _| again());
        }
        let weak = Rc::downgrade(&clocks);
        apps::watch_exported(
            CLOCKS,
            "/org/gnome/clocks",
            "org.gnome.Shell.ClocksIntegration",
            move |properties| {
                let locations = apps::exported_property(properties, "Locations", "av");
                let (Some(clocks), Some(locations)) = (weak.upgrade(), locations) else {
                    return;
                };
                // GNOME Shell keeps a copy for when the app isn't running.
                if let Some(shell) = &clocks.shell {
                    let _ = shell.set_value(LOCATIONS, &locations);
                } else {
                    *clocks.exported.borrow_mut() = Some(apps::unpack_av(&locations));
                    again();
                }
            },
        );
        clocks.find_zones();
        clocks
    }

    fn find_zones(&self) {
        let shell = self.shell.as_ref().map(|s| s.value(LOCATIONS));
        let app = self.app.as_ref().map(|s| s.value(WORLD_CLOCKS));
        let locations = apps::effective_setting(
            shell.map(|v| apps::unpack_av(&v)),
            self.exported.borrow().clone(),
            app.map(|v| app_locations(&v)),
        );
        let now = glib::real_time() / 1_000_000;
        let mut zones = Vec::new();
        for location in locations.unwrap_or_default() {
            let world = self.world.as_ref();
            let Some(place) = world.and_then(|w| apps::deserialize_location(w, &location)) else {
                continue;
            };
            let Some(zone) = place.timezone() else {
                continue;
            };
            let city = place.city_name().filter(|name| !name.is_empty());
            let city = city.or_else(|| place.name()).unwrap_or_default();
            let standard = zone.offset(zone.find_interval(glib::TimeType::Standard, now));
            zones.push((standard, city.to_string(), zone));
        }
        // West to east, whatever the season.
        zones.sort_by_key(|(standard, ..)| *standard);
        let zones = zones.into_iter().map(|(_, city, zone)| (city, zone));
        *self.zones.borrow_mut() = zones.collect();
    }

    fn read(&self) -> Vec<WorldClock> {
        let here = jiff::ZonedDateTime::now().offset().seconds();
        let zones = self.zones.borrow();
        let clock = |(city, zone): &(String, glib::TimeZone)| {
            let there = glib::DateTime::now(zone).ok()?;
            let (year, month, day) = there.ymd();
            let time = DateTime::new(
                year as i16,
                month as i8,
                day as i8,
                there.hour() as i8,
                there.minute() as i8,
                0,
                0,
            );
            Some(WorldClock {
                city: city.clone(),
                time: time.ok()?,
                offset: offset(there.utc_offset().as_seconds() as i32 - here),
            })
        };
        zones.iter().filter_map(clock).collect()
    }
}

/// The places in Clocks' own setting.
fn app_locations(clocks: &glib::Variant) -> Vec<glib::Variant> {
    if clocks.type_().as_str() != "aa{sv}" {
        return Vec::new();
    }
    let place = |clock| glib::VariantDict::new(Some(&clock)).lookup_value("location", None);
    clocks.iter().filter_map(place).collect()
}

/// Seconds between two clocks, as GNOME writes them.
fn offset(seconds: i32) -> String {
    let sign = if seconds < 0 { '-' } else { '+' };
    let (hours, minutes) = (seconds.abs() / 3600, seconds.abs() % 3600 / 60);
    match minutes {
        0 => format!("{sign}{hours}"),
        _ => format!("{sign}{hours}:{minutes}"),
    }
}

/// The events of `s` that touch `day`.
pub fn events_of(s: &Session, day: Date) -> Vec<CalEvent> {
    let (begin, end) = logic::day_bounds(day, &TimeZone::system());
    let events = s.displays.events.iter().flatten();
    logic::events_between(events, begin, end)
}

/// Between two cards.
pub const GAP: f32 = 14.0;

/// How high the cards are together.
pub fn height(s: &Session, day: Date) -> f32 {
    let row = shell::body().line_height;
    let small = shell::small(400.0).line_height;
    let rows = |n: usize, height: f32| n as f32 * (height + ROWS_GAP);
    let events = s.displays.events.as_ref().map(|_| {
        let n = events_of(s, day).len();
        match n {
            0 => rows(1, row),
            n => rows(n, row + ROWS_GAP + small),
        }
    });
    let clocks = s.displays.clocks.as_ref().map(|c| rows(c.len(), row));
    let weather = s.displays.weather.as_ref().map(|w| match w {
        _ if !w.has_location => 0.0,
        _ if w.loading || !w.valid => rows(1, row),
        // The time with room around it, the icon and the temperature.
        _ => rows(1, small + 12.0) + rows(1, ICON + 4.0) + rows(1, row),
    });
    let cards: Vec<f32> = [events, clocks, weather]
        .into_iter()
        .flatten()
        .map(shell::section_height)
        .collect();
    cards.iter().sum::<f32>() + GAP * cards.len().saturating_sub(1) as f32
}

const ROWS_GAP: f32 = 6.0;
const ICON: f32 = 32.0;

/// Small text whose digits are as wide as each other.
fn small_figures() -> TextStyle {
    TextStyle {
        features: "'tnum' 1",
        ..shell::small(400.0)
    }
}

/// The cards below the calendar.
pub fn cards(m: &MenuState, day: Date, today: Date) -> Vec<El> {
    let s = &m.session;
    let events = s.displays.events.is_some().then(|| {
        let (title, body) = events(s, day, today);
        let name = "Open Calendar";
        let card = shell::section("events", &title, false, None, body);
        let said = card.description(event_words(s, day, today));
        m.does(said.label(name), Cmd::OpenCalendar(day))
    });
    let clocks = s.displays.clocks.as_ref().map(|clocks| {
        let title = match clocks.is_empty() {
            true => tr("Add World Clocks…"),
            false => tr("World Clocks"),
        };
        let rows = (!clocks.is_empty()).then(|| clock_rows(s, clocks));
        let card = shell::section("world-clocks", &title, clocks.is_empty(), None, rows);
        m.opens(card.description(clock_words(s, clocks)), CLOCKS)
    });
    let weather = s.displays.weather.as_ref().map(|w| {
        let title = match w.has_location {
            true => tr("Weather"),
            false => tr("Select Weather Location…"),
        };
        let (body, words) = weather(s, w);
        let place = w.has_location.then(|| place(w));
        let card = shell::section("weather", &title, !w.has_location, place, body);
        m.opens(card.description(words), WEATHER)
    });
    [events, clocks, weather].into_iter().flatten().collect()
}

fn local(seconds: i64) -> DateTime {
    jiff::Timestamp::from_second(seconds)
        .unwrap_or(jiff::Timestamp::UNIX_EPOCH)
        .to_zoned_datetime(TimeZone::system())
        .datetime()
}

fn event_time(s: &Session, e: &CalEvent, day: Date) -> String {
    let (start, end) = (local(e.start), local(e.end));
    s.dates.span(start, end, day, s.twelve_hour)
}

fn events(s: &Session, day: Date, today: Date) -> (String, Option<El>) {
    let events = events_of(s, day);
    let rows = events.iter().map(|e| {
        let time = shell::line(event_time(s, e, day), small_figures());
        col()
            .w_full()
            // Pango has small text a pixel higher in its line.
            .gap(ROWS_GAP - 1.0)
            .child(shell::line(e.summary.clone(), shell::bold()).truncate())
            .child(time.pb(1.0).color(shell::secondary()))
    });
    let body = match events.is_empty() {
        true => {
            let none = tr("No Events");
            let marks = vec![Span::new(0, none.len()).italic()];
            shell::message_text(none, marks, 1).color(shell::secondary())
        }
        false => col().w_full().gap(ROWS_GAP).children(rows),
    };
    (s.dates.day_title(day, today), Some(body))
}

fn event_words(s: &Session, day: Date, today: Date) -> String {
    let events = events_of(s, day);
    let mut words = vec![s.dates.day_title(day, today)];
    match events.is_empty() {
        true => words.push(tr("No Events")),
        false => {
            let word = |e: &CalEvent| format!("{}, {}", e.summary, event_time(s, e, day));
            words.extend(events.iter().map(word));
        }
    }
    words.join("\n")
}

/// Cities, their times and how far those are from here, each in a column.
fn clock_rows(s: &Session, clocks: &[WorldClock]) -> El {
    let line = shell::body().line_height;
    let cities = clocks
        .iter()
        .map(|c| shell::line(c.city.clone(), shell::body()).truncate());
    let times = clocks
        .iter()
        .map(|c| shell::line(s.dates.time(&c.time, s.twelve_hour), shell::bold()));
    let offsets = clocks.iter().map(|c| {
        let offset = shell::line(c.offset.clone(), small_figures());
        row()
            .h(line)
            .items_center()
            .child(offset.pb(2.0).color(shell::secondary()))
    });
    let column = || col().gap(ROWS_GAP);
    row()
        .w_full()
        .gap(12.0)
        .child(column().grow(1.0).min_w(0.0).children(cities))
        .child(column().items_end().children(times))
        .child(column().items_end().children(offsets))
}

fn clock_words(s: &Session, clocks: &[WorldClock]) -> String {
    let word = |c: &WorldClock| format!("{} {}", c.city, s.dates.time(&c.time, s.twelve_hour));
    clocks.iter().map(word).collect::<Vec<_>>().join("\n")
}

/// The next forecasts that are an hour apart, at most five.
fn next_forecasts(all: &[Forecast], now: i64) -> Vec<(i64, &Forecast)> {
    let mut last = 0;
    let mut next = Vec::new();
    for f in all {
        let Some(at) = f.update.filter(|at| *at != 0 && now <= *at) else {
            continue;
        };
        if at - last >= 3600 && next.len() < 5 {
            next.push((at, f));
            last = at;
        }
    }
    next
}

/// Halves are rounded up, and a space keeps the place of a minus sign.
fn degrees(f: &Forecast) -> String {
    let degrees = (f.temp.unwrap_or(0.0) + 0.5).floor() as i64;
    let sign = if degrees < 0 { "" } else { " " };
    format!("{sign}{degrees}°")
}

fn place(w: &Snapshot) -> &str {
    let city = w.nearest_city.as_deref();
    city.filter(|city| w.location_name.contains(city))
        .unwrap_or(&w.location_name)
}

/// What the card shows below its title, and says.
fn weather(s: &Session, w: &Snapshot) -> (Option<El>, String) {
    if !w.has_location {
        return (None, String::new());
    }
    let status = match w {
        _ if w.loading => Some(tr("Loading…")),
        _ if w.valid => None,
        _ if w.network_error => Some(tr("Go Online for Weather Information")),
        _ => Some(tr("Weather Information Unavailable")),
    };
    if let Some(status) = status {
        let words = format!("{}\n{status}", place(w));
        let status = shell::line(status, shell::body()).truncate();
        return (Some(status), words);
    }
    let mut words = vec![place(w).to_owned()];
    let now = jiff::Timestamp::now().as_second();
    let next = next_forecasts(&w.forecasts, now);
    let columns: Vec<El> = next
        .into_iter()
        .map(|(at, f)| {
            let time = s.dates.time(&local(at), s.twelve_hour);
            words.push(format!("{time} {}", degrees(f).trim()));
            let icon = f.icon.as_deref().unwrap_or("image-missing-symbolic");
            col()
                .grow(1.0)
                .flex_basis(0.0)
                .items_center()
                .gap(ROWS_GAP)
                .child(shell::line(time, shell::small(400.0)).pt(5.0).pb(7.0))
                .child(adw::icon::symbolic(icon, ICON, Color::WHITE).mb(4.0))
                .child(shell::line(degrees(f), shell::bold()))
        })
        .collect();
    let columns = row().w_full().gap(12.0).children(columns);
    (Some(columns), words.join("\n"))
}

/// Opens the calendar app on `day`.
pub fn open_calendar(day: Date, own: &NotifyUi) {
    const GNOME: &str = "org.gnome.Calendar.desktop";
    let handler = gio::AppInfo::default_for_type("x-scheme-handler/calendar", false)
        .or_else(|| gio::AppInfo::default_for_type("text/calendar", false));
    let id = handler.as_ref().and_then(|app| app.id());
    let id = id.map_or(GNOME.to_owned(), Into::into);
    let Some(mut app) = apps::installed_app(&id).map(|app| app.entry) else {
        eprintln!("runa-tuna: no calendar app is installed");
        return;
    };
    match id.as_str() {
        GNOME => app.argv.extend(["--date".into(), day.to_string().into()]),
        _ => app.argv.push(format!("calendar:///{day}").into()),
    }
    if let Err(e) = tuna_shell_host::apps::launch(&app) {
        eprintln!("runa-tuna: the calendar app did not start: {e}");
        own.launch_failed(&app.name, &e);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_are_as_gnome_writes_them() {
        let hours = |h: f64| offset((h * 3600.0) as i32);
        assert_eq!([hours(0.0), hours(1.0), hours(-9.0)], ["+0", "+1", "-9"]);
        assert_eq!([hours(5.5), hours(-3.5)], ["+5:30", "-3:30"]);
        assert_eq!(offset(300), "+0:5");
    }

    #[test]
    fn forecasts_are_an_hour_apart_and_ahead() {
        let at = |update| Forecast {
            update,
            ..Default::default()
        };
        let hour = |h: i64| Some(100_000 + h * 1800);
        let all: Vec<_> = [None, Some(0), hour(-1), hour(0), hour(1), hour(2), hour(5)]
            .into_iter()
            .chain((6..20).map(|h| hour(h * 2)))
            .map(at)
            .collect();
        let next: Vec<_> = next_forecasts(&all, 100_000)
            .iter()
            .map(|n| Some(n.0))
            .collect();
        assert_eq!(next, [hour(0), hour(2), hour(5), hour(12), hour(14)]);
    }

    #[test]
    fn temperatures_keep_their_columns() {
        let temp = |t| {
            degrees(&Forecast {
                temp: Some(t),
                ..Default::default()
            })
        };
        assert_eq!([temp(20.5), temp(-0.5), temp(-1.6)], [" 21°", " 0°", "-2°"]);
    }

    #[test]
    fn a_place_is_called_by_its_city() {
        let mut w = Snapshot {
            location_name: "Berlin, Tegel Airport".into(),
            nearest_city: Some("Berlin".into()),
            ..Default::default()
        };
        assert_eq!(place(&w), "Berlin");
        w.nearest_city = Some("Potsdam".into());
        assert_eq!(place(&w), "Berlin, Tegel Airport");
    }

    #[test]
    fn clocks_come_from_the_apps_setting() {
        let ty = glib::VariantTy::new("aa{sv}").ok();
        let clocks = glib::Variant::parse(ty, "[{'location': <1>}, {'other': <2>}]").unwrap();
        assert_eq!(app_locations(&clocks), [1i32.to_variant()]);
        assert!(app_locations(&1i32.to_variant()).is_empty());
    }
}
