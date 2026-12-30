//! The date menu's list and calendar, and banners.

use adw::shell;
use rune::edit::{Key, KeyEvent};
use tuna_shell_control::Secret;

use super::*;
use crate::banner::{self, Banner};
use crate::dates::tests::german;
use crate::displays::{Displays, WorldClock};
use crate::lock_notifications::MediaAction;
use crate::notices::{Icon, Player};
use crate::weather::{Forecast, Snapshot};

fn mail(id: u64, title: &str) -> Notice {
    Notice {
        id,
        title: title.into(),
        ..notice()
    }
}

impl<T: 'static> Surface<T> {
    fn focus_on(&mut self, key: &str) {
        self.runtime.update(|_, tx| tx.focus_when_shown(key, true));
        self.settle();
    }

    fn draw_again(&mut self) {
        self.runtime.update(|_, _| ());
        self.settle();
    }

    fn type_in(&mut self, text: &str) {
        for c in text.chars() {
            self.press(Key::Text(c.to_string()));
        }
    }
}

fn date_menu(s: Session) -> Surface<MenuState> {
    menu(panel::date_menu, s)
}

#[test]
fn scrolling_the_messages_does_not_build_the_list_again() {
    let notice = |id| Notice {
        id,
        app: format!("App {id}"),
        source: format!("app-{id}"),
        body: Styled::read("A body long enough to wrap onto a second line in the list of messages"),
        ..notice()
    };
    let mut menu = date_menu(Session {
        notices: (0..20).map(notice).collect(),
        ..session()
    });
    menu.runtime.check_live_only(false);
    let rebuilds = menu.runtime.stats.rebuilds;
    for _ in 0..5 {
        let mut wheel = rune::WheelEvent::default();
        (wheel.x, wheel.y, wheel.dy) = (200.0, 200.0, -40.0);
        (wheel.precise, wheel.phase) = (true, rune::GesturePhase::Moved);
        menu.runtime.wheel_event(wheel);
        menu.settle();
    }
    let (_, scrolled) = menu.runtime.scroll_offset_f64("notices").expect("the list");
    assert!(scrolled > 100.0, "scrolled {scrolled}");
    assert_eq!(menu.runtime.stats.rebuilds, rebuilds);
}

#[test]
fn three_notifications_of_an_app_are_one_group_that_opens() {
    let mut menu = date_menu(Session {
        notices: vec![mail(9, "Third"), mail(8, "Second"), mail(7, "First")],
        ..session()
    });
    let closed = menu.read();
    assert!(closed.contains("3 notifications") && closed.contains("Third"));
    assert!(!closed.contains("Second") && !closed.contains("First"));
    assert_eq!(menu.click("stack-9"), []);
    let open = menu.read();
    assert!(
        ["Third", "Second", "First"]
            .iter()
            .all(|t| open.contains(t))
    );
    assert_eq!(menu.click("close-8"), [Cmd::Dismiss(8)]);
    menu.focus_on("notice-8");
    menu.press(Key::Escape);
    assert!(!menu.read().contains("Second"));
    menu.click("stack-9");
    menu.click("collapse-9");
    assert!(!menu.read().contains("Second"));
    // Closing the closed group closes all of it.
    let all = [9, 8, 7].map(Cmd::Dismiss);
    assert_eq!(menu.click("close-9"), all);
}

#[test]
fn a_group_that_is_gone_is_closed_when_it_comes_back() {
    let two = Session {
        notices: vec![mail(8, "Second"), mail(7, "First")],
        ..session()
    };
    let mut menu = date_menu(two.clone());
    menu.click("stack-8");
    let open = &mut menu.runtime.state.open_groups;
    crate::notices::still_open(&two, open);
    assert_eq!(open.len(), 1);
    crate::notices::still_open(&session(), open);
    assert!(open.is_empty());
}

#[test]
fn links_and_keys_of_a_message() {
    let mut menu = date_menu(Session {
        notices: vec![Notice {
            body: Styled::read("see <a href=\"https://example.org/\">this</a>"),
            ..notice()
        }],
        ..session()
    });
    assert!(menu.read().contains("this"));
    menu.focus_on("notice-7");
    assert_eq!(menu.press(Key::Delete), [Cmd::Dismiss(7)]);
}

fn player() -> Player {
    Player {
        id: "org.mpris.MediaPlayer2.test".into(),
        app: "Music".into(),
        title: "A Song".into(),
        artists: "A Singer".into(),
        playing: true,
        next: true,
        ..Default::default()
    }
}

