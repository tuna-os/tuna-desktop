//! Runa's dialogs on a 1920x1080 screen at a text scale of 1 and of 1.5: the text grows, the card
//! stays on the screen, and all of every label and button is in it.

use rune::{ElementInfo, Env, Runtime, TextStyle, col, text};

use super::*;
use crate::app_menu;
use crate::audio_selection_service::Device;
use crate::banner::{self, Banner};
use crate::device_dialog;
use crate::drag::Links;
use crate::input_views::{self, Chooser};
use crate::layout_guide::{self, Card};
use crate::layout_mode::Layout;
use crate::matrix_setup::{self, Account, Screen};
use crate::monitors;
use crate::notices::{Notice, Styled};
use crate::popups;
use crate::resize_popup;
use crate::screenshot::{self, Tool};
use crate::session::{Files, RunCommand};
use crate::shared::welcome_offers::Offer;
use crate::sheet::{self, Sheet};
use crate::spot::Spot;
use crate::welcome::{self, Welcome};

pub(crate) const SCREEN: (f32, f32) = (1920.0, 1080.0);
const LARGE: f32 = 1.5;
/// Where two sizes or edges are the same.
const HAIR: f32 = 0.5;

fn inside(inner: [f32; 4], outer: [f32; 4]) -> bool {
    inner[0] >= outer[0] - HAIR
        && inner[1] >= outer[1] - HAIR
        && inner[0] + inner[2] <= outer[0] + outer[2] + HAIR
        && inner[1] + inner[3] <= outer[1] + outer[3] + HAIR
}

fn key_of(e: &ElementInfo) -> Option<&str> {
    e.key.as_deref().and_then(|k| k.rsplit('/').next())
}

/// Whether something scrolls it up and down.
fn scrolled(all: &[ElementInfo], e: &ElementInfo) -> bool {
    let mut parent = e.parent;
    while let Some(at) = parent {
        if all[at].scroll_axes[1] {
            return true;
        }
        parent = all[at].parent;
    }
    false
}

/// What is written, and how large.
fn words(all: &[ElementInfo]) -> Vec<(String, f32, bool)> {
    all.iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| {
            let text = e.text.clone().or_else(|| {
                // A field says nothing of what is in it.
                e.text_style.as_ref().and(e.key.clone())
            })?;
            Some((text, e.text_style.as_ref()?.size, scrolled(all, e)))
        })
        .collect()
}

/// A field's input is as high as its own line, whatever holds it: the box that is drawn is its
/// parent, and this is the room in that.
fn room(all: &[ElementInfo], field: &ElementInfo) -> [f32; 4] {
    let entry = &all[field.parent.expect("a field is in an entry")];
    let [x, y, w, h] = entry.rect;
    let [left, top, right, bottom] = entry.inset;
    [x + left, y + top, w - left - right, h - top - bottom]
}

/// A field's label is only drawn as its placeholder, which is not among the elements' texts: all of
/// it has to fit on one line, as wide as the input and no higher than the entry.
fn label_fits(what: &str, label: &str, all: &[ElementInfo], field: &ElementInfo) {
    let style = field.text_style.as_ref().expect("a field has a font");
    let words = (label.to_owned(), style.size, style.weight);
    let line = |s: &(String, f32, f32), _: &mut Cx<_>| {
        let words = text(s.0.clone()).font(TextStyle::new(s.1, s.2));
        col().items_start().child(words.nowrap().key("line"))
    };
    let mut one = Runtime::new(words, line, (1e6, 1e3), Env::new(true, 1.0));
    one.frame(0.0);
    let ([_, _, long, high], _) = one.presented("line").unwrap();
    let [_, _, w, _] = field.rect;
    let [left, _, right, _] = field.inset;
    assert!(
        long <= w - left - right + HAIR,
        "{what}: {label:?}, {long} wide, is cut: {field:?}"
    );
    let [.., tall] = room(all, field);
    assert!(
        high <= tall + HAIR,
        "{what}: {label:?}, {high} high, is cut in {tall}: {field:?}"
    );
}

/// Checks one dialog as it is drawn, with the buttons that answer it.
fn check(what: &str, all: &[ElementInfo], answers: &[&str]) {
    let screen = [0.0, 0.0, SCREEN.0, SCREEN.1];
    check_card(what, all, "dialog", screen, |_| true, answers);
}

/// Whether it is the element with this key, or in it.
pub(crate) fn within(all: &[ElementInfo], e: &ElementInfo, key: &str) -> bool {
    let up = |e: &&ElementInfo| e.parent.map(|at| &all[at]);
    std::iter::successors(Some(e), up).any(|e| key_of(e) == Some(key))
}

/// [`check`], of a card with any key that has to stay in `bounds`, and of what `ours` says is its.
pub(crate) fn check_card(
    what: &str,
    all: &[ElementInfo],
    card: &str,
    bounds: [f32; 4],
    ours: impl Fn(&ElementInfo) -> bool,
    answers: &[&str],
) {
    let card = all.iter().find(|e| key_of(e) == Some(card));
    let card = card.unwrap_or_else(|| panic!("{what}: no card")).rect;
    assert!(inside(card, bounds), "{what}: the card is {card:?}");
    let ours = |e: &&ElementInfo| !e.exiting && ours(e);
    for e in all.iter().filter(ours).filter(|e| e.text.is_some()) {
        assert!(!e.text_cut, "{what}: cut: {e:?}");
        let [x, y, w, h] = e.rect;
        if let Some([long, high]) = e.text_size {
            let [left, top, right, bottom] = e.inset;
            assert!(long <= w - left - right + HAIR, "{what}: too wide: {e:?}");
            assert!(high <= h - top - bottom + HAIR, "{what}: too high: {e:?}");
        }
        if scrolled(all, e) {
            // It may go on above and below.
            assert!(
                x >= card[0] - HAIR && x + w <= card[0] + card[2] + HAIR,
                "{what}: beside the card {card:?}: {e:?}"
            );
        } else {
            assert!(
                inside([x, y, w, h], card),
                "{what}: outside {card:?}: {e:?}"
            );
            assert!(inside(e.rect, e.visible), "{what}: clipped: {e:?}");
        }
    }
    // What is typed in a field is all in its entry.
    let fields = |e: &&ElementInfo| e.role == "textbox";
    for e in all.iter().filter(ours).filter(fields) {
        assert!(
            inside(e.rect, room(all, e)),
            "{what}: cut by its entry: {e:?}"
        );
    }
    // Buttons, check boxes, options and fields. Those that don't scroll are all in sight.
    for e in all.iter().filter(ours).filter(|e| e.focusable) {
        if !scrolled(all, e) {
            assert!(
                inside(e.rect, card),
                "{what}: outside the card {card:?}: {e:?}"
            );
            assert!(inside(e.rect, e.visible), "{what}: clipped: {e:?}");
        }
    }
    for answer in answers {
        let button = all.iter().find(|e| key_of(e) == Some(answer));
        let button = button.unwrap_or_else(|| panic!("{what}: there is no {answer:?}"));
        assert!(!scrolled(all, button), "{what}: {answer} scrolls");
        assert!(inside(button.rect, card), "{what}: {button:?}");
        assert!(inside(button.rect, button.visible), "{what}: {button:?}");
    }
}

/// [`check`]s what `draw` draws at both scales, and that all of its text grows.
fn grows(what: &str, answers: &[&str], draw: impl Fn() -> Vec<ElementInfo>) {
    let check = |what: &str, all: &[ElementInfo]| check(what, all, answers);
    grows_checked(what, check, draw);
}

