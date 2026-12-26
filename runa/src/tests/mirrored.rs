//! The overview and the window switcher for languages that are read from right to left.

use super::*;
use crate::app_menu::Side;
use crate::direction::Mirrored;
use crate::dock::{Prefs, View as Dock};
use crate::spot::Spot;
use rune::ScreenEdge;

fn presented<T>(surface: &Surface<T>, key: &str) -> [f32; 4] {
    surface.runtime.presented(key).expect(key).0
}

/// Whether two rectangles are each other's mirror image in a surface of this width.
fn mirrors(a: [f32; 4], b: [f32; 4], width: f32) -> bool {
    (a[0] - (width - b[0] - b[2])).abs() <= 1.0 && a[1..] == b[1..]
}

#[test]
fn the_app_grid_starts_at_the_right() {
    let keys = ["app-app00", "app-app07", "app-app08", "dot-0", "next-page"];
    let plain = grid(many());
    let plain = keys.map(|key| presented(&plain, key));
    let _mirrored = Mirrored::new();
    let mut grid = grid(many());
    for (a, key) in plain.into_iter().zip(keys) {
        let b = presented(&grid, key);
        assert!(mirrors(a, b, 1280.0), "{key}: {a:?} {b:?}");
    }
    assert!(grid.at("app-app00").0 > 1000.0 && grid.at("next-page").0 < 100.0);

    // The next page comes from the left.
    let before = grid.at("app-app24").0;
    assert!(before < 0.0);
    grid.click("next-page");
    assert!(grid.at("app-app24").0 > 1000.0);
    grid.click("previous-page");

    grid.runtime.update(|g, tx| g.enter(At::First, tx));
    grid.settle();
    grid.surface_key(app_grid::key, Key::Left, false);
    assert_eq!(grid.focused(), "app-app01");
    grid.surface_key(app_grid::key, Key::Right, false);
    assert_eq!(grid.focused(), "app-app00");
    grid.surface_key(app_grid::key, Key::Tab, false);
    assert_eq!(grid.focused(), "app-app01");
}

#[test]
fn fingers_take_the_pages_with_them() {
    let swipe = |grid: &mut Surface<Grid>, dx| {
        let mut wheel = WheelEvent::default();
        (wheel.x, wheel.y, wheel.dx) = (640.0, 200.0, dx);
        (wheel.precise, wheel.phase) = (true, GesturePhase::Moved);
        grid.runtime.wheel_event(wheel);
        grid.settle();
        grid.at("app-app00").0
    };
    let _mirrored = Mirrored::new();
    let mut grid = grid(many());
    let before = grid.at("app-app00").0;
    // To the right, where the first page goes.
    assert!((swipe(&mut grid, 200.0) - before - 200.0).abs() < 1.0);
    swipe(&mut grid, 500.0);
    let mut wheel = WheelEvent::default();
    (wheel.x, wheel.y) = (640.0, 200.0);
    (wheel.precise, wheel.phase) = (true, GesturePhase::Ended);
    grid.runtime.wheel_event(wheel);
    grid.settle();
    assert_eq!(grid.runtime.state.page, 1);
}

#[test]
fn an_app_is_put_where_it_is_let_go() {
    let _mirrored = Mirrored::new();
    let mut grid = grid(many());
    // Between the third and the fourth from the right.
    let (third, fourth) = (grid.at("app-app02"), grid.at("app-app03"));
    assert!(fourth.0 < third.0);
    let to = ((third.0 + fourth.0) / 2.0, third.1);
    grid.drag("app-app00", &[(to.0 + 20.0, to.1), to]);
    let sent = grid.drop(to);
    let [Cmd::Launcher(Do::Arrange(pages))] = &sent[..] else {
        panic!("{sent:?}")
    };
    assert_eq!(pages[0][..4], [1, 2, 0, 3].map(|n| id(n) + ".desktop"));
}

#[test]
fn the_dash_starts_at_the_right() {
    let mut s = session();
    s.favorites = vec!["calc".into(), "editor".into()];
    let width = overview::dash_size(&s).0;
    let keys = ["dash-calc", "dash-editor", "show-apps"];
    let plain = dash(s.clone());
    let plain = keys.map(|key| presented(&plain, key));
    let _mirrored = Mirrored::new();
    let icons = crate::dash::icons(&s);
    let layout = crate::dash::layout(&s, false);
    let mut dash = dash(s);
    for (a, key) in plain.into_iter().zip(keys) {
        let b = presented(&dash, key);
        assert!(mirrors(a, b, width), "{key}: {a:?} {b:?}");
    }
    // Where the compositor lets its windows go, and where drags find it.
    let [x, _, w, _] = presented(&dash, "dash-editor");
    let middle = layout.at[0] + x + w / 2.0;
    let (_, icon) = icons[0];
    assert!((icon[0] + icon[2] / 2.0 - middle).abs() <= 1.0, "{icon:?}");
    let along = layout.along([middle, 750.0]);
    assert!((along - (10.0 + 1.5 * layout.look.item())).abs() <= 1.0);

    dash.runtime.update(|d, tx| d.enter(tx));
    dash.settle();
    dash.surface_key(crate::dash::key, Key::Left, false);
    assert_eq!(dash.focused(), "dash-editor");
}

