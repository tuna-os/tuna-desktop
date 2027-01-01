//! The app grid, folders, menus, search results, dragging and the keyboard of the overview.

use std::sync::{Arc, Mutex};

use rune::edit::Mods;
use rune::{GesturePhase, TouchPhase, Tx, WheelEvent};

use adw::shell::{self, GridWay};

use super::*;
use crate::app_menu::{self, Anchor, Command, Menu, Row};
use crate::dash::Names;
use crate::drag::{Links, Target};
use crate::grid::{self as app_grid, Grid};
use crate::keynav::{At, Place};
use crate::launcher::Folder;
use crate::launcher_entries::Entry as Marks;
use crate::results::{Hit, Program, Section};
use crate::sheet::{self, Sheet};
use crate::spot::Spot;
use crate::surfaces::Content;
use crate::{dock, dock_previews};

pub(super) fn grid_size(s: &Session) -> (f32, f32) {
    (s.screen.0, app_grid::height(s.screen) + app_grid::BOTTOM)
}

pub fn grid(s: Session) -> Surface<Grid> {
    let size = grid_size(&s);
    let make = |session, cmds| {
        let mut grid = Grid::new(cmds, Keys::default(), Links::default());
        (grid.shown, grid.there) = (true, true);
        _ = grid.set(session);
        grid
    };
    Surface::new(make, app_grid::grid, size, s)
}

pub fn dash(s: Session) -> Surface<Dash> {
    let size = overview::dash_size(&s);
    let make = |session, cmds| {
        let mut dash = Dash::new(cmds, Keys::default(), Names::default(), Links::default());
        dash.session = session;
        dash
    };
    Surface::new(make, overview::dash_view, size, s)
}

pub(super) fn sheet(s: Session) -> Surface<Sheet> {
    let size = s.screen;
    let make = |session, cmds| {
        let mut sheet = Sheet::new(cmds, Links::default());
        sheet.shown = true;
        sheet.set(session);
        sheet
    };
    Surface::new(make, sheet::view, size, s)
}

pub(super) fn id(n: usize) -> String {
    format!("app{n:02}")
}

/// Sixty apps on three pages.
fn many() -> Session {
    let mut s = session();
    let apps = (0..60).map(|n| app(&id(n), &format!("App {n:02}")));
    s.apps = Same::new(apps.collect());
    s.favorites = Vec::new();
    s.windows = Vec::new();
    let all: Vec<_> = (0..60).map(|n| Item::App(id(n))).collect();
    s.launcher.pages = Same::new(all.chunks(24).map(<[_]>::to_vec).collect());
    s
}

fn folder(apps: usize) -> Folder {
    Folder {
        id: "tools".into(),
        name: "Tools".into(),
        apps: (0..apps).map(id).collect(),
    }
}

pub(super) fn with_folder(apps: usize) -> Session {
    let mut s = many();
    let mut pages = s.launcher.pages.to_vec();
    pages[0][0] = Item::Folder(folder(apps));
    s.launcher.pages = Same::new(pages);
    s
}

impl<T: 'static> Surface<T> {
    /// A key that the surface gets rather than what has the keyboard.
    fn surface_key(
        &mut self,
        on_key: fn(&mut T, &KeyEvent, &mut Tx) -> bool,
        key: Key,
        shift: bool,
    ) {
        let mods = Mods {
            shift,
            ..Default::default()
        };
        self.runtime.update(|s, tx| {
            on_key(s, &KeyEvent { key, mods }, tx);
        });
        self.settle();
    }

    fn focused(&mut self) -> String {
        let mut focused = String::new();
        self.runtime
            .update(|_, tx| focused = tx.focused().unwrap_or_default().to_owned());
        focused.rsplit('/').next().unwrap_or_default().to_owned()
    }

    fn at(&self, key: &str) -> (f32, f32) {
        let at = self.runtime.find(key);
        at.unwrap_or_else(|| panic!("there is no {key:?}"))
    }

    fn drag(&mut self, key: &str, to: &[(f32, f32)]) {
        let (x, y) = self.at(key);
        self.runtime.pointer_move(x, y);
        self.runtime.pointer_down(x, y);
        for (x, y) in to {
            self.runtime.pointer_move(*x, *y);
            self.settle();
        }
    }

    fn drop(&mut self, (x, y): (f32, f32)) -> Vec<Cmd> {
        self.runtime.pointer_up(x, y);
        self.settle();
        self.commands()
    }

    fn secondary(&mut self, key: &str) -> Vec<Cmd> {
        let (x, y) = self.at(key);
        self.runtime.pointer_move(x, y);
        self.runtime.secondary_down(x, y);
        self.runtime.secondary_up(x, y);
        self.settle();
        self.commands()
    }

    fn scroll(&mut self, dy: f32, precise: bool) {
        let mut wheel = WheelEvent::default();
        (wheel.x, wheel.y, wheel.dy) = (640.0, 200.0, dy);
        (wheel.precise, wheel.phase) = (precise, GesturePhase::Moved);
        self.runtime.wheel_event(wheel);
        self.settle();
    }
}

fn does(what: Do) -> [Cmd; 1] {
    [Cmd::Launcher(what)]
}

#[test]
fn all_of_sixty_apps_can_be_opened() {
    let mut grid = grid(many());
    for page in 0..3 {
        if page > 0 {
            grid.click(&format!("dot-{page}"));
        }
        for n in page * 24..(page * 24 + 24).min(60) {
            let opened = grid.click(&format!("app-{}", id(n)));
            assert_eq!(opened, [Cmd::OpenApp(id(n))]);
        }
    }
    assert!(grid.read().contains("Page 3"));
}

