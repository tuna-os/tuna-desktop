//! Drives each surface without a window: what it shows, says to assistive technology and sends.

use std::sync::Arc;
use std::time::Instant;

use adw::shell::{self, Look};
use tuna_shell_control::features::overview_preview_glide::PreviewGlide;

use rune::edit::{Key, KeyEvent};
use rune::{Cx, El, Env, Runtime};
use tuna_shell_control::KeyboardAid;

use crate::access::Control;
use crate::app_icons;
use crate::dates::Dates;
use crate::dialogs::{self, Run, Warning};
use crate::keyboard_aids;
use crate::keynav::Keys;
use crate::launcher::{Do, Item, View};
use crate::lock::{self, LockScreen};
use crate::notices::{Icon, Notice, Styled};
use crate::overview::{self, Dash, Previews, Search};
use crate::panel::{self, MenuState, Panel};
use crate::popups::{self, Popup};
use crate::prompt::{self, PromptUi};
use crate::removal;
use crate::services::Ask;
use crate::session::{
    Answer, App, Asker, BusyApp, Cmd, Cmds, Dialog, Ending, Level, LockView, Needs, PowerAction,
    Prompt, PromptField, Quick, QuickMenu, QuickRow, Redraw, RunCommand, Same, Session, Stuck,
    Toggles, Window, WindowMenu, WindowRow,
};

use crate::switcher::{self, Follow, Switcher};

/// The dialogs with large text.
pub(crate) mod large_text;
mod launcher;
/// Notifications, media players and the calendar.
mod messages;
/// What other programs show, and the list of shortcuts.
mod programs;
/// The bars of what scrolls.
mod scrolling;
mod show_apps;
/// The screenshot tool and the smaller dialogs.
mod tools;
/// The overview's transitions beside GNOME 51's.
mod transitions;

type Sent = async_channel::Receiver<Cmd>;

pub fn app(id: &str, name: &str) -> App {
    App {
        id: id.into(),
        name: name.into(),
        keywords: Vec::new(),
        icon: None,
    }
}

fn notice() -> Notice {
    Notice {
        id: 7,
        app: "Mail".into(),
        source: "mail".into(),
        title: "New message".into(),
        body: Styled::read("Hello"),
        actions: vec![("reply".into(), "Reply".into())],
        has_default: true,
        ..Default::default()
    }
}

