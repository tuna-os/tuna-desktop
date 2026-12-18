//! GNOME 51's date menu calendar column (dateMenu.js, calendar.js): the
//! today button, a month grid of round day buttons and the displays
//! section (`_displaysSection`): the events, world clocks and weather
//! cards, which scroll together when the column runs out of screen.
//! Built to the geometry measured from GNOME Shell 51 (docs/gnome-parity.md).

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk4 as gtk;
use jiff::civil::Date;

use crate::live_apps::LiveApps;
use crate::logic;
use crate::weather::WeatherClient;
use crate::weather_section::WeatherSection;
use crate::world_clocks::WorldClocksSection;

/// The least height the displays section keeps on a short monitor.
const MIN_DISPLAYS_HEIGHT: i32 = 96;

/// The margin around each card (style.css, GNOME's `%card`).
const CARD_MARGIN: f64 = 4.0;

/// St's `.vfade` offset as recalled from GNOME Shell's stylesheet
/// (`-st-vfade-offset: 68px`). NOT yet checked against the 51
/// stylesheet (none is available to the build); P-PN-04 records that.
const VFADE_OFFSET: f64 = 68.0;

/// How deep the top and bottom fades are for a scroll position: at
/// most `VFADE_OFFSET`, shrunk to the content hidden past that edge so
/// the fade does not pop in. Whether St shrinks likewise is unverified.
fn fade_extents(value: f64, page: f64, upper: f64) -> (f64, f64) {
    let top = value.clamp(0.0, VFADE_OFFSET);
    let bottom = (upper - page - value).clamp(0.0, VFADE_OFFSET);
    (top, bottom)
}

/// Wraps the displays section in an overlay drawing St's `.vfade`
/// lookalike: a gradient into the menu background at each edge the
/// content continues beyond, sized from the scroll position. St masks
/// the cards' own pixels; GTK has no such mask, so this approximates
/// it (recorded deviation, P-PN-04).
fn fade_overlay(section: &gtk::ScrolledWindow) -> gtk::Overlay {
    let fade_top = gtk::Box::new(gtk::Orientation::Vertical, 0);
    fade_top.add_css_class("datemenu-fade-top");
    fade_top.set_valign(gtk::Align::Start);
    let fade_bottom = gtk::Box::new(gtk::Orientation::Vertical, 0);
    fade_bottom.add_css_class("datemenu-fade-bottom");
    fade_bottom.set_valign(gtk::Align::End);
    for fade in [&fade_top, &fade_bottom] {
        fade.set_can_target(false);
        fade.set_can_focus(false);
        fade.set_visible(false);
    }
    let sync_fades = {
        let (fade_top, fade_bottom) = (fade_top.clone(), fade_bottom.clone());
        move |adjustment: &gtk::Adjustment| {
            let (top, bottom) = fade_extents(
                adjustment.value(),
                adjustment.page_size(),
                adjustment.upper(),
            );
            for (fade, depth) in [(&fade_top, top), (&fade_bottom, bottom)] {
                fade.set_visible(depth >= 1.0);
                fade.set_size_request(-1, depth.round() as i32);
            }
        }
    };
    let adjustment = section.vadjustment();
    adjustment.connect_value_changed(sync_fades.clone());
    adjustment.connect_changed(sync_fades.clone());
    sync_fades(&adjustment);
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(section));
    overlay.add_overlay(&fade_top);
    overlay.add_overlay(&fade_bottom);
    overlay
}