#[test]
fn the_wheel_the_arrows_and_the_keyboard_turn_pages() {
    let mut grid = grid(many());
    assert!(grid.runtime.find("previous-page").is_none());
    grid.click("next-page");
    grid.click("next-page");
    assert_eq!(grid.runtime.state.page, 2);
    assert!(grid.runtime.find("next-page").is_none());
    grid.click("previous-page");
    assert_eq!(grid.runtime.state.page, 1);

    // A notch down is a page on, and fingers have to go a way.
    grid.scroll(-60.0, false);
    assert_eq!(grid.runtime.state.page, 2);
    grid.scroll(20.0, true);
    assert_eq!(grid.runtime.state.page, 2);
    grid.scroll(20.0, true);
    assert_eq!(grid.runtime.state.page, 1);

    grid.surface_key(app_grid::key, Key::Home, false);
    assert_eq!(
        (grid.runtime.state.page, grid.focused()),
        (0, "app-app00".into())
    );
    grid.surface_key(app_grid::key, Key::PageDown, false);
    grid.surface_key(app_grid::key, Key::Left, false);
    assert_eq!(
        (grid.runtime.state.page, grid.focused()),
        (0, "app-app23".into())
    );
    grid.surface_key(app_grid::key, Key::End, false);
    assert_eq!(
        (grid.runtime.state.page, grid.focused()),
        (2, "app-app59".into())
    );
    assert_eq!(grid.press(Key::Enter), [Cmd::OpenApp(id(59))]);
}

#[test]
fn turning_a_page_moves_it() {
    let mut grid = grid(many());
    let before = grid.at("app-app24").0;
    grid.runtime.update(|g, tx| g.turn_to(1, tx));
    grid.runtime.frame(0.0);
    grid.runtime.frame(0.1);
    let during = grid.at("app-app24").0;
    grid.settle();
    let after = grid.at("app-app24").0;
    assert!(
        after < during && during < before,
        "{before} {during} {after}"
    );
}

/// Where the keyboard is sent to from a surface.
fn listen(keys: &Keys) -> Arc<Mutex<Vec<(Place, At)>>> {
    let went = Arc::<Mutex<Vec<_>>>::default();
    let to = went.clone();
    keys.connect(move |place, at| to.lock().unwrap().push((place, at)));
    went
}

#[test]
fn the_keyboard_goes_between_the_surfaces() {
    let mut search = search();
    let went = listen(&search.runtime.state.keys);
    search.press(Key::Down);
    let mut s = session();
    s.app_grid = true;
    search.runtime.state.session = Arc::new(s);
    search.press(Key::PageDown);
    search.press(Key::Tab);
    assert_eq!(
        *went.lock().unwrap(),
        [
            (Place::Previews, At::First),
            (Place::Grid, At::Page(true)),
            (Place::Grid, At::First),
        ],
    );

    let mut grid = grid(session());
    let went = listen(&grid.runtime.state.keys);
    grid.runtime.update(|g, tx| g.enter(At::First, tx));
    grid.settle();
    assert_eq!(grid.focused(), "app-editor");
    grid.surface_key(app_grid::key, Key::Down, false);
    grid.surface_key(app_grid::key, Key::Tab, true);
    grid.surface_key(app_grid::key, Key::Text("f".into()), false);
    assert_eq!(
        *went.lock().unwrap(),
        [
            (Place::Dash, At::First),
            (Place::Search, At::First),
            (Place::Search, At::Typing("f".into())),
        ],
    );
    let mut search = self::search();
    search
        .runtime
        .update(|s, tx| s.enter(At::Typing("f".into()), tx));
    search.settle();
    assert_eq!(search.commands(), finds("f"));

    let mut dash = dash(session());
    let went = listen(&dash.runtime.state.keys);
    dash.runtime.update(|d, tx| d.enter(tx));
    dash.settle();
    dash.surface_key(crate::dash::key, Key::Right, false);
    assert_eq!(dash.focused(), "dash-editor");
    assert_eq!(dash.press(Key::Enter), [Cmd::OpenApp("editor".into())]);
    dash.surface_key(crate::dash::key, Key::Up, false);
    assert_eq!(*went.lock().unwrap(), [(Place::Search, At::First)]);
}

#[test]
fn the_keyboard_goes_around_in_a_dock() {
    let mut s = session();
    s.overview = false;
    let (prefs, on) = (dock::Prefs::default(), Spot::primary(s.screen));
    s.dock = Some(dock::View::alone(prefs, on));
    let mut dash = dash(s);
    let went = listen(&dash.runtime.state.keys);
    dash.runtime.update(|d, tx| d.enter(tx));
    dash.settle();
    let first = dash.focused();
    dash.surface_key(crate::dash::key, Key::Tab, true);
    assert_eq!(dash.focused(), "show-apps");
    dash.surface_key(crate::dash::key, Key::Up, false);
    dash.surface_key(crate::dash::key, Key::Text("f".into()), false);
    assert_eq!(dash.focused(), "show-apps");
    dash.surface_key(crate::dash::key, Key::Tab, false);
    assert_eq!(dash.focused(), first);
    dash.commands();
    dash.surface_key(crate::dash::key, Key::Escape, false);
    assert_eq!(dash.commands(), [Cmd::Dock(dock::Do::Leave)]);
    // There is no search entry to go to.
    assert!(went.lock().unwrap().is_empty());
}

#[test]
fn windows_are_chosen_with_the_keyboard() {
    let preview = |window, x| tuna_shell_control::PreviewInfo {
        window,
        x,
        y: 100,
        width: 300,
        height: 200,
    };
    let s = Session {
        previews: vec![preview(1, 100), preview(2, 500)],
        ..session()
    };
    let make = |session, cmds| Previews {
        session,
        cmds,
        keys: Keys::default(),
        focused: None,
    };
    let mut chrome = Surface::new(make, overview::previews, (1280.0, 800.0), s);
    let closes = |chrome: &Surface<Previews>| {
        let close = seen(&chrome.runtime, "close-2").expect("it is there");
        close.opacity == 1.0
    };
    assert!(!closes(&chrome));
    chrome.runtime.update(|p, tx| p.enter(At::First, tx));
    chrome.settle();
    chrome.surface_key(overview::preview_key, Key::Right, false);
    assert_eq!(chrome.focused(), "preview-2");
    assert!(closes(&chrome));
    assert_eq!(chrome.press(Key::Enter), does(Do::Raise(2)));

    // Past them when there is none.
    let went = listen(&chrome.runtime.state.keys);
    chrome.runtime.state.session = Arc::new(session());
    chrome.runtime.update(|p, tx| p.enter(At::First, tx));
    assert_eq!(*went.lock().unwrap(), [(Place::Dash, At::First)]);
}

