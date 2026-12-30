//! What is on the lock screen besides the clock and the password.

use std::sync::Arc;

use rune::WheelEvent;
use rune::edit::{Key, KeyEvent};
use tuna_auth_prompt::{Ask, Choice};
use tuna_shell_control::AuthService;

use crate::direction::Mirrored;
use crate::indicators::{Place, Status};
use crate::lock::LockScreen;
use crate::lock_notices::{LockNotice, wakes};
use crate::lock_notifications::MediaAction;
use crate::notices::{Icon, Player};
use crate::session::{Access, Cmd, Dialog, LockView, PowerAction, Prompt, Session};
use crate::tests::{
    Surface, Typed, asked, asks, authentication, lock_screen, locked, prompt_dialog,
};

fn stepped(ask: Ask) -> LockView {
    LockView {
        ask: Some(ask),
        ..asked()
    }
}

fn certificates() -> Ask {
    let choice = |key: &str, title: &str, subtitle: Option<&str>| Choice {
        key: key.into(),
        title: title.into(),
        subtitle: subtitle.map(Into::into),
    };
    Ask::Choices {
        prompt: "Select Identity".into(),
        choices: vec![
            choice("one", "Ada (Signing)", Some("Example")),
            choice("two", "Ada (Login)", None),
        ],
    }
}

/// Shows it and gives the keys to what is to have them, as `lock::follow` does.
fn turn(s: &mut Surface<LockScreen>, session: Session) {
    if let Some(key) = s.turn(session) {
        s.runtime.update(|_, tx| tx.focus(key, false));
        s.settle();
    }
}

fn unlocks(text: &str) -> Vec<Typed> {
    vec![Typed::Unlock(text.into())]
}

/// Once the time a parent allows is up, no other way in is offered either.
#[test]
fn the_shield_leaves_no_other_way() {
    let view = |limit| LockView {
        ways: vec![AuthService::Password, AuthService::Smartcard],
        fingerprint: true,
        power: vec![PowerAction::Suspend],
        limit,
        ..asked()
    };
    let touched = |limit| {
        let mut s = locked(view(limit));
        s.input.keyboard.wanted = true;
        s.input.keyboard.group = "us".into();
        s
    };
    let mut s = lock_screen(view(false));
    s.turn(touched(false));
    let read = s.read();
    assert!(read.contains("Login Options") && read.contains("Unlock with fingerprint"));
    assert!(s.runtime.state.keys.shown());
    s.click("ways");
    s.turn(touched(true));
    let read = s.read();
    assert!(read.contains("Screen Time Limit Reached"), "{read}");
    for gone in ["Login Options", "Unlock Options", "Unlock with fingerprint"] {
        assert!(!read.contains(gone), "{gone}");
    }
    assert!(!s.runtime.state.keys.shown());
    // The menus of the bar stay, and Escape closes one before it goes to the clock.
    s.commands();
    s.click("lock-power");
    assert!(s.read().contains("Suspend"));
    assert_eq!(s.press(Key::Escape), []);
    assert!(!s.read().contains("Suspend"));
    assert_eq!(s.press(Key::Escape), [Cmd::ClosePrompt]);
}

#[test]
fn the_bar_says_what_listens_and_not_what_is_set() {
    let mut s = locked(LockView::default());
    s.status = crate::indicators::arranged([
        Status::private(Place::Microphone, "m", "Microphone in use"),
        Status::private(Place::Recording, "r", "Screen is being recorded"),
        Status::new(Place::Network, "n", "Wired"),
        Status::new(Place::NightLight, "l", "Night Light"),
        Status::private(Place::Location, "p", "Location in use"),
    ]);
    let mut screen = lock_screen(LockView::default());
    screen.turn(s);
    let read = screen.read();
    for there in ["Microphone in use", "Screen is being recorded", "Wired"] {
        assert!(read.contains(there), "{there}");
    }
    assert!(!read.contains("Night Light") && !read.contains("Location in use"));
}