/// The locale's first weekday, 0 = Sunday, computed the way
/// gnome-shell's `shell_util_get_week_start` does from glibc.
pub fn week_start() -> i8 {
    #[cfg(target_env = "gnu")]
    {
        // glibc's _NL_TIME_WEEK_1STDAY and _NL_TIME_FIRST_WEEKDAY.
        const WEEK_1STDAY: libc::nl_item = 0x20066;
        const FIRST_WEEKDAY: libc::nl_item = 0x20068;
        // SAFETY: nl_langinfo returns a pointer into static locale data;
        // WEEK_1STDAY's "string" is really a 32-bit word, as glibc
        // documents and gnome-shell reads it.
        unsafe {
            let first = *libc::nl_langinfo(FIRST_WEEKDAY) as i8;
            let origin = libc::nl_langinfo(WEEK_1STDAY) as usize as u32;
            let week_1stday = match origin {
                19971130 => 0, // Sunday
                19971201 => 1, // Monday
                _ => 0,
            };
            return ((week_1stday + first - 1).rem_euclid(7)) as i8;
        }
    }
    #[allow(unreachable_code)]
    0
}

pub struct CalendarUi {
    pub column: gtk::Box,
    today_button: gtk::Button,
    day_label: gtk::Label,
    date_label: gtk::Label,
    month_label: gtk::Label,
    month: gtk::Box,
    grid: gtk::Grid,
    events_title: gtk::Label,
    events_card: gtk::Button,
    events_list: gtk::Box,
    displays_section: gtk::ScrolledWindow,
    world_clocks: Rc<WorldClocksSection>,
    weather: Rc<WeatherSection>,
    source: std::cell::RefCell<Option<Rc<crate::events::EventSource>>>,
    clock_format: Cell<logic::ClockFormat>,
    week_start: Cell<i8>,
    show_weekdate: Cell<bool>,
    settings: Option<gio::Settings>,
    today: Cell<Date>,
    shown: Cell<Date>,
    selected: Cell<Date>,
}

impl CalendarUi {
    pub fn new(today: Date, apps: &Rc<LiveApps>) -> Rc<Self> {
        let column = gtk::Box::new(gtk::Orientation::Vertical, 6);
        column.add_css_class("datemenu-calendar-column");

        // Today button: weekday over the full date; insensitive while
        // today is selected.
        let today_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let day_label = gtk::Label::new(None);
        day_label.add_css_class("day-label");
        day_label.set_xalign(0.0);
        let date_label = gtk::Label::new(None);
        date_label.add_css_class("date-label");
        date_label.set_xalign(0.0);
        today_box.append(&day_label);
        today_box.append(&date_label);
        let today_button = gtk::Button::builder().child(&today_box).build();
        today_button.add_css_class("datemenu-today-button");
        column.append(&today_button);

        // Month header: back, month, forward.
        let calendar = gtk::Box::new(gtk::Orientation::Vertical, 0);
        calendar.add_css_class("calendar");
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        header.add_css_class("calendar-month-header");
        let back = gtk::Button::from_icon_name("pan-start-symbolic");
        back.add_css_class("pager-button");
        back.update_property(&[gtk::accessible::Property::Label("Previous month")]);
        let month_label = gtk::Label::new(None);
        month_label.add_css_class("calendar-month-label");
        month_label.set_hexpand(true);
        let forward = gtk::Button::from_icon_name("pan-end-symbolic");
        forward.add_css_class("pager-button");
        forward.update_property(&[gtk::accessible::Property::Label("Next month")]);
        header.append(&back);
        header.append(&month_label);
        header.append(&forward);
        calendar.append(&header);
        let grid = gtk::Grid::new();
        grid.set_halign(gtk::Align::Center);
        calendar.append(&grid);
        column.append(&calendar);

        // Events card (dateMenu.js EventsSection): the selected day's
        // title over its events, or "No Events"; shown while the
        // calendar server has calendars.
        let events = gtk::Button::new();
        events.update_property(&[gtk::accessible::Property::Label("Open Calendar")]);
        events.add_css_class("events-button");
        let events_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        events_box.add_css_class("events-box");
        let events_title = gtk::Label::new(Some("Today"));
        events_title.add_css_class("events-title");
        events_title.set_xalign(0.0);
        let events_list = gtk::Box::new(gtk::Orientation::Vertical, 6);
        events_list.add_css_class("events-list");
        events_box.append(&events_title);
        events_box.append(&events_list);
        events.set_child(Some(&events_box));

        // dateMenu.js `_displaysSection`: the cards in a box
        // ($base_padding apart) inside a scroll view without a
        // scrollbar (`St.PolicyType.EXTERNAL`). Its `.vfade` is the
        // undershoot gradient in style.css.
        let displays = gtk::Box::new(gtk::Orientation::Vertical, 6);
        displays.add_css_class("datemenu-displays-box");
        displays.append(&events);
        let world_clocks = WorldClocksSection::new(apps);
        displays.append(&world_clocks.button);
        let weather = WeatherSection::new(WeatherClient::new(apps));
        displays.append(&weather.button);
        // A focused card is scrolled into view below, margin and all.
        let viewport = gtk::Viewport::builder()
            .child(&displays)
            .scroll_to_focus(false)
            .build();
        let displays_section = gtk::ScrolledWindow::builder()
            .child(&viewport)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::External)
            .propagate_natural_height(true)
            .build();
        displays_section.add_css_class("datemenu-displays-section");
        let displays_overlay = fade_overlay(&displays_section);
        column.append(&displays_overlay);
        // No gap under the month grid while no card shows.
        let cards: [gtk::Widget; 3] = [
            events.clone().upcast(),
            world_clocks.button.clone().upcast(),
            weather.button.clone().upcast(),
        ];
        let sync_section = {
            let (section, cards) = (displays_overlay.clone(), cards.clone());
            move || section.set_visible(cards.iter().any(|card| card.get_visible()))
        };
        for card in &cards {
            let sync_section = sync_section.clone();
            card.connect_visible_notify(move |_| sync_section());
        }
        sync_section();
        // Keyboard focus brings a card into view with its margin: GTK's
        // own scrolling stops at the card's edge, which leaves the last
        // card on the section's edge, under the fade.
        for card in &cards {
            let focus = gtk::EventControllerFocus::new();
            let (section, displays) = (displays_section.clone(), displays.clone());
            focus.connect_enter(move |focus| {
                let bounds = focus
                    .widget()
                    .and_then(|card| card.compute_bounds(&displays));
                if let Some(bounds) = bounds {
                    let top = f64::from(bounds.y()) - CARD_MARGIN;
                    let bottom = f64::from(bounds.y() + bounds.height()) + CARD_MARGIN;
                    section.vadjustment().clamp_page(top, bottom);
                }
            });
            card.add_controller(focus);
        }