#[test]
fn a_player_can_be_paused_from_the_menu() {
    let playing = Session {
        players: vec![player()],
        ..session()
    };
    let mut menu = date_menu(playing.clone());
    let id = player().id;
    let does = |action| [Cmd::Media(id.clone(), action)];
    assert!(menu.read().contains("Pause"));
    assert_eq!(
        menu.click(&format!("play-{id}")),
        does(MediaAction::PlayPause)
    );
    assert_eq!(menu.click(&format!("next-{id}")), does(MediaAction::Next));
    // It says that there is nothing before.
    assert_eq!(menu.click(&format!("previous-{id}")), []);
    assert_eq!(
        menu.click(&format!("player-{id}")),
        [Cmd::RaisePlayer(id.clone())]
    );
    // Players stay when the notifications are cleared.
    assert_eq!(menu.click("clear"), []);
    let paused = Player {
        playing: false,
        cover: Icon::Missing,
        ..player()
    };
    menu.runtime.state.session = Arc::new(Session {
        players: vec![paused],
        ..playing
    });
    menu.draw_again();
    assert!(menu.read().contains("\"Play\""));
}

#[test]
fn a_german_calendar_starts_on_monday() {
    let menu = date_menu(Session {
        dates: Same::new(german()),
        ..session()
    });
    let said = menu.read();
    let monday = said.find("Montag").expect("the first weekday");
    assert!(monday < said.find("Sonntag").expect("the last weekday"));
    let today = jiff::ZonedDateTime::now().date();
    let days = [today, today.first_of_month()].map(|day| german().day(day));
    assert!(days.iter().all(|day| said.contains(day)), "{days:?}");
    assert!(!said.contains("Monday"));
}

#[test]
fn picking_a_day_turns_to_its_month() {
    let mut menu = date_menu(session());
    // The last day on the page is always in the next month.
    menu.click("day-41");
    let state = &menu.runtime.state;
    assert_eq!(state.month, 1);
    assert!(state.day.is_some());
    menu.click("today");
    let state = &menu.runtime.state;
    assert_eq!((state.month, state.day), (0, None));
}

fn with_displays() -> Session {
    let now = jiff::ZonedDateTime::now();
    let noon = now.date().at(12, 0, 0, 0);
    let noon = noon.to_zoned_datetime(now.time_zone().clone()).unwrap();
    let start = noon.timestamp().as_second();
    let event = |id: &str, summary: &str, start| crate::logic::CalEvent {
        id: id.into(),
        summary: summary.into(),
        start,
        end: start + 5400,
    };
    let clock = |city: &str, hour, offset: &str| WorldClock {
        city: city.into(),
        time: noon.date().at(hour, 5, 0, 0),
        offset: offset.into(),
    };
    let forecast = |hours: i64, temp| Forecast {
        update: Some(now.timestamp().as_second() + hours * 3600),
        icon: Some("weather-clear-symbolic".into()),
        temp: Some(temp),
    };
    Session {
        displays: Displays {
            events: Some(vec![
                event("a", "Lunch", start),
                event("b", "Later", start + 7 * 86400),
            ]),
            clocks: Some(vec![clock("Oslo", 13, "+0"), clock("Tokyo", 21, "+8")]),
            weather: Some(Snapshot {
                available: true,
                has_location: true,
                valid: true,
                location_name: "Oslo".into(),
                forecasts: vec![forecast(1, 3.6), forecast(2, -4.0)],
                ..Default::default()
            }),
        },
        ..session()
    }
}

#[test]
fn the_date_menu_shows_events_clocks_and_weather() {
    let mut menu = date_menu(with_displays());
    let said = menu.read();
    for words in ["Lunch", "12:00 – 13:30", "Tokyo 21:05", "Oslo", "4°", "-4°"] {
        assert!(said.contains(words), "{words}: {said}");
    }
    assert!(!said.contains("Later"));
    let today = jiff::ZonedDateTime::now().date();
    assert_eq!(menu.click("events"), [Cmd::OpenCalendar(today)]);

    // Another day has its own events, and turning the page asks for that month's.
    let days = session().dates.month_page(today.first_of_month());
    let at = days.iter().position(|day| *day == today).unwrap() + 7;
    if at < days.len() {
        let asked = menu.click(&format!("day-{at}"));
        assert!(matches!(asked[..], [Cmd::ShowDays(..)]), "{asked:?}");
        assert!(menu.read().contains("Later") && !menu.read().contains("Lunch"));
    }
}

#[test]
fn displays_that_nothing_feeds_are_not_there() {
    let menu = date_menu(session());
    for key in ["events", "world-clocks", "weather"] {
        assert!(menu.runtime.find(key).is_none(), "{key}");
    }
    let empty = Displays {
        events: Some(Vec::new()),
        clocks: Some(Vec::new()),
        weather: Some(Snapshot {
            available: true,
            ..Default::default()
        }),
    };
    let menu = date_menu(Session {
        displays: empty,
        ..session()
    });
    for words in ["No Events", "Add World Clocks…", "Select Weather Location…"] {
        assert!(menu.read().contains(words), "{words}");
    }
}