/// [`grows`], with another check.
pub(crate) fn grows_checked(
    what: &str,
    check: impl Fn(&str, &[ElementInfo]),
    draw: impl Fn() -> Vec<ElementInfo>,
) {
    let [usual, large] = [1.0, LARGE].map(|text_scale| {
        shell::set_look(Look {
            text_scale,
            ..Look::default()
        });
        let all = draw();
        // Under the same look, which the sizes of some surfaces follow.
        check(&format!("{what} at {text_scale}"), &all);
        shell::set_look(Look::default());
        words(&all)
    });
    assert!(!usual.is_empty(), "{what}: no words");
    for (text, size, scrolled) in &usual {
        let grown = large.iter().filter(|(t, ..)| t == text);
        let mut grown = grown.map(|(_, size, _)| *size).peekable();
        // A long list builds only what is in sight.
        assert!(*scrolled || grown.peek().is_some(), "{what}: {text:?} went");
        assert!(grown.all(|g| g > *size), "{what}: {text:?} stays at {size}");
    }
}

fn on_screen(s: Session) -> Session {
    Session {
        screen: SCREEN,
        ..s
    }
}

fn popped(view: fn(&Popup, &mut Cx<Popup>) -> El, alt: bool, s: Session) -> Vec<ElementInfo> {
    let make = |session, cmds| Popup {
        session,
        cmds,
        shown: true,
        alt,
    };
    let dialog = Surface::new(make, view, SCREEN, on_screen(s));
    dialog.runtime.elements()
}