#[test]
fn login_options_are_only_there_with_a_choice() {
    let with = |ways: &[AuthService]| LockView {
        ways: ways.to_vec(),
        ..asked()
    };
    assert!(!lock_screen(asked()).read().contains("Login Options"));
    let one = lock_screen(with(&[AuthService::Password]));
    assert!(!one.read().contains("Login Options"));

    let two = [AuthService::Password, AuthService::Smartcard];
    let clock = LockView {
        prompt: false,
        ..with(&two)
    };
    assert!(!lock_screen(clock).read().contains("Login Options"));
    let mut s = lock_screen(with(&two));
    assert!(!s.read().contains("Smartcard"));
    assert_eq!(s.click("ways"), []);
    let read = s.read();
    assert!(read.contains("Unlock Options") && read.contains("Smartcard"));
    assert_eq!(s.click("way-1"), [Cmd::UseWay(AuthService::Smartcard)]);
    assert!(!s.read().contains("Unlock Options"), "it closes");
}

#[test]
fn another_way_gets_nothing_of_what_was_typed() {
    let mut s = lock_screen(asked());
    s.early("hunter2");
    s.follow(LockView {
        way: AuthService::Smartcard,
        question: "PIN".into(),
        ..asked()
    });
    s.commands();
    assert_eq!(s.click_to_answer("submit"), unlocks(""));
}

#[test]
fn the_question_keeps_the_keys_when_something_else_is_clicked() {
    let mut s = lock_screen(LockView {
        ways: vec![AuthService::Password, AuthService::Smartcard],
        ..asked()
    });
    s.early("ab");
    s.commands();
    for _ in 0..2 {
        s.click("ways");
    }
    s.press(Key::Text("c".into()));
    assert_eq!(s.click_to_answer("submit"), unlocks("abc"));
    s.press(Key::Text("d".into()));
    s.press(Key::Enter);
    assert_eq!(s.answers(), unlocks("d"));
}

#[test]
fn one_of_a_list_is_chosen_with_the_keys() {
    let mut s = lock_screen(LockView::default());
    turn(&mut s, locked(stepped(certificates())));
    let read = s.read();
    for text in ["Select Identity", "Ada (Signing)", "Example", "Ada (Login)"] {
        assert!(read.contains(text), "{text} is missing from {read}");
    }
    assert!(!read.contains("Submit"), "nothing can be typed");
    assert_eq!(s.press(Key::Down), []);
    assert_eq!(s.press(Key::Enter), [Cmd::Choose("two".into())]);
    assert_eq!(s.click("choice-0"), [Cmd::Choose("one".into())]);
    assert!(s.unused(Key::Escape));
    assert_eq!(s.commands(), [Cmd::ClosePrompt]);
}

#[test]
fn an_instruction_can_only_be_left() {
    let ask = Ask::Choices {
        prompt: "Touch security key".into(),
        choices: Vec::new(),
    };
    let mut s = lock_screen(LockView {
        back: true,
        ..stepped(ask)
    });
    assert!(s.read().contains("Touch security key"));
    assert_eq!(s.press(Key::Enter), []);
    assert_eq!(s.answers(), []);
    assert_eq!(s.click("back"), [Cmd::ClosePrompt]);
}

#[test]
fn web_login_shows_where_to_go_and_waits() {
    let mut s = lock_screen(asked());
    let ask = Ask::WebLogin {
        message: "Log in online".into(),
        url: "https://example.org/device".into(),
        code: Some("4711".into()),
    };
    turn(&mut s, locked(stepped(ask.clone())));
    let read = s.read();
    for text in ["Log in online", "https://example.org/device", "4711"] {
        assert!(read.contains(text), "{text} is missing from {read}");
    }
    assert!(s.runtime.state.qr().is_some());
    assert_eq!(s.click("cancel"), [Cmd::ClosePrompt]);
    assert_eq!(
        s.press(Key::Enter),
        [],
        "the first only takes the keys back"
    );
    assert_eq!(s.press(Key::Enter), [Cmd::Choose(String::new())]);
    assert_eq!(s.click("choice-0"), [Cmd::Choose(String::new())]);
    let waits = LockView {
        loading: true,
        ..stepped(ask)
    };
    turn(&mut s, locked(waits));
    assert!(s.runtime.try_click("choice-0").is_err() || s.commands().is_empty());
    s.follow(asked());
    assert!(s.runtime.state.qr().is_none());
}

