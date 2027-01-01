//! What is said to assistive technology, what the keyboard reaches, and how the look follows the
//! accessibility settings.

use std::sync::Arc;

use adw::shell::{self, Look};
use rune::edit::{Key, KeyEvent};
use rune::{Cx, El, Env, Runtime};

use crate::a11y;
use crate::banner::{self, Banner};
use crate::keynav::Keys;
use crate::notices::{Notice, Styled};
use crate::overview::{self, Search};
use crate::panel::{self, MenuState, Panel};
use crate::popups;
use crate::session::{Access, App, Cmd, Cmds, Same, Session};

type Sent = async_channel::Receiver<Cmd>;

fn surface<T: 'static>(
    make: impl FnOnce(Cmds) -> T,
    view: fn(&T, &mut Cx<T>) -> El,
    size: (f32, f32),
) -> (Runtime<T>, Sent) {
    let (send, sent) = async_channel::unbounded();
    let mut rt = Runtime::new(
        make(Cmds(send, async_channel::unbounded().0)),
        view,
        size,
        Env::new(true, 1.0),
    );
    settle(&mut rt);
    (rt, sent)
}

fn settle<T: 'static>(rt: &mut Runtime<T>) {
    rt.frame(0.0);
    for _ in 0..60 {
        if !rt.frame(1.0 / 60.0) {
            break;
        }
    }
}

fn press<T: 'static>(rt: &mut Runtime<T>, key: Key) {
    rt.key(KeyEvent {
        key,
        mods: Default::default(),
    });
    settle(rt);
}

fn session() -> Session {
    Session {
        screen: (1280.0, 800.0),
        clock: "Wed 13:37".into(),
        workspaces: vec![1],
        active_workspace: 1,
        access: vec![Access::Switch(false); 12],
        ..Session::default()
    }
}

fn menu(
    view: fn(&MenuState, &mut Cx<MenuState>) -> El,
    session: Session,
) -> (Runtime<MenuState>, Sent) {
    let make = |cmds| MenuState {
        session: Arc::new(session),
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
        keyboard: true,
        sender: None,
    };
    surface(make, view, (780.0, 560.0))
}

fn focus<T: 'static>(rt: &mut Runtime<T>, key: &'static str) {
    rt.update(move |_, tx| tx.focus(key, true));
    settle(rt);
}

#[test]
fn arrows_walk_the_top_bar() {
    let make = |cmds| {
        let mut panel = Panel::new(cmds);
        panel.session = Arc::new(Session {
            access_shown: true,
            ..session()
        });
        panel
    };
    let (mut bar, sent) = surface(make, panel::view, (1280.0, 32.0));
    focus(&mut bar, "activities");
    for next in ["clock", "access", "system"] {
        press(&mut bar, Key::Right);
        assert_eq!(bar.presented_focus_key(), Some(next));
    }
    press(&mut bar, Key::Left);
    assert_eq!(bar.presented_focus_key(), Some("access"));
    focus(&mut bar, "activities");
    while let Ok(sent) = sent.try_recv() {
        assert!(matches!(sent, Cmd::ActivitiesAt(..)), "{sent:?}");
    }
    press(&mut bar, Key::Text(" ".into()));
    assert_eq!(sent.try_recv(), Ok(Cmd::ToggleOverview));
    // Escape gives the keyboard back, and the focus ring goes with it.
    bar.state.held = true;
    press(&mut bar, Key::Escape);
    assert!(!bar.state.held);
    assert_eq!(bar.presented_focus_key(), None);
}

#[test]
fn the_accessibility_menu_flips_what_is_there() {
    let mut s = session();
    s.access[0] = Access::Switch(true);
    s.access[1] = Access::Missing;
    s.access[3] = Access::Fixed(true);
    let (mut menu, sent) = menu(a11y::menu, s);
    let read = menu.accessibility_json().to_string();
    for name in [
        "High Contrast",
        "Large Text",
        "Screen Reader",
        "Read Aloud",
        "Color Filter",
    ] {
        assert!(read.contains(name), "{name} is missing from {read}");
    }
    menu.click("access-high-contrast");
    menu.click("access-large-text");
    assert_eq!(sent.try_recv(), Ok(Cmd::FlipAccess(0)));
    assert_eq!(sent.try_recv(), Ok(Cmd::FlipAccess(2)));
    menu.click("access-zoom");
    menu.click("access-screen-reader");
    assert!(sent.try_recv().is_err(), "these can't be changed");
}