/// A dialog of the session, with two buttons unless said otherwise.
fn asked(title: &str, body: &str, buttons: [&'static str; 2]) -> Dialog {
    Dialog {
        title: title.into(),
        body: body.into(),
        busy: Vec::new(),
        buttons: buttons.map(|b| (b, Cmd::EndSession(None))).into(),
        default: 0,
        cancel: Cmd::EndSession(None),
    }
}

const TWO: [&str; 2] = ["answer-0", "answer-1"];

fn modal(what: &str, answers: &[&str], s: impl Fn() -> Session) {
    grows(what, answers, || popped(dialogs::dialog, false, s()));
}

#[test]
fn the_end_session_dialog_fits_with_large_text() {
    let busy = |i: usize| BusyApp {
        app: ["editor", "calc"][i % 2].into(),
        reason: "Saving your unsaved changes".into(),
    };
    let names = [
        "Ada Lovelace",
        "Grace Brewster Hopper",
        "Katherine Johnson",
        "Margaret Hamilton",
    ];
    let session = |boot_menu| {
        let mut dialog = asked(
            "Restart & Install Updates",
            "The system will restart and install updates automatically in 60 seconds",
            ["Cancel", "Restart & Install"],
        );
        dialog.buttons[1].1 = Cmd::EndSession(Some(PowerAction::Restart));
        dialog.busy = (0..6).map(busy).collect();
        Session {
            dialog: Some(dialog),
            ending: Some(Ending {
                install: Some(true),
                low_battery: true,
                boot_menu,
                people: names.map(|n| (n.into(), Icon::Missing)).into(),
            }),
            ..session()
        }
    };
    modal("end session", &TWO, || session(false));
    grows(
        "end session with the boot menu",
        &["answer-0", "boot-options"],
        || popped(dialogs::dialog, true, session(true)),
    );
}

#[test]
fn the_questions_about_files_and_apps_fit_with_large_text() {
    let held = |destructive| {
        let (dialog, files) = crate::cloud_drives::tests::question();
        let name = |i| format!("Documents/Quarterly reports/2026/Summary of quarter {i}.odt");
        Session {
            dialog: Some(dialog),
            files: Some(Files {
                names: Same::new((0..40).map(name).collect()),
                destructive,
                ..files
            }),
            ..session()
        }
    };
    modal("held files", &TWO, || held(false));
    modal("held files to throw away", &TWO, || held(true));
    for delete in [false, true] {
        modal("uninstall", &TWO, || {
            let mut dialog = asked(
                "Uninstall GNU Image Manipulation Program?",
                "GNU Image Manipulation Program will be removed from this computer",
                ["Cancel", "Uninstall"],
            );
            dialog.buttons[1].1 = Cmd::Remove(removal::Answer::Uninstall);
            Session {
                dialog: Some(dialog),
                delete_data: Some(delete),
                ..session()
            }
        });
    }
}

#[test]
fn the_shells_questions_fit_with_large_text() {
    modal("display change", &TWO, || Session {
        dialog: Some(asked(
            "Keep these display settings?",
            "Settings changes will revert in 20 seconds",
            ["Revert Settings", "Keep Changes"],
        )),
        ..session()
    });
    modal("permission", &TWO, || Session {
        dialog: Some(asked(
            "Allow Text Editor to see your clipboard?",
            "It can read what you copy in any other app until you take this back in Settings",
            ["Deny", "Allow"],
        )),
        ..session()
    });
    for on in [false, true] {
        for aid in [KeyboardAid::StickyKeys, KeyboardAid::SlowKeys] {
            grows("keyboard aid", &TWO, || {
                let s = Session {
                    aid: Some(keyboard_aids::dialog((aid, on))),
                    ..session()
                };
                popped(keyboard_aids::view, false, s)
            });
        }
    }
}

#[test]
fn a_portals_question_fits_with_large_text() {
    let choices = || {
        let cameras = [("front", "Front camera"), ("back", "Rear camera")];
        vec![
            control(
                "remember",
                "Remember this decision for this app",
                &[],
                "true",
            ),
            control("camera", "Camera", &cameras, "front"),
        ]
    };
    for labels in [["", ""], ["Don't Share Anything", "Share the Whole Screen"]] {
        modal("portal question", &TWO, || {
            let mut s = portal_question(labels, 300, choices());
            let asker = s.asker.as_mut().expect("an asker");
            asker.id = "org.example.averylongorganisation.ScreenRecorder.Development".into();
            s
        });
    }
}

#[test]
fn the_stuck_window_warning_fits_with_large_text() {
    grows("stuck window", &TWO, || {
        let dialog = asked(
            "“GNU Image Manipulation Program” Is Not Responding",
            "You may choose to wait a short while for it to continue or force the app to quit entirely",
            ["Force Quit", "Wait"],
        );
        let s = Session {
            stuck: vec![Stuck {
                window: 1,
                dialog,
                at: [0.0, 0.0, SCREEN.0, SCREEN.1],
                monitor: None,
            }],
            ..session()
        };
        let make = |session, cmds| Warning {
            session,
            cmds,
            shown: true,
            window: 1,
        };
        let warning = Surface::new(make, dialogs::stuck, SCREEN, on_screen(s));
        warning.runtime.elements()
    });
}

#[test]
fn run_a_command_fits_with_large_text() {
    for error in [
        None,
        Some("Failed to execute child process “gnome-terminal-with-a-long-name” (No such file)"),
    ] {
        grows("run a command", &["command"], || {
            let s = Session {
                run: Some(RunCommand {
                    error: error.map(str::to_owned),
                    history: Vec::new(),
                    completion: None,
                }),
                ..session()
            };
            let make = |session, cmds| {
                let mut run = Run::new(cmds);
                run.set(session);
                run.shown = true;
                run
            };
            let run = Surface::new(make, dialogs::run, SCREEN, on_screen(s));
            run.runtime.elements()
        });
    }
}

fn prompted(what: &str, answers: &[&str], prompt: impl Fn() -> Prompt) {
    grows(what, answers, || {
        let make = |session, cmds| {
            let mut ui = PromptUi::new(cmds);
            ui.set(session);
            ui.shown = true;
            ui
        };
        let s = on_screen(asks(prompt()));
        let all = Surface::new(make, prompt::view, SCREEN, s)
            .runtime
            .elements();
        for (i, asked) in prompt().fields.iter().enumerate() {
            let key = format!("field-{i}");
            let field = all.iter().find(|e| key_of(e) == Some(&key));
            let field = field.unwrap_or_else(|| panic!("{what}: there is no {key}"));
            label_fits(what, &asked.label, &all, field);
        }
        all
    });
}

fn field(label: &str, needs: Needs) -> PromptField {
    PromptField {
        label: label.into(),
        needs,
        ..Default::default()
    }
}

const OK: [&str; 2] = ["cancel", "ok"];

#[test]
fn password_dialogs_fit_with_large_text() {
    prompted("polkit", &OK, || Prompt {
        body: "Authentication is required to install software from a source that is not \
               trusted on this computer"
            .into(),
        user: Some(("Grace Brewster Hopper".into(), true)),
        error: Some("Sorry, that didn’t work. Please try again.".into()),
        info: Some("Swipe your finger across the fingerprint reader".into()),
        ..authentication(3)
    });
    prompted("keyring", &OK, || Prompt {
        title: "Choose a password for the new keyring".into(),
        body: "An application wants to create a new keyring called “Passwords and Keys”. \
               Choose the password you want to use for it."
            .into(),
        user: None,
        fields: vec![
            field("Password", Needs::Nothing),
            field("Confirm Password", Needs::Nothing),
        ],
        check: Some((
            "Automatically unlock this keyring whenever I’m logged in".into(),
            false,
        )),
        ok: "Continue".into(),
        ..authentication(3)
    });
    prompted("Wi-Fi", &OK, || Prompt {
        title: "Authentication Required".into(),
        body: "Passwords or encryption keys are required to access the wireless network \
               “The Neighbourhood Library Public Network”."
            .into(),
        user: None,
        ok: "Connect".into(),
        ..authentication(3)
    });
    prompted("mount password", &OK, || Prompt {
        title: "Unlock Volume".into(),
        body: "Enter a passphrase to unlock the volume “Holiday photographs backup” \
               (500 GB encrypted)"
            .into(),
        user: None,
        options: ["Hidden Volume", "Windows System Volume", "Uses Keyfiles"]
            .map(str::to_owned)
            .into(),
        instead: Some(("Use Disks instead".into(), Some("Open Disks".into()))),
        fields: vec![
            field("PIM Number", Needs::Pim),
            field("Password", Needs::Nothing),
        ],
        check: Some(("Remember the password until you log out".into(), false)),
        ok: "Unlock".into(),
        ..authentication(3)
    });
}

#[test]
fn the_busy_volume_question_fits_with_large_text() {
    prompted("busy volume", &["choice-1", "choice-0"], || Prompt {
        title: "Volume is busy".into(),
        body: "One or more applications are keeping the volume busy.".into(),
        user: None,
        fields: vec![],
        choosing: true,
        choices: vec![(1, "Cancel".into()), (0, "Unmount Anyway".into())],
        apps: vec![
            ("org.example.Files".into(), "Files".into()),
            (
                "org.example.Gimp".into(),
                "GNU Image Manipulation Program".into(),
            ),
        ],
        ..authentication(3)
    });
}

#[test]
fn the_welcome_dialog_fits_with_large_text() {
    grows("welcome", &["tour", "skip"], || {
        let s = Session {
            welcome: Some(Welcome {
                id: 3,
                title: "Welcome to Tuna OS Marlin".into(),
                logo: None,
                offers: vec![Offer::Tour],
                modal: true,
            }),
            ..session()
        };
        popped(welcome::view, false, s)
    });
}

#[test]
fn a_vpn_password_dialog_fits_with_large_text() {
    prompted("VPN", &OK, || Prompt {
        title: "Authentication Required".into(),
        body: "Authentication is required to connect to “University of Southern California \
               Research Network (Full Tunnel)”"
            .into(),
        user: None,
        fields: vec![
            field("Password", Needs::Something),
            field("Group Password", Needs::Something),
            field("Private Key Password", Needs::Something),
        ],
        ok: "Connect".into(),
        ..authentication(3)
    });
}

#[test]
fn the_audio_device_dialog_fits_with_large_text() {
    let all = [Device::Headphones, Device::Headset, Device::Microphone];
    for devices in [&all[..], &all[..2]] {
        grows("audio device", &["cancel", "settings"], || {
            let s = Session {
                devices: Some(devices.to_vec()),
                ..session()
            };
            popped(device_dialog::view, false, s)
        });
    }
}

#[test]
fn the_matrix_setup_prompts_fit_with_large_text() {
    let account = || Account {
        user_id: "@grace.brewster.hopper:matrix.averylongorganisation.example.org".into(),
        set_up: false,
        published: false,
        has_key: true,
    };
    let asked = |screen: Screen| move || matrix_setup::prompt(&screen);
    // An id, as the prompts' board gives one: the dialog takes no fields of the one it has.
    let shown = |screen: Screen| {
        let prompt = asked(screen);
        move || Prompt { id: 3, ..prompt() }
    };
    let key = shown(Screen::Key(account()));
    prompted("recovery key", &OK, &key);
    prompted("wrong recovery key", &OK, || Prompt {
        error: Some(matrix_setup::recovery_error("org.tunaos.Identity1.Error.Conflict").into()),
        ..key()
    });
    for (what, screen) in [
        ("publish", Screen::Publish(account())),
        ("published", Screen::Published(account())),
    ] {
        prompted(what, &["choice-0", "choice-1"], shown(screen));
    }
    for (what, screen) in [
        ("unavailable", Screen::Unavailable),
        ("no account", Screen::NoAccount),
    ] {
        prompted(what, &["choice-0"], shown(screen));
    }
}

#[test]
fn the_layout_tours_cards_fit_with_large_text() {
    let tour = |what: &str, answers: &[&str], card: Card| {
        let check = |what: &str, all: &[ElementInfo]| {
            let surface = layout_guide::size();
            assert!(surface.0 <= SCREEN.0 && surface.1 <= SCREEN.1, "{what}");
            let bounds = [0.0, 0.0, surface.0, surface.1];
            check_card(what, all, "tour", bounds, |_| true, answers);
        };
        grows_checked(what, check, || {
            let s = on_screen(Session {
                layout_tour: Some(card.clone()),
                ..session()
            });
            let make = |session, cmds| Popup {
                session,
                cmds,
                shown: true,
                alt: false,
            };
            let ui = Surface::new(make, layout_guide::view, layout_guide::size(), s);
            ui.runtime.elements()
        });
    };
    let offer = |part| Card::Offer {
        layout: Layout::Scrolling,
        part,
        note: "These are practice windows. Yours stay where they are.",
    };
    tour("offer", &["skip", "take"], offer(None));
    tour(
        "a part's offer",
        &["skip", "next", "take"],
        offer(Some((2, 3))),
    );
    let step = Card::Step {
        layout: Layout::Scrolling,
        part: Some((2, 3)),
        step: "Part 2 of 3: Scrolling, step 11 of 12".into(),
        prompt: "Put two windows in one column: Super+I or Super+Shift+[; or drag one's title bar \
                 to the other's top or bottom edge"
            .into(),
        note: "These are practice windows. Yours stay where they are.",
    };
    tour("step", &["skip", "next"], step);
    let _guard = crate::test_dispatch_guard();
    let (_, finished) = crate::layout_guide::tests::finished();
    tour("done", &["done"], finished);
}

/// The lock screen with `view`, of which the card `card` and what is in it is checked.
fn locked_grows(what: &str, card: &str, answers: &[&str], view: impl Fn() -> LockView) {
    let screen = [0.0, 0.0, SCREEN.0, SCREEN.1];
    let check = |what: &str, all: &[ElementInfo]| {
        check_card(what, all, card, screen, |e| within(all, e, card), answers);
        // The question is in a scroller, which has nothing to scroll on this screen.
        for e in all.iter().filter(|e| within(all, e, card)) {
            if e.text.is_some() || e.focusable {
                assert!(inside(e.rect, e.visible), "{what}: clipped: {e:?}");
            }
        }
        if let Some(field) = all.iter().find(|e| key_of(e) == Some("answer")) {
            label_fits(what, "Password", all, field);
        }
    };
    grows_checked(what, check, || {
        let make = |session, cmds| {
            let mut screen = LockScreen::new(cmds);
            screen.set(session);
            screen
        };
        let s = on_screen(locked(view()));
        Surface::new(make, lock::view, SCREEN, s).runtime.elements()
    });
}

#[test]
fn the_lock_screens_question_fits_with_large_text() {
    let found = |all: &[ElementInfo]| all.iter().any(|e| key_of(e) == Some("submit"));
    assert!(found(
        &crate::tests::lock_screen(asked_question())
            .runtime
            .elements()
    ));
    locked_grows("lock question", "question", &[], asked_question);
}

fn asked_question() -> LockView {
    LockView {
        name: "Grace Brewster Murray Hopper".into(),
        question: "Password".into(),
        message: Some(("Sorry, that didn’t work. Please try again.".into(), true)),
        open: true,
        ..crate::tests::asked()
    }
}

#[test]
fn the_lock_screens_end_session_approval_fits_with_large_text() {
    locked_grows("parent's approval", "dialog", &OK, || LockView {
        limit: true,
        approval: Some(Prompt {
            body: "Authentication is required to change the screen time limits of another user"
                .into(),
            user: Some(("Grace Brewster Hopper".into(), true)),
            ..authentication(3)
        }),
        ..crate::tests::asked()
    });
    locked_grows("end session over the lock", "dialog", &TWO, || LockView {
        ending: Some(asked_to_end()),
        ..crate::tests::asked()
    });
}

fn asked_to_end() -> Dialog {
    asked(
        "Power Off",
        "Other users are logged in. Powering off now may lose their unsaved work.",
        ["Cancel", "Power Off"],
    )
}

// Surfaces that are not dialogs: a banner, an app's menu, the switchers, the pad's screen and the
// resize popup. Those without a card of their own are checked against their own surface.

/// A surface on its own, at the origin of its own bounds, that is itself on the screen.
fn on_the_screen(what: &str, (width, height): (f32, f32)) -> [f32; 4] {
    assert!(
        width <= SCREEN.0 && height <= SCREEN.1,
        "{what}: the surface is {width}x{height}"
    );
    [0.0, 0.0, width, height]
}

/// Text that is a line too long for its place ends in an ellipsis, as it does in GNOME. It is cut at
/// both sizes, and all of what is drawn is in its row, which is in the card.
fn elided(what: &str, all: &[ElementInfo], card: &str, cut: &[&str]) {
    let card = all.iter().find(|e| key_of(e) == Some(card));
    let card = card.unwrap_or_else(|| panic!("{what}: no card")).rect;
    for text in cut {
        let mut found = all
            .iter()
            .filter(|e| !e.exiting && e.text.as_deref() == Some(text));
        let e = found
            .next()
            .unwrap_or_else(|| panic!("{what}: {text:?} went"));
        assert!(
            e.text_cut,
            "{what}: {text:?} is not cut, so it is not long: {e:?}"
        );
        let holder = &all[e.parent.expect("it is in a row")];
        assert!(
            inside(e.rect, holder.rect),
            "{what}: {text:?} leaves {holder:?}"
        );
        assert!(inside(e.rect, card), "{what}: {text:?} leaves {card:?}");
        assert!(
            inside(e.rect, e.visible),
            "{what}: {text:?} is clipped: {e:?}"
        );
    }
}

/// Every place `text` is written in the element with this key, in a tile or row whose key starts with
/// one of `tiles`: there it is a line too long for its place, so it ends in an ellipsis at both
/// sizes, and all of it is in what is left of the tile when its padding is taken away, which is in
/// the scope. Adwaita's tiles are a point short of the padding under a name, whatever the size.
fn tiled(what: &str, all: &[ElementInfo], key: &str, tiles: &[&str], text: &str) {
    let scope = all.iter().find(|e| key_of(e) == Some(key));
    let scope = scope.unwrap_or_else(|| panic!("{what}: no {key:?}")).rect;
    let written =
        |e: &&ElementInfo| !e.exiting && e.text.as_deref() == Some(text) && within(all, e, key);
    let mut found = all.iter().filter(written).peekable();
    assert!(found.peek().is_some(), "{what}: {text:?} went");
    for e in found {
        assert!(
            e.text_cut,
            "{what}: {text:?} is not cut, so it is not long: {e:?}"
        );
        let up = std::iter::successors(e.parent, |at| all[*at].parent);
        let mut above = up.map(|at| &all[at]);
        let named = |t: &&ElementInfo| {
            key_of(t).is_some_and(|k| tiles.iter().any(|tile| k.starts_with(tile)))
        };
        let held = above.find(named);
        let held =
            held.unwrap_or_else(|| panic!("{what}: {text:?} is in none of {tiles:?}: {e:?}"));
        let [x, y, w, h] = held.rect;
        let [left, top, right, bottom] = held.inset;
        let room = [x + left, y + top, w - left - right, h - top - bottom + 1.0];
        assert!(
            inside(e.rect, room),
            "{what}: {text:?} leaves the room {room:?} of {held:?}"
        );
        assert!(
            inside(held.rect, scope),
            "{what}: {held:?} leaves {scope:?}"
        );
        assert!(
            inside(e.rect, e.visible),
            "{what}: {text:?} is clipped: {e:?}"
        );
    }
}

/// Everything but the text that is cut.
fn except<'a>(cut: &'a [&str]) -> impl Fn(&ElementInfo) -> bool + 'a {
    move |e| !e.text.as_deref().is_some_and(|t| cut.contains(&t))
}