#[test]
fn a_folder_opens_and_starts_its_apps() {
    let mut grid = grid(with_folder(12));
    assert!(grid.read().contains("Tools"));
    assert_eq!(
        grid.click("folder-tools"),
        does(Do::OpenFolder("tools".into()))
    );

    let mut s = with_folder(12);
    s.launcher.folder = Some("tools".into());
    let mut sheet = sheet(s);
    assert_eq!(sheet.click("app-app00"), [Cmd::OpenApp(id(0))]);
    sheet.click("dot-1");
    assert_eq!(sheet.click("app-app11"), [Cmd::OpenApp(id(11))]);
    // Beside the folder.
    sheet.runtime.pointer_move(20.0, 400.0);
    sheet.runtime.pointer_down(20.0, 400.0);
    assert_eq!(sheet.drop((20.0, 400.0)), does(Do::CloseFolder));
    assert_eq!(sheet.press(Key::Escape), does(Do::CloseFolder));
}

#[test]
fn a_folder_that_closes_gives_the_keyboard_back_to_its_icon() {
    let mut s = with_folder(3);
    (s.overview, s.app_grid) = (true, true);
    let mut open = s.clone();
    open.launcher.folder = Some("tools".into());
    let mut grid = grid(open);
    grid.runtime.update(|g, tx| {
        g.set(Arc::new(s));
        if let Some(key) = g.returning() {
            tx.focus_when_shown(key, true);
        }
    });
    grid.settle();
    let at = Arc::new(Mutex::new(None));
    let seen = at.clone();
    grid.runtime
        .update(move |_, tx| *seen.lock().unwrap() = tx.focused().map(str::to_owned));
    let at = at.lock().unwrap().clone().unwrap_or_default();
    assert!(at.ends_with("folder-tools"), "the keyboard is on {at:?}");
}

#[test]
fn the_keyboard_is_at_the_folder_again_when_it_closes() {
    let mut grid = grid(with_folder(12));
    grid.runtime.update(|_, tx| tx.focus("folder-tools", true));
    grid.settle();
    for folder in [Some("tools".to_owned()), None] {
        let mut s = with_folder(12);
        s.launcher.folder = folder;
        grid.runtime.update(|g, _| {
            g.set(Arc::new(s));
        });
        grid.settle();
        assert_eq!(grid.focused(), "folder-tools");
    }
}

#[test]
fn a_folder_gets_another_name() {
    let mut s = with_folder(3);
    s.launcher.folder = Some("tools".into());
    let mut sheet = sheet(s);
    sheet.click("rename");
    // Leaves the field, not the folder.
    assert_eq!(sheet.press(Key::Escape), []);
    sheet.click("rename");
    sheet.press(Key::Text("Work".into()));
    let named = Do::RenameFolder("tools".into(), "Work".into());
    assert_eq!(sheet.press(Key::Enter), does(named));
}