#[test]
fn a_finger_on_the_reader_is_only_named_beside_the_question() {
    let ready = LockView {
        fingerprint: true,
        ..asked()
    };
    assert!(
        lock_screen(ready.clone())
            .read()
            .contains("Unlock with fingerprint")
    );
    let clock = LockView {
        prompt: false,
        ..ready
    };
    assert!(
        !lock_screen(clock)
            .read()
            .contains("Unlock with fingerprint")
    );
}

fn notice(app: &str, count: usize, lines: Option<&[(&str, &str)]>) -> LockNotice {
    let owned = |(a, b): &(&str, &str)| (a.to_string(), b.to_string());
    LockNotice {
        key: app.into(),
        app: app.into(),
        icon: Icon::Missing,
        count,
        critical: false,
        lines: lines.map(|l| l.iter().map(owned).collect()),
    }
}

fn player() -> Player {
    Player {
        id: "org.mpris.MediaPlayer2.x".into(),
        app: "Music".into(),
        icon: Icon::Missing,
        title: "Song".into(),
        artists: "Band".into(),
        cover: Icon::Missing,
        playing: true,
        previous: false,
        next: true,
    }
}

#[test]
fn notifications_say_what_they_may_and_do_nothing() {
    let mut s = lock_screen(LockView {
        notices: vec![
            notice("Mail", 3, None),
            notice("Chat", 1, Some(&[("Bob", "Dinner?")])),
        ],
        ..Default::default()
    });
    let read = s.read();
    for text in ["Mail", "3", "Chat", "Bob", "Dinner?"] {
        assert!(read.contains(text), "{text} is missing from {read}");
    }
    let pressed = s.runtime.try_click("lock-notices");
    assert!(pressed.is_err() || !s.commands().iter().any(|c| *c != Cmd::ShowPrompt(false)));
    let debug = format!("{:?}", s.runtime.state.view());
    assert!(
        !debug.contains("Dinner") && !debug.contains("Bob"),
        "{debug}"
    );
}

#[test]
fn a_player_has_its_buttons_and_no_more() {
    let mut s = lock_screen(LockView {
        players: vec![player()],
        ..asked()
    });
    let id = player().id;
    assert!(s.read().contains("Song"));
    let play = format!("play-{id}");
    assert_eq!(
        s.click(&play),
        [Cmd::Media(id.clone(), MediaAction::PlayPause)]
    );
    let previous = format!("previous-{id}");
    assert!(s.runtime.try_click(&previous).is_err() || s.commands().is_empty());
}

#[test]
fn something_new_wakes_the_screen_and_something_gone_does_not() {
    let (mail, chat) = (notice("Mail", 1, None), notice("Chat", 1, None));
    let both = [mail.clone(), chat.clone()];
    assert!(wakes(std::slice::from_ref(&mail), &both));
    assert!(wakes(&both, &[notice("Mail", 2, None), chat.clone()]));
    assert!(!wakes(&both, std::slice::from_ref(&chat)));
    assert!(!wakes(&both, &both));
}

fn restart(cancel: Cmd) -> Dialog {
    Dialog {
        title: "Restart".into(),
        body: "The system will restart automatically in 60 seconds".into(),
        busy: Vec::new(),
        buttons: vec![
            ("Cancel", Cmd::EndSession(None)),
            ("Restart", Cmd::EndSession(Some(PowerAction::Restart))),
        ],
        default: 0,
        cancel,
    }
}

