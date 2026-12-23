//! The top bar and the two menus that open from it.

use std::sync::Arc;

use adw::shell::{self, Day, PANEL_HEIGHT};
use jiff::ToSpan;
use rune::*;

use crate::clock;
use crate::session::{Cmd, Cmds, Notice, Session};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Menu {
    Date,
    System,
}

pub struct Panel {
    pub session: Arc<Session>,
    pub cmds: Cmds,
    pub host: PopupHost,
    /// The bar itself, to ask for the keyboard. `None` in tests.
    pub bar: Option<OverlayHandle<Panel>>,
    open: Option<(Menu, PopupId)>,
    /// Where the clock and the system button are, `[x, y, w, h]`.
    clock_at: [f32; 4],
    system_at: [f32; 4],
}

impl Panel {
    pub fn new(cmds: Cmds) -> Self {
        Self {
            session: Arc::default(),
            cmds,
            host: PopupHost::default(),
            bar: None,
            open: None,
            clock_at: [0.0; 4],
            system_at: [0.0; 4],
        }
    }

    /// Takes a new state, and shows it in the menu that is open.
    pub fn set(&mut self, session: Arc<Session>) {
        let close = session.overview && !self.session.overview;
        self.session = session.clone();
        if close || self.session.locked {
            self.close();
        }
        if let Some((_, id)) = self.open {
            self.host
                .update_popup_state(id, |m: &mut MenuState| m.session = session);
        }
    }

    fn close(&mut self) -> Option<Menu> {
        let (menu, id) = self.open.take()?;
        self.host.dismiss(id, PopupDismissReason::Programmatic);
        self.release_keys();
        Some(menu)
    }

    /// Ends what [`Self::toggle`] may have begun for a menu without a grab.
    fn release_keys(&self) {
        if let Some(bar) = &self.bar {
            bar.release_keys();
        }
    }

    fn toggle(&mut self, menu: Menu, tx: &mut Tx) {
        if self.close() == Some(menu) {
            return;
        }
        type View = fn(&MenuState, &mut Cx<MenuState>) -> El;
        let (label, at, size, view): (_, _, _, View) = match menu {
            Menu::Date => ("Date and Time", self.clock_at, DATE_SIZE, date_menu),
            Menu::System => (
                "Quick Settings",
                self.system_at,
                system_size(&self.session),
                system_menu,
            ),
        };
        // Under the middle of its button, unless that is too near an edge.
        let room = (self.session.screen.0 - size.0).max(0.0);
        let x = (at[0] + (at[2] - size.0) / 2.0).round().clamp(0.0, room);
        let anchor = PopupAnchorRect::new(x, 0.0, size.0, PANEL_HEIGHT);
        // The menu leaves the gap to the panel itself, for its shadow.
        let spec = PopupSpec::new(PopupPlacement::below(anchor, size, 0.0))
            .label(label)
            .grab(PopupGrabPolicy::PreferGrab);
        let (session, cmds) = (self.session.clone(), self.cmds.clone());
        let make = |sender| MenuState {
            session,
            cmds,
            month: 0,
            sender: Some(sender),
        };
        match self.host.open_stateful(&spec, make, view) {
            PopupOutcome::Native(handle) => {
                self.open = Some((menu, handle.id()));
                // Only a click gives a menu the keyboard. When a screen reader opened it, the
                // bar takes the keys and passes them on.
                if !handle.grab_attached()
                    && let Some(bar) = &self.bar
                {
                    bar.request_keys();
                    tx.focus("bar", false);
                }
            }
            PopupOutcome::FallbackInWindow(why) => eprintln!("runa-tuna: no menu: {why:?}"),
        }
    }

    pub fn is_open(&self, menu: Menu) -> bool {
        self.open.is_some_and(|(m, _)| m == menu)
    }
}

/// Runs every turn of the loop: the menus' presses and closings.
pub fn poll(panel: &mut Panel, _: f64, tx: &mut Tx) -> bool {
    let notes = panel.host.poll_events();
    let actions = panel.host.drain_actions();
    let _ = panel.host.schedule_retry_wake(tx);
    let mut changed = false;
    for action in actions {
        if action.id() == OPEN_APP {
            panel
                .cmds
                .send(Cmd::OpenApp(action.payload().unwrap_or_default().into()));
        }
    }
    for note in notes {
        if let PopupNotification::Dismissed { id, .. } = note
            && panel.open.is_some_and(|(_, open)| open == id)
        {
            panel.open = None;
            panel.release_keys();
            changed = true;
        }
    }
    changed
}

