//! The top bar and the two menus that open from it.

use std::sync::Arc;

use adw::shell::{self, Day, PANEL_HEIGHT};
use jiff::ToSpan;
use rune::*;

use crate::clock;
use crate::core::{GNOME_SETTINGS, TUNA_SETTINGS};
use crate::input_menu;
use crate::services::Ask;
use crate::session::{
    Cmd, Cmds, Level, Notice, OpenMenu, PowerAction, Quick, QuickMenu, QuickRow, Session,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Menu {
    Date,
    Input,
    System,
}

pub struct Panel {
    pub session: Arc<Session>,
    pub cmds: Cmds,
    pub host: PopupHost,
    /// The bar itself, to ask for the keyboard. `None` in tests.
    pub bar: Option<OverlayHandle<Panel>>,
    open: Option<(Menu, PopupId)>,
    /// The menu open in quick settings, by the key of its button.
    unfolded: Option<String>,
    size: (f32, f32),
    /// Where the clock and the system button are, `[x, y, w, h]`.
    clock_at: [f32; 4],
    input_at: [f32; 4],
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
            unfolded: None,
            size: (0.0, 0.0),
            clock_at: [0.0; 4],
            input_at: [0.0; 4],
            system_at: [0.0; 4],
        }
    }

    /// Takes a new state, and shows it in the menu that is open.
    pub fn set(&mut self, session: Arc<Session>, tx: &mut Tx) {
        let asked = session.open_menu;
        if asked.0 != self.session.open_menu.0 && !session.locked {
            self.session = session.clone();
            match asked.1 {
                Some(OpenMenu::Date) => self.toggle(Menu::Date, tx),
                Some(OpenMenu::System) => self.toggle(Menu::System, tx),
                None => _ = self.close(),
            }
        }
        let close = session.overview && !self.session.overview;
        self.session = session.clone();
        let gone = self.is_open(Menu::Input) && self.session.input.current().is_none();
        if close || gone || self.session.locked {
            self.close();
        }
        if let Some((_, id)) = self.open {
            self.host
                .update_popup_state(id, |m: &mut MenuState| m.session = session);
            self.fit();
        }
    }

    /// Opens a part of quick settings, or closes it when it is open.
    fn unfold(&mut self, key: &str) {
        let same = self.unfolded.as_deref() == Some(key);
        self.unfolded = (!same).then(|| key.to_owned());
        if !same && let Some(cmd) = menu_of(&self.session, key).and_then(|m| m.opening) {
            self.cmds.send(cmd);
        }
        if let Some((_, id)) = self.open {
            let unfolded = self.unfolded.clone();
            self.host
                .update_popup_state(id, |m: &mut MenuState| m.unfolded = unfolded);
            self.fit();
        }
    }

    /// Makes the menu's surface as big as what is in it.
    fn fit(&mut self) {
        if let Some((Menu::System, id)) = self.open {
            let size = system_size(&self.session, self.unfolded.as_deref());
            if size != self.size {
                self.size = size;
                let _ = self
                    .host
                    .reposition(id, self.placement(self.system_at, size));
            }
        }
    }

    /// Under the middle of its button, unless that is too near an edge.
    fn placement(&self, at: [f32; 4], size: (f32, f32)) -> PopupPlacement {
        let room = (self.session.screen.0 - size.0).max(0.0);
        let x = (at[0] + (at[2] - size.0) / 2.0).round().clamp(0.0, room);
        let anchor = PopupAnchorRect::new(x, 0.0, size.0, PANEL_HEIGHT);
        // The menu leaves the gap to the panel itself, for its shadow.
        PopupPlacement::below(anchor, size, 0.0)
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
            Menu::Input => (
                "Keyboard",
                self.input_at,
                input_menu::size(&self.session),
                input_menu::view,
            ),
            Menu::System => (
                "Quick Settings",
                self.system_at,
                system_size(&self.session, None),
                system_menu,
            ),
        };
        self.size = size;
        self.unfolded = None;
        if menu == Menu::System {
            self.cmds.send(Cmd::QuickOpened);
        }
        let spec = PopupSpec::new(self.placement(at, size))
            .label(label)
            .grab(PopupGrabPolicy::PreferGrab);
        let (session, cmds) = (self.session.clone(), self.cmds.clone());
        let make = |sender| MenuState {
            session,
            cmds,
            month: 0,
            unfolded: None,
            shown: false,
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
        let payload = action.payload().unwrap_or_default();
        match action.id() {
            OPEN_APP => panel.cmds.send(Cmd::OpenApp(payload.into())),
            UNFOLD => panel.unfold(payload),
            _ => {}
        }
    }
    for note in notes {
        if let PopupNotification::Placed { id, .. } = note {
            let shown = |m: &mut MenuState| m.shown = true;
            changed |= panel.host.update_popup_state(id, shown);
        }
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

    let input = s.input.current().map(|short| {
        let open = p.is_open(Menu::Input);
        shell::panel_button("input", "Keyboard", 9.0, open)
            .mr(7.0)
            .expanded(open)
            .a11y_value(short.to_owned())
            .on_layout(|p: &mut Panel, at| p.input_at = at)
            .on_press(|p: &mut Panel, tx: &mut Tx| p.toggle(Menu::Input, tx))
            .child(shell::panel_text(short))
    });

    let open = p.is_open(Menu::System);
    let mut system = shell::panel_button("system", "System", 9.0, open)
        .expanded(open)
        .on_layout(|p: &mut Panel, at| p.system_at = at)
        .on_press(|p: &mut Panel, tx: &mut Tx| p.toggle(Menu::System, tx));
    if s.toggles.night_light == Some(true) {
        system = system.child(shell::panel_icon("night-light-symbolic"));
    }
    system = system.children(s.status.iter().map(|icon| shell::panel_icon(icon).mr(8.0)));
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
        .child(
            shell::panel_side()
                .justify_end()
                .children(input)
                .child(system),
        )
}