        let ui = Rc::new(Self {
            column,
            today_button,
            day_label,
            date_label,
            month_label,
            month: calendar,
            grid,
            events_title,
            events_card: events,
            events_list,
            displays_section,
            world_clocks,
            weather,
            source: Default::default(),
            clock_format: Cell::new(logic::ClockFormat::TwentyFourHour),
            week_start: Cell::new(week_start()),
            show_weekdate: Cell::new(false),
            settings: crate::settings("org.gnome.desktop.calendar"),
            today: Cell::new(today),
            shown: Cell::new(today.first_of_month()),
            selected: Cell::new(today),
        });
        {
            let ui2 = ui.clone();
            back.connect_clicked(move |_| ui2.page(-1));
        }
        {
            let ui2 = ui.clone();
            forward.connect_clicked(move |_| ui2.page(1));
        }
        {
            let ui2 = ui.clone();
            ui.today_button
                .connect_clicked(move |_| ui2.select(ui2.today.get()));
        }
        if let Some(settings) = &ui.settings {
            let weak = Rc::downgrade(&ui);
            settings.connect_changed(None, move |_, key| {
                if matches!(key, "show-weekdate" | "week-start-day") {
                    if let Some(ui) = weak.upgrade() {
                        ui.apply_preferences();
                    }
                }
            });
        }
        ui.apply_preferences();
        ui.render();
        ui
    }

    fn apply_preferences(self: &Rc<Self>) {
        let Some(settings) = &self.settings else {
            return;
        };
        let Some(schema) = settings.settings_schema() else {
            return;
        };
        let start = if schema.has_key("week-start-day") {
            logic::calendar_week_start(&settings.string("week-start-day"), week_start())
        } else {
            week_start()
        };
        let show = schema.has_key("show-weekdate") && settings.boolean("show-weekdate");
        let changed_start = self.week_start.replace(start) != start;
        let changed_show = self.show_weekdate.replace(show) != show;
        if changed_start || changed_show {
            self.render();
        }
    }

    /// Launch the selected day through the same session-aware path as
    /// overview apps; the Clocks and Weather cards activate their apps.
    /// `close` closes the menu: after a calendar launch, and after any
    /// click on the other two cards (dateMenu.js `vfunc_clicked`).
    pub fn connect_open(self: &Rc<Self>, close: impl Fn() + 'static) {
        let close: Rc<dyn Fn()> = Rc::new(close);
        let ui = Rc::downgrade(self);
        {
            let close = close.clone();
            self.events_card.connect_clicked(move |_| {
                let Some(ui) = ui.upgrade() else { return };
                if launch_calendar(ui.selected.get()) {
                    close();
                }
            });
        }
        self.world_clocks.connect_activated(close.clone());
        self.weather.connect_activated(close);
    }

    /// Keep the menu on its monitor. GNOME caps the date menu at the
    /// work area and only the displays section gives way, by
    /// scrolling; `available` is the height the column may take.
    pub fn fit_height(&self, available: i32) {
        let natural = |widget: &gtk::Widget| widget.measure(gtk::Orientation::Vertical, -1).1;
        let fixed = natural(self.today_button.upcast_ref())
            + natural(self.month.upcast_ref())
            + 2 * self.column.spacing();
        self.displays_section
            .set_max_content_height((available - fixed).max(MIN_DISPLAYS_HEIGHT));
        self.displays_section.vadjustment().set_value(0.0);
    }

    /// Take events from GNOME's calendar server.
    pub fn set_event_source(self: &Rc<Self>, source: Rc<crate::events::EventSource>) {
        let ui = Rc::downgrade(self);
        source.connect_changed(move || {
            if let Some(ui) = ui.upgrade() {
                ui.render();
            }
        });
        *self.source.borrow_mut() = Some(source);
        self.render();
    }

    /// Event and forecast times follow GNOME's clock-format.
    pub fn set_clock_format(self: &Rc<Self>, format: logic::ClockFormat) {
        if self.clock_format.replace(format) != format {
            self.render();
            self.weather.set_clock_format(format);
        }
    }

    /// The wall clock ticked or its zone moved: the world clocks follow.
    pub fn clock_tick(&self) {
        self.world_clocks.tick(self.clock_format.get());
    }

    /// Follow the clock: a new day moves "today" (and the selection, if
    /// it was today).
    pub fn set_today(self: &Rc<Self>, today: Date) {
        let old = self.today.replace(today);
        if old == today {
            return;
        }
        if self.selected.get() == old {
            self.selected.set(today);
            self.shown.set(today.first_of_month());
        }
        self.render();
    }

    /// Back to today, as GNOME does each time the menu opens.
    pub fn reset(self: &Rc<Self>) {
        self.select(self.today.get());
    }

    fn select(self: &Rc<Self>, day: Date) {
        self.selected.set(day);
        self.shown.set(day.first_of_month());
        self.render();
    }

    fn page(self: &Rc<Self>, months: i64) {
        let shown = self.shown.get();
        if let Ok(next) = shown.checked_add(jiff::Span::new().months(months)) {
            self.shown.set(next.first_of_month());
            self.render();
        }
    }

    fn render(self: &Rc<Self>) {
        let (today, shown, selected) = (self.today.get(), self.shown.get(), self.selected.get());
        let (day, date) = logic::calendar_heading(&today.at(0, 0, 0, 0));
        self.day_label.set_text(&day);
        self.date_label.set_text(&date);
        self.today_button.set_sensitive(selected != today);
        self.month_label.set_text(&logic::month_label(shown, today));
        self.events_title
            .set_text(&logic::events_title(selected, today));
        let tz = crate::wall_clock::local_zone();
        let source = self.source.borrow().clone();
        let week_start = self.week_start.get();
        let show_weekdate = self.show_weekdate.get();
        let offset = i32::from(show_weekdate);
        let grid_days = logic::month_grid(shown.year(), shown.month(), week_start);
        if let (Some(source), Some(first), Some(last)) =
            (&source, grid_days.first(), grid_days.last())
        {
            source.request_range(
                logic::day_bounds(*first, &tz).0,
                logic::day_bounds(*last, &tz).1,
            );
        }
        self.render_events(source.as_deref(), selected, today, &tz);

        while let Some(child) = self.grid.first_child() {
            self.grid.remove(&child);
        }
        for (col, initial) in logic::weekday_initials(week_start).into_iter().enumerate() {
            let heading = gtk::Label::new(Some(initial));
            heading.add_css_class("calendar-day-heading");
            // Full weekday names distinguish duplicate initials for assistive tools.
            let name = grid_days[col].strftime("%A").to_string();
            heading.update_property(&[gtk::accessible::Property::Label(&name)]);
            self.grid.attach(&heading, col as i32 + offset, 0, 1, 1);
        }
        for (i, day) in grid_days.into_iter().enumerate() {
            if show_weekdate && day.weekday().to_sunday_zero_offset() == 4 {
                // GNOME numbers each row using its Thursday, including year boundaries.
                let number = gtk::Label::new(Some(&day.strftime("%V").to_string()));
                number.add_css_class("calendar-week-number");
                number.update_property(&[gtk::accessible::Property::Label(
                    &day.strftime("Week %V").to_string(),
                )]);
                self.grid.attach(&number, 0, (i / 7) as i32 + 1, 1, 1);
            }
            let button = gtk::Button::with_label(&day.strftime("%d").to_string());
            button.add_css_class("calendar-day");
            button.add_css_class(if logic::is_weekend(day) {
                "calendar-weekend"
            } else {
                "calendar-weekday"
            });
            if day.month() != shown.month() {
                button.add_css_class("calendar-other-month");
            }
            if day == today {
                button.add_css_class("calendar-today");
            } else if day == selected {
                button.add_css_class("selected");
            }
            if let Some(source) = &source {
                let (begin, end) = logic::day_bounds(day, &tz);
                if !source.events_between(begin, end).is_empty() {
                    button.add_css_class("calendar-day-with-events");
                }
            }
            button.update_property(&[gtk::accessible::Property::Label(
                &day.strftime("%A, %B %-d %Y").to_string(),
            )]);
            let ui = self.clone();
            button.connect_clicked(move |_| ui.select(day));
            self.grid
                .attach(&button, (i % 7) as i32 + offset, (i / 7) as i32 + 1, 1, 1);
        }
    }

    /// The events card: hidden without calendars (GNOME), else the
    /// selected day's events or "No Events".
    fn render_events(
        &self,
        source: Option<&crate::events::EventSource>,
        selected: Date,
        today: Date,
        tz: &jiff::tz::TimeZone,
    ) {
        self.events_card
            .set_visible(source.is_some_and(|s| s.has_calendars()));
        while let Some(child) = self.events_list.first_child() {
            self.events_list.remove(&child);
        }
        let (begin, end) = logic::day_bounds(selected, tz);
        let events = source
            .map(|s| s.events_between(begin, end))
            .unwrap_or_default();
        for event in &events {
            let row = gtk::Box::new(gtk::Orientation::Vertical, 6);
            row.add_css_class("event-box");
            let summary = gtk::Label::new(Some(&event.summary));
            summary.add_css_class("event-summary");
            summary.set_xalign(0.0);
            summary.set_ellipsize(gtk::pango::EllipsizeMode::End);
            let time = gtk::Label::new(Some(&logic::event_time_text(
                event,
                selected,
                tz,
                self.clock_format.get(),
                today.year(),
            )));
            time.add_css_class("event-time");
            time.set_xalign(0.0);
            row.append(&summary);
            row.append(&time);
            self.events_list.append(&row);
        }
        if events.is_empty() {
            let placeholder = gtk::Label::new(Some("No Events"));
            placeholder.add_css_class("event-placeholder");
            placeholder.set_xalign(0.0);
            self.events_list.append(&placeholder);
        }
    }
}