fn long_notice() -> Notice {
    Notice {
        id: 7,
        app: "GNU Image Manipulation Program".into(),
        source: "gimp".into(),
        title: "Export of “Holiday photographs 2026.xcf” has finished".into(),
        body: Styled::read(
            "All 214 layers were flattened and saved as a PNG file in your Pictures folder. \
             Open the folder to share the result, or keep editing the original image and export \
             it again whenever you like.",
        ),
        actions: vec![
            ("show".into(), "Show in Folder".into()),
            ("share".into(), "Share the Image".into()),
            ("undo".into(), "Undo the Export".into()),
        ],
        has_default: true,
        expanded: true,
        ..Default::default()
    }
}

#[test]
fn a_notification_banner_fits_with_large_text() {
    let with_reply = |n: Notice| Notice {
        reply: Some(("reply".into(), "Write a Reply".into())),
        ..n
    };
    let notices = [
        ("banner", long_notice(), ["action-show", "action-undo"]),
        (
            "banner with a reply",
            with_reply(Notice {
                actions: vec![("show".into(), "Show in Folder".into())],
                ..long_notice()
            }),
            ["answer", "action-show"],
        ),
    ];
    for (what, notice, answers) in notices {
        let check = |what: &str, all: &[ElementInfo]| {
            let bounds = on_the_screen(what, banner::size());
            // Without its first line, which is there, unseen, under all of it while that is shown.
            let seen = |e: &ElementInfo| !e.inert;
            check_card(what, all, "banner", bounds, seen, &answers);
        };
        grows_checked(what, check, || {
            let make = |session, cmds| {
                let mut banner = Banner::new(cmds);
                banner.set(session);
                banner.shown = true;
                banner
            };
            let s = Session {
                banner: Some(notice.clone()),
                ..on_screen(session())
            };
            Surface::new(make, banner::view, banner::size(), s)
                .runtime
                .elements()
        });
    }
}