/// What a menu draws from.
pub struct MenuState {
    pub session: Arc<Session>,
    pub cmds: Cmds,
    /// The month shown, counted from this one.
    pub month: i32,
    /// The part of quick settings that is open.
    pub unfolded: Option<String>,
    /// Not in the first frame, so that the menu moves in.
    pub shown: bool,
    /// `None` in tests, which have no popup to close.
    pub sender: Option<PopupActionSender>,
}

impl MenuState {
    /// The menu, which moves in once its surface is there.
    pub fn unfolding(&self, menu: El) -> El {
        let surface = col().w_full().h_full();
        match self.shown {
            true => surface.child(shell::unfolding(menu).enter_in_instant()),
            false => surface,
        }
    }

    /// Makes `e` open an app and close the menu.
    fn opens(&self, e: El, app: &str) -> El {
        match &self.sender {
            Some(sender) => e.on_press(sender.on_press_with_dismiss(OPEN_APP, app)),
            None => e,
        }
    }

    /// Makes `e` open or close a part of quick settings.
    fn unfolds(&self, e: El, key: &str) -> El {
        let key = key.to_owned();
        match &self.sender {
            Some(sender) => e.on_press(sender.on_press_with(UNFOLD, key)),
            None => e.on_press(move |m: &mut MenuState| {
                m.unfolded = (m.unfolded.as_ref() != Some(&key)).then(|| key.clone());
            }),
        }
    }

    /// Makes `e` ask for something and close the menu, as picking a row does.
    pub fn does(&self, e: El, cmd: Cmd) -> El {
        let closes = self.sender.is_some();
        e.on_press(move |m: &mut MenuState, tx: &mut Tx| {
            m.cmds.send(cmd.clone());
            if closes && let Some(sender) = &m.sender {
                sender.emit_and_dismiss("done", tx);
            }
        })
    }
}

