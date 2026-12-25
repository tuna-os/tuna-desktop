//! Screen time with its daily limit and bedtime, and break reminders. What is counted, when
//! something is said and what the screen does then are the GTK shell's `wellbeing.rs`; here it gets
//! Runa's notifications, its on-screen display and the user's language.

use std::cell::RefCell;
use std::rc::Rc;

use tuna_shell_host::notifications::Urgency;

use crate::notify::NotifyUi;
use crate::session::Osd;
use crate::wellbeing::{BreakActionKind, ShellHooks};
use crate::words::{ntr, tr, tr_or};

/// The source of its notifications, and their icon.
const SOURCE: &str = "Wellbeing";
const ICON: &str = "alarm-symbolic";

/// What it has the rest of the shell do. May be called while nothing else is in use.
pub struct Means {
    /// Shows the seconds until a break.
    pub countdown: Box<dyn Fn(Osd)>,
    /// Takes them away, unless something else is shown there by now.
    pub countdown_ends: Box<dyn Fn()>,
    pub lock: Box<dyn Fn()>,
    /// Without colour, and darker. True once the compositor has done it.
    pub effects: Box<dyn Fn(bool, bool) -> bool>,
    /// The time a parent allows is up, or not: the compositor is not to unlock then. True once it
    /// has heard.
    pub limit: Box<dyn Fn(bool) -> bool>,
    /// The same for the lock screen. Called again and again.
    pub shield: Box<dyn Fn(bool)>,
}

/// The presses of a break's buttons, which wait for the next tick.
type Pressed = Rc<RefCell<Vec<BreakActionKind>>>;

/// Starts all of it. The `shutdown` of what this returns ends it, and writes down until when the
/// session was used.
#[cfg(not(test))]
pub fn start(own: Rc<NotifyUi>, means: Means) -> crate::wellbeing::ParentalControls {
    let pressed = Pressed::default();
    let hooks = hooks(own, means, pressed.clone());
    crate::wellbeing::start(hooks, pressed)
}

fn hooks(own: Rc<NotifyUi>, means: Means, pressed: Pressed) -> ShellHooks {
    let post = {
        let own = own.clone();
        move |title: String, body: String, actions: Vec<_>, urgent, replaces| {
            let urgency = if urgent { Urgency::High } else { Urgency::Low };
            let (title, body) = (said(&title), said(&body));
            own.post_with_actions(SOURCE, ICON, &title, &body, &actions, urgency, replaces)
        }
    };
    let (removes, listens, drops) = (own.clone(), own.clone(), own);
    let plain = post.clone();
    ShellHooks {
        post_notice: Rc::new(move |title, body, urgent, replaces| {
            plain(title, body, Vec::new(), urgent, replaces)
        }),
        remove_notice: Rc::new(move |id| removes.remove_notification(id)),
        show_countdown: Rc::new(move |text, progress| {
            let label = said(&text);
            (means.countdown)(Osd {
                icon: ICON.into(),
                spoken: label.clone(),
                label,
                level: Some(progress.clamp(0.0, 1.0) as f32),
                limit: 1.0,
                monitor: None,
            });
        }),
        hide_countdown: Rc::new(means.countdown_ends),
        lock: Rc::new(means.lock),
        post_action_notice: Rc::new(move |title, body, actions, urgent, replaces| {
            let actions = actions.into_iter().map(|(key, label)| (key, tr(&label)));
            post(title, body, actions.collect(), urgent, replaces)
        }),
        on_notice_action: Rc::new(move |id, key, does| {
            listens.on_notification_action(id, &key, does);
        }),
        drop_notice_actions: Rc::new(move |id| drops.drop_notification_actions(id)),
        break_action: Rc::new(move |kind| pressed.borrow_mut().push(kind)),
        effect_hook: Rc::new(means.effects),
        parental_lock: Rc::new(means.limit),
        parental_shield: Rc::new(means.shield),
    }
}

/// Marks GNOME's text and its plural.
const fn spans(one: &'static str, many: &'static str) -> (&'static str, &'static str) {
    (one, many)
}

type Format = (&'static str, &'static str);

/// With a number in them.
const COUNTED: [Format; 2] = [
    spans(
        "Screen Time Limit in %d Minute",
        "Screen Time Limit in %d Minutes",
    ),
    spans("Break in %d second", "Break in %d seconds"),
];
/// With a time in them, which is one of [`UNITS`].
const TIMED: [Format; 7] = [
    spans(
        "It will be time for a break in %s",
        "It will be time for a break in %s",
    ),
    spans(
        "Take a break from the device and move around for %s",
        "Take a break from the device and move around for %s",
    ),
    spans(
        "Take a break from the screen. Look at least 6 meters away for at least %s",
        "Take a break from the screen. Look at least 6 meters away for at least %s",
    ),
    spans(
        "Continue moving around for %s",
        "Continue moving around for %s",
    ),
    spans(
        "Continue looking away for %s",
        "Continue looking away for %s",
    ),
    spans(
        "You were due to take a break %s ago",
        "You were due to take a break %s ago",
    ),
    spans(
        "There is %s remaining in your break",
        "There are %s remaining in your break",
    ),
];
const UNITS: [Format; 4] = [
    spans("%d second", "%d seconds"),
    spans("%d minute", "%d minutes"),
    spans("%d hour", "%d hours"),
    spans("%d day", "%d days"),
];