pub fn view(p: &Panel, cx: &mut Cx<Panel>) -> El {
    shell::focus_ring(cx);
    let s = &*p.session;
    if s.locked {
        return el();
    }
    let active = s
        .workspaces
        .iter()
        .position(|id| *id == s.active_workspace)
        .unwrap_or(0);
    let activities = shell::panel_button("activities", "Activities", 12.0, s.overview)
        .on_press(|p: &mut Panel| p.cmds.send(Cmd::ToggleOverview))
        .child(shell::workspace_dots(s.workspaces.len(), active));

    let open = p.is_open(Menu::Date);
    let clock = shell::panel_button("clock", &s.clock, 12.0, open)
        .expanded(open)
        .on_layout(|p: &mut Panel, at| p.clock_at = at)
        .on_press(|p: &mut Panel, tx: &mut Tx| p.toggle(Menu::Date, tx))
        .child(shell::panel_text(s.clock.clone()));
    let clock = match s.toggles.do_not_disturb {
        Some(true) => clock.child(shell::panel_icon("notifications-disabled-symbolic")),
        _ => clock,
    };

    let open = p.is_open(Menu::System);
    let mut system = shell::panel_button("system", "System", 9.0, open)
        .expanded(open)
        .on_layout(|p: &mut Panel, at| p.system_at = at)
        .on_press(|p: &mut Panel, tx: &mut Tx| p.toggle(Menu::System, tx));
    if s.toggles.night_light == Some(true) {
        system = system.child(shell::panel_icon("night-light-symbolic"));
    }
    let power = s
        .battery
        .as_ref()
        .map_or("system-shutdown-symbolic", |b| &b.icon);
    system = system.child(shell::panel_icon(power));

    // Over the wallpaper in the overview, black otherwise, as in GNOME.
    let bar = if s.overview {
        shell::panel()
    } else {
        shell::panel().fill(Color::BLACK)
    };
    let bar = bar
        .key("bar")
        .focusable(true)
        .on_key(|p: &mut Panel, key, _| match p.open {
            Some((_, id)) => p.host.forward_key(id, key),
            None => false,
        });
    bar.child(shell::panel_side().child(activities))
        .child(clock)
        .child(shell::panel_side().justify_end().child(system))
}

/// What a menu draws from.
pub struct MenuState {
    pub session: Arc<Session>,
    pub cmds: Cmds,
    /// The month shown, counted from this one.
    pub month: i32,
    /// `None` in tests, which have no popup to close.
    pub sender: Option<PopupActionSender>,
}

impl MenuState {
    /// Makes `e` open an app and close the menu.
    fn opens(&self, e: El, app: &str) -> El {
        match &self.sender {
            Some(sender) => e.on_press(sender.on_press_with_dismiss(OPEN_APP, app)),
            None => e,
        }
    }
}

const OPEN_APP: &str = "open-app";

type Set = fn(bool) -> Cmd;

/// The toggles this desktop supports: key, name, icon, state, command.
fn toggles(s: &Session) -> Vec<(&'static str, &'static str, &'static str, bool, Set)> {
    let t = s.toggles;
    let all: [(_, _, _, _, Set); 3] = [
        (
            "dark",
            "Dark Style",
            "dark-mode-symbolic",
            t.dark,
            Cmd::Dark,
        ),
        (
            "night-light",
            "Night Light",
            "night-light-symbolic",
            t.night_light,
            Cmd::NightLight,
        ),
        (
            "dnd",
            "Do Not Disturb",
            "notifications-disabled-symbolic",
            t.do_not_disturb,
            Cmd::DoNotDisturb,
        ),
    ];
    all.into_iter()
        .filter_map(|(k, n, i, on, set)| Some((k, n, i, on?, set)))
        .collect()
}

/// The settings app that is installed.
fn settings_app(s: &Session) -> Option<&'static str> {
    ["org.tunaos.Settings", "org.gnome.Settings"]
        .into_iter()
        .find(|id| s.app(id).is_some())
}

/// The first row only shows when there is something in it.
fn has_first_row(s: &Session) -> bool {
    s.battery.is_some() || settings_app(s).is_some()
}

fn system_size(s: &Session) -> (f32, f32) {
    let rows = toggles(s).len().div_ceil(2) as f32;
    let (width, height) = shell::QUICK_TOGGLE;
    let gap = shell::QUICK_GAP;
    let first = if has_first_row(s) {
        shell::ROUND_BUTTON + gap
    } else {
        0.0
    };
    let content = (2.0 * width + gap, first + rows * (height + gap) - gap);
    shell::menu_size(content, shell::QUICK_PADDING)
}

pub fn system_menu(m: &MenuState, cx: &mut Cx<MenuState>) -> El {
    shell::focus_ring(cx);
    let s = &*m.session;
    let mut content = col().gap(shell::QUICK_GAP);
    if has_first_row(s) {
        let mut first = row().w_full().gap(shell::QUICK_GAP);
        if let Some(b) = &s.battery {
            let level = format!("{}%", b.percent);
            first = first.child(shell::quick_pill(
                "battery",
                &format!("Battery {level}"),
                &b.icon,
                &level,
            ));
        }
        if let Some(app) = settings_app(s) {
            let button = shell::round_button("settings", "Settings", "org.gnome.Settings-symbolic");
            first = first.child(m.opens(button, app));
        }
        content = content.child(first);
    }
    let accent = hex(s.accent);
    let cells = toggles(s).into_iter().map(|(key, name, icon, on, set)| {
        shell::quick_toggle(key, name, icon, on, accent)
            .on_press(move |m: &mut MenuState| m.cmds.send(set(!on)))
    });
    content = content.child(row().flex_wrap().gap(shell::QUICK_GAP).children(cells));
    shell::menu(36.0, shell::QUICK_PADDING, content)
}