const OPEN_APP: &str = "open-app";
const UNFOLD: &str = "unfold";
/// The buttons of quick settings that open a menu and aren't toggles.
pub const POWER_MENU: &str = "power";
const SOUND_MENU: &str = "sound-output";

/// Every toggle this desktop supports.
fn toggles(s: &Session) -> Vec<Quick> {
    let t = s.toggles;
    let own = |key, title, icon: &str, on: Option<bool>, set: fn(bool) -> Cmd| {
        on.map(|on| Quick {
            key,
            title,
            subtitle: None,
            icon: icon.into(),
            on,
            cmd: set(!on),
            menu: None,
        })
    };
    let own = [
        own(
            "dark",
            "Dark Style",
            "dark-mode-symbolic",
            t.dark,
            Cmd::Dark,
        ),
        own(
            "night-light",
            "Night Light",
            "night-light-symbolic",
            t.night_light,
            Cmd::NightLight,
        ),
        own(
            "dnd",
            "Do Not Disturb",
            "notifications-disabled-symbolic",
            t.do_not_disturb,
            Cmd::DoNotDisturb,
        ),
    ];
    let mut all = s.quick.clone();
    all.extend(own.into_iter().flatten());
    all
}

/// The settings app that is installed.
fn settings_app(s: &Session) -> Option<&'static str> {
    [TUNA_SETTINGS, GNOME_SETTINGS]
        .into_iter()
        .find(|id| s.app(id).is_some())
}

/// The menu a button opens.
fn menu_of(s: &Session, key: &str) -> Option<QuickMenu> {
    match key {
        POWER_MENU => (!s.power.is_empty()).then(|| power_menu(&s.power)),
        SOUND_MENU => s.outputs.clone(),
        key => s.quick.iter().find(|q| q.key == key)?.menu.clone(),
    }
}

/// GNOME's: suspending, then everything that ends the session, then logging out.
fn power_menu(offered: &[PowerAction]) -> QuickMenu {
    let row = |action: &PowerAction| QuickRow {
        label: match action {
            PowerAction::Suspend => "Suspend",
            PowerAction::Restart => "Restart…",
            PowerAction::PowerOff => "Power Off…",
            PowerAction::LogOut => "Log Out…",
        }
        .into(),
        apart: *action == PowerAction::LogOut,
        cmd: Some(Cmd::Power(*action)),
        ..QuickRow::default()
    };
    QuickMenu {
        icon: "system-shutdown-symbolic".into(),
        title: "Power Off".into(),
        rows: offered.iter().map(row).collect(),
        ..QuickMenu::default()
    }
}

/// Room for the words of a menu without rows.
const EMPTY: f32 = 78.0;

/// The height of a part of quick settings that is open.
fn unfolded_height(m: &QuickMenu) -> f32 {
    let rows = m.rows.len() + usize::from(m.settings.is_some());
    let more = if m.rows.is_empty() { EMPTY } else { 0.0 };
    let apart = m.rows.iter().filter(|r| r.apart).count();
    shell::quick_menu_height(rows, usize::from(m.settings.is_some()) + apart, more)
}

fn sliders(s: &Session) -> usize {
    [&s.volume, &s.microphone, &s.brightness]
        .into_iter()
        .flatten()
        .count()
}

fn system_size(s: &Session, unfolded: Option<&str>) -> (f32, f32) {
    let rows = toggles(s).len().div_ceil(2) as f32;
    let (width, height) = shell::QUICK_TOGGLE;
    let gap = shell::QUICK_GAP;
    let mut content = shell::ROUND_BUTTON + rows * (height + gap);
    content += sliders(s) as f32 * (shell::QUICK_SLIDER + gap);
    if let Some(menu) = unfolded.and_then(|key| menu_of(s, key)) {
        content += unfolded_height(&menu) + gap;
    }
    let (width, height) = shell::menu_size((2.0 * width + gap, content), shell::QUICK_PADDING);
    // It scrolls where the screen is too low.
    (width, height.min(s.screen.1 - PANEL_HEIGHT))
}