/// The menu of an app's icon, in the dash (above it) or in the app grid (beside it).
fn menu_of(icon: [f32; 4], side: app_menu::Side, rows: Vec<app_menu::Row>) -> Session {
    let mut s = on_screen(session());
    s.launcher.menu = Some(app_menu::Menu {
        app: "gimp".into(),
        rows,
        at: app_menu::Anchor {
            on: Spot::primary(SCREEN),
            icon,
            what: crate::zoom::What::Tile(96.0),
            side,
            keyboard: false,
        },
    });
    s
}

fn menu_facts(windows: [&str; 2]) -> app_menu::Facts {
    app_menu::Facts {
        windows: vec![(3, windows[0].into()), (4, windows[1].into())],
        installed: true,
        can_open_new_window: true,
        actions: vec![
            (
                "new-image".into(),
                "Create a New Image from the Clipboard".into(),
            ),
            ("open-recent".into(), "Open a Recently Used Image".into()),
            ("new-window".into(), "Open an Empty Window".into()),
        ],
        favorite: Some(true),
        dual_gpu: true,
        software: true,
        store_page: true,
        ..Default::default()
    }
}

/// The menu at the places an icon can be: in the dash, and in the grid at the left and at the
/// right, where there is no room beside it.
fn menus(what: &str, rows: &[app_menu::Row], cut: &[&str]) {
    // The first window and Quit.
    let last = format!("menu-{}", rows.len() - 1);
    let at = [
        ("dash", [900.0, 980.0, 76.0, 76.0], app_menu::Side::Above),
        (
            "grid, left",
            [150.0, 300.0, 96.0, 96.0],
            app_menu::Side::Beside,
        ),
        (
            "grid, right",
            [1700.0, 300.0, 96.0, 96.0],
            app_menu::Side::Beside,
        ),
    ];
    for (place, icon, side) in at {
        let what = format!("{what}, {place}");
        let check = |what: &str, all: &[ElementInfo]| {
            let screen = [0.0, 0.0, SCREEN.0, SCREEN.1];
            let answers = ["menu-1", &last];
            check_card(what, all, "app-menu", screen, except(cut), &answers);
            elided(what, all, "app-menu", cut);
        };
        grows_checked(&what, check, || {
            let s = menu_of(icon, side, rows.to_vec());
            let make = |session, cmds| {
                let mut sheet = Sheet::new(cmds, Links::default());
                sheet.shown = true;
                sheet.set(session);
                sheet
            };
            Surface::new(make, sheet::view, SCREEN, s)
                .runtime
                .elements()
        });
    }
}

#[test]
fn an_apps_menu_fits_with_large_text() {
    let titles = [
        "Holiday photographs 2026.xcf – GIMP",
        "Scanned invoice, page 2 of 14.png – GIMP",
    ];
    menus("app menu", &app_menu::rows(&menu_facts(titles)), &[]);
    // A row of more than 40 letters is as wide as the menu gets, and ends in an ellipsis.
    let long = "Scanned invoice for the new kitchen, page 2 of 14, corrected.png – GIMP";
    let rows = app_menu::rows(&menu_facts([titles[0], long]));
    menus("app menu with a long row", &rows, &[long]);
}

/// Apps and windows for the switchers, with long names and titles.
fn long_titles() -> Session {
    let names = [
        ("gimp", "GNU Image Manipulation Program"),
        ("writer", "LibreOffice Writer Word Processor"),
        ("editor", "Text Editor"),
        ("files", "Files"),
        ("terminal", "Terminal"),
    ];
    let title = |id: u64| match id {
        1 => "Holiday photographs from the mountains 2026.xcf",
        2 => "Scanned invoice for the new kitchen, page 2 of 14.png",
        3 => "Minutes of the annual general meeting.odt",
        4 => "notes.txt",
        5 => "Documents/Quarterly reports/2026 – Files",
        _ => "grace@averylongmachinename: ~/src/projects/tuna-desktop/runa/src/tests",
    };
    let app = |id: u64| match id {
        1 | 2 => names[0].0,
        3 => names[1].0,
        4 => names[2].0,
        5 => names[3].0,
        _ => names[4].0,
    };
    let window = |id: u64| Window {
        id,
        title: title(id).into(),
        app: Some(app(id).into()),
        focused: id == 1,
    };
    Session {
        windows: (1..=6).map(window).collect(),
        apps: Same::new(names.map(|(id, name)| crate::tests::app(id, name)).into()),
        ..on_screen(session())
    }
}

/// The switchers' surfaces are as big as their cards, with room for a shadow.
fn switched(all: bool, strip: bool) -> Session {
    let mut s = long_titles();
    // The first window of each app, or every window.
    let items: Vec<(u64, usize)> = match all {
        true => (1..=6).map(|id| (id, 1)).collect(),
        false => vec![(1, 2), (3, 1), (4, 1), (5, 1), (6, 1)],
    };
    s.switcher = Some(Switcher {
        chosen: Some(1),
        all,
        windows: if strip { vec![1, 2] } else { Vec::new() },
        window: strip.then_some(1),
        items,
        ..Default::default()
    });
    Follow::default().follow(&mut s, Instant::now());
    s
}

/// One of the switchers' cards at both sizes. Each is on a surface of its own, with room around it
/// for its shadow, which is where it is checked.
fn switched_fits(
    what: &str,
    (all, strip): (bool, bool),
    cut: &[&str],
    view: fn(&Popup, &mut Cx<Popup>) -> El,
    surface: fn(&Switcher) -> [f32; 4],
) {
    let of = |s: &Session| surface(s.switcher.as_ref().expect("a switcher"));
    let check = |what: &str, elements: &[ElementInfo]| {
        let [.., width, height] = of(&switched(all, strip));
        let bounds = on_the_screen(what, (width, height));
        check_card(what, elements, "switcher", bounds, except(cut), &[]);
        elided(what, elements, "switcher", cut);
    };
    grows_checked(what, check, || {
        let s = switched(all, strip);
        let [x, y, width, height] = of(&s);
        let screen = [0.0, 0.0, SCREEN.0, SCREEN.1];
        assert!(inside([x, y, width, height], screen), "{what}: {x} {y}");
        let make = |session, cmds| Popup {
            session,
            cmds,
            shown: true,
            alt: true,
        };
        let ui = Surface::new(make, view, (width, height), s);
        ui.runtime.elements()
    });
}