#[test]
fn the_power_button_offers_what_is_allowed_and_asks() {
    let mut s = lock_screen(LockView::default());
    assert!(s.runtime.find("lock-power").is_none(), "only a picture");
    let power = vec![PowerAction::Suspend, PowerAction::Restart];
    let view = LockView {
        power,
        ..Default::default()
    };
    s.follow(view.clone());
    assert_eq!(s.click("lock-power"), []);
    assert!(!s.read().contains("Power Off…"));
    assert_eq!(s.click("power-restart"), [Cmd::Power(PowerAction::Restart)]);
    let asks = LockView {
        ending: Some(restart(Cmd::EndSession(None))),
        ..view.clone()
    };
    s.follow(asks);
    assert!(s.read().contains("The system will restart"));
    // Neither typing nor a click beside it gets to the clock or the question.
    s.early("x");
    assert_eq!(s.commands(), []);
    assert_eq!(s.press(Key::Escape), [Cmd::EndSession(None)]);
    let yes = Cmd::EndSession(Some(PowerAction::Restart));
    assert_eq!(s.click("answer-1"), [yes]);
    s.follow(view);
    assert!(s.runtime.find("answer-1").is_none());
}

#[test]
fn the_power_menu_starts_on_its_first_row_whichever_that_is() {
    // A computer that can't suspend has the other rows under the same names.
    let mut s = lock_screen(LockView {
        power: vec![PowerAction::Restart, PowerAction::PowerOff],
        ..Default::default()
    });
    s.click("lock-power");
    assert!(s.runtime.find("power-power-off").is_some());
    let restart = Cmd::Power(PowerAction::Restart);
    assert_eq!(s.press(Key::Enter), [restart]);
}

#[test]
fn a_menu_goes_with_what_it_is_about() {
    let view = LockView {
        power: vec![PowerAction::Suspend],
        ..Default::default()
    };
    let mut s = lock_screen(view.clone());
    s.click("lock-power");
    assert!(s.runtime.find("power-suspend").is_some());
    assert_eq!(s.click("away"), [], "it only closes");
    assert!(s.runtime.find("power-suspend").is_none());
    s.click("lock-power");
    s.follow(LockView::default());
    assert!(
        s.runtime.find("power-suspend").is_none(),
        "no longer allowed"
    );
    s.follow(view.clone());
    s.click("lock-power");
    let asked = LockView {
        prompt: true,
        ..view
    };
    s.follow(asked);
    assert!(s.runtime.find("power-suspend").is_none(), "another page");
}

#[test]
fn the_bar_has_the_accessibility_menu() {
    let session = |shown| Session {
        access_shown: shown,
        access: vec![Access::Switch(false), Access::Fixed(true)],
        ..locked(LockView::default())
    };
    let mut s = lock_screen(LockView::default());
    s.turn(session(false));
    assert!(s.runtime.find("lock-access").is_none());
    s.turn(session(true));
    s.click("lock-access");
    assert_eq!(s.click("lock-access-high-contrast"), [Cmd::FlipAccess(0)]);
    assert!(
        s.runtime.find("lock-access-high-contrast").is_some(),
        "it stays open"
    );
    let fixed = s.runtime.try_click("lock-access-zoom");
    assert!(fixed.is_err() || s.commands().is_empty());
}

/// With the on-screen keyboard.
fn touched(view: LockView) -> Session {
    let mut s = locked(view);
    s.input.keyboard.wanted = true;
    s.input.keyboard.group = "us".into();
    s
}

/// The last key of a row: Backspace, Enter, and in the fourth the one that hides the keyboard.
fn last_of(s: &Surface<LockScreen>, row: usize) -> String {
    let mut all = (0..14).rev().map(|i| format!("default-{row}-{i}"));
    let last = all.find(|key| s.runtime.find(key).is_some());
    last.expect("a row of keys")
}

