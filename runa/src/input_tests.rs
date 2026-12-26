//! Input sources, input methods and the on-screen keyboard, without a window or a compositor.

use rune::TouchPhase;
use rune::edit::Key;
use tuna_shell_control::{MOD_LOGO, OskInput};

use crate::ibus::Candidates;
use crate::ibus_lookup::Page;
use crate::input::{Board, InputState, Request, Switcher, Typed};
use crate::input_menu;
use crate::input_source_policy::PanelEntry;
use crate::input_views::{self, Chooser, Picker};
use crate::keyboard::{self, Osk};
use crate::panel::{self, MenuState, Panel};
use crate::session::{Cmd, Session};
use crate::tests::{Surface, menu, session};

fn source(name: &str, short: &str, current: bool) -> PanelEntry {
    PanelEntry {
        name: name.into(),
        short: short.into(),
        current,
    }
}

fn with(input: InputState) -> Session {
    Session { input, ..session() }
}

fn sources() -> Vec<PanelEntry> {
    vec![
        source("English (US)", "en", true),
        source("German", "de", false),
    ]
}

fn panel(sources: Vec<PanelEntry>) -> Surface<Panel> {
    let make = |session, cmds| {
        let mut panel = Panel::new(cmds);
        panel.session = session;
        panel
    };
    let input = InputState {
        sources,
        ..Default::default()
    };
    Surface::new(make, panel::view, (1280.0, 32.0), with(input))
}

#[test]
fn the_bar_shows_the_source_where_there_is_a_choice() {
    let bar = panel(sources());
    assert!(bar.runtime.find("input").is_some());
    let read = bar.read();
    assert!(read.contains("Keyboard") && read.contains("en"), "{read}");
    assert!(
        panel(sources()[..1].to_vec())
            .runtime
            .find("input")
            .is_none()
    );
}

#[test]
fn the_menu_picks_a_source() {
    let input = InputState {
        sources: sources(),
        ..Default::default()
    };
    let mut menu: Surface<MenuState> = menu(input_menu::view, with(input));
    let choose = |i| [Cmd::Input(Request::Choose(i))];
    assert_eq!(menu.click("source-1"), choose(1));
    assert_eq!(menu.click("show-layout"), [Cmd::Input(Request::ShowLayout)]);
    let settings = Cmd::Ask(crate::services::Ask::Settings("keyboard"));
    assert_eq!(menu.click("keyboard-settings"), [settings]);
    let read = menu.read();
    for part in ["English (US)", "German", "checked"] {
        assert!(read.contains(part), "{part} is missing from {read}");
    }
}

fn switcher(shown: bool) -> Surface<Chooser> {
    let switcher = Switcher {
        items: vec![
            ("English (US)".into(), "en".into()),
            ("German".into(), "de".into()),
        ],
        chosen: 1,
        shown,
        number: 1,
    };
    let input = InputState {
        switcher: Some(switcher),
        ..Default::default()
    };
    let make = |session, cmds| {
        let mut chooser = Chooser::new(cmds);
        chooser.session = session;
        chooser
    };
    Surface::new(make, input_views::switcher, (1280.0, 191.0), with(input))
}

#[test]
fn a_quick_press_shows_no_switcher() {
    assert!(switcher(false).runtime.find("sources").is_none());
    let shown = switcher(true);
    assert!(shown.runtime.find("source-1").is_some());
    assert!(shown.read().contains("Switch Input Source"));
}

#[test]
fn the_switcher_says_which_modifiers_are_held() {
    let mut chooser = switcher(true);
    chooser.runtime.state.hold(MOD_LOGO);
    chooser.runtime.state.hold(MOD_LOGO);
    chooser.runtime.state.hold(0);
    let held = |mods| Cmd::Input(Request::Held(mods));
    assert_eq!(chooser.commands(), [held(MOD_LOGO), held(0)]);
}

#[test]
fn every_switcher_hears_that_it_has_the_keyboard() {
    let mut chooser = switcher(false);
    let first = chooser.runtime.state.session.clone();
    let focused = |mods| [Cmd::Input(Request::Focused(mods))];
    chooser.runtime.state.focus(true, MOD_LOGO);
    assert_eq!(chooser.commands(), focused(MOD_LOGO));
    chooser.runtime.state.set(first.clone(), MOD_LOGO);
    assert_eq!(chooser.commands(), []);
    // Let go before the next one, which came too soon for the keyboard to leave.
    let mut second = Session::clone(&first);
    second.input.switcher.as_mut().unwrap().number = 2;
    chooser.runtime.state.set(second.into(), 0);
    assert_eq!(chooser.commands(), focused(0));
}