#[test]
fn the_dots_of_a_dock_stay_at_the_edge_of_the_screen() {
    let mut s = session();
    let left = Prefs {
        edge: ScreenEdge::Left,
        ..Prefs::default()
    };
    s.dock = Some(Dock::alone(left, Spot::primary(s.screen)));
    let marks = |s: &Session| {
        let dash = dash(s.clone());
        let [x, y, w, h] = presented(&dash, "dash-editor");
        let all = dash.runtime.elements().into_iter();
        let small = all.filter(|e| e.rect[2] == 5.0 && e.rect[3] == 5.0);
        let inside = small.filter(|e| e.rect[1] > y && e.rect[1] < y + h);
        let at: Vec<f32> = inside.map(|e| e.rect[0] - x).collect();
        assert!(!at.is_empty() && at.iter().all(|x| *x < w / 2.0), "{at:?}");
        at
    };
    let plain = marks(&s);
    let _mirrored = Mirrored::new();
    assert_eq!(marks(&s), plain);
}

#[test]
fn a_menu_opens_on_the_side_reading_goes_to() {
    let mut s = session();
    let open = |s: &Session| presented(&sheet(s.clone()), "app-menu");
    let menu = |icon| Menu {
        app: "calc".into(),
        rows: vec![Row::Item("New Window".into(), Command::NewWindow)],
        at: Anchor {
            on: Spot::primary((1280.0, 800.0)),
            icon,
            what: crate::zoom::What::Tile(96.0),
            side: Side::Beside,
            keyboard: false,
        },
    };
    s.launcher.menu = Some(menu([600.0, 300.0, 113.0, 113.0]));
    assert!(open(&s)[0] > 713.0);
    let _mirrored = Mirrored::new();
    let [x, _, w, _] = open(&s);
    assert!(x + w < 600.0);
    // And on the other one where there is no room.
    s.launcher.menu = Some(menu([20.0, 300.0, 113.0, 113.0]));
    assert!(open(&s)[0] > 133.0);
}

#[test]
fn a_folder_is_mirrored_and_grows_out_of_its_icon() {
    let mut s = with_folder(12);
    s.launcher.folder = Some("tools".into());
    let _mirrored = Mirrored::new();
    let mut sheet = sheet(s.clone());
    assert!(sheet.at("app-app00").0 > sheet.at("app-app02").0);
    sheet.click("dot-1");
    assert!(sheet.at("app-app09").0 > sheet.at("app-app10").0);
    // It is on its way to where the grid has it.
    let icon = presented(&grid(s), "folder-tools");
    sheet.runtime.update(|s, tx| {
        s.shown = false;
        tx.animated();
    });
    sheet.settle();
    let left = sheet.at("rename").0;
    assert!(
        left > icon[0] - 1.0 && left < icon[0] + icon[2],
        "{left} {icon:?}"
    );
}

#[test]
fn what_is_found_is_mirrored() {
    let mut s = found();
    s.apps = Same::new(vec![app("calc", "Calculator"), app("cal", "Calendar")]);
    let make = |s: Session| {
        let make = |session, cmds| {
            let mut search = Search::new(cmds, Keys::default());
            search.edit = rune::TextEdit::new("cal");
            search.set(session);
            search
        };
        Surface::new(make, overview::search, (980.0, 500.0), s)
    };
    let keys = ["app-calc", "app-cal", "clear-search", "result-0"];
    let plain = make(s.clone());
    let plain = keys.map(|key| presented(&plain, key));
    let _mirrored = Mirrored::new();
    let search = make(s);
    for (a, key) in plain.into_iter().zip(keys) {
        let b = presented(&search, key);
        assert!(mirrors(a, b, 980.0), "{key}: {a:?} {b:?}");
    }
}

#[test]
fn the_switcher_starts_at_the_right() {
    let check = |view: fn(&Popup, &mut Cx<Popup>) -> El, all, keys: [&str; 2]| {
        let make = || {
            let list = popup(view, switching(all));
            keys.map(|key| presented(&list, key))
        };
        let plain = make();
        let _mirrored = Mirrored::new();
        let mirrored = make();
        for (a, b) in plain.into_iter().zip(mirrored) {
            // The surface of the tests is wider than the card.
            assert!(mirrors(a, b, 600.0), "{a:?} {b:?}");
        }
        assert!(plain[0][0] < plain[1][0]);
    };
    check(switcher::view, true, ["switch-1", "switch-2"]);
    check(switcher::windows, false, ["window-1", "window-2"]);
}