#[test]
fn days_can_be_picked_with_the_keyboard() {
    let (mut menu, _sent) = menu(panel::date_menu, session());
    let read = menu.accessibility_json().to_string();
    for name in ["Sunday", "Thursday", "Saturday"] {
        assert!(read.contains(name), "{name} is missing from {read}");
    }
    focus(&mut menu, "day-9");
    press(&mut menu, Key::Down);
    assert_eq!(menu.presented_focus_key(), Some("day-16"));
    press(&mut menu, Key::Right);
    assert_eq!(menu.presented_focus_key(), Some("day-17"));
    press(&mut menu, Key::Text(" ".into()));
    let picked = menu.state.day.expect("a day is picked");
    assert_eq!(picked.weekday(), jiff::civil::Weekday::Wednesday);
    assert_eq!(menu.state.month, 0);
    // The last days of the page are in the next month, and turn it.
    menu.click("day-41");
    settle(&mut menu);
    assert_eq!(menu.state.month, 1);
    menu.click("today");
    settle(&mut menu);
    assert_eq!((menu.state.month, menu.state.day), (0, None));
}

/// Clear is drawn as "Clear" and named as GNOME 51 names it.
#[test]
fn clear_says_what_it_clears() {
    let (menu, _sent) = menu(panel::date_menu, session());
    let read = menu.accessibility_json().to_string();
    assert!(read.contains("\"Clear all notifications\""), "{read}");
    assert!(!read.contains("\"Clear\""), "{read}");
}

#[test]
fn banners_answer_to_keys() {
    let banner = Notice {
        id: 7,
        app: "Mail".into(),
        title: "New message".into(),
        body: Styled::read("Hello"),
        ..Notice::default()
    };
    let session = Arc::new(Session {
        banner: Some(banner),
        ..session()
    });
    let make = |cmds| {
        let mut banner = Banner::new(cmds);
        banner.set(session);
        banner.shown = true;
        banner
    };
    let (mut rt, sent) = surface(make, banner::view, banner::size());
    assert!(
        rt.accessibility_json()
            .to_string()
            .contains("Mail, New message, Hello")
    );
    focus(&mut rt, "banner");
    assert_eq!(rt.presented_focus_key(), Some("banner"));
    press(&mut rt, Key::Text(" ".into()));
    assert_eq!(sent.try_recv(), Ok(Cmd::Activate(7)));
    for (key, cmd) in [
        (Key::Escape, Cmd::LeaveBanner),
        (Key::Delete, Cmd::Dismiss(7)),
    ] {
        let event = KeyEvent {
            key,
            mods: Default::default(),
        };
        rt.update(move |p, tx| assert!(banner::key(p, &event, tx)));
        assert_eq!(sent.try_recv(), Ok(cmd));
    }
}

/// Every text of the menus fits with the biggest text GNOME offers.
#[test]
fn menus_grow_with_the_text() {
    let normal = a11y::menu_size(&session());
    shell::set_look(Look {
        text_scale: 2.0,
        ..Look::default()
    });
    let mut s = session();
    s.look = shell::look();
    let big = a11y::menu_size(&s);
    assert!(big.0 > normal.0 && big.1 > normal.1, "{normal:?} {big:?}");
    assert!(popups::osd_size().1 >= shell::body().line_height);
    assert!(shell::panel_height() > 32.0);
    shell::set_look(Look::default());
    assert_eq!(shell::panel_height(), 32.0);
}

/// The top bar over the overview, where Activities is the button that is open.
fn bar_with(look: Look) -> Runtime<Panel> {
    shell::set_look(look);
    let make = |cmds| {
        let mut panel = Panel::new(cmds);
        panel.session = Arc::new(Session {
            overview: true,
            ..session()
        });
        panel
    };
    surface(make, panel::view, (1280.0, 64.0)).0
}

/// Its black and white are those of high contrast already, as in GNOME. The GTK shell outlines
/// what is open.
#[test]
fn high_contrast_outlines_what_is_open_in_the_top_bar() {
    let high = Look {
        high_contrast: true,
        ..Look::default()
    };
    let bar = bar_with(high);
    assert!(bar.find("outline-activities").is_some());
    assert!(bar.find("outline-clock").is_none(), "it isn't open");
    let bar = bar_with(Look::default());
    assert!(bar.find("outline-activities").is_none());
}

/// `show-status-shapes` of GNOME's accessibility settings.
#[test]
fn switches_have_a_shape_when_the_user_wants_them_to() {
    let parts = |shapes, on| {
        shell::set_look(Look {
            shapes,
            ..Look::default()
        });
        let make = |_: Cmds| on;
        let view = |on: &bool, _: &mut Cx<bool>| rune::el().child(shell::quick_switch(*on, None));
        let count = surface(make, view, (64.0, 32.0)).0.elements().len();
        shell::set_look(Look::default());
        count
    };
    for on in [false, true] {
        assert_eq!(parts(true, on), parts(false, on) + 1);
    }
}