fn picker() -> Surface<Picker> {
    let page = Page {
        indexes: vec!["1".into(), "2".into()],
        candidates: vec!["你".into(), "尼".into()],
        cursor: Some(0),
        vertical: true,
        buttons: Some((false, true)),
    };
    let input = InputState {
        candidates: Some(Candidates {
            preedit: None,
            hint: Some("ni".into()),
            page: Some(page),
            cursor: (100, 100, 1, 18),
        }),
        ..Default::default()
    };
    let make = |session, cmds| {
        let mut picker = Picker::new(cmds);
        picker.session = session;
        picker
    };
    Surface::new(make, input_views::candidates, (300.0, 300.0), with(input))
}

#[test]
fn candidates_are_picked_and_paged() {
    let mut picker = picker();
    let picked = Cmd::Input(Request::Candidate(1, 1, 0));
    assert_eq!(picker.click("candidate-1"), [picked]);
    assert_eq!(picker.click("on"), [Cmd::Input(Request::Page(false))]);
    assert_eq!(picker.click("back"), [], "this is the first page");
    let read = picker.read();
    for part in ["Input Method Candidates", "ni", "你", "Next Page"] {
        assert!(read.contains(part), "{part} is missing from {read}");
    }
}

fn board(group: &str) -> Board {
    Board {
        visible: true,
        group: group.into(),
        field: (0, 0, 1),
        ..Default::default()
    }
}

fn keyboard(keyboard: Board) -> Surface<Osk> {
    let input = InputState {
        keyboard,
        ..Default::default()
    };
    let make = |session, cmds| {
        let mut osk = Osk::new(cmds);
        *crate::surfaces::Content::shown(&mut osk) = true;
        osk.set(session);
        osk
    };
    Surface::new(make, keyboard::view, (1280.0, 266.0), with(input))
}

/// The key that says this.
fn key(osk: &Surface<Osk>, name: &str) -> String {
    let found = osk.runtime.state.find(name);
    found.unwrap_or_else(|| panic!("there is no key {name}"))
}

fn typed(keys: &[OskInput]) -> [Cmd; 1] {
    [Cmd::Input(Request::Type(
        keys.iter().cloned().map(Typed).collect(),
    ))]
}

fn letter(text: &str) -> OskInput {
    OskInput::Commit {
        text: text.into(),
        modifiers: vec![],
    }
}

#[test]
fn the_keyboard_types_and_shifts_once() {
    let mut osk = keyboard(board("us"));
    let q = key(&osk, "q");
    assert_eq!(osk.click(&q), typed(&[letter("q")]));
    let shift = key(&osk, "Shift");
    assert_eq!(osk.click(&shift), []);
    let q = key(&osk, "Q");
    assert_eq!(osk.click(&q), typed(&[letter("Q")]));
    key(&osk, "q");
    let hide = key(&osk, "Hide Keyboard");
    assert_eq!(osk.click(&hide), [Cmd::Input(Request::HideKeyboard)]);
}

#[test]
fn the_keyboard_follows_the_layout() {
    let mut osk = keyboard(board("us"));
    let row = |osk: &Surface<Osk>| osk.runtime.state.names().join("");
    assert!(row(&osk).starts_with("qwerty"));
    let next = with(InputState {
        keyboard: board("de"),
        ..Default::default()
    });
    osk.runtime
        .update(move |osk: &mut Osk, _| osk.set(next.into()));
    osk.settle();
    assert!(row(&osk).starts_with("qwertz"), "{}", row(&osk));
}