#[test]
fn the_app_and_window_switchers_fit_with_large_text() {
    let list = |s: &Switcher| s.list.surface();
    let below = |s: &Switcher| s.strip.as_ref().expect("windows below").surface();
    // An app's name is a line of the width of its icon, and a window's title of its picture's.
    let apps = [
        "GNU Image Manipulation Program",
        "LibreOffice Writer Word Processor",
    ];
    let titles = [
        "Holiday photographs from the mountains 2026.xcf",
        "Scanned invoice for the new kitchen, page 2 of 14.png",
    ];
    switched_fits("app switcher", (false, false), &apps, switcher::view, list);
    switched_fits(
        "windows of an app",
        (false, true),
        &titles,
        switcher::windows,
        below,
    );
    // The chosen window's title goes under all of them.
    switched_fits("window switcher", (true, false), &[], switcher::view, list);
}

/// What the compositor says when a terminal, or any window with a grid, is resized.
#[test]
fn the_resize_popup_fits_with_large_text() {
    let popup = tuna_shell_control::ResizePopup {
        connector: None,
        x: 100,
        y: 100,
        width: 1200,
        height: 700,
        columns: 999,
        rows: 999,
    };
    let check = |what: &str, all: &[ElementInfo]| {
        let bounds = on_the_screen(what, resize_popup::room());
        check_card(what, all, "resize-popup", bounds, |_| true, &[]);
    };
    grows_checked("resize popup", check, || {
        let size = resize_popup::Size {
            text: resize_popup::text(&popup),
        };
        let make = |_, _| size;
        Surface::new(make, resize_popup::view, resize_popup::room(), session())
            .runtime
            .elements()
    });
}

/// A tablet's layout, with labels to the left and to the right of its picture.
const TABLET: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="1000" height="600">
  <rect id="ButtonA" class="A Button" x="340" y="100" width="40" height="20"/>
  <path id="LeaderA" class="A Leader" d="M 340 110 L 300 110"/>
  <rect id="LabelA" class="A Label" x="290" y="104" width="4" height="4"/>
  <rect id="ButtonB" class="B Button" x="340" y="200" width="40" height="20"/>
  <path id="LeaderB" class="B Leader" d="M 340 210 L 300 210"/>
  <rect id="LabelB" class="B Label" x="290" y="204" width="4" height="4"/>
  <rect id="ButtonC" class="C Button" x="620" y="100" width="40" height="20"/>
  <path id="LeaderC" class="C Leader" d="M 660 110 L 700 110"/>
  <rect id="LabelC" class="C Label" x="710" y="104" width="4" height="4"/>
  <rect id="ButtonD" class="D Button" x="620" y="200" width="40" height="20"/>
  <path id="LeaderD" class="D Leader" d="M 660 210 L 700 210"/>
  <rect id="LabelD" class="D Label" x="710" y="204" width="4" height="4"/>
</svg>"#;

/// The pad's screen as it is drawn when `steps` of the choice of something else are done: none,
/// the choice of button A, its list of actions, and a keyboard shortcut for it.
fn pad_screen(steps: usize) -> Vec<ElementInfo> {
    use crate::pad_diagram::ACTION_KEYBINDING;
    use crate::pad_osd::{self, PadUi, Pads};
    use tuna_shell_control::{PadOsdEvent, PadOsdLabels};

    let layout = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(layout.path(), TABLET).unwrap();
    let mut info = pad_osd::tests::pad(false, layout.path().to_str().unwrap());
    info.name = "Wacom Intuos Pro Medium Bluetooth Pad".into();
    let label = |text: &str| Some(text.to_owned());
    let button = |text: &str| tuna_shell_control::PadOsdButton {
        label: label(text),
        mode_switch_group: None,
    };
    info.labels = PadOsdLabels {
        buttons: vec![
            button("Switch to the next drawing tool"),
            button("Undo the last brush stroke"),
            button("Toggle the layers panel"),
            button("Zoom the canvas to fit the window"),
        ],
        ..Default::default()
    };
    let pads = Pads::new(pad_osd::tests::Kept::default());
    pads.show(info, false);
    let make = |_, cmds| PadUi::new(cmds);
    let mut ui = Surface::new(make, pad_osd::view, SCREEN, on_screen(session()));
    let show = |ui: &mut Surface<PadUi>, pads: &Pads<pad_osd::tests::Kept>| {
        let s = Session {
            pad: pads.shown(),
            accent: "#3584e4",
            screen: SCREEN,
            ..session()
        };
        ui.runtime.update(|p, tx| p.set(Arc::new(s), tx));
        ui.settle();
    };
    show(&mut ui, &pads);
    let ask = |ui: &mut Surface<PadUi>, key: &str| match &ui.click(key)[..] {
        [Cmd::Pad(ask)] => _ = pads.ask(ask.clone()),
        other => panic!("{other:?}"),
    };
    if steps > 0 {
        ask(&mut ui, "pad-edit");
        let pressed = true;
        pads.input(3, PadOsdEvent::Button { button: 0, pressed });
        show(&mut ui, &pads);
    }
    if steps > 1 {
        ui.click("pad-action");
    }
    if steps > 2 {
        ask(&mut ui, &format!("pad-action-{ACTION_KEYBINDING}"));
        show(&mut ui, &pads);
    }
    if steps == 2 {
        // Its list stays open.
        assert!(ui.runtime.find("pad-actions").is_some());
    }
    ui.runtime.elements()
}

#[test]
fn the_pads_screen_fits_with_large_text() {
    for (what, steps, answers) in [
        ("pad", 0, &["pad-edit"][..]),
        ("pad being edited", 1, &["pad-done"]),
        ("pad with its actions", 2, &["pad-done"]),
        ("pad with a shortcut", 3, &["pad-done", "pad-keys"]),
    ] {
        let check = |what: &str, all: &[ElementInfo]| {
            let screen = [0.0, 0.0, SCREEN.0, SCREEN.1];
            check_card(what, all, "pad-osd", screen, |_| true, answers);
        };
        grows_checked(what, check, || pad_screen(steps));
    }
}

// What comes up by itself and is chosen from with the keyboard: the on-screen displays and the
// workspace popup, the input source switcher and the monitor chooser (Super+P).

fn osd_of(label: &str, level: Option<f32>) -> Session {
    Session {
        osd: Some(crate::session::Osd {
            icon: "audio-volume-high-symbolic".into(),
            label: label.into(),
            spoken: label.into(),
            level,
            limit: 1.0,
            monitor: None,
        }),
        ..on_screen(session())
    }
}

#[test]
fn the_on_screen_displays_fit_with_large_text() {
    // Too long for the surface at both sizes.
    let long =
        "Sony WH-1000XM5 Wireless Noise Cancelling Headphones – Hands-Free Telephony Profile";
    for (what, label, level, cut) in [
        ("volume osd", "Volume", Some(0.6), &[][..]),
        ("osd with a long name", long, Some(0.4), &[long][..]),
        ("osd without a level", long, None, &[long][..]),
    ] {
        let check = |what: &str, all: &[ElementInfo]| {
            let bounds = on_the_screen(what, popups::osd_size());
            check_card(what, all, "osd", bounds, except(cut), &[]);
            if !cut.is_empty() {
                elided(what, all, "osd", cut);
            }
        };
        grows_checked(what, check, || {
            let make = |session, cmds| Popup {
                session,
                cmds,
                shown: true,
                alt: false,
            };
            let size = popups::osd_size();
            let ui = Surface::new(make, popups::osd_view, size, osd_of(label, level));
            ui.runtime.elements()
        });
    }
}