#[test]
fn a_secondary_press_opens_the_menu_of_an_app() {
    let mut grid = grid(many());
    let (x, y) = grid.at("app-app00");
    let top = app_grid::top((1280.0, 800.0));
    match &grid.secondary("app-app00")[..] {
        [Cmd::Launcher(Do::Menu(app, at))] => {
            assert_eq!((app.as_str(), at.side), ("app00", app_menu::Side::Beside));
            let [left, above, width, height] = at.icon;
            assert_eq!((left + width / 2.0, above + height / 2.0), (x, y + top));
        }
        other => panic!("{other:?}"),
    }
    match &dash(session()).secondary("dash-calc")[..] {
        [Cmd::Launcher(Do::Menu(app, at))] => {
            assert_eq!((app.as_str(), at.side), ("calc", app_menu::Side::Above));
            // Where it is on the screen, not in the dash.
            let (width, _) = overview::dash_size(&session());
            assert_eq!(at.icon[0], ((1280.0 - width) / 2.0).floor() + 12.0);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_menu_is_used_with_the_keyboard_and_the_pointer() {
    let mut s = session();
    s.launcher.menu = Some(Menu {
        app: "calc".into(),
        rows: vec![
            Row::Item("New Window".into(), Command::NewWindow),
            Row::Line,
            Row::Item("Unpin".into(), Command::TogglePin),
        ],
        at: Anchor {
            on: Spot::primary((1280.0, 800.0)),
            icon: [600.0, 700.0, 76.0, 76.0],
            what: crate::zoom::What::Tile(96.0),
            side: app_menu::Side::Above,
            keyboard: true,
        },
    });
    let mut sheet = sheet(s);
    assert_eq!(sheet.click("menu-0"), does(Do::Choose(Command::NewWindow)));
    sheet.surface_key(sheet::key, Key::Down, false);
    sheet.surface_key(sheet::key, Key::Down, false);
    let chosen = sheet.press(Key::Enter);
    assert!(
        [Command::NewWindow, Command::TogglePin]
            .map(|c| does(Do::Choose(c)).to_vec())
            .contains(&chosen),
        "{chosen:?}",
    );
    let read = sheet.read();
    assert!(
        read.contains("menu-item") && read.contains("Unpin"),
        "{read}"
    );
    assert_eq!(sheet.press(Key::Escape), does(Do::CloseMenu));
}

#[test]
fn the_dock_shows_the_windows_of_an_app() {
    let mut s = session();
    s.overview = false;
    let on = Spot::primary(s.screen);
    s.dock = Some(dock::View::alone(dock::Prefs::default(), on.clone()));
    let sent = dash(s.clone()).click("dash-editor");
    // The pointer comes onto it first.
    let [_, Cmd::Dock(dock::Do::Click { app, plain, at, .. })] = sent.as_slice() else {
        panic!("{sent:?}");
    };
    assert_eq!((app.as_str(), *plain, &at.on), ("editor", true, &on));
    assert_eq!(at.side, app_menu::Side::Above);
    // The icon is in the dock, at the bottom of the screen.
    assert!(at.icon[1] > 700.0 && at.icon[3] < 92.0, "{:?}", at.icon);

    s.launcher.previews = Some(dock_previews::Open {
        id: 1,
        windows: dock_previews::windows(app, &s.windows),
        app: app.clone(),
        at: at.clone(),
        overview: false,
    });
    let mut sheet = sheet(s);
    let scrolls = |c: &Cmd| matches!(c, Cmd::Launcher(Do::PreviewsScrolled(1, [0.0, 0.0])));
    assert!(sheet.commands().iter().all(scrolls));
    let read = sheet.read();
    for name in ["Windows", "Two", "Close Two"] {
        assert!(read.contains(&format!("\"{name}\"")), "{name}: {read}");
    }
    assert_eq!(sheet.click("window-2"), does(Do::Preview(2)));
    assert_eq!(sheet.click("close-2"), [Cmd::CloseWindow(2)]);
    // On from the button that was pressed, around to the first window's.
    sheet.surface_key(sheet::key, Key::Right, false);
    assert_eq!(sheet.focused(), "close-1");
    sheet.surface_key(sheet::key, Key::Tab, false);
    assert_eq!(sheet.focused(), "window-2");
    assert_eq!(sheet.press(Key::Escape), does(Do::ClosePreviews));
}

/// The compositor draws each picture in the middle of its window's place in the menu, however far
/// that is scrolled and whichever way the user reads.
#[test]
fn window_previews_are_where_the_menu_has_room_for_them() {
    for (rtl, side) in [
        (false, app_menu::Side::Above),
        (true, app_menu::Side::Above),
        (true, app_menu::Side::Beside),
    ] {
        crate::direction::FORCED.set(Some(rtl));
        let mut s = session();
        let window = |id: u64| (id, format!("Window {id}"));
        let open = dock_previews::Open {
            id: 1,
            app: "editor".into(),
            at: Anchor {
                on: Spot::primary(s.screen),
                icon: [600.0, 700.0, 60.0, 60.0],
                what: crate::zoom::What::Icon(48.0),
                side,
                keyboard: true,
            },
            windows: (1..=8).map(window).collect(),
            overview: false,
        };
        s.launcher.previews = Some(open.clone());
        let mut sheet = sheet(s);
        let mut scroll = [0.0; 2];
        for (to, tabs) in [("window-1", 0), ("window-7", 12)] {
            for _ in 0..tabs {
                sheet.surface_key(sheet::key, Key::Tab, false);
            }
            assert_eq!(sheet.focused(), to);
            for cmd in sheet.commands() {
                if let Cmd::Launcher(Do::PreviewsScrolled(1, at)) = cmd {
                    scroll = at;
                }
            }
            let frames = open.frames(scroll, 1.0);
            assert!(frames.len() >= 3, "{frames:?}");
            let there = frames.iter().any(|f| to == format!("window-{}", f.window));
            assert!(there, "{rtl} {side:?} {to} {scroll:?} {frames:?}");
            for f in frames {
                let [x, y, w, _] = sheet.drawn(&format!("window-{}", f.window)).unwrap();
                let (dx, dy) = (f.x as f32 - x, f.y as f32 - y);
                assert!(
                    (dx - 12.0).abs() <= 1.0 && (dy - 12.0).abs() <= 1.0,
                    "{rtl} {f:?} {x} {y}"
                );
                assert_eq!(w, 274.0);
            }
        }
        assert_ne!(scroll, [0.0; 2]);
        crate::direction::FORCED.set(None);
    }
}

fn found() -> Session {
    let hit = |id: &str, name: &str| Hit {
        id: id.into(),
        name: name.into(),
        about: Some("A setting".into()),
        icon: None,
    };
    let mut s = session();
    s.searching = true;
    s.launcher.results = Same::new(vec![Section {
        program: Program::App(3),
        app: "calc".into(),
        icon: None,
        hits: vec![hit("one", "Colour"), hit("two", "Cursor")],
    }]);
    s
}

#[test]
fn what_programs_find_comes_after_the_apps() {
    let size = overview::search_size(&found());
    assert!(size.1 > overview::results_height());
    let make = |session, cmds| {
        let mut search = Search::new(cmds, Keys::default());
        search.set(session);
        search
    };
    let mut search = Surface::new(make, overview::search, size, found());
    search.runtime.update(Search::focus);
    search.settle();
    // "c" would also find Take a Screenshot by its keyword "capture", after the app.
    for key in ["c", "a", "l"] {
        search.press(Key::Text(key.into()));
    }
    search.commands();
    // Past the one app and then the first of them.
    search.press(Key::Down);
    search.press(Key::Down);
    assert_eq!(
        search.press(Key::Enter),
        does(Do::Result(Program::App(3), "two".into()))
    );
    search.press(Key::Up);
    search.press(Key::Up);
    assert_eq!(search.press(Key::Enter), [Cmd::OpenApp("calc".into())]);
    assert_eq!(
        search.click("result-1"),
        does(Do::Result(Program::App(3), "two".into()))
    );
    assert_eq!(search.click("more-3"), does(Do::More(3)));
}

#[test]
fn long_results_end_above_the_dash() {
    let mut s = found();
    s.screen = (1366.0, 768.0);
    let section = s.launcher.results[0].clone();
    s.launcher.results = Same::new(vec![section; 12]);
    let top = crate::dash::layout(&s, false).at[1];
    let bottom = crate::panel::panel_height() + overview::search_size(&s).1;
    assert!(bottom <= top, "{bottom} is past {top}");
}

#[test]
fn the_dash_is_put_in_another_order() {
    let mut s = session();
    s.favorites = vec!["calc".into(), "editor".into()];
    let mut dash = dash(s);
    let start = dash.at("dash-calc");
    dash.drag("dash-editor", &[start]);
    assert_eq!(
        dash.runtime.state.drag.held.as_ref().unwrap().target,
        Some(Target::Dash(0))
    );
    assert_eq!(dash.drop(start), does(Do::Pin("editor".into(), Some(0))));

    // On Show Apps it is let go of.
    let apps = dash.at("show-apps");
    dash.drag("dash-calc", &[apps]);
    assert_eq!(dash.drop(apps), does(Do::Unpin("calc".into())));

    // A short way is a press.
    let (x, y) = dash.at("dash-calc");
    let near = (x + 6.0, y);
    dash.drag("dash-calc", &[near]);
    assert_eq!(dash.drop(near), [Cmd::OpenApp("calc".into())]);
}

#[test]
fn the_dash_makes_room() {
    let mut dash = dash(session());
    let (width, _) = dash.runtime.state.size();
    dash.runtime.update(|d, _| d.over = Some(Target::Dash(1)));
    dash.settle();
    assert_eq!(dash.runtime.state.size().0, width + adw::shell::DASH_ICON);
    assert!(dash.runtime.find("dash-room").is_some());
    dash.runtime.update(|d, _| d.over = Some(Target::Unpin));
    dash.settle();
    assert!(dash.read().contains("Unpin"));
}

#[test]
fn all_of_show_apps_unpins_while_the_dash_has_room_open() {
    for extended in [None, Some(false), Some(true)] {
        let mut s = session();
        s.favorites = vec!["calc".into(), "editor".into()];
        if let Some(extended) = extended {
            let prefs = dock::Prefs {
                extended,
                ..dock::Prefs::default()
            };
            s.dock = Some(dock::View::alone(prefs, Spot::primary(s.screen)));
        }
        let mut dash = dash(s);
        // A favourite is held, and the dash has made room for it.
        let start = dash.at("dash-calc");
        dash.drag("dash-editor", &[start]);
        dash.settle();
        let state = &dash.runtime.state;
        let target = &state.drag.held.as_ref().unwrap().target;
        assert!(matches!(target, Some(Target::Dash(_))));
        let over = Some(Target::Dash(0));
        dash.runtime.update(|d, tx| d.aim(over, tx));
        dash.settle();
        let state = &dash.runtime.state;
        // Its surface gets as long as that, as the compositor would make it.
        let size = state.size();
        dash.runtime.set_viewport(size, 1.0);
        dash.settle();
        let state = &dash.runtime.state;
        let held = state.drag.held.as_ref().unwrap();
        let [x, y, width, height] = dash.drawn("show-apps").unwrap();
        let [left, top, ..] = state.layout().at;
        let target = |x: f32| {
            let at = state.on().out([left + x, top + y + height / 2.0]);
            crate::drag::dash_at(&state.session, held, at)
        };
        for i in 0..width as u32 {
            let along = x + i as f32 + 0.5;
            assert_eq!(target(along), Some(Target::Unpin), "{extended:?} at {i}");
        }
        // An item has 2 px at each side of what it draws.
        assert_ne!(target(x - 3.0), Some(Target::Unpin), "{extended:?}");
    }
}

#[test]
fn apps_are_dragged_in_the_grid() {
    let mut grid = grid(with_folder(2));
    let (from, to) = (grid.at("app-app03"), grid.at("app-app05"));
    let folder = grid.at("folder-tools");
    // Its icon goes on another one, beside it, and on a folder.
    grid.drag("app-app03", &[from, to]);
    assert_eq!(grid.drop(to), does(Do::Into(id(3), Item::App(id(5)))));
    let beside = (to.0 + 50.0, to.1);
    grid.drag("app-app03", &[beside]);
    let before = grid.at("app-app04");
    // They move aside after a while, and stay there.
    for _ in 0..30 {
        grid.runtime.frame(0.05);
    }
    let after = grid.at("app-app04");
    assert!(after != before, "{after:?} {before:?}");
    let order = |cmds: Vec<Cmd>| match &cmds[..] {
        [Cmd::Launcher(Do::Arrange(pages))] => pages.concat(),
        other => panic!("{other:?}"),
    };
    let order = order(grid.drop(beside));
    let at = |n| order.iter().position(|i| *i == id(n) + ".desktop").unwrap();
    assert!(at(4) < at(5) && at(5) < at(3), "{order:?}");
    grid.drag("app-app03", &[folder]);
    let onto = Item::Folder(self::folder(2));
    // The new order is kept as well.
    let cmds = grid.drop(folder);
    assert!(matches!(&cmds[..], [Cmd::Launcher(Do::Arrange(_)), _]));
    assert_eq!(cmds[1..], does(Do::Into(id(3), onto)));

    // Down to the dash, which is under the grid's surface.
    let screen = (1280.0, 800.0);
    let dash = (590.0, screen.1 - 60.0 - app_grid::top(screen));
    let mut s = session();
    s.favorites = vec!["calc".into()];
    let mut grid = self::grid(s);
    grid.drag("app-editor", &[dash]);
    assert!(matches!(
        &grid.drop(dash)[..],
        [Cmd::Launcher(Do::Pin(app, Some(_)))] if app == "editor"
    ));
}

#[test]
fn a_drag_at_the_side_turns_the_page() {
    let mut grid = grid(many());
    let from = grid.at("app-app03");
    let edge = (1275.0, 200.0);
    grid.drag("app-app03", &[(from.0 + 20.0, from.1), edge]);
    assert_eq!(grid.runtime.state.page, 1);
    // What is dragged can still be let go on the page it came to.
    let to = grid.at("app-app25");
    grid.runtime.pointer_move(to.0, to.1);
    grid.settle();
    assert_eq!(grid.drop(to), does(Do::Into(id(3), Item::App(id(25)))));
}

#[test]
fn an_app_is_dragged_out_of_a_folder() {
    let mut s = with_folder(3);
    s.launcher.folder = Some("tools".into());
    let mut sheet = sheet(s);
    let out = (100.0, 400.0);
    sheet.drag("app-app01", &[out]);
    let out_of = Do::Out("tools".into(), id(1));
    assert_eq!(
        sheet.drop(out),
        [Cmd::Launcher(Do::CloseFolder), Cmd::Launcher(out_of)],
    );
}

#[test]
fn a_folder_starts_over_each_time_it_opens() {
    let mut s = with_folder(12);
    s.launcher.folder = Some("tools".into());
    let s = std::sync::Arc::new(s);
    let cmds = Cmds(async_channel::unbounded().0, async_channel::unbounded().0);
    let mut sheet = Sheet::new(cmds, Links::default());
    assert_eq!(sheet.set(s.clone()).as_deref(), Some("rename"));
    sheet.shown = true;
    assert_eq!(sheet.set(s.clone()), None, "it is open already");
    sheet.page = 1;
    sheet.shown = false;
    assert_eq!(sheet.set(s).as_deref(), Some("rename"));
    assert_eq!(sheet.page, 0);
}

#[test]
fn the_surface_of_a_menu_goes_by_its_app() {
    let mut s = session();
    let app = s.apps[0].clone();
    s.launcher.menu = Some(Menu {
        app: app.id,
        rows: Vec::new(),
        at: Anchor {
            on: Spot::primary((1280.0, 800.0)),
            icon: [0.0; 4],
            what: crate::zoom::What::Tile(96.0),
            side: app_menu::Side::Beside,
            keyboard: true,
        },
    });
    assert_eq!(sheet(s).runtime.state.title(), app.name);
    let mut s = with_folder(3);
    s.launcher.folder = Some("tools".into());
    assert_eq!(sheet(s).runtime.state.title(), "App Folder");
}

#[test]
fn an_app_counts_on_its_icon() {
    let marks = Marks {
        count: 7,
        count_visible: true,
        progress: 0.5,
        progress_visible: true,
        urgent: true,
    };
    let mut s = session();
    s.marks.insert("calc".into(), marks);
    let read = dash(s).read();
    assert!(
        read.contains("Calculator, 7 unread notifications"),
        "{read}"
    );
}

#[test]
fn a_drag_that_ends_elsewhere_puts_everything_back() {
    let mut grid = grid(with_folder(2));
    let (to, before) = (grid.at("app-app05"), grid.at("app-app04"));
    grid.drag("app-app03", &[(to.0 + 50.0, to.1)]);
    for _ in 0..30 {
        grid.runtime.frame(0.05);
    }
    assert!(grid.runtime.state.moved.is_some());
    // Above the grid.
    let away = (640.0, -20.0);
    grid.runtime.pointer_move(away.0, away.1);
    grid.settle();
    assert_eq!(grid.drop(away), []);
    assert_eq!(grid.at("app-app04"), before);
}

#[test]
fn pages_go_with_the_fingers() {
    let mut grid = grid(many());
    let mut swipe = |dx: f32, phase| {
        let mut wheel = WheelEvent::default();
        (wheel.x, wheel.y, wheel.dx) = (640.0, 200.0, dx);
        (wheel.precise, wheel.phase) = (true, phase);
        grid.runtime.wheel_event(wheel);
        grid.runtime.frame(0.01);
        (grid.at("app-app00").0, grid.runtime.state.page)
    };
    let (start, _) = swipe(0.0, GesturePhase::Began);
    assert_eq!(swipe(-300.0, GesturePhase::Moved), (start - 300.0, 0));
    assert_eq!(swipe(-400.0, GesturePhase::Moved), (start - 700.0, 0));
    assert_eq!(swipe(0.0, GesturePhase::Ended).1, 1);
}

/// A finger that comes down at `from`, rests, goes by each of these a hundredth of a second, and
/// lifts.
fn finger<T: 'static>(s: &mut Surface<T>, from: (f32, f32), rest: f32, moves: &[(f32, f32)]) {
    let ((mut x, mut y), mut time) = (from, 5.0);
    s.runtime.touch(1, TouchPhase::Started, x, y, time);
    s.runtime.frame(rest.into());
    time += f64::from(rest);
    for (dx, dy) in moves {
        (x, y, time) = (x + dx, y + dy, time + 0.01);
        s.runtime.touch(1, TouchPhase::Moved, x, y, time);
        s.runtime.frame(0.01);
    }
    s.runtime.touch(1, TouchPhase::Ended, x, y, time);
    s.settle();
}

const LEFT: [(f32, f32); 5] = [(-30.0, 2.0); 5];
const RIGHT: [(f32, f32); 5] = [(30.0, 2.0); 5];

#[test]
fn a_finger_on_the_screen_turns_pages() {
    let mut grid = grid(many());
    // On an app, on nothing, on an arrow and on a dot.
    let app = grid.at("app-app03");
    let bare = (app.0 + 62.0, app.1);
    for (from, moves, page) in [
        (app, LEFT, 1),
        (bare, LEFT, 2),
        (bare, LEFT, 2),
        (grid.at("dot-0"), RIGHT, 1),
        (grid.at("next-page"), RIGHT, 0),
    ] {
        finger(&mut grid, from, 0.01, &moves);
        assert_eq!((grid.runtime.state.page, grid.commands()), (page, vec![]));
        assert!(grid.runtime.state.drag.held.is_none());
    }
    // It has the pages, and a short way back takes them to where they were.
    let (x, y) = grid.at("app-app00");
    grid.runtime.touch(1, TouchPhase::Started, x, y, 9.0);
    grid.runtime.touch(1, TouchPhase::Moved, x - 100.0, y, 9.1);
    grid.runtime.frame(0.01);
    assert_eq!(grid.at("app-app00").0, x - 100.0);
    grid.runtime.touch(1, TouchPhase::Cancelled, x, y, 9.2);
    grid.settle();
    assert_eq!((grid.runtime.state.page, grid.at("app-app00").0), (0, x));
    // Down is no way to another page.
    finger(&mut grid, bare, 0.01, &[(2.0, 30.0), (-60.0, 0.0)]);
    assert_eq!(grid.runtime.state.page, 0);
    // A mouse doesn't turn them.
    grid.drag("next-page", &[(bare.0 - 300.0, bare.1)]);
    grid.drop(bare);
    assert_eq!(grid.runtime.state.page, 0);
}

#[test]
fn a_finger_still_starts_apps_opens_menus_and_carries_apps() {
    let mut grid = grid(many());
    let at = grid.at("app-app03");
    finger(&mut grid, at, 0.05, &[]);
    assert_eq!(grid.commands(), [Cmd::OpenApp(id(3))]);
    finger(&mut grid, at, 0.6, &[]);
    let sent = grid.commands();
    assert!(
        matches!(&sent[..], [Cmd::Launcher(Do::Menu(app, _))] if *app == id(3)),
        "{sent:?}"
    );
    // After a rest, or up and down at once: beside the app after the next one.
    let (_, y) = grid.at("app-app05");
    let to = grid.at("app-app05").0 - at.0 + 50.0;
    for (rest, moves) in [
        (0.3, [(20.0, 0.0), (to - 20.0, y - at.1)]),
        (0.01, [(0.0, 20.0), (to, y - at.1 - 20.0)]),
    ] {
        let mut grid = self::grid(many());
        finger(&mut grid, at, rest, &moves);
        let sent = grid.commands();
        let [Cmd::Launcher(Do::Arrange(pages))] = &sent[..] else {
            panic!("{sent:?}");
        };
        assert_eq!(pages[0][5], "app03.desktop");
        assert_eq!(grid.runtime.state.page, 0);
    }
}

#[test]
fn a_finger_turns_the_pages_of_a_folder() {
    let mut s = with_folder(12);
    s.launcher.folder = Some("tools".into());
    let mut sheet = sheet(s);
    let app = sheet.at("app-app04");
    for from in [app, (app.0 + 78.0, app.1)] {
        finger(&mut sheet, from, 0.01, &LEFT);
        assert_eq!((sheet.runtime.state.page, sheet.commands()), (1, vec![]));
        finger(&mut sheet, from, 0.01, &RIGHT);
        assert_eq!((sheet.runtime.state.page, sheet.commands()), (0, vec![]));
    }
    finger(&mut sheet, app, 0.05, &[]);
    assert_eq!(sheet.commands(), [Cmd::OpenApp(id(4))]);
    // Out of the folder after a rest.
    finger(&mut sheet, app, 0.3, &[(-20.0, 0.0), (-550.0, 0.0)]);
    let out = Do::Out("tools".into(), id(4));
    assert_eq!(sheet.commands(), [Do::CloseFolder, out].map(Cmd::Launcher));
}

fn seen<T: 'static>(rt: &Runtime<T>, key: &str) -> Option<rune::ElementInfo> {
    let mut all = rt.elements().into_iter();
    all.find(|e| e.key.as_deref() == Some(key))
}

/// Rune draws what has another size once more, 0.1 seconds after its motion.
fn rests<T: 'static>(rt: &mut Runtime<T>) -> bool {
    (0..6).any(|_| !rt.frame(0.02))
}