fn banner(n: Notice) -> Surface<Banner> {
    let make = |session, cmds| {
        let mut banner = Banner::new(cmds);
        banner.set(session);
        banner.shown = true;
        banner
    };
    let s = Session {
        banner: Some(n),
        ..session()
    };
    Surface::new(make, banner::view, banner::size(), s)
}

#[test]
fn a_banner_opens_to_its_actions() {
    // How high the row with its actions is.
    let shown = |banner: &Surface<Banner>| {
        let mut all = banner.runtime.elements().into_iter();
        let more = all.find(|e| e.key.as_deref() == Some("more"));
        more.expect("it is there").rect[3]
    };
    let mut banner = banner(notice());
    assert!(banner.read().contains("New message") && banner.read().contains("Hello"));
    assert_eq!(shown(&banner), 0.0);
    // The pointer opens it on its way, so a click closes it again.
    banner.click("expand");
    assert_eq!(shown(&banner), 0.0);
    banner.click("expand");
    let acts = banner.click("action-reply");
    assert!(acts.contains(&Cmd::Invoke(7, "reply".into())), "{acts:?}");
    let closes = banner.click("close-banner");
    assert!(closes.contains(&Cmd::HideBanner(7)), "{closes:?}");
}

/// GNOME 51's button is 491 by 31 points in a card of 513.
#[test]
fn a_banners_actions_share_its_width() {
    let of = |banner: &Surface<Banner>, key: &str| {
        let mut all = banner.runtime.elements().into_iter();
        all.find(|e| e.key.as_deref() == Some(key))
            .expect("it is there")
            .rect
    };
    let mut open = Notice {
        expanded: true,
        ..notice()
    };
    let names = ["Reply", "A name that is so much longer"];
    for count in 1..=2 {
        let names = names[..count].iter();
        open.actions = names.map(|n| (n.to_string(), n.to_string())).collect();
        let banner = banner(open.clone());
        let card = of(&banner, "banner");
        let keys = open.actions.iter().map(|(key, _)| format!("action-{key}"));
        let all: Vec<_> = keys.map(|key| of(&banner, &key)).collect();
        let (first, last) = (all[0], all[count - 1]);
        assert_eq!(first[0] - card[0], 11.0);
        assert_eq!(card[0] + card[2] - last[0] - last[2], 11.0);
        assert_eq!(card[1] + card[3] - first[1] - first[3], 11.0);
        assert!(
            all.iter()
                .all(|b| b[3] == 31.0 && (b[2] - first[2]).abs() <= 1.0)
        );
    }
}

#[test]
fn the_button_that_opens_a_banner_shows_only_under_the_pointer() {
    let mut banner = banner(notice());
    let seen = |banner: &Surface<Banner>| {
        let mut all = banner.runtime.elements().into_iter();
        let button = all.find(|e| e.key.as_deref() == Some("expand"));
        button.expect("it is there").fill.a > 0.0
    };
    assert!(!seen(&banner));
    let (x, y) = banner.runtime.find("banner").expect("it is there");
    banner.runtime.pointer_move(x, y);
    banner.settle();
    assert!(seen(&banner));
    banner.runtime.pointer_move(0.0, 0.0);
    banner.settle();
    assert!(!seen(&banner));
}

#[test]
fn a_banner_stays_while_the_pointer_is_on_it() {
    let mut banner = banner(notice());
    let (x, y) = banner.runtime.find("banner").expect("it is there");
    banner.runtime.pointer_move(x, y);
    banner.settle();
    assert_eq!(banner.commands(), [Cmd::KeepBanner(None)]);
    assert!(banner.runtime.find("action-reply").is_some());
}

fn answerable() -> Notice {
    Notice {
        actions: Vec::new(),
        reply: Some(("button-0".into(), "Reply".into())),
        expanded: true,
        ..notice()
    }
}

#[test]
fn a_message_is_answered_in_its_banner() {
    let mut banner = banner(answerable());
    banner.click("answer");
    assert_eq!(banner.click("send"), []);
    banner.focus_on("reply");
    banner.type_in("private words");
    // A click beside the field keeps what is in it.
    assert!(
        !banner
            .click("banner")
            .contains(&Cmd::Invoke(7, "default".into()))
    );
    let sent = banner.click("send");
    let words = Secret("private words".into());
    assert_eq!(sent, [Cmd::ReplyTo(7, "button-0".into(), words)]);
    assert!(!format!("{sent:?}").contains("private"));
    assert!(!banner.read().contains("private words"));
}