/// GNOME's, with the calendar and one section below it.
const DATE_SIZE: (f32, f32) = (766.0, 489.0);
/// The app behind Add World Clocks.
const CLOCKS: &str = "org.gnome.clocks";

/// The notifications that came in, and a calendar.
pub fn date_menu(m: &MenuState, cx: &mut Cx<MenuState>) -> El {
    shell::focus_ring(cx);
    let line = el().w(1.0).h_full().ml(6.0).mr(10.0).fill(shell::tint(0.1));
    let content = row()
        .grow(1.0)
        .min_h(0.0)
        .padding(4.0)
        .child(notices(m))
        .child(line)
        .child(calendar(m));
    shell::menu(30.0, 6.0, content)
}

fn notices(m: &MenuState) -> El {
    let s = &*m.session;
    let some = !s.notices.is_empty();
    let clear = shell::text_button("clear", "Clear", some)
        .on_press(|m: &mut MenuState| m.cmds.send(Cmd::ClearNotices));
    let controls = row().px(12.0).pt(12.0).pb(9.0).child(clear);
    let list = if some {
        let now = jiff::Timestamp::now().as_second() as u64;
        let cards = s.notices.iter().map(|n| card(n, now));
        col()
            .grow(1.0)
            .min_h(0.0)
            .pr(12.0)
            .scroll(ScrollSpec::default())
            .children(cards)
    } else {
        // In the middle of the whole column, as if Clear weren't there.
        shell::placeholder("no-notifications-symbolic", "No Notifications").pt(49.0)
    };
    col().w(425.0).h_full().child(list).child(controls)
}

fn card(n: &Notice, now: u64) -> El {
    let id = n.id;
    let close = shell::message_button(&format!("close-{id}"), "Close", "window-close-symbolic")
        .on_press(move |m: &mut MenuState| m.cmds.send(Cmd::Dismiss(id)));
    let card = shell::message(message(n, &clock::ago(now, n.received)), None, close)
        .key(format!("notice-{id}"))
        .mb(12.0);
    if !n.has_default {
        return card;
    }
    card.role("button")
        .label(n.title.clone())
        .on_press(move |m: &mut MenuState| m.cmds.send(Cmd::Invoke(id, "default".into())))
}

/// What a notification says, for its card in the menu and its banner.
pub fn message<'a>(n: &'a Notice, time: &'a str) -> shell::Message<'a> {
    let icon = if n.icon.is_empty() {
        "application-x-executable-symbolic"
    } else {
        &n.icon
    };
    shell::Message {
        source: &n.app,
        icon,
        time,
        title: &n.title,
        body: &n.body,
    }
}

fn calendar(m: &MenuState) -> El {
    let today = jiff::ZonedDateTime::now().date();
    let month = today.first_of_month() + m.month.months();
    // Today can be pressed when another month shows.
    let away = m.month != 0;
    let shade = shell::tint(if away { 1.0 } else { 0.5 });
    let weekday = today.strftime("%A").to_string();
    let date = today.strftime("%B %-d %Y").to_string();
    let head = col()
        .key("today")
        .mx(4.0)
        .mt(4.0)
        .padding(10.0)
        .radius(12.0)
        .child(shell::line(weekday, shell::bold()).color(shade))
        .child(shell::line(date.clone(), shell::large(800.0)).color(shade));
    let head = match away {
        true => head
            .role("button")
            .label(date)
            .hover_fill(shell::tint(0.07))
            .on_press(|m: &mut MenuState| m.month = 0),
        false => head,
    };

    let days: Vec<Day> = clock::month_page(month)
        .map(|day| Day {
            number: day.day() as u8,
            today: day == today,
            weekend: clock::is_weekend(day),
            other_month: day.month() != month.month(),
        })
        .collect();
    let same_year = month.year() == today.year();
    let title = month
        .strftime(if same_year { "%B" } else { "%B %Y" })
        .to_string();
    let pagers = [
        shell::calendar_pager("previous-month", "Previous month", "pan-start-symbolic")
            .on_press(|m: &mut MenuState| m.month -= 1),
        shell::calendar_pager("next-month", "Next month", "pan-end-symbolic")
            .on_press(|m: &mut MenuState| m.month += 1),
    ];
    let weekdays = ["S", "M", "T", "W", "T", "F", "S"];
    let page = shell::calendar(&title, weekdays, &days, hex(m.session.accent), pagers);

    let column = col().w(290.0).child(head).child(page.mt(11.0).mx(5.0));
    if m.session.app(CLOCKS).is_none() {
        return column;
    }
    let clocks = shell::section("world-clocks", "Add World Clocks…")
        .mx(4.0)
        .mt(15.0);
    column.child(m.opens(clocks, CLOCKS))
}