/// Has the grid come or go as the surfaces do.
fn turns(s: &mut Surface<Grid>, on: bool, way: GridWay) {
    s.runtime.update(move |g, tx| {
        g.moves(on, way, tx.clock());
        g.shown = on;
        tx.animated();
    });
    s.runtime.frame(0.0);
}

/// How far down the grid is, and how much of it can be seen.
fn drawn(s: &Surface<Grid>) -> (f32, f32) {
    let pages = seen(&s.runtime, "pages").expect("it is there");
    (pages.rect[1], pages.opacity)
}

#[test]
fn the_grid_slides_below_the_screen_and_back() {
    let mut s = grid(many());
    let away = app_grid::height((1280.0, 800.0)) + app_grid::BOTTOM;
    turns(&mut s, false, GridWay::Apps);
    s.runtime.frame(0.125);
    // Clutter's ease-out-sine is 71% there after half of the time.
    let (down, seen_) = drawn(&s);
    assert!((down / away - 0.707).abs() < 0.02, "{down} of {away}");
    assert_eq!(seen_, 1.0);
    // It turns round where it is.
    turns(&mut s, true, GridWay::Apps);
    assert!((drawn(&s).0 - down).abs() < 1.0, "it jumps");
    s.runtime.frame(0.26);
    assert!(rests(&mut s.runtime), "it is drawn after its end");
    assert_eq!(drawn(&s), (0.0, 1.0));
    turns(&mut s, false, GridWay::Apps);
    s.runtime.frame(0.26);
    assert!(rests(&mut s.runtime), "it is drawn after its end");
    assert!((drawn(&s).0 - away).abs() < 1.0);
    // Nothing of it is left once its surface is gone.
    s.runtime.update(|g, tx| {
        g.hidden();
        tx.instant();
    });
    s.runtime.frame(0.0);
    assert!(seen(&s.runtime, "pages").is_none());
}