/// Launch the preferred calendar handler for `day`; an absent handler
/// stays a quiet no-op.
fn launch_calendar(day: Date) -> bool {
    resolve_calendar_entry(day).is_some_and(|entry| tuna_shell_host::apps::launch(&entry).is_ok())
}

/// Resolve the preferred calendar handler entry for `day`: the default
/// `calendar` MIME handler (launched with `calendar:///<date>`), or GNOME
/// Calendar with `--date`. `None` when no handler is installed.
fn resolve_calendar_entry(day: Date) -> Option<tuna_shell_host::apps::AppEntry> {
    let info = gio::AppInfo::default_for_type("x-scheme-handler/calendar", false)
        .or_else(|| gio::AppInfo::default_for_type("text/calendar", false));
    let id = info
        .as_ref()
        .and_then(|info| info.id())
        .unwrap_or_else(|| "org.gnome.Calendar.desktop".into());
    let path = tuna_shell_host::apps::default_app_dirs()
        .iter()
        .map(|dir| dir.join(id.as_str()))
        .find(|path| path.is_file())?;
    let mut entry = tuna_shell_host::apps::handler_entry_from_file(&path)?;
    if entry.app_id == "org.gnome.Calendar.desktop" {
        entry.argv.push("--date".into());
        entry.argv.push(day.to_string().into());
    } else if info.is_some() {
        entry.argv.push(format!("calendar:///{}", day).into());
    }
    Some(entry)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fades_are_68px_deep_and_shrink_to_the_hidden_content() {
        // Unscrolled: nothing hidden above, plenty below.
        assert_eq!(fade_extents(0.0, 200.0, 500.0), (0.0, 68.0));
        // Mid-scroll: both edges fade over the full 68px.
        assert_eq!(fade_extents(100.0, 200.0, 500.0), (68.0, 68.0));
        // Near the ends the fade is only as deep as what is hidden.
        assert_eq!(fade_extents(10.0, 200.0, 500.0), (10.0, 68.0));
        assert_eq!(fade_extents(290.0, 200.0, 500.0), (68.0, 10.0));
        // Nothing to scroll: no fade at all.
        assert_eq!(fade_extents(0.0, 200.0, 200.0), (0.0, 0.0));
    }

    #[test]
    fn overlay_fades_follow_the_scroll_position_and_never_take_the_pointer() {
        if gtk::init().is_err() {
            return; // no display: the datemenu proof covers this in CI
        }
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.set_size_request(100, 600);
        let section = gtk::ScrolledWindow::builder()
            .child(&content)
            .vscrollbar_policy(gtk::PolicyType::External)
            .build();
        section.set_size_request(100, 200);
        let overlay = fade_overlay(&section);
        let window = gtk::Window::new();
        window.set_child(Some(&overlay));
        window.present();
        let ctx = gtk::glib::MainContext::default();
        while ctx.iteration(false) {}
        let fades = |name: &str| -> gtk::Widget {
            let mut child = overlay.first_child();
            while let Some(widget) = child {
                if widget.has_css_class(name) {
                    return widget;
                }
                child = widget.next_sibling();
            }
            panic!("no {name} overlay");
        };
        let (top, bottom) = (fades("datemenu-fade-top"), fades("datemenu-fade-bottom"));
        assert!(!top.is_visible() && bottom.is_visible());
        assert_eq!(bottom.height_request(), 68);
        section.vadjustment().set_value(100.0);
        assert!(top.is_visible() && bottom.is_visible());
        assert_eq!(top.height_request(), 68);
        section.vadjustment().set_value(400.0);
        assert!(top.is_visible() && !bottom.is_visible());
        assert!(!top.can_target() && !bottom.can_target());
        assert!(section.is_visible());
    }
}