#[test]
fn the_lock_takes_a_reply_away() {
    let mut banner = banner(answerable());
    banner.click("answer");
    banner.focus_on("reply");
    banner.type_in("private words");
    banner.runtime.state.gone();
    let locked = Session {
        locked: true,
        ..(*banner.runtime.state.session).clone()
    };
    banner.runtime.state.set(Arc::new(locked));
    banner.draw_again();
    assert!(!banner.read().contains("private words"));
    banner.click("answer");
    assert!(banner.runtime.find("send").is_none());
}

#[test]
fn the_keyboard_opens_a_banner_and_walks_its_buttons() {
    let mut banner = banner(answerable());
    let on = |banner: &mut Surface<Banner>, on_banner: bool, id: u64| {
        let session = Session {
            banner: Some(Notice { id, ..notice() }),
            on_banner,
            ..session()
        };
        let again = banner.runtime.state.set(Arc::new(session));
        banner.draw_again();
        again
    };
    assert!(!on(&mut banner, true, 8));
    assert_eq!(banner.commands(), [Cmd::KeepBanner(None)]);
    assert!(banner.runtime.find("action-reply").is_some(), "it is open");
    // The next one has the keyboard as well.
    assert!(on(&mut banner, true, 9));
    assert_eq!(banner.commands(), [Cmd::KeepBanner(None)]);
    assert!(!on(&mut banner, false, 9));
    let left = banner.commands();
    assert!(matches!(left[..], [Cmd::KeepBanner(Some(_))]), "{left:?}");
}

#[test]
fn deleting_in_an_empty_reply_keeps_the_notification() {
    let mut banner = banner(answerable());
    banner.click("answer");
    let event = KeyEvent {
        key: Key::Backspace,
        mods: Default::default(),
    };
    let press = move |b: &mut Banner, tx: &mut rune::Tx| assert!(banner::key(b, &event, tx));
    banner.runtime.update(press);
    assert!(!banner.commands().contains(&Cmd::Dismiss(7)));
}

/// As high as the GTK shell's, which has no gap where the cards would be.
#[test]
fn the_date_menu_only_has_room_for_the_cards_it_shows() {
    let height = |displays: Displays| {
        let s = Session {
            displays,
            look: shell::look(),
            ..session()
        };
        panel::date_size(&s, None).1
    };
    let clocks = || Displays {
        clocks: Some(Vec::new()),
        ..Default::default()
    };
    // GNOME Clocks isn't installed, and then it is.
    assert_eq!(height(Displays::default()), 424.0);
    assert_eq!(height(clocks()), 489.0);
    shell::set_look(shell::Look {
        text_scale: 1.25,
        ..Default::default()
    });
    let (without, with) = (height(Displays::default()), height(clocks()));
    let line = shell::body().line_height;
    shell::set_look(shell::Look::default());
    assert!(without > 424.0, "{without}");
    assert_eq!(with - without, 65.0 + line - 19.0);
}

/// A message in the list shows one line and its actions only once it is open, as GNOME's.
#[test]
fn a_message_in_the_list_opens() {
    let long = Notice {
        body: Styled::read(&"many words ".repeat(40)),
        actions: vec![("snooze".into(), "Snooze".into())],
        listed: vec![("snooze".into(), "Snooze".into())],
        ..notice()
    };
    let mut menu = date_menu(Session {
        notices: vec![long],
        ..session()
    });
    let high = |menu: &Surface<MenuState>| {
        let mut all = menu.runtime.elements().into_iter();
        let card = all.find(|e| e.key.as_deref() == Some("notice-7"));
        card.expect("it is there").rect[3]
    };
    let closed = high(&menu);
    assert!(!menu.read().contains("Snooze"), "{}", menu.read());
    assert_eq!(menu.click("expand-7"), []);
    menu.settle();
    // Five more lines, and a row of buttons.
    let line = adw::shell::body().line_height;
    assert_eq!(high(&menu), closed + 5.0 * line + 34.0);
    let invoke = [Cmd::Invoke(7, "snooze".into())];
    assert_eq!(menu.click("does-7-snooze"), invoke);
    menu.click("expand-7");
    menu.settle();
    assert_eq!(high(&menu), closed);
}

/// The button of a closed group's first message opens both.
#[test]
fn a_group_opens_with_its_first_message() {
    let listed = vec![("snooze".to_owned(), "Snooze".to_owned())];
    let first = Notice {
        listed,
        ..mail(9, "Third")
    };
    let mut menu = date_menu(Session {
        notices: vec![first, mail(8, "Second")],
        ..session()
    });
    menu.click("expand-9");
    menu.settle();
    let read = menu.read();
    assert!(read.contains("Second") && read.contains("Snooze"), "{read}");
}

/// A short message without actions has nothing more to show.
#[test]
fn a_short_message_has_no_button_to_open_it() {
    let menu = date_menu(Session {
        notices: vec![mail(8, "Second")],
        ..session()
    });
    assert!(menu.runtime.find("expand-8").is_none());
}