#[test]
fn the_grid_only_fades_for_a_search() {
    let mut s = grid(many());
    turns(&mut s, false, GridWay::Search);
    s.runtime.frame(0.05);
    let (down, faint) = drawn(&s);
    assert_eq!(down, 0.0);
    assert!((0.4..0.9).contains(&faint), "{faint}");
    s.runtime.frame(0.21);
    assert!(rests(&mut s.runtime), "it is drawn after its end");
    // It comes back, and doesn't get brighter when it is sent away half-way.
    turns(&mut s, true, GridWay::Search);
    s.runtime.frame(0.05);
    let half = drawn(&s).1;
    assert!((0.1..0.6).contains(&half), "{half}");
    turns(&mut s, false, GridWay::Apps);
    s.runtime.frame(0.05);
    assert!(drawn(&s).0 > 0.0 && drawn(&s).1 < half + 0.01);
}

#[test]
fn the_grid_fades_where_nothing_is_to_move() {
    shell::set_look(shell::Look {
        fades_only: true,
        ..shell::Look::default()
    });
    let mut s = grid(many());
    turns(&mut s, false, GridWay::Apps);
    // Rune ends such a fade within 180 ms.
    s.runtime.frame(0.08);
    let (down, faint) = drawn(&s);
    shell::set_look(shell::Look::default());
    assert_eq!(down, 0.0);
    assert!((0.05..0.95).contains(&faint), "{faint}");
}