#[test]
fn words_are_picked_over_the_keys() {
    let with_words = |words| Board {
        words,
        ..board("us")
    };
    let mut osk = keyboard(with_words(Some(vec!["hello".into(), "help".into()])));
    let picked = Cmd::Input(Request::Candidate(1, 1, 0));
    assert_eq!(osk.click("suggestion-1"), [picked]);
    let read = osk.read();
    assert!(read.contains("\"help\"") && read.contains("\"Suggestions\""));
    // The keys are under them, and still type.
    let q = key(&osk, "q");
    let top = |osk: &Surface<Osk>, key: &str| osk.runtime.presented(key).expect(key).0;
    let word = top(&osk, "suggestion-1");
    assert!(top(&osk, &q)[1] >= word[1] + word[3]);
    assert_eq!(osk.click(&q), typed(&[letter("q")]));
    let hide = top(&osk, &key(&osk, "Hide Keyboard"));
    assert!(hide[1] + hide[3] <= 266.0);

    // While there are none the keys stay where they are.
    let before = top(&osk, &q);
    let empty = keyboard(with_words(Some(Vec::new())));
    assert_eq!(top(&empty, &q), before);
    // And where there can't be any, they have all the room.
    let plain = keyboard(with_words(None));
    assert!(plain.runtime.find("suggestions").is_none());
    assert!(top(&plain, &q)[1] < before[1]);
}

#[test]
fn a_held_backspace_ends_when_it_is_let_go() {
    let mut osk = keyboard(board("us"));
    let id = key(&osk, "Backspace");
    let (x, y) = osk.runtime.find(&id).expect("it is drawn");
    osk.runtime.touch(1, TouchPhase::Started, x, y, 0.0);
    for _ in 0..60 {
        osk.runtime.frame(1.0 / 60.0);
    }
    let delete = |enabled| typed(&[OskInput::Delete { enabled }]);
    assert_eq!(osk.commands(), delete(true));
    osk.runtime.touch(1, TouchPhase::Ended, x, y, 1.0);
    osk.settle();
    assert_eq!(osk.commands(), delete(false));
}

#[test]
fn a_keyboard_that_goes_lets_go() {
    let mut osk = keyboard(board("us"));
    let id = key(&osk, "Backspace");
    let (x, y) = osk.runtime.find(&id).expect("it is drawn");
    osk.runtime.touch(1, TouchPhase::Started, x, y, 0.0);
    for _ in 0..60 {
        osk.runtime.frame(1.0 / 60.0);
    }
    osk.commands();
    let gone = session();
    osk.runtime
        .update(move |osk: &mut Osk, _| osk.set(gone.into()));
    osk.settle();
    assert_eq!(
        osk.commands(),
        typed(&[OskInput::Delete { enabled: false }])
    );
}

#[test]
fn emoji_have_pages_and_sections() {
    let mut osk = keyboard(board("us"));
    let emoji = key(&osk, "Emoji");
    assert_eq!(osk.click(&emoji), []);
    let sent = osk.click("emoji-0");
    let Some(Cmd::Input(Request::Type(keys))) = sent.first() else {
        panic!("{sent:?}");
    };
    assert!(matches!(&keys[0].0, OskInput::Commit { text, .. } if !text.is_ascii()));
    osk.click("section-3");
    assert!(osk.runtime.find("emoji-0").is_some());
    osk.click("letters");
    key(&osk, "q");
}

#[test]
fn what_is_typed_is_not_printed() {
    let cmd = format!("{:?}", Cmd::Input(Request::Type(vec![Typed(letter("s"))])));
    assert_eq!(cmd, "Input(Type([Typed(..)]))");
}

#[test]
fn keys_of_the_switcher() {
    let mut chooser = switcher(true);
    let mut press = |key| {
        let key = rune::edit::KeyEvent {
            key,
            mods: Default::default(),
        };
        let on = |c: &mut Chooser, tx: &mut rune::Tx| {
            input_views::switcher_key(c, &key, tx);
        };
        chooser.runtime.update(on);
        chooser.commands()
    };
    let ask = |r| [Cmd::Input(r)];
    assert_eq!(press(Key::Left), ask(Request::Step(true)));
    assert_eq!(press(Key::Right), ask(Request::Step(false)));
    assert_eq!(press(Key::Text(" ".into())), ask(Request::Pick));
    assert_eq!(press(Key::Escape), ask(Request::Cancel));
    assert_eq!(press(Key::Text("x".into())), []);
}

#[test]
fn popups_over_the_keys_have_a_place() {
    assert!(keyboard::over([10.0, 4.0, 58.0, 58.0], (200.0, 80.0)).is_valid());
}