pub fn session() -> Session {
    let window = |id, title: &str| Window {
        id,
        title: title.into(),
        app: Some("editor".into()),
        focused: id == 1,
    };
    Session {
        connected: true,
        clock: "Wed 13:37".into(),
        screen: (1280.0, 800.0),
        // GNOME's size, which the captures have at this screen.
        dash_icon: Some(64.0),
        overview: true,
        workspaces: vec![1, 2],
        active_workspace: 1,
        apps: Same::new(vec![
            app("calc", "Calculator"),
            app("editor", "Text Editor"),
        ]),
        favorites: vec!["calc".into()],
        windows: vec![window(1, "One"), window(2, "Two")],
        toggles: Toggles {
            dark: Some(false),
            night_light: None,
            do_not_disturb: Some(false),
        },
        accent: "#3584e4",
        launcher: View {
            pages: Same::new(vec![vec![Item::App("editor".into())]]),
            columns: 8,
            rows: 3,
            pins: true,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// An [`Answer`], taken apart to compare it.
#[derive(Debug, PartialEq)]
pub(crate) enum Typed {
    Unlock(String),
    Prompt(u64, Vec<String>, bool),
}

impl From<Answer> for Typed {
    fn from(answer: Answer) -> Self {
        match answer {
            Answer::Unlock(_, typed) => Self::Unlock(typed.into_string()),
            Answer::Prompt {
                id, values, check, ..
            } => {
                let values = values.into_iter().map(|v| v.into_string()).collect();
                Self::Prompt(id, values, check)
            }
        }
    }
}

/// What typing in the search entry sends.
fn finds(text: &str) -> [Cmd; 2] {
    let find = Cmd::Launcher(Do::Find(text.into()));
    [Cmd::Searching(!text.is_empty()), find]
}

pub struct Surface<T: 'static> {
    pub runtime: Runtime<T>,
    sent: Sent,
    pub(crate) answers: async_channel::Receiver<Answer>,
}

impl<T: 'static> Surface<T> {
    pub fn new(
        make: impl FnOnce(Arc<Session>, Cmds) -> T,
        view: fn(&T, &mut Cx<T>) -> El,
        size: (f32, f32),
        session: Session,
    ) -> Self {
        let (send, sent) = async_channel::unbounded();
        let (answer, answers) = async_channel::unbounded();
        let state = make(Arc::new(session), Cmds(send, answer));
        let mut surface = Self {
            runtime: Runtime::new(state, view, size, Env::new(true, 1.0)),
            sent,
            answers,
        };
        surface.settle();
        surface
    }

    pub fn settle(&mut self) {
        self.runtime.frame(0.0);
        for _ in 0..60 {
            if !self.runtime.frame(1.0 / 60.0) {
                break;
            }
        }
    }

    /// Where something is drawn now, also when it can't be pressed.
    pub fn drawn(&self, key: &str) -> Option<[f32; 4]> {
        let mut all = self.runtime.elements().into_iter();
        let found = all.find(|e| {
            e.key
                .as_deref()
                .is_some_and(|k| k.rsplit('/').next() == Some(key))
        });
        found.map(|e| e.rect)
    }

    pub fn click(&mut self, key: &str) -> Vec<Cmd> {
        assert!(self.runtime.find(key).is_some(), "there is no {key:?}");
        self.runtime.click(key);
        self.settle();
        self.commands()
    }

    pub(crate) fn press(&mut self, key: Key) -> Vec<Cmd> {
        self.runtime.key(KeyEvent {
            key,
            mods: Default::default(),
        });
        self.settle();
        self.commands()
    }

    pub fn commands(&self) -> Vec<Cmd> {
        let all = self.all_commands().into_iter();
        // The top bar says it by itself, whatever is pressed.
        all.filter(|c| !matches!(c, Cmd::ActivitiesAt(..)))
            .collect()
    }

    pub fn all_commands(&self) -> Vec<Cmd> {
        std::iter::from_fn(|| self.sent.try_recv().ok()).collect()
    }

    pub(crate) fn answers(&self) -> Vec<Typed> {
        let answers = std::iter::from_fn(|| self.answers.try_recv().ok());
        answers.map(Typed::from).collect()
    }

    /// What a click answers, without a command.
    pub(crate) fn click_to_answer(&mut self, key: &str) -> Vec<Typed> {
        assert_eq!(self.click(key), []);
        self.answers()
    }

    /// What a key answers, without a command.
    fn press_to_answer(&mut self, key: Key) -> Vec<Typed> {
        assert_eq!(self.press(key), []);
        self.answers()
    }

    /// Everything a screen reader could be told.
    pub fn read(&self) -> String {
        self.runtime.accessibility_json().to_string()
    }
}

pub fn menu(view: fn(&MenuState, &mut Cx<MenuState>) -> El, s: Session) -> Surface<MenuState> {
    sized_menu(view, s, (766.0, 489.0))
}

pub fn sized_menu(
    view: fn(&MenuState, &mut Cx<MenuState>) -> El,
    s: Session,
    size: (f32, f32),
) -> Surface<MenuState> {
    let make = |session, cmds| MenuState {
        session,
        cmds,
        month: 0,
        day: None,
        open_groups: Default::default(),
        open_notices: Default::default(),
        heights: Default::default(),
        unfolded: None,
        edit: Default::default(),
        tray: None,
        ext: Default::default(),
        clip: Default::default(),
        shown: true,
        keyboard: false,
        sender: None,
    };
    Surface::new(make, view, size, s)
}

/// The parts of quick settings that need services.
fn with_services() -> Session {
    let row = |label: &str, checked| QuickRow {
        label: label.into(),
        checked,
        cmd: Some(Cmd::Ask(Ask::WifiMenu(true))),
        ..Default::default()
    };
    Session {
        quick: vec![Quick {
            key: "wifi",
            title: "Wi-Fi",
            subtitle: Some("Home".into()),
            icon: "network-wireless-signal-good-symbolic".into(),
            on: true,
            cmd: Cmd::Ask(Ask::Wifi(false)),
            menu: Some(QuickMenu {
                title: "Wi-Fi".into(),
                rows: vec![row("Home", true), row("Cafe", false)],
                ..Default::default()
            }),
        }],
        volume: Some(Level {
            icon: "audio-volume-medium-symbolic".into(),
            percent: 40.0,
            limit: 100.0,
            muted: false,
        }),
        power: vec![PowerAction::Suspend, PowerAction::LogOut],
        ..session()
    }
}

fn popup(view: fn(&Popup, &mut Cx<Popup>) -> El, s: Session) -> Surface<Popup> {
    Surface::new(
        |session, cmds| Popup {
            session,
            cmds,
            shown: true,
            alt: false,
        },
        view,
        (600.0, 260.0),
        s,
    )
}

fn search() -> Surface<Search> {
    search_in(session())
}

fn search_in(session: Session) -> Surface<Search> {
    let make = |session, cmds| {
        let mut search = Search::new(cmds, Keys::default());
        _ = search.set(session);
        search
    };
    let mut search = Surface::new(make, overview::search, (980.0, 240.0), session);
    search.runtime.update(Search::focus);
    search.settle();
    search
}

#[test]
fn the_panel_opens_the_overview() {
    let make = |session, cmds| {
        let mut panel = Panel::new(cmds);
        panel.session = session;
        panel
    };
    let mut panel = Surface::new(make, panel::view, (1280.0, 32.0), session());
    assert_eq!(
        panel.runtime.find("clock").map(|(x, _)| x.round()),
        Some(640.0)
    );
    // Whatever its place, the compositor hears of it.
    let sent = panel.all_commands();
    let [Cmd::ActivitiesAt(0, wide)] = sent[..] else {
        panic!("{sent:?}")
    };
    let at = |x| panel.runtime.find(x).expect("it is there");
    assert!(wide as f32 / 2.0 >= at("activities").0 - 2.0 && (wide as f32) < at("clock").0);
    panel.runtime.update(|_, tx| tx.focus("activities", true));
    let toggle = [Cmd::ToggleOverview];
    assert_eq!(panel.press(Key::Enter), toggle);
    assert_eq!(panel.press(Key::Text(" ".into())), toggle);
    // A press of the pointer is the compositor's, all over the button.
    assert_eq!(panel.click("activities-pointer"), []);
    let pressed = panel.runtime.try_click("activities");
    assert!(pressed.is_err() || panel.commands().is_empty());
    let read = panel.read();
    for name in ["Activities", "Date and Time", "Wed 13:37", "System"] {
        assert!(read.contains(name), "{name} is missing from {read}");
    }
}

#[test]
fn quick_settings_send_the_opposite() {
    let mut s = session();
    s.toggles.do_not_disturb = Some(true);
    let mut menu = menu(panel::system_menu, s);
    assert_eq!(menu.click("dark"), [Cmd::Dark(true)]);
    assert_eq!(menu.click("dnd"), [Cmd::DoNotDisturb(false)]);
    assert_eq!(menu.click("screenshot"), [Cmd::OpenScreenshot]);
    assert!(
        menu.runtime.find("night-light").is_none(),
        "it isn't supported here"
    );
}

#[test]
fn notifications_can_be_opened_closed_and_cleared() {
    let mut menu = menu(
        panel::date_menu,
        Session {
            notices: vec![notice()],
            ..session()
        },
    );
    assert!(menu.read().contains("New message"));
    assert_eq!(menu.click("notice-7"), [Cmd::Invoke(7, "default".into())]);
    assert_eq!(menu.click("close-7"), [Cmd::Dismiss(7)]);
    assert_eq!(menu.click("clear"), [Cmd::ClearNotices]);
}

#[test]
fn a_notification_without_a_default_action_is_used_all_the_same() {
    let mut menu = menu(
        panel::date_menu,
        Session {
            notices: vec![Notice {
                has_default: false,
                ..notice()
            }],
            ..session()
        },
    );
    assert_eq!(menu.click("notice-7"), [Cmd::Activate(7)]);
}

#[test]
fn nothing_to_clear_without_notifications() {
    let mut menu = menu(panel::date_menu, session());
    assert_eq!(menu.click("clear"), []);
}

/// As tall as the GTK shell's, which has no gap where the clocks' card would be.
#[test]
fn the_date_menu_is_shorter_without_clocks() {
    let without = session();
    let mut with = session();
    with.displays.clocks = Some(Vec::new());
    let day = Some(jiff::civil::date(2026, 12, 24));
    assert_eq!(panel::date_size(&without, day), (766.0, 424.0));
    assert!(panel::date_size(&with, day).1 > 424.0);
}

#[test]
fn the_calendar_turns_pages_and_comes_back() {
    let mut menu = menu(panel::date_menu, session());
    menu.click("next-month");
    menu.click("next-month");
    menu.click("previous-month");
    assert_eq!(menu.runtime.state.month, 1);
    menu.click("today");
    assert_eq!(menu.runtime.state.month, 0);
}

#[test]
fn weeks_get_numbers_when_the_user_wants_them() {
    let plain = menu(panel::date_menu, session());
    assert!(plain.runtime.find("week-0").is_none());
    let today = jiff::ZonedDateTime::now().date();
    let plain = panel::date_size(&session(), Some(today));
    let mut dates = Dates::default();
    dates.numbered = true;
    let numbered = Session {
        dates: Same::new(dates),
        ..session()
    };
    let wider = panel::date_size(&numbered, Some(today));
    assert_eq!(wider.0 - plain.0, adw::shell::week_number_width());
    let mut menu = menu(panel::date_menu, numbered);
    assert!(menu.runtime.find("week-0").is_some());
    assert!(menu.runtime.find("week-5").is_some());
    assert!(menu.runtime.find("week-6").is_none());
    let read = menu.read();
    let thursday = today.nth_weekday_of_month(1, jiff::civil::Weekday::Thursday);
    let week = thursday.unwrap().iso_week_date().week();
    assert!(read.contains(&format!(", Week {week:02}")), "{read}");
    // The days are still theirs.
    menu.click("next-month");
    assert_eq!(menu.runtime.state.month, 1);
}

#[test]
fn typing_searches_and_enter_opens() {
    let mut search = search();
    assert_eq!(search.press(Key::Text("c".into())), finds("c"));
    assert!(search.runtime.find("app-calc").is_some());
    assert_eq!(search.press(Key::Enter), [Cmd::OpenApp("calc".into())]);
}

fn selected(value: &serde_json::Value, found: &mut Vec<String>) {
    let states = value["states"].as_array().into_iter().flatten();
    if states.into_iter().any(|state| state == "selected") {
        found.extend(value["key"].as_str().map(str::to_owned));
    }
    let children = value["children"].as_array().into_iter().flatten();
    children.for_each(|child| selected(child, found));
}

#[test]
fn a_screen_reader_is_told_which_result_enter_opens() {
    let mut search = search();
    search.press(Key::Text("c".into()));
    let chosen = |search: &Surface<Search>| {
        let mut found = Vec::new();
        let tree = serde_json::from_str(&search.read()).unwrap();
        selected(&tree, &mut found);
        found
    };
    assert_eq!(chosen(&search), ["app-calc"]);
    search.press(Key::Down);
    assert_eq!(chosen(&search), ["system-Screenshot"]);
}

fn type_in(search: &mut Surface<Search>, text: &str) {
    for key in text.chars() {
        search.press(Key::Text(key.to_string()));
    }
}

#[test]
fn searching_for_screenshot_offers_the_tool_after_the_overview() {
    let mut search = search();
    type_in(&mut search, "screenshot");
    search.commands();
    assert_eq!(
        search.click("system-Screenshot"),
        [Cmd::ScreenshotFromOverview]
    );
    assert_eq!(search.press(Key::Enter), [Cmd::ScreenshotFromOverview]);
}

#[test]
fn system_actions_are_found_only_where_the_menus_offer_them() {
    let mut idle = search();
    type_in(&mut idle, "power off");
    assert!(idle.runtime.find("system-PowerOff").is_none());
    let mut offered = session();
    offered.power = vec![PowerAction::PowerOff, PowerAction::Suspend];
    offered.orientation_lock = Some(true);
    let mut search = search_in(offered);
    type_in(&mut search, "power off");
    search.commands();
    let power = [Cmd::CloseOverview, Cmd::Power(PowerAction::PowerOff)];
    assert_eq!(search.click("system-PowerOff"), power);
    let mut search = search_in({
        let mut s = session();
        s.orientation_lock = Some(true);
        s
    });
    type_in(&mut search, "rotation");
    let unlock = [
        Cmd::CloseOverview,
        Cmd::Follow(crate::sensors::Follow::Rotation(true)),
    ];
    assert_eq!(search.click("system-LockOrientation"), unlock);
}

#[test]
fn searching_for_a_tour_offers_it() {
    use crate::layout_guide::Answer;
    use crate::layout_mode::Layout;
    let mut search = search();
    type_in(&mut search, "scrolling tour");
    assert!(search.runtime.find("tour-Scrolling Tour").is_some());
    assert!(search.runtime.find("tour-Mosaic Tour").is_none());
    search.commands();
    let started = [
        Cmd::CloseOverview,
        Cmd::LayoutTour(Answer::Take(Layout::Scrolling)),
    ];
    assert_eq!(search.press(Key::Enter), started);
    assert_eq!(search.click("tour-Scrolling Tour"), started);
}

/// What an input method composes is searched for when it is committed, not before.
#[test]
fn composed_text_searches() {
    let mut search = search();
    let preedit = |text: &str| rune::Ime::Preedit(text.into(), None, Vec::new());
    search.runtime.ime(preedit("ni"));
    search.settle();
    assert_eq!(search.commands(), []);
    search.runtime.ime(preedit(""));
    search.runtime.ime(rune::Ime::Commit("你".into()));
    search.settle();
    assert_eq!(search.commands(), finds("你"));
    assert!(search.read().contains("你"), "{}", search.read());
}

#[test]
fn clearing_the_search_keeps_the_caret() {
    let mut search = search();
    search.press(Key::Text("c".into()));
    assert_eq!(search.click("clear-search"), finds(""));
    assert_eq!(search.press(Key::Text("t".into())), finds("t"));
}

/// What was found fades in and out, but doesn't fade again with each key.
#[test]
fn what_is_found_fades() {
    let mut search = search();
    let found = |search: &Surface<Search>| {
        let mut all = search.runtime.elements().into_iter();
        let part = all.find(|e| e.key.as_deref() == Some("found"));
        part.map(|e| e.opacity)
    };
    let half = |search: &mut Surface<Search>, key| {
        search.runtime.key(KeyEvent {
            key,
            mods: Default::default(),
        });
        search.runtime.frame(0.0);
        search.runtime.frame(0.08);
    };
    half(&mut search, Key::Text("c".into()));
    let coming = found(&search).expect("it is on its way");
    assert!((0.1..0.9).contains(&coming), "{coming}");
    search.settle();
    assert_eq!(found(&search), Some(1.0));
    half(&mut search, Key::Text("a".into()));
    assert_eq!(found(&search), Some(1.0));
    half(&mut search, Key::Escape);
    let going = found(&search).expect("it is on its way out");
    assert!((0.1..0.9).contains(&going), "{going}");
    search.settle();
    assert_eq!(found(&search), None);
}

#[test]
fn escape_leaves_one_level_at_a_time() {
    let mut search = search();
    search.press(Key::Text("c".into()));
    assert_eq!(search.press(Key::Escape), finds(""));
    assert_eq!(search.press(Key::Escape), [Cmd::CloseOverview]);
}

#[test]
fn the_dash_opens_apps_and_the_grid() {
    let mut dash = launcher::dash(session());
    assert_eq!(dash.click("dash-calc"), [Cmd::OpenApp("calc".into())]);
    assert_eq!(dash.click("dash-editor"), [Cmd::OpenApp("editor".into())]);
    assert_eq!(dash.click("show-apps"), [Cmd::AppGrid(true)]);
    // Two apps, the line between them and Show Apps.
    assert_eq!(overview::dash_size(&session()), (269.0, 100.0));
}

#[test]
fn the_grid_opens_apps() {
    let mut grid = launcher::grid(session());
    assert!(
        grid.runtime.find("app-calc").is_none(),
        "it is in the dash already"
    );
    assert_eq!(grid.click("app-editor"), [Cmd::OpenApp("editor".into())]);
}

/// Alt+Tab with this on, after the windows of the chosen app have come.
fn switching(all: bool) -> Session {
    let mut s = session();
    s.switcher = Some(Switcher {
        items: if all {
            vec![(1, 1), (2, 1)]
        } else {
            vec![(1, 2)]
        },
        chosen: Some(1),
        all,
        windows: if all { Vec::new() } else { vec![1, 2] },
        window: (!all).then_some(1),
        ..Default::default()
    });
    Follow::default().follow(&mut s, Instant::now());
    s
}

#[test]
fn the_switcher_lists_apps_and_their_windows() {
    let list = popup(switcher::view, switching(false));
    let read = list.read();
    assert!(
        read.contains("\"Text Editor\"") && read.contains("list-item"),
        "{read}"
    );
    let windows = popup(switcher::windows, switching(false));
    assert!(windows.runtime.find("window-2").is_some());
    let read = windows.read();
    assert!(
        read.contains("\"One\"") && read.contains("\"Two\""),
        "{read}"
    );
    // Icons are only over pictures.
    let icons = popup(switcher::icons, switching(false));
    assert!(icons.runtime.find("icons").is_none());
}

#[test]
fn the_switcher_lists_windows() {
    let list = popup(switcher::view, switching(true));
    assert!(list.runtime.find("switch-1").is_some());
    let read = list.read();
    assert!(
        read.contains("\"One\"") && read.contains("\"Two\""),
        "{read}"
    );
    let icons = popup(switcher::icons, switching(true));
    assert!(icons.runtime.find("icons").is_some());
}

#[test]
fn the_workspace_popup_says_where_it_is() {
    let shown = Session {
        workspace_popup: Some((1, 3)),
        ..session()
    };
    let read = popup(popups::workspace_view, shown).read();
    assert!(read.contains("Workspace 2 of 3"), "{read}");
}
#[test]
fn a_hovered_preview_can_be_closed() {
    let preview = |window, x| tuna_shell_control::PreviewInfo {
        window,
        x,
        y: 100,
        width: 300,
        height: 200,
    };
    let previews = vec![preview(1, 100), preview(2, 500)];
    let s = Session {
        previews,
        hovered: Some(2),
        ..session()
    };
    let make = |session, cmds| Previews {
        session,
        cmds,
        keys: Keys::default(),
        focused: None,
    };
    let mut chrome = Surface::new(make, overview::previews, (1280.0, 800.0), s);
    // The middle of the button is the corner of the window.
    assert_eq!(chrome.runtime.find("close-2"), Some((800.0, 100.0)));
    // That of the other one can't be pressed.
    let overlay = |chrome: &Surface<Previews>, key: &str| {
        let part = chrome.runtime.elements().into_iter();
        let mut part = part.filter(|e| e.key.as_deref() == Some(key));
        part.next().expect("it is there").opacity
    };
    assert_eq!(overlay(&chrome, "close-1"), 0.0);
    assert!(chrome.runtime.try_click("close-1").is_err() || chrome.commands().is_empty());
    assert!(chrome.read().contains("Two"));
    assert_eq!(chrome.click("close-2"), [Cmd::CloseWindow(2)]);
    // The pointer goes to the other one: they fade both ways, and go with their windows.
    let mut next = (*chrome.runtime.state.session).clone();
    next.hovered = Some(1);
    next.previews = vec![
        tuna_shell_control::PreviewInfo {
            height: 206,
            width: 310,
            x: 95,
            y: 97,
            window: 1,
        },
        tuna_shell_control::PreviewInfo {
            height: 194,
            width: 290,
            x: 505,
            y: 103,
            window: 2,
        },
    ];
    chrome.runtime.update(move |p, tx| {
        p.session = Arc::new(next);
        tx.animated();
    });
    chrome.runtime.frame(0.0);
    chrome.runtime.frame(0.1);
    for key in ["close-1", "close-2", "caption-1", "caption-2"] {
        let seen = overlay(&chrome, key);
        assert!((0.1..0.9).contains(&seen), "{key}: {seen}");
    }
    chrome.runtime.frame(0.11);
    assert!(!chrome.runtime.frame(0.03), "something is still drawn");
    assert_eq!(overlay(&chrome, "close-2"), 0.0);
    assert_eq!(chrome.runtime.find("close-1"), Some((405.0, 97.0)));
    assert_eq!(overlay(&chrome, "close-1"), 1.0);
}

/// GNOME's icon is a child of the preview, so it is drawn on one that is held or gliding home:
/// centred, 70% of it above the bottom edge, at the preview's scale and opacity.
#[test]
fn the_icon_goes_with_a_preview_that_is_off_its_slot() {
    let slot = tuna_shell_control::PreviewInfo {
        window: 1,
        x: 195,
        y: 256,
        width: 429,
        height: 300,
    };
    let other = tuna_shell_control::PreviewInfo {
        window: 2,
        x: 700,
        ..slot
    };
    // Held, in GNOME 51.2's `overview-drag` capture: half a slot's size.
    let glide = PreviewGlide {
        window: 1,
        x: 100.0,
        y: 400.0,
        width: 214.25,
        height: 150.0,
        scale: 0.5,
    };
    let held = Session {
        previews: vec![other],
        glide: Some(glide),
        faded: vec![(1, 100)],
        ..session()
    };
    let make = |session, cmds| Previews {
        session,
        cmds,
        keys: Keys::default(),
        focused: None,
    };
    let mut chrome = Surface::new(make, overview::previews, (1280.0, 800.0), held.clone());
    let set = |chrome: &mut Surface<Previews>, next: Session| {
        chrome.runtime.update(move |p, tx| {
            p.session = Arc::new(next);
            tx.animated();
        });
        chrome.runtime.frame(0.0);
    };
    let icon = |chrome: &Surface<Previews>| {
        let mut all = chrome.runtime.elements().into_iter();
        let icon = all.find(|e| {
            let key = e.key.as_deref();
            key.is_some_and(|k| k.rsplit('/').next() == Some("icon-1"))
        });
        icon.map(|e| (e.rect, e.opacity))
    };
    let at = |chrome: &Surface<Previews>, expected: [f32; 4], alpha: f32| {
        let (rect, opacity) = icon(chrome).expect("the icon is drawn");
        for (ours, theirs) in rect.into_iter().zip(expected) {
            assert!((ours - theirs).abs() <= 0.5, "{rect:?}, not {expected:?}");
        }
        assert!((opacity - alpha).abs() < 0.003, "{opacity}, not {alpha}");
    };
    at(&chrome, [191.125, 527.6, 32.0, 32.0], 100.0 / 255.0);
    // It alone is there: no title, close button or target to press.
    for key in ["preview-1", "caption-1", "close-1"] {
        assert!(chrome.drawn(key).is_none(), "{key}");
    }
    // It is where the pointer took it at once.
    let moved = PreviewGlide { x: 300.0, ..glide };
    set(
        &mut chrome,
        Session {
            glide: Some(moved),
            ..held.clone()
        },
    );
    at(&chrome, [391.125, 527.6, 32.0, 32.0], 100.0 / 255.0);
    // Dropped on nothing: it glides home under the slot's chrome.
    let home = Session {
        previews: vec![slot, other],
        faded: vec![(1, 216)],
        ..held.clone()
    };
    set(&mut chrome, home.clone());
    at(&chrome, [191.125, 527.6, 32.0, 32.0], 216.0 / 255.0);
    assert!(chrome.drawn("preview-1").is_some());
    // There, or without the compositor's word for it, it rests on the slot.
    let rest = Session {
        glide: None,
        faded: Vec::new(),
        ..home
    };
    set(&mut chrome, rest);
    at(&chrome, [377.5, 511.2, 64.0, 64.0], 1.0);
}

/// With one window the held preview is the only one, and the list is empty.
#[test]
fn a_held_preview_keeps_the_surface_over_the_previews() {
    let glide = PreviewGlide {
        window: 1,
        x: 0.0,
        y: 0.0,
        width: 10.0,
        height: 10.0,
        scale: 1.0,
    };
    let mut s = Session {
        previews: Vec::new(),
        ..session()
    };
    assert!(!overview::drawn_over_previews(&s));
    s.glide = Some(glide);
    assert!(overview::drawn_over_previews(&s));
    s.searching = true;
    assert!(!overview::drawn_over_previews(&s));
    s.searching = false;
    s.overview = false;
    assert!(!overview::drawn_over_previews(&s));
}

#[test]
fn toggles_with_a_menu_switch_and_list() {
    let mut menu = menu(panel::system_menu, with_services());
    assert_eq!(menu.click("wifi"), [Cmd::Ask(Ask::Wifi(false))]);
    assert!(!menu.read().contains("Cafe"), "the menu is closed");
    menu.runtime.state.unfolded = Some("wifi".into());
    menu.runtime.update(|_, _| ());
    menu.settle();
    assert!(menu.read().contains("Cafe"));
}

#[test]
fn the_volume_can_be_changed_and_muted() {
    let mut menu = menu(panel::system_menu, with_services());
    assert_eq!(menu.click("volume-mute"), [Cmd::Ask(Ask::Mute(true))]);
    let read = menu.read();
    assert!(read.contains("Volume") && read.contains("slider"), "{read}");
}

#[test]
fn the_power_menu_offers_what_the_session_can_do() {
    let mut menu = menu(panel::system_menu, with_services());
    menu.runtime.state.unfolded = Some(panel::POWER_MENU.into());
    menu.runtime.update(|_, _| ());
    menu.settle();
    let read = menu.read();
    assert!(
        read.contains("Suspend") && read.contains("Log Out…"),
        "{read}"
    );
    assert!(!read.contains("Restart"), "it isn't offered");
}

#[test]
fn another_user_is_last_in_the_power_menu() {
    let with = |power: &[PowerAction], switch_user| {
        let session = Session {
            power: power.to_vec(),
            switch_user,
            ..with_services()
        };
        let mut menu = menu(panel::system_menu, session);
        menu.runtime.state.unfolded = Some(panel::POWER_MENU.into());
        menu.runtime.update(|_, _| ());
        menu.settle();
        menu
    };
    use PowerAction::*;
    assert!(
        !with(&[Suspend, LogOut], false)
            .read()
            .contains("Switch User…")
    );
    let read = with(&[Suspend, LogOut], true).read();
    let at = |text| {
        read.find(text)
            .unwrap_or_else(|| panic!("no {text} in {read}"))
    };
    assert!(at("Log Out…") < at("Switch User…"));
    // Nothing else may be left of the menu.
    assert!(with(&[], true).read().contains("Power Off Menu"));
    assert!(!with(&[], false).read().contains("Power Off Menu"));
}

#[test]
fn power_rows_are_keyed_by_what_they_do() {
    // UI tests find rows by these, so a computer that can't suspend mustn't rename the others.
    let session = Session {
        power: vec![PowerAction::LogOut],
        switch_user: true,
        ..with_services()
    };
    let mut menu = menu(panel::system_menu, session);
    menu.runtime.state.unfolded = Some(panel::POWER_MENU.into());
    menu.runtime.update(|_, _| ());
    menu.settle();
    let log_out = Cmd::Power(PowerAction::LogOut);
    assert_eq!(menu.click("power-log-out"), [log_out]);
    assert_eq!(menu.click("power-switch-user"), [Cmd::SwitchUser]);
}

#[test]
fn the_lock_button_goes_when_it_isnt_allowed() {
    let read = |never_locks| {
        let session = Session {
            never_locks,
            ..with_services()
        };
        menu(panel::system_menu, session).read()
    };
    assert!(read(false).contains("Lock Screen"));
    assert!(!read(true).contains("Lock Screen"));
}

fn log_out() -> Dialog {
    Dialog {
        title: "Log Out".into(),
        body: "You will be logged out automatically in 60 seconds".into(),
        busy: vec![BusyApp {
            app: "editor".into(),
            reason: "Unsaved changes".into(),
        }],
        buttons: vec![
            ("Cancel", Cmd::EndSession(None)),
            ("Log Out", Cmd::EndSession(Some(PowerAction::LogOut))),
        ],
        default: 0,
        cancel: Cmd::EndSession(None),
    }
}

pub fn over_the_screen(view: fn(&Popup, &mut Cx<Popup>) -> El, s: Session) -> Surface<Popup> {
    let make = |session, cmds| Popup {
        session,
        cmds,
        shown: true,
        alt: false,
    };
    Surface::new(make, view, (1280.0, 800.0), s)
}

#[test]
fn dialogs_say_what_they_ask_and_answer_once() {
    let shown = || Session {
        dialog: Some(log_out()),
        ..session()
    };
    let mut dialog = over_the_screen(dialogs::dialog, shown());
    let read = dialog.read();
    for part in ["Log Out", "in 60 seconds", "Text Editor", "Unsaved changes"] {
        assert!(read.contains(part), "{part} is missing from {read}");
    }
    let yes = Cmd::EndSession(Some(PowerAction::LogOut));
    assert_eq!(dialog.click("answer-1"), [yes]);

    let mut dialog = over_the_screen(dialogs::dialog, shown());
    assert_eq!(dialog.press(Key::Escape), [Cmd::EndSession(None)]);
}

fn control(id: &str, label: &str, options: &[(&str, &str)], value: &str) -> Control {
    Control {
        id: id.into(),
        label: label.into(),
        options: options
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect(),
        value: value.into(),
    }
}

/// A portal's question as the session has it.
fn portal_question(labels: [&str; 2], body: usize, choices: Vec<Control>) -> Session {
    let mut words = "Lorem ipsum dolor sit amet. ".repeat(body / 28 + 1);
    words.truncate(body);
    let buttons = vec![
        ("Deny Access", Cmd::EndSession(None)),
        ("Grant Access", Cmd::EndSession(None)),
    ];
    Session {
        dialog: Some(Dialog {
            title: "Allow the app with a rather long name to use this now?".into(),
            body: words,
            busy: Vec::new(),
            buttons,
            default: 0,
            cancel: Cmd::EndSession(None),
        }),
        asker: Some(Asker {
            app: None,
            id: "org.example.Application".into(),
            number: 7,
            labels: labels.map(|l| (!l.is_empty()).then(|| l.into())),
            choices,
            icon: None,
        }),
        ..session()
    }
}

#[test]
fn a_portals_question_shows_its_labels_and_choices() {
    let choices = vec![
        control("box", "Remember", &[], "false"),
        control("cam", "Camera", &[("f", "Front"), ("b", "Back")], "f"),
    ];
    let shown = portal_question(["Not Now", "Turn On"], 40, choices);
    let mut dialog = over_the_screen(dialogs::dialog, shown);
    let read = dialog.read();
    for part in ["Not Now", "Turn On", "Remember", "Camera", "Front", "Back"] {
        assert!(read.contains(part), "{part} is missing from {read}");
    }
    let pick = |i, value: &str| Cmd::PermitPick(7, i, value.into());
    assert_eq!(dialog.click("choice-0"), [pick(0, "true")]);
    assert_eq!(dialog.click("choice-1-1"), [pick(1, "b")]);
}

/// How light the card of a dialog is where it is opaque, and how many of its pixels are at the far
/// end from that, which is its words: from 0 to 255.
fn lightness(shown: Session) -> (u8, usize) {
    let mut dialog = over_the_screen(dialogs::dialog, shown);
    let card = dialog.runtime.capture_subtree_pixels("dialog").unwrap();
    let mut all = card.with_rgba(|_, _, bytes| {
        let opaque = bytes.as_chunks::<4>().0.iter().filter(|p| p[3] == 255);
        let grey = |p: &[u8; 4]| ((u16::from(p[0]) + u16::from(p[1]) + u16::from(p[2])) / 3) as u8;
        opaque.map(grey).collect::<Vec<u8>>()
    });
    let all = all.as_mut().unwrap();
    all.sort_unstable();
    let median = all[all.len() / 2];
    let against = all.iter().filter(|g| g.abs_diff(median) > 128).count();
    (median, against)
}

#[test]
fn a_portals_question_is_dark_in_dark_style_and_light_in_the_other() {
    let question = |dark| {
        let choices = vec![control("box", "Remember", &[], "false")];
        let mut shown = portal_question(["", ""], 40, choices);
        shown.toggles.dark = Some(dark);
        lightness(shown)
    };
    let (dark, words) = question(true);
    assert!(dark < 96 && words > 100, "{dark}, {words}");
    let (light, words) = question(false);
    assert!(light > 160 && words > 100, "{light}, {words}");
}

#[test]
fn the_shells_own_dialogs_stay_dark_in_either_style() {
    let mut shown = portal_question(["", ""], 40, Vec::new());
    shown.asker = None;
    shown.toggles.dark = Some(false);
    let (ground, _) = lightness(shown);
    assert!(ground < 96, "{ground}");
}

/// How much a point of a dialog's card, `at` from the screen's corner, stands out against the
/// card, from 1 to 21 (WCAG's contrast ratio).
fn contrast_on_the_card(dialog: &mut Surface<Popup>, at: [f32; 2]) -> f32 {
    let card = dialog.drawn("dialog").unwrap();
    let pixels = dialog.runtime.capture_subtree_pixels("dialog").unwrap();
    let light = |p: &[u8]| {
        let linear = |c: u8| {
            let c = f32::from(c) / 255.0;
            match c <= 0.04045 {
                true => c / 12.92,
                false => ((c + 0.055) / 1.055).powf(2.4),
            }
        };
        0.2126 * linear(p[0]) + 0.7152 * linear(p[1]) + 0.0722 * linear(p[2])
    };
    let both = pixels.with_rgba(|width, _, bytes| {
        let pixel =
            |x: f32, y: f32| light(&bytes[4 * (y as usize * width as usize + x as usize)..]);
        // The card's own colour is in its padding.
        [
            pixel(at[0] - card[0], at[1] - card[1]),
            pixel(8.0, card[3] / 2.0),
        ]
    });
    let [mut high, mut low] = both.unwrap();
    if low > high {
        std::mem::swap(&mut high, &mut low);
    }
    (high + 0.05) / (low + 0.05)
}

#[test]
fn a_lasting_bar_shows_on_a_portals_question_in_either_style() {
    for (dark, high_contrast) in [(true, false), (false, false), (false, true)] {
        shell::set_look(Look {
            scroll_bars: true,
            high_contrast,
            ..Look::default()
        });
        let mut shown = portal_question(["", ""], 2000, Vec::new());
        shown.toggles.dark = Some(dark);
        let mut dialog = over_the_screen(dialogs::dialog, shown);
        let thumb = dialog.drawn("thumb").expect("a bar");
        let middle = [thumb[0] + thumb[2] / 2.0, thumb[1] + thumb[3] / 2.0];
        let seen = contrast_on_the_card(&mut dialog, middle);
        shell::set_look(Look::default());
        assert!(
            seen > 1.3,
            "dark {dark}, high contrast {high_contrast}: {seen}"
        );
        // As thick as the shell's other bars.
        assert_eq!(thumb[2], 8.0, "{thumb:?}");
    }
}

#[test]
fn the_keyboards_ring_shows_on_the_light_card() {
    let options = [("f", "Front"), ("b", "Back")];
    for key in ["choice-0", "choice-1-1", "answer-0"] {
        let choices = vec![
            control("box", "Remember", &[], "false"),
            control("cam", "Camera", &options, "f"),
        ];
        let mut shown = portal_question(["", ""], 40, choices);
        shown.toggles.dark = Some(false);
        let mut dialog = over_the_screen(dialogs::dialog, shown);
        let focused = |d: &Surface<Popup>| {
            let mut all = d.runtime.elements().into_iter();
            all.any(|e| e.focused && e.key.is_some_and(|k| k.ends_with(key)))
        };
        for _ in 0..8 {
            if !focused(&dialog) {
                dialog.press(Key::Tab);
            }
        }
        assert!(focused(&dialog), "Tab gets to {key}");
        let it = dialog.drawn(key).unwrap();
        // The ring is just inside the left edge.
        let seen = contrast_on_the_card(&mut dialog, [it[0] + 1.0, it[1] + it[3] / 2.0]);
        assert!(seen >= 3.0, "{key}: {seen}");
    }
}

/// [`portal_question`] with an icon.
fn with_icon(mut shown: Session, icon: &str) -> Session {
    shown.asker.as_mut().unwrap().icon = Some(icon.into());
    shown
}

#[test]
fn a_portals_question_shows_the_icon_it_names_if_the_theme_has_it() {
    let question = || portal_question(["", ""], 40, Vec::new());
    let card = |s: Session| over_the_screen(dialogs::dialog, s);
    let without = card(question());
    assert!(without.drawn("question-icon").is_none());
    // One that is built in, so that no theme has to be installed.
    let with = card(with_icon(question(), "window-close-symbolic"));
    let icon = with.drawn("question-icon").unwrap();
    assert!(inside(icon, with.drawn("dialog").unwrap()), "{icon:?}");
    assert!(with.read().contains("window close"), "{}", with.read());
    // The app's icon stays where it was, and the new one is over the title.
    let body = question().dialog.unwrap().body;
    let text = with.runtime.elements().into_iter();
    let text = text.into_iter().find(|e| e.text.as_ref() == Some(&body));
    assert!(icon[1] + icon[3] <= text.unwrap().rect[1]);
    let unknown = card(with_icon(question(), "no-such-icon-symbolic"));
    assert!(unknown.drawn("question-icon").is_none());
    assert_eq!(unknown.drawn("dialog"), without.drawn("dialog"));
}

#[test]
fn an_icon_leaves_the_buttons_on_the_screen() {
    let option = "W".repeat(20);
    let mut shown = portal_question([&option, &option], 600, Vec::new());
    shown.screen = (1280.0, 720.0);
    let make = |session, cmds| Popup {
        session,
        cmds,
        shown: true,
        alt: false,
    };
    let shown = with_icon(shown, "window-close-symbolic");
    let dialog = Surface::new(make, dialogs::dialog, (1280.0, 720.0), shown);
    for key in ["answer-0", "answer-1"] {
        let button = dialog.drawn(key).unwrap();
        assert!(button[1] + button[3] <= 720.0, "{button:?}");
    }
}

/// What a portal says of its question is nothing to the dialogs that are up beside it.
fn keeps_its_own_buttons(read: &str, own: [&str; 2]) {
    for part in own {
        assert!(read.contains(part), "{part} is missing from {read}");
    }
    for part in ["Not Now", "Turn On", "Remember", "org.example.Application"] {
        assert!(!read.contains(part), "{part} is in {read}");
    }
}

fn beside_a_question() -> Session {
    let check = control("box", "Remember", &[], "false");
    portal_question(["Not Now", "Turn On"], 40, vec![check])
}

#[test]
fn the_dialog_over_a_stuck_window_keeps_its_own_buttons() {
    let buttons = vec![
        ("Force Quit", Cmd::ForceQuit(3, true)),
        ("Wait", Cmd::ForceQuit(3, false)),
    ];
    let shown = Session {
        stuck: vec![Stuck {
            window: 3,
            dialog: Dialog {
                title: "Editor Is Not Responding".into(),
                body: String::new(),
                busy: Vec::new(),
                buttons,
                default: 1,
                cancel: Cmd::ForceQuit(3, false),
            },
            at: [0.0, 0.0, 800.0, 600.0],
            monitor: None,
        }],
        ..beside_a_question()
    };
    let make = |session, cmds| Warning {
        session,
        cmds,
        shown: true,
        window: 3,
    };
    let dialog = Surface::new(make, dialogs::stuck, (800.0, 600.0), shown);
    keeps_its_own_buttons(&dialog.read(), ["Force Quit", "Wait"]);
    let [quit, wait] = ["answer-0", "answer-1"].map(|k| dialog.drawn(k).unwrap());
    assert_eq!(quit[1], wait[1], "side by side, as without a question");
}

#[test]
fn the_question_about_the_keyboard_keeps_its_own_buttons() {
    let shown = Session {
        aid: Some(keyboard_aids::dialog((KeyboardAid::StickyKeys, true))),
        ..beside_a_question()
    };
    let dialog = over_the_screen(keyboard_aids::view, shown);
    keeps_its_own_buttons(&dialog.read(), ["Leave On", "Turn Off"]);
}

/// Whether `inner` is between the sides of `outer`, with the card's padding.
fn inside(inner: [f32; 4], outer: [f32; 4]) -> bool {
    inner[0] >= outer[0] + 24.0 - 0.5 && inner[0] + inner[2] <= outer[0] + outer[2] - 23.5
}

#[test]
fn a_long_check_box_wraps_inside_the_card() {
    let labels = [
        "Remember this for all of the apps that ask for the camera ok".to_owned(),
        "W".repeat(60),
        "https://accounts.example.org/oauth2/authorize/camera/always".to_owned(),
    ];
    for label in labels {
        let check = control("box", &label, &[], "false");
        let group = control("cam", &label, &[("f", "Front")], "f");
        let shown = portal_question(["", ""], 40, vec![check, group]);
        let dialog = over_the_screen(dialogs::dialog, shown);
        let card = dialog.drawn("dialog").unwrap();
        let check = dialog.drawn("choice-0").unwrap();
        assert!(inside(check, card), "{check:?} in {card:?}");
        // The check box's words and those over the options.
        let words = heights(&dialog, &label);
        assert_eq!(words.len(), 2);
        assert!(words.iter().all(|h| *h > 30.0), "one line: {words:?}");
    }
}

/// How high each text that says this is.
fn heights(dialog: &Surface<Popup>, text: &str) -> Vec<f32> {
    let all = dialog.runtime.elements().into_iter();
    let said = all.filter(|e| e.text.as_deref() == Some(text));
    said.map(|e| e.rect[3]).collect()
}

#[test]
fn a_long_app_id_and_title_are_all_there() {
    let id = "org.example.averyveryverylongorganisation.ApplicationWithAVeryLongName.Development";
    let mut shown = portal_question(["", ""], 40, Vec::new());
    shown.asker.as_mut().unwrap().id = id.into();
    shown.dialog.as_mut().unwrap().title = id.into();
    let dialog = over_the_screen(dialogs::dialog, shown);
    let words = heights(&dialog, id);
    assert_eq!(words.len(), 2);
    // The id's small text has lines of 15.
    assert!(words.iter().all(|h| *h > 20.0), "one line: {words:?}");
}

#[test]
fn the_next_question_starts_at_its_top() {
    let option = "W".repeat(20);
    let ids = ["a", "b", "c", "d", "e"].map(|id| (id, option.as_str()));
    let question = |number| {
        let choices = vec![control("g", "G", &ids, "a")];
        let mut s = portal_question([&option, &option], 120, choices);
        s.screen = (1024.0, 600.0);
        s.asker.as_mut().unwrap().number = number;
        s
    };
    let mut dialog = over_the_screen(dialogs::dialog, question(1));
    let text = |d: &Surface<Popup>| {
        let body = question(1).dialog.unwrap().body;
        let mut all = d.runtime.elements().into_iter();
        all.find(|e| e.text.as_ref() == Some(&body)).unwrap().rect
    };
    let top = text(&dialog);
    for _ in 0..6 {
        dialog.press(Key::Tab);
    }
    assert!(text(&dialog)[1] < top[1], "the first is scrolled");
    let second = Arc::new(question(2));
    dialog.runtime.update(|p, _| p.session = second);
    dialog.settle();
    assert_eq!(text(&dialog), top);
}

#[test]
fn the_longest_title_leaves_the_buttons_on_the_screen() {
    let option = "W".repeat(20);
    for (size, scale) in [((1280.0, 720.0), 1.0), ((1920.0, 1080.0), 2.0)] {
        shell::set_look(Look {
            text_scale: scale,
            ..Look::default()
        });
        for labels in [["", ""], [option.as_str(), option.as_str()]] {
            let mut shown = portal_question(labels, 600, Vec::new());
            shown.screen = size;
            shown.dialog.as_mut().unwrap().title = "Allow this app? ".repeat(23)[..360].into();
            let make = |session, cmds| Popup {
                session,
                cmds,
                shown: true,
                alt: false,
            };
            let dialog = Surface::new(make, dialogs::dialog, size, shown);
            for key in ["answer-0", "answer-1"] {
                let button = dialog.drawn(key).unwrap();
                assert!(button[1] + button[3] <= size.1, "{scale} {button:?}");
            }
        }
    }
    shell::set_look(Look::default());
}

#[test]
fn an_option_without_a_detail_has_one_line() {
    let options = [("f", "Front"), ("b", "Back")];
    let choices = vec![control("cam", "Camera", &options, "f")];
    let dialog = over_the_screen(dialogs::dialog, portal_question(["", ""], 40, choices));
    let row = dialog.drawn("choice-0-0").unwrap();
    assert!(row[3] < 45.0, "{row:?}");
    let all = dialog.runtime.elements();
    let words = all.iter().find(|e| e.text.as_deref() == Some("Front"));
    let words = words.unwrap().rect;
    let off = (words[1] + words[3] / 2.0) - (row[1] + row[3] / 2.0);
    assert!(off.abs() < 1.0, "in the middle: {words:?} in {row:?}");
}

#[test]
fn buttons_with_wide_letters_go_one_under_the_other() {
    for labels in [["WWWWWWWW", "Yes"], ["カメラへのアクセス許可", "Yes"]] {
        let dialog = over_the_screen(dialogs::dialog, portal_question(labels, 40, Vec::new()));
        let [no, yes] = ["answer-0", "answer-1"].map(|k| dialog.drawn(k).unwrap());
        assert!(yes[1] >= no[1] + no[3], "{no:?} {yes:?}");
    }
    // The longest label there is has all of its width.
    let long = "W".repeat(20);
    let shown = portal_question([&long, "Yes"], 40, Vec::new());
    let dialog = over_the_screen(dialogs::dialog, shown);
    let button = dialog.drawn("answer-0").unwrap();
    let all = dialog.runtime.elements();
    let words = all.iter().find(|e| e.text.as_ref() == Some(&long)).unwrap();
    assert!(words.rect[2] < button[2] - 24.5, "{:?}", words.rect);
}

#[test]
fn no_choices_make_a_question_taller_than_its_longest_text_alone() {
    let height = |s: Session| {
        let dialog = over_the_screen(dialogs::dialog, s);
        dialog.drawn("dialog").unwrap()[3]
    };
    let alone = height(portal_question(["", ""], 600, Vec::new()));
    // Which is all in sight: nothing of it is scrolled away.
    let dialog = over_the_screen(dialogs::dialog, portal_question(["", ""], 600, Vec::new()));
    let all = dialog.runtime.elements();
    let id = |e: &&rune::ElementInfo| e.text.as_deref() == Some("org.example.Application");
    let id = all.iter().find(id).unwrap().rect;
    let button = dialog.drawn("answer-0").unwrap();
    assert!(id[1] + id[3] <= button[1] - 24.0 + 0.5, "{id:?} {button:?}");
    let long = "W".repeat(60);
    let option = "W".repeat(20);
    let ids = ["a", "b", "c", "d", "e"].map(|id| (id, option.as_str()));
    let boxes = (0..6).map(|i| control(&i.to_string(), &long, &[], "false"));
    let groups = (0..3).map(|i| control(&i.to_string(), &long, &ids[..1], "a"));
    let most = [
        boxes.collect::<Vec<_>>(),
        groups.collect(),
        vec![control("g", &long, &ids, "a")],
    ];
    for choices in most {
        let rows: usize = choices.iter().map(|c| 1 + c.options.len()).sum();
        let labels = [option.as_str(), option.as_str()];
        let with = height(portal_question(labels, 600 - rows * 80, choices));
        assert!(with <= alone, "{with} > {alone}");
    }
    let stacked = height(portal_question([&option, &option], 600, Vec::new()));
    assert!(stacked <= alone, "{stacked} > {alone}");
}

#[test]
fn a_question_that_is_higher_than_the_screen_keeps_its_title_and_buttons_on_it() {
    let option = "W".repeat(20);
    let ids = ["a", "b", "c", "d", "e"].map(|id| (id, option.as_str()));
    let mut shown = portal_question([&option, &option], 120, vec![control("g", "G", &ids, "a")]);
    shown.screen = (1024.0, 600.0);
    let make = |session, cmds| Popup {
        session,
        cmds,
        shown: true,
        alt: false,
    };
    let mut dialog = Surface::new(make, dialogs::dialog, (1024.0, 600.0), shown);
    let card = dialog.drawn("dialog").unwrap();
    assert!(card[1] >= 0.0 && card[1] + card[3] <= 600.0, "{card:?}");
    let last = dialog.drawn("answer-1").unwrap();
    assert!(
        last[1] + last[3] <= card[1] + card[3],
        "{last:?} in {card:?}"
    );
    // The keyboard brings what is scrolled away into sight.
    let focused = |d: &Surface<Popup>| {
        let mut all = d.runtime.elements().into_iter();
        all.any(|e| e.focused && e.key.is_some_and(|k| k.ends_with("choice-0-4")))
    };
    for _ in 0..12 {
        if !focused(&dialog) {
            dialog.press(Key::Tab);
        }
    }
    assert!(focused(&dialog), "Tab gets there");
    let option = dialog.drawn("choice-0-4").unwrap();
    let below = dialog.drawn("answer-0").unwrap()[1];
    assert!(option[1] + option[3] <= below, "{option:?} over {below}");
}

#[test]
fn a_restart_says_who_is_signed_in_and_offers_updates() {
    let with = |install, low_battery| {
        let people = [("alice", Icon::Missing), ("Bob (console)", Icon::Missing)];
        let ending = Ending {
            install,
            low_battery,
            boot_menu: false,
            people: people.map(|(name, icon)| (name.into(), icon)).into(),
        };
        let session = Session {
            dialog: Some(log_out()),
            ending: Some(ending),
            ..session()
        };
        over_the_screen(dialogs::dialog, session)
    };
    let mut dialog = with(Some(true), true);
    let read = dialog.read();
    for part in [
        "Other users are logged in",
        "alice",
        "Bob (console)",
        "Install pending software updates",
        "Low battery power",
    ] {
        assert!(read.contains(part), "{part} is missing from {read}");
    }
    let off = dialog.click("install-updates");
    assert_eq!(off, [Cmd::InstallUpdates(false)]);
    let read = with(None, false).read();
    assert!(
        !read.contains("Install") && !read.contains("battery"),
        "{read}"
    );
}

#[test]
fn alt_offers_the_boot_menu_of_a_restart() {
    let with = |boot_menu| {
        let mut asks = log_out();
        let restart = Cmd::EndSession(Some(PowerAction::Restart));
        asks.buttons[1] = ("Restart", restart);
        let session = Session {
            dialog: Some(asks),
            ending: Some(Ending {
                boot_menu,
                ..Ending::default()
            }),
            ..session()
        };
        over_the_screen(dialogs::dialog, session)
    };
    let alt = |dialog: &mut Surface<Popup>, on| {
        dialog.runtime.update(move |p, _| p.alt = on);
        dialog.settle();
        let read = dialog.read();
        (read.contains("Boot Options"), read.contains("answer-1"))
    };
    let mut dialog = with(true);
    assert_eq!(alt(&mut dialog, false), (false, true));
    assert_eq!(alt(&mut dialog, true), (true, false));
    assert_eq!(dialog.click("boot-options"), [Cmd::BootOptions]);
    assert_eq!(alt(&mut dialog, false), (false, true));
    assert_eq!(alt(&mut with(false), true), (false, true));
}

#[test]
fn an_app_is_uninstalled_with_or_without_its_data() {
    let (dialog, delete_data) = removal::tests::question();
    let mut dialog = over_the_screen(
        dialogs::dialog,
        Session {
            dialog: Some(dialog),
            delete_data,
            ..session()
        },
    );
    let read = dialog.read();
    for part in ["Remove Draw?", "radio-group", "Keep Data", "Permanently"] {
        assert!(read.contains(part), "{part} is missing from {read}");
    }
    let chosen = Cmd::Remove(removal::Answer::DeleteData(true));
    assert_eq!(dialog.click("delete-data"), [chosen]);
    assert_eq!(
        dialog.click("answer-1"),
        [Cmd::Remove(removal::Answer::Uninstall)]
    );
    assert_eq!(
        dialog.press(Key::Escape),
        [Cmd::Remove(removal::Answer::Close)]
    );
}

#[test]
fn a_question_about_a_cloud_folder_lists_its_files() {
    let (dialog, mut files) = crate::cloud_drives::tests::question();
    files.names = Same::new((0..5000).map(|i| format!("b/file {i}.txt")).collect());
    let asked = Session {
        dialog: Some(dialog),
        files: Some(files),
        ..session()
    };
    let mut dialog = over_the_screen(dialogs::dialog, asked);
    let read = dialog.read();
    for part in [
        "Remove the Folder Old?",
        "not on the server:",
        "Unsynced files",
        "b/file 0.txt",
    ] {
        assert!(read.contains(part), "{part} is missing from {read}");
    }
    assert!(!read.contains("b/file 4000.txt"), "all of them are built");
    let [.., high] = dialog.drawn("answer-1").expect("a button");
    assert!(high > 0.0);
    assert_eq!(dialog.click("answer-1"), [Cmd::CloudAnswer(1, true)]);
    assert_eq!(dialog.press(Key::Escape), [Cmd::CloudAnswer(1, false)]);
}

#[test]
fn enter_presses_the_default_button() {
    let s = Session {
        dialog: Some(log_out()),
        ..session()
    };
    let mut dialog = over_the_screen(dialogs::dialog, s);
    let button = dialogs::default_button(&log_out());
    dialog
        .runtime
        .update(move |_, tx| tx.focus_when_shown(button, true));
    dialog.settle();
    assert_eq!(dialog.press(Key::Enter), [Cmd::EndSession(None)]);
}

#[test]
fn a_command_runs_and_its_error_shows() {
    let s = Session {
        run: Some(RunCommand {
            error: Some("Command not found".into()),
            history: vec!["ls".into()],
            completion: None,
        }),
        ..session()
    };
    let make = |session, cmds| {
        let mut run = Run::new(cmds);
        run.session = session;
        run.shown = true;
        run
    };
    let mut run = Surface::new(make, dialogs::run, (1280.0, 800.0), s);
    run.runtime.update(Run::open);
    run.settle();
    assert!(run.read().contains("Command not found"));
    run.press(Key::Text("top".into()));
    assert_eq!(run.press(Key::Enter), [Cmd::Run("top".into(), false)]);
    run.press(Key::Up);
    assert_eq!(run.press(Key::Enter), [Cmd::Run("ls".into(), false)]);
    assert_eq!(run.press(Key::Escape), [Cmd::CloseRun]);
}

#[test]
fn the_window_menu_leaves_out_what_a_window_cannot_do() {
    let row = |label, enabled| WindowRow {
        label,
        enabled,
        checked: false,
        icon: None,
        cmd: Cmd::CloseWindow(1),
    };
    let s = Session {
        window_menu: Some(WindowMenu {
            at: (100.0, 100.0),
            monitor: None,
            rows: vec![
                Some(row("Always on Top", false)),
                None,
                Some(row("Close", true)),
            ],
        }),
        ..session()
    };
    let mut menu = over_the_screen(dialogs::window_menu, s);
    assert_eq!(menu.click("row-0"), []);
    assert_eq!(menu.click("row-2"), [Cmd::CloseWindow(1)]);
    assert_eq!(menu.press(Key::Escape), [Cmd::CloseWindowMenu(None)]);
}

/// The surface takes the pointer only where the view asks for it: without that, hover and clicks
/// go to the window under the menu (#3957).
#[test]
fn the_window_menu_takes_the_pointer_over_the_whole_screen() {
    let row = WindowRow {
        label: "Close",
        enabled: true,
        checked: false,
        icon: None,
        cmd: Cmd::CloseWindow(1),
    };
    let s = Session {
        window_menu: Some(WindowMenu {
            at: (100.0, 100.0),
            monitor: None,
            rows: vec![Some(row)],
        }),
        ..session()
    };
    let mut menu = over_the_screen(dialogs::window_menu, s);
    assert_eq!(menu.runtime.hit_regions(), [[0.0, 0.0, 1280.0, 800.0]]);
    let [x, y, w, h] = menu.drawn("row-0").expect("the row is drawn");
    let mut click = |x, y| {
        menu.runtime.pointer_move(x, y);
        menu.runtime.pointer_down(x, y);
        menu.runtime.pointer_up(x, y);
        menu.settle();
        menu.commands()
    };
    assert_eq!(click(x + w / 2.0, y + h / 2.0), [Cmd::CloseWindow(1)]);
    assert_eq!(click(900.0, 600.0), [Cmd::CloseWindowMenu(None)]);
}

pub(crate) fn locked(lock: LockView) -> Session {
    Session {
        locked: true,
        lock: LockView {
            time: "13:37".into(),
            date: "Wednesday December 23".into(),
            name: "Ada".into(),
            ..lock
        },
        ..Default::default()
    }
}

pub(crate) fn asked() -> LockView {
    LockView {
        prompt: true,
        ..Default::default()
    }
}

pub(crate) fn lock_screen(view: LockView) -> Surface<LockScreen> {
    let make = |session, cmds| {
        let mut screen = LockScreen::new(cmds);
        screen.set(session);
        screen
    };
    let mut surface = Surface::new(make, lock::view, (1280.0, 800.0), locked(view));
    surface.runtime.on_key = Some(lock::key);
    surface
}

impl Surface<LockScreen> {
    /// Types where nothing has the keys.
    pub(crate) fn early(&mut self, text: &str) {
        for c in text.chars() {
            let key = KeyEvent {
                key: Key::Text(c.to_string()),
                mods: Default::default(),
            };
            assert!(self.runtime.state.key(&key, true));
        }
        self.redraw();
    }

    /// Draws what changed behind the runtime's back.
    fn redraw(&mut self) {
        self.runtime.update(|_, _| ());
        self.settle();
    }

    /// Whether something gets the keys.
    pub(crate) fn follow(&mut self, view: LockView) -> bool {
        self.turn(locked(view)).is_some()
    }

    pub(crate) fn turn(&mut self, s: Session) -> Option<String> {
        let focus = self.runtime.state.set(Arc::new(s));
        self.redraw();
        focus
    }
}

fn answer(text: &str) -> Vec<Typed> {
    vec![Typed::Unlock(text.into())]
}

#[test]
fn another_user_can_log_in_from_the_question() {
    let alone = lock_screen(asked());
    assert!(!alone.read().contains("Log in as another user"));
    let with = LockView {
        other_user: true,
        ..asked()
    };
    let mut s = lock_screen(with);
    assert!(s.read().contains("Log in as another user"));
    assert_eq!(s.click("other-user"), [Cmd::OtherUser]);
}

#[test]
fn the_lock_screen_asks_after_a_key_or_a_click() {
    let mut s = lock_screen(LockView::default());
    let read = s.read();
    assert!(read.contains("13:37") && !read.contains("Ada"), "{read}");
    assert_eq!(s.click("anywhere"), [Cmd::ShowPrompt(false)]);

    // What was typed before the question was there is the start of the answer, whatever else
    // changes meanwhile.
    s.early("pa");
    assert!(!s.follow(LockView::default()));
    assert!(s.follow(asked()), "the field gets the keys");
    s.early("ss");
    s.commands();
    assert_eq!(s.click_to_answer("submit"), answer("pass"));
}

#[test]
fn what_is_typed_on_the_lock_screen_stays_there() {
    let mut s = lock_screen(asked());
    s.early("hunter2");
    s.settle();
    let read = s.read();
    assert!(read.contains("Password") && read.contains("Ada"), "{read}");
    assert!(!read.contains("hunter2"), "{read}");
    let sent = format!("{:?}", (s.commands(), s.click("submit")));
    assert!(!sent.contains("hunter2"), "{sent}");
    let sent = s.answers.try_recv().unwrap();
    assert_eq!(format!("{sent:?}"), "Unlock(0, Typed(<redacted>))");
    assert_eq!(Typed::from(sent), Typed::Unlock("hunter2".into()));

    // The machine says when it has to go; closing the question does it too.
    let wrong = LockView {
        clears: 1,
        ..asked()
    };
    assert!(s.follow(wrong.clone()));
    assert_eq!(s.click_to_answer("submit"), answer(""));
    s.early("again");
    s.follow(LockView {
        clears: 1,
        ..Default::default()
    });
    s.follow(wrong);
    s.commands();
    assert_eq!(s.click_to_answer("submit"), answer(""));
}

#[test]
fn an_answer_leaves_nothing_in_the_field() {
    let mut s = lock_screen(asked());
    s.early("hunter2");
    s.commands();
    assert_eq!(s.click_to_answer("submit"), answer("hunter2"));
    assert_eq!(s.click_to_answer("submit"), answer(""));
}

#[test]
fn what_was_typed_masked_never_shows_in_the_next_question() {
    let mut s = lock_screen(LockView::default());
    s.early("hunter2");
    let name = LockView {
        question: "Token name".into(),
        secret: false,
        ..asked()
    };
    // The machine clears the field too; this must not depend on it.
    s.follow(name.clone());
    assert!(!s.read().contains("hunter2"));
    s.commands();
    assert_eq!(s.click_to_answer("submit"), answer(""));
    s.early("visible");
    assert!(s.read().contains("visible"));
    // Nor the other way round.
    s.follow(asked());
    s.commands();
    assert_eq!(s.click_to_answer("submit"), answer(""));
}

#[test]
fn a_closed_question_takes_no_answer() {
    let mut s = lock_screen(LockView {
        open: false,
        ..asked()
    });
    let key = KeyEvent {
        key: Key::Text("x".into()),
        mods: Default::default(),
    };
    assert!(!s.runtime.state.key(&key, true));
    assert_eq!(s.click_to_answer("submit"), []);
}

#[test]
fn the_shield_takes_the_place_of_the_question_and_no_password() {
    let limit = |view| LockView {
        limit: true,
        ..view
    };
    let key = |key| KeyEvent {
        key,
        mods: Default::default(),
    };
    // Typed blindly at the clock, it only brings up the shield.
    let mut s = lock_screen(limit(LockView::default()));
    assert!(!s.read().contains("Screen Time Limit"));
    s.early("hunter2");
    assert_eq!(s.commands()[0], Cmd::ShowPrompt(false));
    assert!(!s.follow(limit(asked())), "nothing gets the keys");
    let read = s.read();
    assert!(read.contains("Screen Time Limit Reached") && read.contains("Ada"));
    assert!(s.runtime.find("answer").is_none() && s.runtime.find("submit").is_none());
    s.early("hunter2");
    assert!(s.runtime.state.key(&key(Key::Enter), true));
    assert!(!s.runtime.state.key(&key(Key::Tab), true));
    assert_eq!((s.commands(), s.answers()), (vec![], vec![]));
    assert_eq!(s.click("more-time"), [Cmd::MoreTime]);
    assert!(s.runtime.state.key(&key(Key::Escape), false));
    assert_eq!(s.commands(), [Cmd::ClosePrompt]);
    // The question comes back empty, and with the keys.
    assert!(s.follow(asked()));
    s.commands();
    assert_eq!(s.click_to_answer("submit"), answer(""));

    // What was typed before goes when the time is up.
    s.early("hunter2");
    s.follow(limit(LockView {
        clears: 1,
        ..asked()
    }));
    s.follow(LockView {
        clears: 2,
        ..asked()
    });
    s.commands();
    assert_eq!(s.click_to_answer("submit"), answer(""));
}

#[test]
fn a_parent_answers_over_the_lock_screen() {
    let over = |approval, view| LockView { approval, ..view };
    let mut s = lock_screen(asked());
    s.early("hunter2");
    s.commands();
    let first = s.turn(locked(over(Some(authentication(3)), asked())));
    assert_eq!(first.as_deref(), Some("field-0"));
    let read = s.read();
    assert!(read.contains("Change the time"), "{read}");
    s.runtime
        .update(|_, tx| tx.focus_when_shown("field-0", true));
    s.settle();
    s.press(Key::Text("p".into()));
    assert_eq!(s.press_to_answer(Key::Enter), reply(3, &["p"], false));
    // Keys that nothing has go nowhere: not to the question below.
    let key = KeyEvent {
        key: Key::Text("x".into()),
        mods: Default::default(),
    };
    assert!(!s.runtime.state.key(&key, true));
    assert_eq!(s.press(Key::Escape), [Cmd::Refuse(3)]);
    s.press(Key::Text("p".into()));
    let back = s.turn(locked(asked()));
    assert_eq!(
        back.as_deref(),
        Some("answer"),
        "the question has the keys again"
    );
    s.commands();
    assert_eq!(s.click_to_answer("submit"), answer("hunter2"));
    // Another one starts empty.
    s.follow(over(Some(authentication(4)), asked()));
    assert_eq!(s.click_to_answer("ok"), []);
    // One that is there without a lock is not for here.
    let open = Session {
        locked: false,
        ..locked(over(Some(authentication(5)), asked()))
    };
    s.runtime.state.set(Arc::new(open));
    s.redraw();
    assert!(!s.read().contains("Change the time"));
}

pub(crate) fn asks(prompt: Prompt) -> Session {
    Session {
        prompt: Some(prompt),
        reveal: true,
        ..session()
    }
}

pub(crate) fn authentication(id: u64) -> Prompt {
    Prompt {
        id,
        title: "Authentication Required".into(),
        body: "Change the time".into(),
        user: Some(("Ada".into(), false)),
        fields: vec![PromptField {
            label: "Password".into(),
            needs: Needs::Something,
            ..Default::default()
        }],
        cancel: "Cancel".into(),
        ok: "Authenticate".into(),
        open: true,
        ..Default::default()
    }
}

pub(crate) fn prompt_dialog(s: Session) -> Surface<PromptUi> {
    let make = |session, cmds| {
        let mut ui = PromptUi::new(cmds);
        ui.set(session);
        ui.shown = true;
        ui
    };
    let mut ui = Surface::new(make, prompt::view, (1280.0, 800.0), s);
    ui.focus();
    ui
}

impl Surface<PromptUi> {
    pub(crate) fn focus(&mut self) {
        self.runtime
            .update(|p, tx| tx.focus_when_shown(p.first(), true));
        self.settle();
    }

    pub(crate) fn follow(&mut self, s: Session) -> bool {
        let focus = self.runtime.state.set(Arc::new(s));
        self.runtime.update(|_, _| ());
        self.settle();
        focus
    }

    pub(crate) fn write(&mut self, text: &str) {
        for c in text.chars() {
            self.press(Key::Text(c.to_string()));
        }
    }
}

fn reply(id: u64, values: &[&str], check: bool) -> Vec<Typed> {
    let values = values.iter().map(|v| (*v).into()).collect();
    vec![Typed::Prompt(id, values, check)]
}

#[test]
fn a_password_goes_out_once_with_its_question_and_nowhere_else() {
    let mut ui = prompt_dialog(asks(authentication(3)));
    let read = ui.read();
    for part in ["Authentication Required", "Change the time", "Ada"] {
        assert!(read.contains(part), "{part} is missing from {read}");
    }
    assert_eq!(ui.press_to_answer(Key::Enter), [], "nothing is typed yet");
    ui.write("hunter2");
    assert!(!ui.read().contains("hunter2"));
    assert_eq!(ui.press(Key::Enter), []);
    let sent = ui.answers.try_recv().unwrap();
    let print = format!("{sent:?}");
    assert!(
        print.contains("Prompt") && !print.contains("hunter2"),
        "{print}"
    );
    assert_eq!([Typed::from(sent)], *reply(3, &["hunter2"], false));
    assert_eq!(ui.answers(), [], "only once");

    // Being checked, it takes nothing more; then it asks again, empty.
    let busy = Prompt {
        open: false,
        clears: 1,
        ..authentication(3)
    };
    assert!(!ui.follow(asks(busy)));
    assert_eq!(ui.press_to_answer(Key::Enter), []);
    let again = Prompt {
        clears: 1,
        error: Some("Sorry, that didn’t work.".into()),
        ..authentication(3)
    };
    assert!(ui.follow(asks(again)));
    ui.focus();
    assert!(ui.read().contains("Sorry"));
    assert_eq!(ui.press_to_answer(Key::Enter), []);
    assert_eq!(ui.press(Key::Escape), [Cmd::Refuse(3)]);
}

/// The same with the on-screen keyboard up.
fn with_keys(mut s: Session) -> Session {
    s.input.keyboard.visible = true;
    s
}

#[test]
fn the_on_screen_keyboard_covers_no_question() {
    let mut ui = prompt_dialog(asks(authentication(3)));
    let middle = |ui: &Surface<PromptUi>| {
        let ends = ["field-0", "ok"].map(|key| ui.drawn(key).expect(key));
        (ends[0][1], ends[1][1] + ends[1][3])
    };
    let before = middle(&ui);
    ui.follow(with_keys(asks(authentication(3))));
    let after = middle(&ui);
    let keys = crate::keyboard::height((1280.0, 800.0));
    assert!(after.1 <= 800.0 - keys, "{after:?} is under the keyboard");
    let up = before.0 - after.0;
    assert!((up - keys / 2.0).abs() <= 1.0, "{up} is not half of {keys}");
    ui.follow(asks(authentication(3)));
    assert_eq!(middle(&ui), before);

    // One too high for what is left starts at the top, so that its fields can be seen.
    let field = |label: &str| PromptField {
        label: label.into(),
        ..Default::default()
    };
    let high = Prompt {
        fields: (0..12).map(|i| field(&format!("Field {i}"))).collect(),
        ..authentication(4)
    };
    ui.follow(with_keys(asks(high)));
    let first = ui.drawn("field-0").unwrap();
    assert!((0.0..300.0).contains(&first[1]), "{first:?}");
}

#[test]
fn a_press_on_a_field_brings_the_on_screen_keyboard() {
    let mut ui = prompt_dialog(asks(authentication(3)));
    let sent = ui.click("field-0");
    assert_eq!(sent, [Cmd::Input(crate::input::Request::ShowKeyboard)]);
    ui.write("x");
    assert_eq!(ui.press_to_answer(Key::Enter), reply(3, &["x"], false));
}

#[test]
fn another_question_starts_empty() {
    let mut ui = prompt_dialog(asks(authentication(3)));
    ui.write("hunter2");
    // The same one again, for some other reason, keeps what was typed.
    assert!(!ui.follow(asks(authentication(3))));
    assert!(ui.follow(asks(authentication(4))));
    ui.focus();
    assert_eq!(ui.press_to_answer(Key::Enter), []);
    ui.write("x");
    assert_eq!(ui.press_to_answer(Key::Enter), reply(4, &["x"], false));
}

#[test]
fn an_accounts_picture_takes_the_symbols_place() {
    let mut ui = prompt_dialog(asks(authentication(3)));
    let place = |ui: &Surface<PromptUi>| ["field-0", "ok"].map(|key| ui.drawn(key).expect(key));
    let before = place(&ui);
    ui.write("hun");
    let red = rune::Pixels::from_rgba(1, 1, vec![255, 0, 0, 255]);
    ui.follow(asks(Prompt {
        picture: Icon::Picture(Same::new(red)),
        ..authentication(3)
    }));
    // Nothing moves, and what was typed so far stays.
    assert_eq!(place(&ui), before);
    assert!(ui.read().contains("Ada"));
    ui.write("ter2");
    let answer = ui.press_to_answer(Key::Enter);
    assert_eq!(answer, *reply(3, &["hunter2"], false));
}

#[test]
fn a_lock_forgets_what_was_typed() {
    let mut ui = prompt_dialog(asks(authentication(3)));
    ui.write("hunter2");
    ui.runtime.update(|p, _| p.wipe());
    ui.focus();
    assert_eq!(ui.press_to_answer(Key::Enter), []);
}

#[test]
fn a_password_shows_only_while_that_is_allowed() {
    let mut ui = prompt_dialog(asks(authentication(3)));
    ui.write("hunter2");
    ui.click("eye-0");
    assert!(ui.read().contains("Hide Text"));
    let denied = Session {
        reveal: false,
        ..asks(authentication(3))
    };
    ui.follow(denied.clone());
    assert!(ui.runtime.find("eye-0").is_none() && !ui.read().contains("hunter2"));
    ui.follow(asks(authentication(3)));
    assert!(ui.read().contains("Show Text"), "it stays hidden");
}

#[test]
fn a_new_password_has_two_fields_and_a_check_box() {
    let field = |label: &str| PromptField {
        label: label.into(),
        ..Default::default()
    };
    let mut ui = prompt_dialog(asks(Prompt {
        user: None,
        fields: vec![field("Password"), field("Confirm Password")],
        check: Some(("Unlock when I log in".into(), false)),
        ..authentication(9)
    }));
    ui.write("one");
    assert_eq!(
        ui.press_to_answer(Key::Enter),
        [],
        "Enter goes on to the second field"
    );
    ui.write("two");
    ui.click("check");
    assert_eq!(ui.click_to_answer("ok"), reply(9, &["one", "two"], true));
    // Both fields are empty now, and two empty ones would match.
    assert_eq!(ui.click_to_answer("ok"), []);
    let mismatch = Prompt {
        wiggles: 1,
        ..ui.runtime.state.asked().clone()
    };
    ui.follow(asks(mismatch));
    assert_eq!(ui.click_to_answer("ok"), reply(9, &["", ""], true));
}

#[test]
fn a_question_without_a_field_is_answered_by_its_buttons() {
    let mut ui = prompt_dialog(asks(Prompt {
        user: None,
        fields: vec![],
        ..authentication(9)
    }));
    assert_eq!(ui.press_to_answer(Key::Enter), reply(9, &[], false));
    assert_eq!(ui.click("cancel"), [Cmd::Refuse(9)]);
}

#[test]
fn a_volume_says_how_it_is_encrypted() {
    let field = |label: &str, needs| PromptField {
        label: label.into(),
        needs,
        ..Default::default()
    };
    let options = ["Hidden Volume", "Windows System Volume", "Uses Keyfiles"];
    let prompt = Prompt {
        user: None,
        options: options.map(str::to_owned).into(),
        instead: Some(("Use Disks instead".into(), Some("Open Disks".into()))),
        fields: vec![
            field("PIM Number", Needs::Pim),
            field("Password", Needs::Nothing),
        ],
        ok: "Unlock".into(),
        ..authentication(3)
    };
    let mut ui = prompt_dialog(asks(prompt));
    ui.write("hunter2");
    ui.click("field-0");
    ui.write("12ab");
    assert_eq!(ui.click_to_answer("ok"), []);
    assert!(ui.read().contains("The PIM must be a number or empty"));
    ui.click("field-0");
    ui.write("485");
    ui.click("option-0");
    ui.click("ok");
    match ui.answers.try_recv() {
        Ok(Answer::Prompt { id: 3, options, .. }) => assert_eq!(options, [true, false, false]),
        other => panic!("{other:?}"),
    }
    // Keyfiles are for another program.
    ui.click("option-2");
    assert!(ui.read().contains("Use Disks instead") && ui.runtime.find("ok").is_none());
    assert_eq!(ui.click("instead"), [Cmd::Instead(3)]);
}

#[test]
fn a_question_about_a_mount_has_its_own_buttons() {
    let mut ui = prompt_dialog(asks(Prompt {
        user: None,
        fields: vec![],
        choosing: true,
        choices: vec![(1, "Cancel".into()), (0, "Unmount Anyway".into())],
        apps: vec![("org.example.Files".into(), "Files".into())],
        ..authentication(3)
    }));
    let read = ui.read();
    assert!(read.contains("Files") && read.contains("Unmount Anyway"));
    assert!(ui.runtime.find("ok").is_none() && ui.runtime.find("cancel").is_none());
    assert_eq!(ui.press(Key::Enter), [Cmd::Pick(3, 1)]);
    assert_eq!(ui.click("choice-0"), [Cmd::Pick(3, 0)]);
    assert_eq!(ui.press(Key::Escape), [Cmd::Refuse(3)]);
}

#[test]
fn the_lock_screen_shows_a_password_only_while_that_is_allowed() {
    let asks = LockView {
        prompt: true,
        open: true,
        secret: true,
        question: "Password".into(),
        ..Default::default()
    };
    let mut lock = lock_screen(asks.clone());
    assert!(lock.runtime.find("eye").is_none());
    let allowed = Session {
        reveal: true,
        ..locked(asks)
    };
    lock.runtime.state.set(Arc::new(allowed));
    lock.redraw();
    lock.click("eye");
    assert!(lock.read().contains("Hide Text"));
}

/// While the overview moves the compositor reports every frame, and nothing but what lies over the
/// previews may be drawn for that.
#[test]
fn only_what_changed_is_drawn_again() {
    let old = session();
    let redraw = |change: &dyn Fn(&mut Session)| {
        let mut new = old.clone();
        change(&mut new);
        let previews = new.previews.clone();
        let redraw = new.redraw(&old);
        assert_eq!(new.previews, previews);
        redraw
    };
    let preview = tuna_shell_control::PreviewInfo {
        window: 1,
        x: 1,
        y: 2,
        width: 3,
        height: 4,
    };
    assert_eq!(redraw(&|_| {}), Redraw::Nothing);
    assert_eq!(redraw(&|s| s.previews = vec![preview]), Redraw::Previews);
    assert_eq!(redraw(&|s| s.hovered = Some(1)), Redraw::Previews);
    assert_eq!(redraw(&|s| s.faded = vec![(1, 100)]), Redraw::Previews);
    let glide = PreviewGlide {
        window: 1,
        x: 1.0,
        y: 2.0,
        width: 3.0,
        height: 4.0,
        scale: 0.5,
    };
    assert_eq!(redraw(&|s| s.glide = Some(glide)), Redraw::Previews);
    assert_eq!(
        redraw(&|s| s.swipe.workspace = Some((0.5, 0.0))),
        Redraw::Previews
    );
    assert_eq!(redraw(&|s| s.clock = "Wed 13:38".into()), Redraw::All);
    assert_eq!(redraw(&|s| s.apps = Same::new(Vec::new())), Redraw::All);
    // Always, as the lock screen follows more than this.
    assert_eq!(redraw(&|s| s.locked = true), Redraw::All);
}

#[test]
fn an_icon_that_comes_out_empty_is_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let svg = |file: &str, inside: &str| {
        let path = dir.path().join(file);
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16">{inside}</svg>"#
        );
        std::fs::write(&path, svg).unwrap();
        path.to_str().unwrap().to_owned()
    };
    // As mini.xterm is: Rune draws nothing of it.
    let text = svg("text.svg", r#"<text x="1" y="12">X</text>"#);
    let drawn = svg(
        "drawn.svg",
        r##"<rect width="16" height="16" fill="#00ff00"/>"##,
    );
    let load = |file: &str| adw::icon::picture(file, 16, 1, adw::shell::overview_text());
    // The theme's icons by name; files are read as the shell reads them.
    let themed = |name: &str| match name {
        "mini.xterm" | "xterm-color" => load(&text),
        "application-x-executable" => load(&drawn),
        file if file.starts_with('/') => load(file),
        _ => None,
    };
    let png = |data: &str, size: &str, name: &str, side: u32, alpha: u8| {
        let apps = dir.path().join(data).join("icons/hicolor").join(size);
        std::fs::create_dir_all(apps.join("apps")).unwrap();
        let pixels = [255, 0, 0, alpha].repeat((side * side) as usize);
        let bytes = rune::Pixels::from_rgba(side, side, pixels).to_png();
        std::fs::write(apps.join(format!("apps/{name}.png")), bytes.unwrap()).unwrap();
    };
    let dirs = [dir.path().join("home"), dir.path().join("system")];
    let shown = |name: &str| {
        let picture = app_icons::find(name, themed, &app_icons::HicolorSizes::scan(&dirs))
            .expect("a picture");
        let rgba = picture.rgba();
        assert!(rgba.chunks(4).any(|p| p[3] > 0), "{name} is transparent");
        [rgba[0], rgba[1], rgba[2]]
    };
    let (red, green) = ([255, 0, 0], [0, 255, 0]);

    // Without a PNG anywhere: the generic icon.
    assert_eq!(shown("mini.xterm"), green);
    assert_eq!(shown("no-such-icon"), green);
    assert_eq!(shown(&text), green);
    assert_eq!(shown(&drawn), green);

    // The PNG of the name without `mini.`.
    png("system", "48x48", "xterm", 48, 255);
    assert_eq!(shown("mini.xterm"), red);

    // The largest PNG of the same name, in any data directory, passing over empty ones.
    png("home", "32x32", "xterm-color", 32, 255);
    png("system", "64x64", "xterm-color", 64, 255);
    png("system", "128x128", "xterm-color", 128, 0);
    let sizes = std::cell::RefCell::new(Vec::new());
    app_icons::find(
        "xterm-color",
        |name| {
            sizes.borrow_mut().push(name.to_owned());
            themed(name)
        },
        &app_icons::HicolorSizes::scan(&dirs),
    );
    assert!(sizes.borrow()[1].contains("128x128"), "{sizes:?}");
    assert!(sizes.borrow()[2].contains("64x64"), "{sizes:?}");
    assert_eq!(sizes.borrow().len(), 3, "{sizes:?}");
}