#[test]
fn the_workspace_popup_fits_with_large_text() {
    for (what, stacked, count) in [
        ("workspace popup", false, 12),
        ("stacked workspace popup", true, 12),
    ] {
        let check = |what: &str, all: &[ElementInfo]| {
            let place = popups::workspace_place(stacked);
            let bounds = on_the_screen(what, place.size);
            check_card(what, all, "workspace-switcher", bounds, |_| true, &[]);
        };
        // The dots say nothing that is drawn: it is the surface and the pill that have to fit.
        let draw = || {
            let mut s = on_screen(session());
            s.workspace_popup = Some((count, 3));
            s.strip.stacked = stacked;
            let make = |session, cmds| Popup {
                session,
                cmds,
                shown: true,
                alt: false,
            };
            let size = popups::workspace_place(stacked).size;
            Surface::new(make, popups::workspace_view, size, s)
                .runtime
                .elements()
        };
        for text_scale in [1.0, LARGE] {
            shell::set_look(Look {
                text_scale,
                ..Look::default()
            });
            check(&format!("{what} at {text_scale}"), &draw());
            shell::set_look(Look::default());
        }
    }
}

/// The input sources, or the ways to use the monitors, as a chooser that is shown, on a surface
/// as wide as the screen, as they are.
fn chosen_from(
    session: Session,
    chooser: impl Fn(Cmds) -> Chooser,
    view: fn(&Chooser, &mut Cx<Chooser>) -> El,
    size: (f32, f32),
) -> Vec<ElementInfo> {
    let make = |session, cmds| {
        let mut chooser = chooser(cmds);
        chooser.session = session;
        chooser
    };
    Surface::new(make, view, size, session).runtime.elements()
}

#[test]
fn the_input_source_switcher_fits_with_large_text() {
    let items = [
        ("English (United States)", "en"),
        ("Deutsch (Deutschland, Eliminierung von Totschlägen)", "de"),
        ("Japanese (Kana Kanji)", "ja"),
        ("Français (Canada, Clavier Multilingue Standard)", "fr"),
    ];
    let s = || Session {
        input: crate::input::InputState {
            switcher: Some(crate::input::Switcher {
                items: items.map(|(n, s)| (n.into(), s.into())).into(),
                chosen: 1,
                shown: true,
                number: 1,
            }),
            ..Default::default()
        },
        ..on_screen(session())
    };
    let check = |what: &str, all: &[ElementInfo]| {
        let bounds = on_the_screen(what, (SCREEN.0, input_views::switcher_height()));
        check_card(
            what,
            all,
            "sources",
            bounds,
            |_| true,
            &["source-0", "source-3"],
        );
    };
    grows_checked("input sources", check, || {
        let size = (SCREEN.0, input_views::switcher_height());
        chosen_from(s(), Chooser::new, input_views::switcher, size)
    });
}

#[test]
fn the_monitor_chooser_fits_with_large_text() {
    for (what, has_builtin) in [("two ways to use monitors", false), ("all four", true)] {
        let items = crate::monitor_switch_rules::items(has_builtin);
        let s = || Session {
            monitors: Some(monitors::Choice {
                items: items.clone(),
                chosen: 1,
                shown: true,
                number: 1,
            }),
            ..on_screen(session())
        };
        let check = |what: &str, all: &[ElementInfo]| {
            let bounds = on_the_screen(what, (SCREEN.0, monitors::height()));
            check_card(
                what,
                all,
                "monitors",
                bounds,
                |_| true,
                &["monitors-0", "monitors-1"],
            );
        };
        grows_checked(what, check, || {
            let size = (SCREEN.0, monitors::height());
            chosen_from(s(), monitors::chooser, monitors::view, size)
        });
    }
}

// The overview: what is found, the app grid and an open folder.

const LONG_APP: &str = "GNU Image Manipulation Program and Its Plug-in Collection";
const LONG_HIT: &str = "Export “Holiday photographs from the mountains 2026.xcf” as a PNG image in the Pictures folder of your home";
const LONG_ABOUT: &str =
    "Exports the visible layers of the image to a file in your Pictures folder, ready to share";
const LONG_FOLDER: &str = "Administrative Tools and Other Things for the System";

fn long_app(id: &str) -> crate::session::App {
    app(id, LONG_APP)
}

#[test]
fn the_overviews_search_results_fit_with_large_text() {
    use crate::results::{Hit, Program, Section};
    let hit = |id: &str, name: &str, about: &str| Hit {
        id: id.into(),
        name: name.into(),
        about: Some(about.into()),
        icon: None,
    };
    let s = || {
        let mut s = on_screen(session());
        s.searching = true;
        s.apps = Same::new(vec![long_app("gimp"), app("calc", "Calculator")]);
        s.launcher.results = Same::new(vec![Section {
            program: Program::App(0),
            app: "gimp".into(),
            icon: None,
            hits: vec![
                hit("one", LONG_HIT, LONG_ABOUT),
                hit("two", "Colour", "A setting"),
            ],
        }]);
        s
    };
    let check = |what: &str, all: &[ElementInfo]| {
        let bounds = on_the_screen(what, overview::search_size(&s()));
        // The search field is above it.
        let cut = [LONG_APP, LONG_HIT, LONG_ABOUT];
        let found = |e: &ElementInfo| within(all, e, "found") && except(&cut)(e);
        // The results scroll, and so may be out of sight.
        check_card(what, all, "found", bounds, found, &[]);
        elided(what, all, "found", &cut);
        tiled(what, all, "found", &["more-", "app-"], LONG_APP);
        // Each result's lines are in its row.
        for row in all
            .iter()
            .filter(|e| key_of(e).is_some_and(|k| k.starts_with("result-")))
        {
            for e in all.iter().filter(|e| e.text.is_some()) {
                let under = std::iter::successors(e.parent, |at| all[*at].parent);
                if under.into_iter().any(|at| std::ptr::eq(&all[at], row)) {
                    assert!(inside(e.rect, row.rect), "{what}: {e:?} leaves {row:?}");
                }
            }
        }
    };
    grows_checked("search results", check, || {
        let make = |session, cmds| {
            let mut search = Search::new(cmds, Keys::default());
            _ = search.set(session);
            search
        };
        let mut search = Surface::new(make, overview::search, overview::search_size(&s()), s());
        search.runtime.update(Search::focus);
        search.settle();
        type_in(&mut search, "e");
        search.runtime.elements()
    });
}