#[test]
fn the_grid_follows_fingers() {
    let mut s = grid(many());
    s.runtime.update(|g, _| g.shown = false);
    // It is where the fingers are, without a motion of its own.
    let away = app_grid::height((1280.0, 800.0)) + app_grid::BOTTOM;
    for part in [0.25, 0.75] {
        s.runtime.update(move |g, tx| {
            g.pull = Some((part, 0.0));
            tx.instant();
        });
        s.runtime.frame(0.0);
        let (down, seen_) = drawn(&s);
        assert!((down - (1.0 - part) * away).abs() < 1.0, "{down}");
        assert_eq!(seen_, 1.0);
    }
    // They let go, and it goes on for as long as the compositor says.
    s.runtime.update(|g, tx| {
        (g.pull, g.shown) = (Some((1.0, 0.2)), true);
        tx.animated();
    });
    s.runtime.frame(0.0);
    s.runtime.frame(0.05);
    let down = drawn(&s).0;
    assert!(down > 1.0 && down < 0.24 * away, "{down}");
    s.runtime.frame(0.16);
    assert!(rests(&mut s.runtime));
    assert_eq!(drawn(&s).0, 0.0);
}

#[test]
fn a_folder_starts_at_its_icon() {
    let mut s = with_folder(5);
    s.launcher.folder = Some("tools".into());
    let mut sheet = sheet(s);
    sheet.runtime.update(|s, tx| {
        s.shown = false;
        tx.animated();
    });
    sheet.runtime.frame(0.0);
    sheet.runtime.frame(0.05);
    let card = seen(&sheet.runtime, "card").unwrap();
    assert!((0.05..0.95).contains(&card.opacity), "{}", card.opacity);
    assert!((0.15..0.95).contains(&card.scale), "{}", card.scale);
    sheet.runtime.frame(0.16);
    assert!(rests(&mut sheet.runtime), "it is drawn after its end");
    let card = seen(&sheet.runtime, "card").unwrap();
    let screen = sheet.runtime.state.session.screen;
    let (x, y) = app_grid::cell_at(0, sheet.runtime.state.session.launcher.columns, screen.0);
    assert!(
        (card.rect[0] - x).abs() < 1.0,
        "{:?} and not {x}",
        card.rect
    );
    assert!((card.rect[1] - y - app_grid::top(screen)).abs() < 1.0);
}