#[test]
fn the_keyboard_on_the_screen_types_the_password() {
    let mut s = lock_screen(LockView::default());
    s.turn(touched(LockView::default()));
    assert!(s.runtime.find("lock-keys").is_none(), "not on the clock");
    turn(&mut s, touched(asked()));
    assert!(s.runtime.find("default-0-0").is_some());
    // The first key of the first row is q.
    let sent = s.click("default-0-0");
    assert_eq!(sent, [Cmd::PromptTyped(true)], "nothing goes elsewhere");
    s.click("default-0-1");
    assert!(!s.read().contains("qw"));
    s.commands();
    assert_eq!(s.click_to_answer("submit"), unlocks("qw"));
    assert!(!s.read().contains("Emoji"), "{}", s.read());
    // A list isn't typed.
    s.turn(touched(stepped(certificates())));
    assert!(s.runtime.find("default-0-0").is_none());
}

#[test]
fn the_keyboard_on_the_screen_comes_back_with_a_click_on_the_field() {
    let mut s = lock_screen(LockView::default());
    turn(&mut s, touched(asked()));
    let hide = last_of(&s, 3);
    s.click(&hide);
    let shown = |s: &Surface<LockScreen>| s.read().contains("Hide Keyboard");
    assert!(!shown(&s));
    s.press(Key::Text("a".into()));
    assert!(!shown(&s), "another keyboard does without");
    s.press(Key::Enter);
    assert_eq!(s.answers(), unlocks("a"));
    s.click("submit");
    s.click("answer");
    assert!(shown(&s));
}

/// Over the shield, or over the user's own question.
#[test]
fn the_keyboard_on_the_screen_types_a_parents_password() {
    let asks = |id, limit| {
        touched(LockView {
            limit,
            approval: Some(authentication(id)),
            ..asked()
        })
    };
    let answer = |text: &str| vec![Typed::Prompt(3, vec![text.into()], false)];
    let mut s = lock_screen(LockView::default());
    // What was typed for the user's question stays there.
    turn(&mut s, touched(asked()));
    s.click("default-0-2");
    turn(&mut s, asks(3, false));
    s.commands();
    assert_eq!(s.click("default-0-0"), [], "nothing goes elsewhere");
    s.click("default-0-1");
    assert!(!s.read().contains("qw"));
    let (ok, keys) = (s.drawn("ok").unwrap(), s.drawn("lock-keys").unwrap());
    assert!(ok[1] + ok[3] <= keys[1], "{ok:?} is under {keys:?}");
    assert_eq!(s.click_to_answer("ok"), answer("qw"));
    // Another try, with the key that is Enter, and one that deletes.
    turn(&mut s, asks(4, true));
    turn(&mut s, asks(3, true));
    s.click("default-0-0");
    s.press(Key::Text("x".into()));
    s.click(&last_of(&s, 0));
    let enter = last_of(&s, 1);
    assert_eq!(s.click_to_answer(&enter), answer("q"));
    // Hidden, it leaves the keys with the question.
    let hide = last_of(&s, 3);
    s.click(&hide);
    assert!(!s.read().contains("Hide Keyboard"));
    s.press(Key::Text("a".into()));
    assert!(!s.read().contains("Hide Keyboard"));
    s.click("field-0");
    assert!(s.read().contains("Hide Keyboard"));
    assert_eq!(s.click_to_answer("ok"), answer("a"));
    // The shield has none.
    s.turn(touched(LockView {
        limit: true,
        ..asked()
    }));
    assert!(!s.runtime.state.keys.shown());
}

#[test]
fn the_keyboard_on_the_screen_is_only_there_for_who_wants_it() {
    let mut s = lock_screen(LockView::default());
    s.turn(locked(asked()));
    assert!(s.runtime.find("default-0-0").is_none());
}

#[test]
fn caps_lock_warns_only_where_nothing_shows() {
    let hidden = || lock_screen(asked());
    assert!(!hidden().read().contains("Caps lock is on."));
    let mut s = hidden();
    s.runtime.state.set_caps(true);
    s.follow(asked());
    assert!(s.read().contains("Caps lock is on."));
    s.follow(LockView {
        secret: false,
        ..asked()
    });
    assert!(!s.read().contains("Caps lock is on."));
}