#[test]
fn a_lone_short_search_result_leaves_room_for_its_apps_tile() {
    use crate::results::{Hit, Program, Section};
    let s = || {
        let mut s = on_screen(session());
        s.searching = true;
        s.apps = Same::new(vec![long_app("gimp"), app("calc", "Calculator")]);
        s.launcher.results = Same::new(vec![Section {
            program: Program::App(0),
            app: "gimp".into(),
            icon: None,
            // Without a line about it, it is lower than the app's tile beside it.
            hits: vec![Hit {
                id: "one".into(),
                name: "Colour".into(),
                about: None,
                icon: None,
            }],
        }]);
        s
    };
    let check = |what: &str, all: &[ElementInfo]| {
        on_the_screen(what, overview::search_size(&s()));
        let list = all.iter().find(|e| e.label.as_deref() == Some("Results"));
        let list = list.unwrap_or_else(|| panic!("{what}: no list"));
        let [left, top, right, bottom] = list.inset;
        let [x, y, w, h] = list.rect;
        let padded = [x + left, y + top, w - left - right, h - top - bottom];
        let list = list.rect;
        let tile = all.iter().find(|e| key_of(e) == Some("more-0"));
        let tile = tile.unwrap_or_else(|| panic!("{what}: no tile")).rect;
        // The surface has the room for the tile and its padding, so that nothing scrolls.
        assert!(
            inside(tile, padded),
            "{what}: the tile {tile:?} leaves the list {list:?} inside its padding {padded:?}"
        );
        assert!(
            y + h <= overview::search_size(&s()).1 + HAIR,
            "{what}: the list {list:?} is too low"
        );
        tiled(what, all, "found", &["more-", "app-"], LONG_APP);
    };
    grows_checked("a lone result", check, || {
        let make = |session, cmds| {
            let mut search = Search::new(cmds, Keys::default());
            _ = search.set(session);
            search
        };
        let mut search = Surface::new(make, overview::search, overview::search_size(&s()), s());
        search.runtime.update(Search::focus);
        search.settle();
        type_in(&mut search, "e");
        search.runtime.elements()
    });
}

/// Sixty apps on three pages, every other one with a long name, and the first of them a folder with
/// a long name.
fn long_grid(folder_apps: usize) -> Session {
    let mut s = super::launcher::with_folder(folder_apps);
    s.screen = SCREEN;
    let named = |n: usize| match n % 2 {
        0 => long_app(&super::launcher::id(n)),
        _ => app(&super::launcher::id(n), &format!("App {n:02}")),
    };
    s.apps = Same::new((0..60).map(named).collect());
    s.launcher.pages = Same::new(
        s.launcher
            .pages
            .iter()
            .map(|page| {
                let rename = |item: &Item| match item {
                    Item::Folder(f) => Item::Folder(crate::launcher::Folder {
                        name: LONG_FOLDER.into(),
                        ..f.clone()
                    }),
                    other => other.clone(),
                };
                page.iter().map(rename).collect()
            })
            .collect(),
    );
    s
}

#[test]
fn the_app_grids_labels_fit_with_large_text() {
    let check = |what: &str, all: &[ElementInfo]| {
        let (width, height) = super::launcher::grid_size(&long_grid(12));
        let bounds = on_the_screen(what, (width, height));
        let cut = [LONG_APP, LONG_FOLDER];
        // The pages beside the one in sight are drawn too.
        let seen = |e: &ElementInfo| within(all, e, "page-0") && except(&cut)(e);
        check_card(what, all, "pages", bounds, seen, &["folder-tools"]);
        // The long ones end in an ellipsis, each in its own tile, which is in the page.
        tiled(what, all, "page-0", &["app-"], LONG_APP);
        tiled(what, all, "page-0", &["folder-"], LONG_FOLDER);
    };
    grows_checked("app grid", check, || {
        super::launcher::grid(long_grid(12)).runtime.elements()
    });
}

#[test]
fn an_open_folder_fits_with_large_text() {
    let mut s = long_grid(12);
    s.launcher.folder = Some("tools".into());
    let check = |what: &str, all: &[ElementInfo]| {
        let screen = [0.0, 0.0, SCREEN.0, SCREEN.1];
        // The folder's name and button are above its pages, and its apps are in them.
        let cut = [LONG_APP, LONG_FOLDER];
        // The pages beside the one in sight are drawn too.
        let beside = |e: &ElementInfo| (1..3).any(|n| within(all, e, &format!("page-{n}")));
        let seen = |e: &ElementInfo| within(all, e, "card") && !beside(e) && except(&cut)(e);
        check_card(what, all, "card", screen, seen, &["rename"]);
        elided(what, all, "card", &[LONG_FOLDER]);
        tiled(what, all, "page-0", &["app-"], LONG_APP);
    };
    grows_checked("open folder", check, || {
        super::launcher::sheet(s.clone()).runtime.elements()
    });
}

// The screenshot and recording tool, which has the whole screen.

const LONG_MIC: &str = "Jabra Evolve2 65 UC Wireless Headset – Hands-Free Telephony Microphone";
const LONG_CAMERA: &str = "Logitech BRIO Ultra HD Webcam with Infrared Face Recognition Sensor";

/// The tool open on the screen, recording or not, with its buttons pressed as `clicks` say.
fn shooting(record: bool, clicks: &[&str]) -> Vec<ElementInfo> {
    use super::tools::{frozen, open, rect};
    let mut frozen = frozen();
    for (output, _) in &mut frozen.screens {
        output.rect = rect(output.rect.x, 0.0, f64::from(SCREEN.0), f64::from(SCREEN.1));
    }
    let mut s = on_screen(session());
    s.shot.open = Some(Same::new(frozen));
    (s.shot.records, s.shot.record) = (true, record);
    s.shot.sources = crate::capture::Sources {
        cameras: vec![(LONG_CAMERA.into(), LONG_CAMERA.into())],
        microphones: vec![("alsa_input.usb".into(), LONG_MIC.into())],
        camera: LONG_CAMERA.into(),
        microphone: "alsa_input.usb".into(),
        listed: true,
    };
    let make = |_, cmds| Tool::new(cmds);
    let mut tool = Surface::new(make, screenshot::view, SCREEN, session());
    open(&mut tool, s);
    for key in clicks {
        tool.click(key);
    }
    tool.runtime.elements()
}

#[test]
fn the_screenshot_tools_panel_fits_with_large_text() {
    let screen = [0.0, 0.0, SCREEN.0, SCREEN.1];
    for (what, record) in [("screenshot panel", false), ("recording panel", true)] {
        let check = |what: &str, all: &[ElementInfo]| {
            let panel = |e: &ElementInfo| within(all, e, "screenshot-panel");
            let answers = ["take-screen", "take-area", "capture"];
            check_card(what, all, "screenshot-panel", screen, panel, &answers);
        };
        grows_checked(what, check, || shooting(record, &[]));
    }
}

#[test]
fn the_recording_sources_fit_with_large_text() {
    let screen = [0.0, 0.0, SCREEN.0, SCREEN.1];
    let cut = [LONG_MIC, LONG_CAMERA];
    let clicks = ["show-webcam", "record-microphone"];
    let check = |what: &str, all: &[ElementInfo]| {
        let card = |e: &ElementInfo| within(all, e, "sources-card") && except(&cut)(e);
        check_card(what, all, "sources-card", screen, card, &["choose-camera"]);
        elided(what, all, "sources-card", &cut);
    };
    grows_checked("recording sources", check, || shooting(true, &clicks));
    for (what, picker) in [
        ("camera choices", "choose-camera"),
        ("microphone choices", "choose-microphone"),
    ] {
        let check = |what: &str, all: &[ElementInfo]| {
            let menu = |e: &ElementInfo| within(all, e, "sources-menu") && except(&cut)(e);
            check_card(what, all, "sources-menu", screen, menu, &[]);
            // The device's name is the only long line in its row, and ends in an ellipsis.
            let (row, name) = match picker {
                "choose-camera" => ("camera-choice-", LONG_CAMERA),
                _ => ("microphone-choice-", LONG_MIC),
            };
            tiled(what, all, "sources-menu", &[row], name);
        };
        grows_checked(what, check, || {
            shooting(true, &[clicks[0], clicks[1], picker])
        });
    }
}