pub fn system_menu(m: &MenuState, cx: &mut Cx<MenuState>) -> El {
    shell::focus_ring(cx);
    let s = &*m.session;
    let accent = hex(s.accent);
    let open = m.unfolded.as_deref();
    let menu = open.and_then(|key| menu_of(s, key));
    let dim = |e: El| match menu {
        Some(_) => shell::dimmed(e),
        None => e,
    };
    let mut content = col().gap(shell::QUICK_GAP).child(dim(first_row(m)));
    // A menu goes under the row its button is in.
    let menu_under = |content: El, keys: &[&str]| match (&menu, open) {
        (Some(menu), Some(key)) if keys.contains(&key) => {
            content.child(unfolded(m, key, menu, accent))
        }
        _ => content,
    };
    content = menu_under(content, &[POWER_MENU]);

    let mut volume = Vec::new();
    if let Some(level) = &s.volume {
        let line = slider(level, "volume", "Volume", accent, Ask::Volume, |on| {
            Some(Ask::Mute(on))
        });
        volume.push(match &s.outputs {
            Some(_) => line.child(
                m.unfolds(
                    shell::quick_flat(SOUND_MENU, "Sound Output", "go-next-symbolic", 6.0)
                        .expanded(open == Some(SOUND_MENU)),
                    SOUND_MENU,
                ),
            ),
            None => line,
        });
    }
    for line in volume {
        content = menu_under(content.child(dim(line)), &[SOUND_MENU]);
    }
    if let Some(level) = &s.microphone {
        content = content.child(dim(slider(
            level,
            "microphone",
            "Microphone",
            accent,
            Ask::Microphone,
            |on| Some(Ask::MuteMicrophone(on)),
        )));
    }
    if let Some(level) = &s.brightness {
        content = content.child(dim(slider(
            level,
            "brightness",
            "Brightness",
            accent,
            Ask::Brightness,
            |_| None,
        )));
    }
    for pair in toggles(s).chunks(2) {
        let cells = pair.iter().map(|q| toggle(m, q, accent));
        let line = row().gap(shell::QUICK_GAP).children(cells);
        let keys: Vec<&str> = pair.iter().map(|q| q.key).collect();
        content = menu_under(content.child(dim(line)), &keys);
    }
    let content = content.grow(1.0).min_h(0.0).scroll(ScrollSpec::default());
    m.unfolding(match menu {
        Some(_) => shell::dimmed_menu(36.0, shell::QUICK_PADDING, content),
        None => shell::menu(36.0, shell::QUICK_PADDING, content),
    })
}

/// The battery and what doesn't fit a toggle.
fn first_row(m: &MenuState) -> El {
    let s = &*m.session;
    let mut first = row().w_full().h(shell::ROUND_BUTTON).gap(shell::QUICK_GAP);
    if let Some(b) = &s.battery {
        let level = format!("{}%", b.percent);
        first = first.child(shell::quick_pill(
            "battery",
            &format!("Battery {level}"),
            &b.icon,
            &level,
        ));
        first = first.child(el().grow(1.0));
    }
    let take = shell::round_button("screenshot", "Take Screenshot", "screenshooter-symbolic");
    first = first.child(m.does(take, Cmd::Screenshot(None)));
    if let Some(app) = settings_app(s) {
        let button = shell::round_button("settings", "Settings", "org.gnome.Settings-symbolic");
        first = first.child(m.opens(button, app));
    }
    if s.battery.is_none() {
        first = first.child(el().grow(1.0));
    }
    let lock = shell::round_button("lock", "Lock Screen", "system-lock-screen-symbolic")
        .on_press(|m: &mut MenuState| m.cmds.send(Cmd::Lock));
    first = first.child(lock);
    if !s.power.is_empty() {
        let power = shell::round_button(POWER_MENU, "Power Off Menu", "system-shutdown-symbolic")
            .expanded(m.unfolded.as_deref() == Some(POWER_MENU));
        first = first.child(m.unfolds(power, POWER_MENU));
    }
    first
}