/// Which of `formats` the English `text` was made with, and what is in the place of `%d` or `%s`.
fn made_with<'a>(text: &'a str, formats: &[Format]) -> Option<(Format, &'a str)> {
    formats.iter().find_map(|format| {
        [format.0, format.1].into_iter().find_map(|english| {
            let (before, after) = english.split_once('%')?;
            let part = text.strip_prefix(before)?.strip_suffix(&after[1..])?;
            Some((*format, part))
        })
    })
}

/// A text with a number: GNOME's words for it, and the number.
fn counted(text: &str, formats: &[Format]) -> Option<(Format, u64)> {
    let (format, number) = made_with(text, formats)?;
    Some((format, number.parse().ok()?))
}

/// What `wellbeing.rs` says in English, in the user's language. That file writes numbers and times
/// into its texts, and the GTK shell shows them as they are.
fn said(text: &str) -> String {
    if let Some(((one, many), n)) = counted(text, &COUNTED) {
        return ntr(one, many, n);
    }
    if let Some(((one, many), time)) = made_with(text, &TIMED)
        && let Some((unit, n)) = counted(time, &UNITS)
    {
        return ntr(one, many, n).replacen("%s", &ntr(unit.0, unit.1, n), 1);
    }
    match text {
        "It's time to stop using the device" => tr_or("It’s time to stop using the device", text),
        text => tr(text),
    }
}

#[cfg(test)]
pub mod tests {
    use std::cell::Cell;
    use std::sync::{Arc, Mutex};

    use tuna_shell_host::notifications::NotificationCenter;

    use super::*;
    use crate::wellbeing::{self, BreakType, BreakUiEvent, EffectState, ScreenTimeEvent};

    /// GNOME's text and plural behind each of what `wellbeing.rs` says.
    pub fn msgids() -> Vec<(String, String)> {
        let mut texts = vec![wellbeing::countdown_text(1), wellbeing::countdown_text(30)];
        let mut notices = vec![
            wellbeing::limit_upcoming_notice(),
            wellbeing::limit_reached_notice(),
        ];
        for kind in [BreakType::Eyesight, BreakType::Movement] {
            for secs in [1, 20, 60, 300, 7200, 200_000] {
                notices.push(wellbeing::upcoming_notice(kind, secs, true));
                notices.push(wellbeing::due_notice(kind, secs, true));
                notices.push(wellbeing::overdue_notice(secs, true));
                notices.push(wellbeing::interrupted_notice(secs, true));
                notices.push(wellbeing::in_progress_notice(kind, secs, true));
            }
        }
        texts.extend(notices.into_iter().flat_map(|n| [n.title, n.body]));
        let actions = [
            wellbeing::ACTION_TAKE,
            wellbeing::ACTION_DELAY,
            wellbeing::ACTION_SKIP,
        ];
        texts.extend(actions.map(|(_, label)| label.to_owned()));
        let mut ids = UNITS.to_vec();
        ids.extend(texts.iter().filter_map(|text| {
            let found = made_with(text, &COUNTED).or_else(|| made_with(text, &TIMED));
            found.map(|(format, _)| format)
        }));
        let of = |(one, many): Format| (one.to_owned(), many.to_owned());
        let plain = texts.iter().filter(|text| {
            made_with(text, &COUNTED).is_none() && made_with(text, &TIMED).is_none()
        });
        let plain = plain.map(|text| (text.replace('\'', "’"), String::new()));
        plain.chain(ids.into_iter().map(of)).collect()
    }

    #[test]
    fn english_stays_as_the_gtk_shell_says_it() {
        for text in [
            "Screen Time Limit in 10 Minutes",
            "It's time to stop using the device",
            "Break in 1 second",
            "Break in 30 seconds",
            "It will be time for a break in 2 minutes",
            "Continue looking away for 20 seconds",
            "There is 1 hour remaining in your break",
            "There are 3 days remaining in your break",
            "You were due to take a break 1 minute ago",
            "Bedtime in 10 Minutes",
        ] {
            assert_eq!(said(text), text);
        }
        let time = "There are 20 seconds remaining in your break";
        let (format, part) = made_with(time, &TIMED).unwrap();
        assert_eq!((format, part), (TIMED[6], "20 seconds"));
        assert_eq!(counted(part, &UNITS), Some((UNITS[0], 20)));
        assert_eq!(counted("some seconds", &UNITS), None);
    }