#[test]
fn the_top_bar_grows_with_large_text() {
    let large = Look {
        text_scale: 1.25,
        ..Look::default()
    };
    // Its surface is as high as `panel_height` says, and its buttons fill that.
    let heights = |look, scaling| {
        panel::set_text_scaling(scaling);
        let parts = bar_with(look).elements().into_iter();
        let mut clock = parts.filter(|e| e.key.as_deref() == Some("clock"));
        let clock = clock.next().expect("the clock").rect[3];
        (panel::panel_height(), clock)
    };
    let (usual, big) = (heights(Look::default(), 1.0), heights(large, 1.25));
    // A larger font without Large Text leaves it, as in the GTK shell.
    let font = heights(large, 1.0);
    shell::set_look(Look::default());
    panel::set_text_scaling(1.0);
    assert_eq!(
        (usual, big, font),
        ((32.0, 26.0), (40.0, 34.0), (32.0, 26.0))
    );
}

#[test]
fn a_search_says_which_result_is_chosen() {
    let app = |name: &str| App {
        id: name.into(),
        name: name.into(),
        keywords: Vec::new(),
        icon: None,
    };
    let session = Session {
        overview: true,
        searching: true,
        apps: Same::new(vec![app("Calculator"), app("Calendar")]),
        ..session()
    };
    let size = overview::search_size(&session);
    let make = |cmds| {
        let mut search = Search::new(cmds, Keys::default());
        search.set(Arc::new(session));
        search
    };
    let (mut rt, _sent) = surface(make, overview::search, size);
    focus(&mut rt, "search");
    press(&mut rt, Key::Text("cal".into()));
    rt.take_announcements();
    let said = |rt: &mut Runtime<Search>| {
        let said = rt.take_announcements();
        said.into_iter().map(|(text, _)| text).collect::<Vec<_>>()
    };
    press(&mut rt, Key::Tab);
    let next = said(&mut rt);
    press(&mut rt, Key::Up);
    let first = said(&mut rt);
    assert_eq!((next.len(), first.len()), (1, 1));
    assert_ne!(next, first);
}

#[test]
fn a_screen_reader_that_does_not_start_is_told_of_once_until_it_runs_or_is_off() {
    use std::sync::Mutex;
    use tuna_shell_control::ScreenReaderState::*;
    use tuna_shell_host::notifications::NotificationCenter;

    let center = Arc::new(Mutex::new(NotificationCenter::new()));
    let ui = crate::notify::NotifyUi::new(center.clone(), || {});
    let mut notice = a11y::ReaderNotice::default();
    let mut told = |state| {
        notice.follow(state, &ui);
        let center = center.lock().unwrap();
        let ids = center.history().iter().map(|n| n.id);
        ids.collect::<Vec<_>>()
    };
    assert!(told(Disabled).is_empty());
    assert!(told(Starting).is_empty());
    let first = told(Unavailable);
    assert_eq!(first.len(), 1);
    // The compositor's next tries.
    assert_eq!(told(Starting), first);
    assert_eq!(told(Unavailable), first);
    assert!(told(Active).is_empty());
    assert_eq!(told(Conflict).len(), 1);
    assert!(told(Disabled).is_empty());
    let again = told(Unavailable);
    assert_eq!(again.len(), 1);
    // One that the user closed doesn't come back with the next try.
    center.lock().unwrap().remove(again[0]);
    let mut told = |state| {
        notice.follow(state, &ui);
        center.lock().unwrap().history().len()
    };
    assert_eq!(told(Starting), 0);
    assert_eq!(told(Unavailable), 0);
    assert_eq!(told(Disabled), 0);
    assert_eq!(told(Unavailable), 1);
}

/// With animations off a menu is whole at once, with all that is in it.
#[test]
fn a_menu_comes_at_once_with_animations_off() {
    shell::set_look(shell::Look {
        still: true,
        ..Default::default()
    });
    let mut menu = crate::tests::menu(panel::date_menu, session());
    menu.runtime.state.shown = false;
    menu.runtime.update(|_, _| ());
    menu.settle();
    menu.runtime.update(|m, _| m.shown = true);
    menu.runtime.frame(0.0);
    menu.runtime.frame(0.04);
    let faint = menu.runtime.elements().into_iter();
    let faint: Vec<f32> = faint.map(|e| e.opacity).filter(|&o| o < 1.0).collect();
    shell::set_look(Default::default());
    assert_eq!(faint, [0.0; 0]);
}