#[test]
fn shift_and_caps_lock_leave_the_clock_alone() {
    let mut s = lock_screen(LockView::default());
    let mut key = |key| {
        let mods = Default::default();
        s.runtime.state.key(&KeyEvent { key, mods }, true)
    };
    assert!(!key(Key::CapsLock));
    assert!(key(Key::Escape));
    assert_eq!(s.commands(), [Cmd::ShowPrompt(false)]);
}

#[test]
fn the_hint_is_for_what_is_there() {
    let says = |touch, hint_text| {
        lock_screen(LockView {
            touch,
            hint_text,
            hint: true,
            ..Default::default()
        })
        .read()
    };
    assert!(says(false, None).contains("Click or press a key"));
    assert!(says(true, None).contains("Swipe up"));
    assert!(says(false, Some("Insert smartcard")).contains("Insert smartcard"));
}

#[test]
fn the_same_everywhere_and_each_types_for_itself() {
    let mut screens = [lock_screen(asked()), lock_screen(asked())];
    screens[0].early("one");
    let session = Arc::new(locked(asked()));
    for s in &mut screens {
        s.runtime.state.set(session.clone());
        s.commands();
    }
    assert_eq!(screens[1].click_to_answer("submit"), unlocks(""));
    assert_eq!(screens[0].click_to_answer("submit"), unlocks("one"));
}

impl Surface<LockScreen> {
    /// Pulls with a finger or the mouse, over so many steps.
    fn pull(&mut self, from: f32, to: f32, let_go: bool) -> Vec<Cmd> {
        self.runtime.pointer_move(300.0, from);
        self.runtime.pointer_down(300.0, from);
        for i in 1..=10 {
            let y = from + (to - from) * i as f32 / 10.0;
            self.runtime.pointer_move(300.0, y);
            self.runtime.frame(1.0 / 60.0);
        }
        if let_go {
            self.runtime.pointer_up(300.0, to);
        }
        self.settle();
        self.commands()
    }

    /// A key that nothing in the lock screen wants for itself.
    fn unused(&mut self, key: Key) -> bool {
        let mods = Default::default();
        self.runtime.state.key(&KeyEvent { key, mods }, true)
    }

    fn wheel(&mut self, dy: f32) -> Vec<Cmd> {
        let mut wheel = WheelEvent::default();
        (wheel.x, wheel.y, wheel.dy) = (300.0, 400.0, dy);
        self.runtime.wheel_event(wheel);
        self.settle();
        self.commands()
    }
}

#[test]
fn the_clock_is_pulled_away_with_a_finger() {
    let mut s = lock_screen(LockView::default());
    // Too short to be anything but a click that slipped.
    assert_eq!(s.pull(600.0, 595.0, true), [Cmd::ShowPrompt(false)]);

    let mut s = lock_screen(LockView::default());
    // The question comes along, and can't be answered yet.
    assert_eq!(s.pull(600.0, 400.0, false), []);
    assert!(!s.read().contains("\"Password\""), "{}", s.read());
    s.runtime.state.submit();
    assert_eq!(s.answers(), []);
    s.runtime.pointer_up(300.0, 400.0);
    s.settle();
    assert_eq!(s.commands(), [Cmd::ShowPrompt(false)]);

    // The other way there is nothing.
    let mut s = lock_screen(LockView::default());
    assert_eq!(s.pull(400.0, 700.0, true), []);
}

#[test]
fn the_question_is_pulled_away_too() {
    let mut s = lock_screen(asked());
    assert_eq!(s.pull(300.0, 650.0, true), [Cmd::ShowClock]);
}

#[test]
fn a_wheel_turns_between_the_clock_and_the_question() {
    let mut s = lock_screen(LockView::default());
    assert_eq!(s.wheel(40.0), []);
    assert_eq!(s.wheel(-40.0), [Cmd::ShowPrompt(false)]);
    s.follow(asked());
    assert_eq!(s.wheel(-40.0), []);
    assert_eq!(s.wheel(40.0), [Cmd::ShowClock]);
}