#[test]
fn apps_make_room_in_the_dash_and_close_the_gap() {
    let with = |favorites: &[&str]| {
        let favorites = favorites.iter().map(|f| f.to_string()).collect();
        Arc::new(Session {
            favorites,
            ..session()
        })
    };
    let both = with(&["calc", "editor"]);
    let mut dash = dash((*both).clone());
    dash.runtime
        .update(|d, tx| assert!(!d.set(both.clone(), tx)));
    let set = |dash: &mut Surface<Dash>, s: Arc<Session>| {
        dash.runtime.update(|d, tx| {
            d.set(s, tx);
        });
        dash.runtime.frame(0.0);
        dash.runtime.update(|d, tx| d.places.come(tx));
        dash.runtime.frame(0.0);
        assert!(dash.runtime.frame(0.05), "nothing moves");
    };
    let at = |dash: &Surface<Dash>, key: &str| dash.drawn(key).map(|rect| rect[0]);
    // How far Show Apps is from the first one: it doesn't matter where the surface is.
    let long =
        |dash: &Surface<Dash>, first| at(dash, "show-apps").unwrap() - at(dash, first).unwrap();
    let rest = |dash: &mut Surface<Dash>| {
        for _ in 0..30 {
            dash.runtime.frame(0.01);
        }
        dash.runtime.update(|d, tx| {
            let done = d.places.done(tx);
            assert!(done || !d.places.moving(), "it doesn't end");
        });
        dash.settle();
    };
    let two = long(&dash, "dash-editor");
    let whole = long(&dash, "dash-calc");
    set(&mut dash, with(&["editor"]));
    let between = long(&dash, "dash-calc");
    assert!(dash.drawn("dash-calc").is_some());
    rest(&mut dash);
    assert!(dash.drawn("dash-calc").is_none());
    assert_eq!(long(&dash, "dash-editor"), two);
    let part = |between: f32| (between - two) / (whole - two);
    // Ease-out-quad is at 44% after a quarter of the time.
    assert!(
        (0.4..0.7).contains(&part(between)),
        "{two}, {between}, {whole}"
    );
    // And back.
    set(&mut dash, with(&["calc", "editor"]));
    let between = long(&dash, "dash-calc");
    rest(&mut dash);
    assert_eq!(long(&dash, "dash-calc"), whole);
    assert!(
        (0.3..0.6).contains(&part(between)),
        "{two}, {between}, {whole}"
    );
}

#[path = "mirrored.rs"]
mod mirrored;