fn toggle(m: &MenuState, q: &Quick, accent: Option<Color>) -> El {
    let look = shell::QuickToggle {
        key: q.key,
        title: q.title,
        subtitle: q.subtitle.as_deref(),
        icon: &q.icon,
        on: q.on,
    };
    let cmd = q.cmd.clone();
    let press = move |m: &mut MenuState| m.cmds.send(cmd.clone());
    if q.menu.is_none() {
        return shell::quick_toggle(&look, accent).on_press(press);
    }
    let open = m.unfolded.as_deref() == Some(q.key);
    let (toggle, arrow) = shell::quick_halves(&look, open, accent);
    let halves = (toggle.on_press(press), m.unfolds(arrow, q.key));
    shell::quick_joined(halves, q.on, accent)
}

/// A slider beside its icon, which mutes what can be muted.
fn slider(
    level: &Level,
    key: &'static str,
    label: &str,
    accent: Option<Color>,
    set: fn(f64) -> Ask,
    mute: fn(bool) -> Option<Ask>,
) -> El {
    let muted = level.muted;
    let icon = match mute(!muted) {
        Some(ask) => {
            let label = if muted { "Unmute" } else { "Mute" };
            shell::quick_flat(&format!("{key}-mute"), label, &level.icon, 9.0)
                .on_press(move |m: &mut MenuState| m.cmds.send(Cmd::Ask(ask.clone())))
        }
        None => el().child(adw::icon::symbolic(&level.icon, 16.0, Color::WHITE)),
    };
    let value = (level.percent, level.limit);
    let track = shell::quick_slider(key, label, value, accent, move |m: &mut MenuState, v| {
        m.cmds.send(Cmd::Ask(set(v)));
    });
    row()
        .h(shell::QUICK_SLIDER)
        .items_center()
        .gap(10.0)
        .child(icon)
        .child(el().grow(1.0).min_w(0.0).child(track))
}

/// The menu that is open in quick settings.
fn unfolded(m: &MenuState, key: &str, menu: &QuickMenu, accent: Option<Color>) -> El {
    let mut rows = col();
    if menu.rows.is_empty() {
        let words = shell::line(menu.empty, shell::bold());
        rows = rows.child(col().h(EMPTY).items_center().justify_center().child(words));
    }
    for (i, r) in menu.rows.iter().enumerate() {
        if r.apart {
            rows = rows.child(shell::quick_separator());
        }
        let label = r.described.as_deref().unwrap_or(&r.label);
        let mut line = shell::quick_row(&format!("{key}-{i}"), label);
        if !r.icon.is_empty() {
            line = line.child(shell::network_icon(&r.icon, r.locked));
        }
        line = line.child(shell::quick_label(&r.label));
        if let Some(hint) = r.hint {
            line = line.child(shell::quick_hint(hint)).description(hint);
        }
        if r.checked {
            line = line.child(shell::quick_check()).a11y_selected(true);
        }
        if let Some(cmd) = r.cmd.clone() {
            line = m.does(line, cmd);
        }
        rows = rows.child(line);
    }
    if let Some((name, panel)) = menu.settings {
        let line = shell::quick_row(&format!("{key}-settings"), name);
        let line = line.child(shell::quick_label(name));
        rows = rows.child(shell::quick_separator());
        rows = rows.child(m.does(line, Cmd::Ask(Ask::Settings(panel))));
    }
    let on = m.session.quick.iter().any(|q| q.key == key && q.on);
    // GNOME marks only the power mode's.
    let on = on && key == "power-mode";
    shell::quick_menu(&menu.title, &menu.icon, on, accent, rows)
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
    m.unfolding(shell::menu(30.0, 6.0, content))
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