/// Where these are in a language that is read from the left, and in one that is read from the
/// right.
fn both<T: 'static>(make: impl Fn() -> Surface<T>, keys: &[&str]) -> [Vec<[f32; 4]>; 2] {
    let places = || -> Vec<_> {
        let surface = make();
        let at = |key: &&str| surface.drawn(key).unwrap_or_else(|| panic!("no {key}"));
        keys.iter().map(at).collect()
    };
    let plain = places();
    let _mirrored = Mirrored::new();
    [plain, places()]
}

/// Checks that each is where a mirror shows it, on a screen 1280 points wide.
fn mirrored<T: 'static>(make: impl Fn() -> Surface<T>, keys: &[&str]) {
    let [plain, there] = both(make, keys);
    for ((key, a), b) in keys.iter().zip(plain).zip(there) {
        let back = [1280.0 - b[0] - b[2], b[1], b[2], b[3]];
        // Words are not equally wide to a fraction of a point.
        let same = a.iter().zip(back).all(|(a, b)| (a - b).abs() <= 1.0);
        assert!(same, "{key}: {a:?} {b:?}");
    }
}

/// The question with all that can be around it.
fn full() -> LockView {
    LockView {
        back: true,
        ways: vec![AuthService::Password, AuthService::Smartcard],
        other_user: true,
        fingerprint: true,
        power: vec![PowerAction::Suspend],
        notices: vec![notice("Mail", 2, None)],
        ..asked()
    }
}

#[test]
fn the_lock_screen_is_mirrored() {
    let shown = |menu: Option<&'static str>| {
        move || {
            let mut s = lock_screen(full());
            let session = Session {
                reveal: true,
                ..locked(full())
            };
            turn(&mut s, session);
            if let Some(menu) = menu {
                s.click(menu);
            }
            s
        }
    };
    let keys = [
        "back",
        "answer",
        "eye",
        "submit",
        "other-user",
        "ways",
        "lock-power",
        "beside",
        "lock-notices",
    ];
    mirrored(shown(None), &keys);
    mirrored(shown(Some("ways")), &["ways-menu", "way-0"]);
    mirrored(shown(Some("lock-power")), &["power-menu", "power-suspend"]);
    // Reading starts at the right: the way back is there, and the bar and the corner end at the left.
    let [_, there] = both(shown(None), &["back", "submit", "ways", "lock-power"]);
    assert!(there[0][0] > there[1][0], "{there:?}");
    assert!(there[2][0] < 100.0 && there[3][0] < 100.0, "{there:?}");
}

#[test]
fn the_keyboard_on_the_screen_is_not_mirrored() {
    let make = || {
        let mut s = lock_screen(LockView::default());
        turn(&mut s, touched(asked()));
        s
    };
    let [plain, there] = both(make, &["default-0-0", "default-0-1", "default-3-0"]);
    assert_eq!(plain, there);
    // It types what it shows.
    let _mirrored = Mirrored::new();
    let mut s = make();
    s.click("default-0-0");
    s.click("default-0-1");
    s.commands();
    assert_eq!(s.click_to_answer("submit"), unlocks("qw"));
}

#[test]
fn a_question_for_a_password_is_mirrored() {
    let question = || Prompt {
        check: Some(("Remember Password".into(), false)),
        ..authentication(3)
    };
    let dialog = || prompt_dialog(asks(question()));
    mirrored(
        dialog,
        &["dialog", "field-0", "eye-0", "check", "cancel", "ok"],
    );
    let [_, there] = both(dialog, &["cancel", "ok", "field-0", "eye-0"]);
    assert!(there[0][0] > there[1][0], "{there:?}");
    assert!(there[2][0] > there[3][0], "{there:?}");

    let approval = || {
        lock_screen(LockView {
            approval: Some(authentication(3)),
            ..asked()
        })
    };
    mirrored(approval, &["field-0", "cancel", "ok"]);
}