    /// What was asked of the rest of the shell.
    #[derive(Default)]
    struct Asked {
        shown: RefCell<Vec<Osd>>,
        ended: Cell<u32>,
        locked: Cell<u32>,
        effects: Cell<(bool, bool)>,
        limits: RefCell<Vec<bool>>,
        shields: RefCell<Vec<bool>>,
    }

    impl Asked {
        fn means(self: &Rc<Self>) -> Means {
            let [a, b, c, d, e, f] = [0; 6].map(|_| self.clone());
            Means {
                countdown: Box::new(move |osd| a.shown.borrow_mut().push(osd)),
                countdown_ends: Box::new(move || b.ended.set(b.ended.get() + 1)),
                lock: Box::new(move || c.locked.set(c.locked.get() + 1)),
                effects: Box::new(move |gray, dark| {
                    d.effects.set((gray, dark));
                    true
                }),
                limit: Box::new(move |reached| {
                    e.limits.borrow_mut().push(reached);
                    true
                }),
                shield: Box::new(move |reached| f.shields.borrow_mut().push(reached)),
            }
        }
    }

    #[test]
    fn a_break_is_a_notification_with_buttons_a_countdown_and_a_lock() {
        let _one = crate::test_dispatch_guard();
        let context = glib::MainContext::default();
        let _owner = context.acquire().unwrap();
        let center = Arc::new(Mutex::new(NotificationCenter::new()));
        let own = NotifyUi::new(center.clone(), || {});
        let (asked, pressed) = (Rc::new(Asked::default()), Pressed::default());
        let hooks = hooks(own.clone(), asked.means(), pressed.clone());
        let (mut effect, mut counting, mut resident) = (EffectState::default(), None, None);
        let mut dispatch = |event| {
            wellbeing::dispatch_break_ui(
                &hooks,
                &mut effect,
                &mut counting,
                &mut resident,
                &[event],
            );
            (effect, resident)
        };
        let kind = BreakType::Eyesight;
        dispatch(BreakUiEvent::StartCountdown {
            break_type: kind,
            due_in_secs: 30,
        });
        assert_eq!(asked.shown.borrow()[0].label, "Break in 30 seconds");
        assert_eq!(asked.shown.borrow()[0].level, Some(0.5));
        dispatch(BreakUiEvent::StopCountdown);
        assert_eq!(asked.ended.get(), 1);

        let due = wellbeing::due_notice(kind, 20, true);
        let (_, first) = dispatch(BreakUiEvent::Notify(due.clone()));
        let first = first.unwrap();
        {
            let center = center.lock().unwrap();
            let notice = &center.history()[0];
            assert_eq!(notice.urgency, Urgency::High);
            let labels: Vec<_> = notice.actions().iter().map(|a| &*a.label).collect();
            assert_eq!(labels, ["Take", "Delay"]);
        }
        own.chosen(first, "take");
        while context.iteration(false) {}
        assert_eq!(*pressed.borrow(), [BreakActionKind::Take]);

        // Quiet ones are only listed, and one takes the place of the other.
        dispatch(BreakUiEvent::Notify(wellbeing::due_notice(kind, 20, false)));
        dispatch(BreakUiEvent::Notify(wellbeing::overdue_notice(60, false)));
        {
            let center = center.lock().unwrap();
            assert_eq!(center.history().len(), 1);
            assert_eq!(center.history()[0].urgency, Urgency::Low);
            assert!(center.banners().is_empty());
        }
        dispatch(BreakUiEvent::DismissNotice);
        assert!(center.lock().unwrap().history().is_empty());
        dispatch(BreakUiEvent::LockScreen);
        assert_eq!(asked.locked.get(), 1);
        let (effect, _) = dispatch(BreakUiEvent::FadeScreen(true));
        wellbeing::maybe_send_effect(&hooks, &mut None, &effect);
        assert_eq!(asked.effects.get(), (false, true));
    }

    #[test]
    fn a_limit_is_one_notification_that_changes() {
        let center = Arc::new(Mutex::new(NotificationCenter::new()));
        let own = NotifyUi::new(center.clone(), || {});
        let hooks = hooks(own, Rc::new(Asked::default()).means(), Pressed::default());
        let (mut effect, mut resident) = (EffectState::default(), None);
        let mut says = |event| {
            wellbeing::dispatch_screen_time(&hooks, &mut effect, &mut resident, &[event]);
            let center = center.lock().unwrap();
            let all = center.history().iter();
            all.map(|n| n.summary().to_owned()).collect::<Vec<_>>()
        };
        let soon = ScreenTimeEvent::LimitUpcoming {
            remaining_secs: 600,
        };
        assert_eq!(says(soon), ["Screen Time Limit in 10 Minutes"]);
        let reached = says(ScreenTimeEvent::LimitReached);
        assert_eq!(reached, ["Screen Time Limit Reached"]);
        assert!(says(ScreenTimeEvent::LimitNoticeCleared).is_empty());
    }
}
