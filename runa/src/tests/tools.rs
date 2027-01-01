//! The screenshot tool, Super+P, what was plugged in, and the smaller parts of the dialogs.

use rune::Mods;
use tuna_shell_control::PadOsdEvent;

use super::*;
use crate::audio_selection_service::Device;
use crate::capture::{self, CopyShot, Frozen, Shot, Sources};
use crate::dialogs::Warning;
use crate::indicators::{Place, Status};
use crate::input::Request;
use crate::monitor_switch_rules::items;
use crate::pad_diagram::ACTION_KEYBINDING;
use crate::pad_osd::{self, PadAsk, PadUi, Pads};
use crate::screenshot::{self, Tool};
use crate::screenshot_rules::ShotWindow;
use crate::screenshot_screens::ShotOutput;
use crate::screenshot_selection::Rect;
use crate::session::Stuck;
use crate::tray::{TrayAsk, TrayItem, TrayRow};
use crate::{device_dialog, monitors, tray_view, webcam_bubble};

pub(super) fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Rect { x, y, w, h }
}

pub(super) fn frozen() -> Frozen {
    let output = |name: &str, x, primary| ShotOutput {
        name: name.into(),
        rect: rect(x, 0.0, 1280.0, 800.0),
        scale: 1.0,
        primary,
        path: String::new(),
        pointer_path: None,
    };
    let window = |id, title: &str, focused, x| ShotWindow {
        id,
        title: title.into(),
        focused,
        slot: rect(x, 100.0, 300.0, 200.0),
        output: "DP-1".into(),
        path: String::new(),
    };
    let picture = capture::tests::picture;
    Frozen {
        screens: vec![
            (output("DP-1", 0.0, true), capture::tests::screen(true)),
            (output("DP-2", 1280.0, false), capture::tests::screen(false)),
        ],
        windows: vec![
            (window(1, "One", false, 100.0), picture()),
            (window(2, "", true, 600.0), picture()),
        ],
    }
}

fn tool() -> Surface<Tool> {
    let mut s = session();
    s.shot.open = Some(Same::new(frozen()));
    let mut tool = closed();
    open(&mut tool, s);
    tool
}

pub(super) fn closed() -> Surface<Tool> {
    let tool = Surface::new(
        |_, cmds| Tool::new(cmds),
        screenshot::view,
        (1280.0, 800.0),
        session(),
    );
    assert!(!tool.read().contains("Capture"), "it is closed");
    tool
}

pub(super) fn open(tool: &mut Surface<Tool>, s: Session) {
    tool.runtime.update(move |t, tx| {
        assert!(t.set(Arc::new(s), tx));
        tx.focus_when_shown("screenshot", false);
    });
    tool.settle();
}

fn press(tool: &mut Surface<Tool>, key: Key, mods: Mods) -> Vec<Cmd> {
    tool.runtime.key(KeyEvent { key, mods });
    tool.settle();
    tool.commands()
}

fn text(key: &str) -> Key {
    Key::Text(key.into())
}

fn plain() -> Mods {
    Mods::default()
}

const SCREEN: (f64, f64) = (1280.0, 800.0);

#[test]
fn a_screenshot_starts_with_an_area_that_keys_move() {
    let mut tool = tool();
    let first = rect(480.0, 300.0, 320.0, 200.0);
    let area = |r| [Cmd::Shot(Shot::Area(0, r, SCREEN, false))];
    assert_eq!(press(&mut tool, Key::Enter, plain()), area(first));
    assert!(tool.read().contains("x 480, y 300, width 320, height 200"));
    let alt = Mods {
        alt: true,
        ..plain()
    };
    let moved = press(&mut tool, Key::Right, alt);
    assert!(
        matches!(moved[..], [Cmd::Shot(Shot::Pointer(..))]),
        "{moved:?}"
    );
    assert_eq!(
        press(&mut tool, text(" "), plain()),
        area(rect(485.0, 300.0, 320.0, 200.0))
    );
    press(&mut tool, text("r"), plain());
    assert_eq!(tool.click("capture"), area(first));
}

#[test]
fn a_key_needs_exactly_its_modifiers() {
    let mut tool = tool();
    let ctrl = Mods {
        ctrl: true,
        cmd: true,
        ..plain()
    };
    let shift = Mods {
        shift: true,
        ..plain()
    };
    assert_eq!(press(&mut tool, Key::Command('c'), ctrl).len(), 1);
    assert_eq!(press(&mut tool, Key::Enter, shift), []);
    press(&mut tool, text("S"), shift);
    assert!(tool.read().contains("Selected area"));
    // This computer can't record, so there is nothing to switch to.
    press(&mut tool, text("v"), plain());
    assert!(!tool.runtime.state.records());
    assert_eq!(
        press(&mut tool, Key::Escape, plain()),
        [Cmd::Shot(Shot::Close)]
    );
    assert_eq!(tool.click("record"), []);
    assert!(!tool.runtime.state.records());
}

/// The tool where the screen can be recorded, opened for that or not.
fn recorder(record: bool) -> Surface<Tool> {
    let mut tool = closed();
    let mut s = session();
    s.shot.open = Some(Same::new(frozen()));
    (s.shot.records, s.shot.record) = (true, record);
    open(&mut tool, s);
    tool
}

#[test]
fn the_tool_records_an_area_or_a_monitor_but_no_window() {
    let mut tool = recorder(false);
    let area = [Cmd::Shot(Shot::Record(
        (480, 300, 320, 200),
        false,
        false,
        false,
    ))];
    tool.click("take-window");
    press(&mut tool, text("v"), plain());
    assert!(tool.runtime.state.records());
    // There is the area again, and no way back to the windows.
    assert_eq!(tool.click("capture"), area);
    tool.click("take-window");
    press(&mut tool, text("w"), plain());
    assert_eq!(press(&mut tool, Key::Enter, plain()), area);
    tool.click("take-screen");
    press(&mut tool, Key::Right, plain());
    tool.click("show-pointer");
    let second = Shot::Record((1280, 0, 1280, 800), true, false, false);
    assert_eq!(tool.click("capture"), [Cmd::Shot(second)]);
    tool.click("photo");
    assert_eq!(tool.click("capture"), [Cmd::Shot(Shot::Screen(1, true))]);
    tool.click("record");
    assert!(tool.runtime.state.records());
}

#[test]
fn an_apps_request_takes_the_recording_switch_from_an_open_tool() {
    let mut tool = closed();
    let mut s = session();
    s.shot.open = Some(Same::new(frozen()));
    (s.shot.records, s.shot.record) = (true, true);
    open(&mut tool, s.clone());
    assert!(tool.runtime.state.records());
    // The same frozen screen, now for an app's picture.
    (s.shot.records, s.shot.record) = (false, false);
    tool.runtime
        .update(move |t, tx| assert!(!t.set(Arc::new(s), tx)));
    tool.settle();
    assert!(!tool.runtime.state.records());
    press(&mut tool, text("v"), plain());
    assert!(!tool.runtime.state.records());
}

#[test]
fn a_recording_takes_the_microphone_only_when_asked() {
    let mut tool = recorder(false);
    assert!(
        tool.drawn("record-microphone").is_none(),
        "a picture has no sound"
    );
    press(&mut tool, text("m"), plain());
    press(&mut tool, text("v"), plain());
    let area = (480, 300, 320, 200);
    assert_eq!(
        tool.click("capture"),
        [Cmd::Shot(Shot::Record(area, false, false, false))]
    );
    tool.click("record-microphone");
    assert_eq!(
        tool.click("capture"),
        [Cmd::Shot(Shot::Record(area, false, true, false))]
    );
    press(&mut tool, text("m"), plain());
    assert_eq!(
        tool.click("capture"),
        [Cmd::Shot(Shot::Record(area, false, false, false))]
    );
}

#[test]
fn a_recording_shows_the_webcam_only_when_asked() {
    let mut tool = recorder(false);
    let picture_panel = tool.drawn("screenshot-panel").unwrap();
    let area_btn = tool.drawn("take-area").unwrap();
    assert_eq!(picture_panel[2], 329.0);
    assert_eq!(area_btn[0], picture_panel[0] + 18.0);
    assert!(
        tool.drawn("show-webcam").is_none(),
        "a picture has no webcam"
    );
    press(&mut tool, text("b"), plain());
    press(&mut tool, text("v"), plain());
    let capture = tool.drawn("capture").unwrap();
    let webcam = tool.drawn("show-webcam").unwrap();
    let mic = tool.drawn("record-microphone").unwrap();
    let pointer = tool.drawn("show-pointer").unwrap();
    assert!(
        capture[0] + capture[2] <= webcam[0]
            && webcam[0] + webcam[2] <= mic[0]
            && mic[0] + mic[2] <= pointer[0],
        "{capture:?} {webcam:?} {mic:?} {pointer:?}"
    );
    let area = (480, 300, 320, 200);
    assert_eq!(
        tool.click("capture"),
        [Cmd::Shot(Shot::Record(area, false, false, false))]
    );
    tool.click("show-webcam");
    assert!(
        tool.drawn("sources-card").is_some() && tool.read().contains("Automatic"),
        "the sources card shows the camera chooser when Show Webcam is on"
    );
    let card = tool.drawn("sources-card").unwrap();
    let panel = tool.drawn("screenshot-panel").unwrap();
    assert_eq!(panel[2], 348.0);
    assert!(card[1] + card[3] <= panel[1] - 26.0, "{card:?} {panel:?}");
    assert_eq!(
        tool.click("capture"),
        [Cmd::Shot(Shot::Record(area, false, false, true))]
    );
    press(&mut tool, text("b"), plain());
    assert!(
        tool.drawn("sources-card").is_none(),
        "the sources card hides when both toggles are off"
    );
    assert_eq!(
        tool.click("capture"),
        [Cmd::Shot(Shot::Record(area, false, false, false))]
    );
}

#[test]
fn the_sources_card_picks_camera_and_microphone() {
    let mut s = session();
    s.shot.open = Some(Same::new(frozen()));
    s.shot.records = true;
    s.shot.record = true;
    s.shot.sources = Sources {
        cameras: vec![("USB Camera".into(), "USB Camera".into())],
        microphones: vec![("alsa_input.usb".into(), "USB Mic".into())],
        camera: "Unplugged Camera".into(),
        microphone: "alsa_input.usb".into(),
        listed: true,
    };
    let mut tool = closed();
    open(&mut tool, s);
    assert!(tool.drawn("sources-card").is_none());

    tool.click("show-webcam");
    let card = tool.drawn("sources-card").unwrap();
    assert_eq!(card[3], 60.0);
    assert!(tool.drawn("choose-camera").is_some());
    assert!(tool.drawn("choose-microphone").is_none());
    assert!(tool.read().contains("Camera: Automatic"));

    tool.click("record-microphone");
    let card = tool.drawn("sources-card").unwrap();
    assert_eq!(card[3], 108.0);
    assert!(tool.drawn("choose-camera").is_some());
    assert!(tool.drawn("choose-microphone").is_some());
    assert!(tool.read().contains("Microphone: USB Mic"));

    tool.click("choose-camera");
    assert!(tool.drawn("sources-menu").is_some());
    assert!(tool.drawn("camera-choice-0").is_some());
    assert!(tool.drawn("camera-choice-1").is_some());
    // Escape dismisses the dropdown without closing the screenshot tool.
    assert_eq!(press(&mut tool, Key::Escape, plain()), []);
    assert!(tool.drawn("sources-menu").is_none());
    assert!(tool.drawn("screenshot-panel").is_some());

    tool.click("choose-camera");
    assert_eq!(
        tool.click("camera-choice-1"),
        [Cmd::Shot(Shot::Camera("USB Camera".into()))]
    );
    assert!(tool.drawn("sources-menu").is_none());
    assert!(tool.read().contains("Camera: USB Camera"));

    tool.click("choose-microphone");
    assert_eq!(
        tool.click("microphone-choice-0"),
        [Cmd::Shot(Shot::Microphone(String::new()))]
    );
    assert!(tool.read().contains("Microphone: Default Microphone"));

    tool.click("photo");
    assert!(tool.drawn("sources-card").is_none());
    tool.click("record");
    assert!(tool.drawn("sources-card").is_some());
}

#[test]
fn more_sources_than_fit_are_reached_by_scrolling() {
    let many: Vec<(String, String)> = (1..=10)
        .map(|i| (format!("source-{i}"), format!("Source {i}")))
        .collect();
    let mut s = session();
    s.shot.open = Some(Same::new(frozen()));
    s.shot.records = true;
    s.shot.record = true;
    s.shot.sources = Sources {
        cameras: many.clone(),
        microphones: many,
        listed: true,
        ..Default::default()
    };
    let mut tool = closed();
    open(&mut tool, s);
    tool.click("show-webcam");
    tool.click("record-microphone");
    for source in ["camera", "microphone"] {
        tool.click(&format!("choose-{source}"));
        let menu = tool.drawn("sources-menu").unwrap();
        let last = format!("{source}-choice-10");
        let inside = |r: [f32; 4]| r[1] >= menu[1] && r[1] + r[3] <= menu[1] + menu[3];
        assert!(menu[3] <= 240.0, "{menu:?}");
        let before = tool.drawn(&last).unwrap();
        assert!(!inside(before), "{before:?} {menu:?}");
        let mut wheel = rune::WheelEvent::default();
        (wheel.x, wheel.y) = (menu[0] + menu[2] / 2.0, menu[1] + menu[3] / 2.0);
        (wheel.dy, wheel.precise) = (-1000.0, true);
        wheel.phase = rune::GesturePhase::Moved;
        tool.runtime.wheel_event(wheel);
        tool.settle();
        let after = tool.drawn(&last).unwrap();
        assert!(inside(after), "{after:?} {menu:?}");
        let value = "source-10".to_owned();
        let saved = match source {
            "camera" => Shot::Camera(value),
            _ => Shot::Microphone(value),
        };
        assert_eq!(tool.click(&last), [Cmd::Shot(saved)]);
    }
}

#[test]
fn the_tool_opens_for_what_was_asked() {
    assert!(recorder(true).runtime.state.records());
    let mut tool = recorder(true);
    let mut s = session();
    let shut = s.clone();
    tool.runtime
        .update(move |t, tx| _ = t.set(Arc::new(shut), tx));
    s.shot.open = Some(Same::new(frozen()));
    s.shot.records = true;
    open(&mut tool, s);
    assert!(!tool.runtime.state.records(), "a screenshot was asked for");
}

#[test]
fn a_recording_shows_its_time_and_ends_with_a_press() {
    let make = |session, cmds| {
        let mut panel = Panel::new(cmds);
        panel.session = session;
        panel
    };
    let bar = |recording| {
        let s = Session {
            recording,
            ..session()
        };
        Surface::new(make, panel::view, (1280.0, 32.0), s)
    };
    assert!(bar(None).runtime.find("stop-recording").is_none());
    let mut bar = bar(Some(65));
    let read = bar.read();
    assert!(
        read.contains("Stop Screencast") && read.contains("1:05"),
        "{read}"
    );
    let mut sent = bar.click("stop-recording");
    sent.retain(|cmd| !matches!(cmd, Cmd::ActivitiesAt(..)));
    assert_eq!(sent, [Cmd::StopRecording]);
}

#[test]
fn a_screenshot_takes_one_monitor_or_window() {
    let mut tool = tool();
    press(&mut tool, text("c"), plain());
    assert!(tool.read().contains("Selected screen DP-1"));
    press(&mut tool, Key::Right, plain());
    assert!(tool.read().contains("Selected screen DP-2"));
    assert_eq!(tool.click("capture"), [Cmd::Shot(Shot::Screen(1, false))]);

    tool.click("take-window");
    // The one with the keyboard comes first, and one without a name still has one.
    assert_eq!(
        press(&mut tool, Key::Enter, plain()),
        [Cmd::Shot(Shot::Window(1))]
    );
    assert!(tool.read().contains("Window"));
    press(&mut tool, Key::Left, plain());
    assert_eq!(tool.click("capture"), [Cmd::Shot(Shot::Window(0))]);
    tool.click("shot-window-1");
    assert_eq!(tool.click("capture"), [Cmd::Shot(Shot::Window(1))]);
    assert_eq!(tool.click("close-screenshot"), [Cmd::Shot(Shot::Close)]);
}

#[test]
fn the_windows_are_on_their_own_monitors_and_the_arrows_go_between_them() {
    let mut both = frozen();
    both.windows[0].0.focused = true;
    both.windows[1].0.focused = false;
    both.windows[1].0.output = "DP-2".into();
    both.windows[1].0.slot = rect(100.0, 100.0, 300.0, 200.0);
    let mut s = session();
    s.shot.open = Some(Same::new(both));
    let mut tool = closed();
    open(&mut tool, s);
    tool.click("take-window");
    assert!(tool.runtime.find("shot-window-0").is_some());
    assert!(tool.runtime.find("shot-window-1").is_none());
    press(&mut tool, Key::Right, plain());
    assert_eq!(tool.click("capture"), [Cmd::Shot(Shot::Window(1))]);
    press(&mut tool, Key::Left, plain());
    assert_eq!(tool.click("capture"), [Cmd::Shot(Shot::Window(0))]);
}

#[test]
fn with_no_window_focused_none_starts_chosen() {
    let mut none = frozen();
    none.windows[1].0.focused = false;
    let mut s = session();
    s.shot.open = Some(Same::new(none));
    let mut tool = closed();
    open(&mut tool, s);
    tool.click("take-window");
    // GNOME saves nothing and closes.
    assert_eq!(tool.click("capture"), [Cmd::Shot(Shot::Close)]);
    // An arrow still chooses one.
    press(&mut tool, Key::Right, plain());
    assert_eq!(tool.click("capture"), [Cmd::Shot(Shot::Window(0))]);
}

#[test]
fn what_was_chosen_stays_for_the_next_time() {
    let mut tool = tool();
    press(&mut tool, text("c"), plain());
    press(&mut tool, Key::Right, plain());
    // Without the pointer until it is asked for.
    assert_eq!(tool.click("capture"), [Cmd::Shot(Shot::Screen(1, false))]);
    press(&mut tool, text("p"), plain());
    let again = |tool: &mut Surface<Tool>, open| {
        let mut s = session();
        s.shot.open = open;
        tool.runtime.update(move |t, tx| {
            t.set(Arc::new(s), tx);
        });
        tool.settle();
    };
    again(&mut tool, None);
    assert!(!tool.read().contains("Capture"));
    again(&mut tool, Some(Same::new(frozen())));
    assert!(tool.read().contains("Selected screen DP-2"));
    assert_eq!(tool.click("capture"), [Cmd::Shot(Shot::Screen(1, true))]);
    tool.click("take-area");
    let sent = tool.click("capture");
    assert!(
        matches!(sent[..], [Cmd::Shot(Shot::Area(0, _, SCREEN, true))]),
        "{sent:?}"
    );
}

#[test]
fn super_p_shows_what_there_is_to_choose() {
    let s = Session {
        monitors: Some(monitors::Choice {
            items: items(true),
            chosen: 1,
            shown: true,
            number: 1,
        }),
        ..session()
    };
    let make = |session, cmds| {
        let mut chooser = monitors::chooser(cmds);
        chooser.set(session, 0);
        chooser
    };
    let mut chooser = Surface::new(make, monitors::view, (1280.0, monitors::height()), s);
    chooser.commands();
    let read = chooser.read();
    for part in ["Mirror", "Join Displays", "External Only", "Built-in Only"] {
        assert!(read.contains(part), "{part} is missing from {read}");
    }
    assert_eq!(
        chooser.click("monitors-2"),
        [Cmd::Monitors(Request::Choose(2))]
    );
}

#[test]
fn the_plugged_in_device_is_asked_for() {
    let s = || Session {
        devices: Some(vec![Device::Headphones, Device::Headset]),
        ..session()
    };
    let mut dialog = over_the_screen(device_dialog::view, s());
    let read = dialog.read();
    assert!(read.contains("Headset") && !read.contains("Microphone"));
    let answer = |device, settings| [Cmd::Device(device, settings)];
    assert_eq!(
        dialog.click("headset"),
        answer(Some(Device::Headset), false)
    );
    assert_eq!(dialog.click("settings"), answer(None, true));
    let mut dialog = over_the_screen(device_dialog::view, s());
    assert_eq!(dialog.press(Key::Escape), answer(None, false));
}

#[test]
fn each_window_that_does_not_answer_has_its_own_dialog() {
    let stuck = |window| Stuck {
        window,
        dialog: Dialog {
            title: format!("“{window}” Is Not Responding"),
            body: String::new(),
            busy: Vec::new(),
            buttons: vec![("Force Quit", Cmd::ForceQuit(window, true))],
            default: 0,
            cancel: Cmd::ForceQuit(window, false),
        },
        at: [0.0, 0.0, 600.0, 400.0],
        monitor: None,
    };
    for window in [3, 4] {
        let s = Session {
            stuck: vec![stuck(3), stuck(4)],
            ..session()
        };
        let make = |session, cmds| Warning {
            session,
            cmds,
            shown: true,
            window,
        };
        let mut warning = Surface::new(make, dialogs::stuck, (600.0, 400.0), s);
        assert!(warning.read().contains(&format!("“{window}”")));
        assert_eq!(warning.click("answer-0"), [Cmd::ForceQuit(window, true)]);
    }
}

#[test]
fn tab_completes_a_command() {
    let s = |completion: Option<(&str, &str)>| Session {
        run: Some(RunCommand {
            completion: completion.map(|(line, more)| Same::new((line.into(), more.into()))),
            ..Default::default()
        }),
        ..session()
    };
    let make = |session, cmds| {
        let mut run = Run::new(cmds);
        run.set(session);
        run.shown = true;
        run
    };
    let mut run = Surface::new(make, dialogs::run, (1280.0, 800.0), s(None));
    run.runtime.update(Run::open);
    run.settle();
    run.press(Key::Text("sudo ged".into()));
    assert_eq!(run.press(Key::Tab), [Cmd::CompleteRun("sudo ged".into())]);
    let follow = |run: &mut Surface<Run>, s| {
        run.runtime.update(move |r: &mut Run, _| r.set(Arc::new(s)));
        run.settle();
    };
    follow(&mut run, s(Some(("sudo ged", "it"))));
    assert_eq!(
        run.press(Key::Enter),
        [Cmd::Run("sudo gedit".into(), false)]
    );
    // What comes too late changes nothing.
    follow(&mut run, s(Some(("sudo ged", "itor"))));
    assert_eq!(
        run.press(Key::Enter),
        [Cmd::Run("sudo gedit".into(), false)]
    );
}

fn tray_item() -> TrayItem {
    let row = |id, label: &str, rows| TrayRow {
        id,
        label: label.into(),
        enabled: true,
        rows,
        ..Default::default()
    };
    TrayItem {
        identity: Default::default(),
        id: 9,
        name: "Chat".into(),
        label: String::new(),
        tooltip: "3 new messages".into(),
        icon: Same::new(None),
        menu: vec![
            row(1, "Status", Some(vec![row(2, "Away", None)])),
            row(3, "Quit", None),
        ],
        activates: true,
    }
}

#[test]
fn the_top_bar_shows_programs_and_who_watches() {
    let s = Session {
        tray: vec![tray_item()],
        shared: true,
        status: vec![Status {
            place: Place::Camera,
            icon: "camera-web-symbolic".into(),
            label: "Camera in use".into(),
            alert: true,
            tone: Default::default(),
        }],
        ..session()
    };
    let make = |session, cmds| {
        let mut panel = Panel::new(cmds);
        panel.session = session;
        panel
    };
    let mut panel = Surface::new(make, panel::view, (1280.0, 32.0), s);
    let read = panel.read();
    for part in ["Chat", "Camera in use", "Stop Screen Sharing"] {
        assert!(read.contains(part), "{part} is missing from {read}");
    }
    // It has said where Activities is.
    panel.commands();
    assert_eq!(panel.click("stop-sharing"), [Cmd::StopSharing]);
}

#[test]
fn a_programs_menu_sends_what_was_picked() {
    let s = Session {
        tray: vec![tray_item()],
        ..session()
    };
    let mut menu = menu(tray_view::view, s);
    menu.runtime.state.tray = Some(9);
    menu.runtime.update(|_, _| ());
    menu.settle();
    assert!(!menu.read().contains("Away"), "the submenu is closed");
    assert_eq!(
        menu.click("row-3").first(),
        Some(&Cmd::Tray(TrayAsk::Pick(9, 3)))
    );
}

#[test]
fn right_and_left_go_through_submenus() {
    let mut item = tray_item();
    let row = |id, label: &str, rows| TrayRow {
        id,
        label: label.into(),
        enabled: id != 20,
        separator: id == 21,
        rows,
        ..Default::default()
    };
    let deep = row(23, "Until", Some(vec![row(24, "Tomorrow", None)]));
    let first = [
        row(20, "Now", None),
        row(21, "", None),
        row(22, "Away", None),
    ];
    item.menu[0].rows = Some(first.into_iter().chain([deep]).collect());
    let s = Session {
        tray: vec![item],
        ..session()
    };
    let mut menu = menu(tray_view::view, s);
    menu.runtime.update(|m, tx| {
        m.tray = Some(9);
        tx.focus("row-1", true);
    });
    menu.settle();
    let at = |menu: &mut Surface<MenuState>, key: &str| {
        let mut focused = String::new();
        let runtime = &mut menu.runtime;
        runtime.update(|_, tx| focused = tx.focused().unwrap_or_default().to_owned());
        assert_eq!(focused.rsplit('/').next(), Some(key));
    };
    // Into the submenu, past what can't be picked.
    menu.press(Key::Right);
    assert_eq!(menu.runtime.state.unfolded.as_deref(), Some("1"));
    at(&mut menu, "row-1-22");
    menu.press(Key::Down);
    menu.press(Key::Right);
    assert_eq!(menu.runtime.state.unfolded.as_deref(), Some("1/23"));
    at(&mut menu, "row-1-23-24");
    // Out of each one, to its own row.
    menu.press(Key::Left);
    assert_eq!(menu.runtime.state.unfolded.as_deref(), Some("1"));
    at(&mut menu, "row-1-23");
    menu.press(Key::Left);
    assert_eq!(menu.runtime.state.unfolded, None);
    at(&mut menu, "row-1");
    menu.press(Key::Down);
    at(&mut menu, "row-3");
    menu.press(Key::Right);
    assert_eq!(menu.runtime.state.unfolded, None);
    at(&mut menu, "row-3");
}

#[test]
fn a_submenu_unfolds_below_its_row() {
    let s = Session {
        tray: vec![tray_item()],
        ..session()
    };
    let mut menu = menu(tray_view::view, s);
    menu.runtime.update(|m, _| m.tray = Some(9));
    menu.settle();
    // How far down the row after the submenu is.
    let quit = |menu: &Surface<MenuState>| menu.drawn("row-3").expect("it is there")[1];
    let closed = quit(&menu);
    let toggle = |menu: &mut Surface<MenuState>, to: Option<&str>| {
        let to = to.map(str::to_owned);
        menu.runtime.update(|m, tx| {
            m.unfolded = to;
            tx.animated();
        });
        menu.runtime.frame(0.0);
        assert!(menu.runtime.frame(0.05), "it doesn't move");
        let between = quit(menu);
        menu.settle();
        between
    };
    let between = toggle(&mut menu, Some("1"));
    let open = quit(&menu);
    assert!(open > closed + 20.0, "{closed} to {open}");
    assert!(closed < between && between < open, "{between}");
    let between = toggle(&mut menu, None);
    assert_eq!(quit(&menu), closed);
    assert!(closed < between && between < open, "{between}");
    assert!(!menu.read().contains("Away"));
}

#[test]
fn an_area_is_drawn_moved_and_resized() {
    let mut tool = tool();
    let mut drag = |from: (f32, f32), to: (f32, f32)| {
        tool.runtime.pointer_down(from.0, from.1);
        tool.runtime.pointer_move(to.0, to.1);
        tool.runtime.pointer_up(to.0, to.1);
        tool.settle();
        match &tool.click("capture")[..] {
            [Cmd::Shot(Shot::Area(0, area, ..))] => *area,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(
        drag((640.0, 400.0), (540.0, 350.0)),
        rect(380.0, 250.0, 320.0, 200.0)
    );
    assert_eq!(
        drag((700.0, 450.0), (720.0, 440.0)),
        rect(380.0, 250.0, 340.0, 190.0)
    );
    assert_eq!(
        drag((100.0, 100.0), (150.0, 140.0)),
        rect(100.0, 100.0, 50.0, 40.0)
    );
}

#[test]
fn a_screenshot_is_copied_once_the_keyboard_is_there() {
    let mut tool = tool();
    let mut s = session();
    let image = rune::ClipboardImage::from_rgba(1, 1, &[1, 2, 3, 255]).unwrap();
    s.shot.busy = true;
    s.shot.copy = (1, Some(CopyShot::Image(Same::new(image))));
    tool.runtime.update(move |t, tx| {
        t.set(Arc::new(s), tx);
        assert!(!tx.has_pending_copy());
        t.focus(true, tx);
        assert!(tx.has_pending_copy());
    });
}

#[test]
fn a_finished_recording_is_copied_to_the_clipboard() {
    let board = rune::clipboard::memory();
    let mut tool = closed();
    tool.runtime.use_clipboard(&board);
    let dir = tempfile::tempdir().unwrap();
    // As TEMPLATE names them.
    let path = dir.path().join("Screencast From 2026-12-29 10-00-00.webm");
    std::fs::write(&path, b"webm").unwrap();
    let mut s = session();
    s.shot.busy = true;
    s.shot.copy = (1, Some(CopyShot::File(path.clone())));
    tool.runtime.update(move |t, tx| {
        t.set(Arc::new(s), tx);
        t.focus(true, tx);
    });
    tool.settle();
    assert_eq!(tool.commands(), [Cmd::Shot(Shot::Copied)]);
    assert_eq!(
        board.available_formats(),
        ["text/uri-list", "x-special/gnome-copied-files"]
    );
    let uri = format!("file://{}", path.display()).replace(' ', "%20");
    assert_eq!(
        board.read_format("text/uri-list").as_deref(),
        Some(format!("{uri}\r\n").as_bytes())
    );
    assert_eq!(
        board.read_format("x-special/gnome-copied-files").as_deref(),
        Some(format!("copy\n{uri}").as_bytes())
    );
}

#[test]
fn a_copy_that_never_got_the_keyboard_is_given_up() {
    let board = rune::clipboard::memory();
    let mut tool = closed();
    tool.runtime.use_clipboard(&board);
    let mut held = session();
    held.shot.busy = true;
    held.shot.copy = (1, Some(CopyShot::File("/tmp/old.webm".into())));
    // The tool gives up on the keyboard, and is opened much later.
    let mut given_up = held.clone();
    given_up.shot.busy = false;
    let mut later = given_up.clone();
    later.shot.open = Some(Same::new(frozen()));
    tool.runtime.update(move |t, tx| {
        t.set(Arc::new(held), tx);
        t.set(Arc::new(given_up), tx);
        t.set(Arc::new(later), tx);
        t.focus(true, tx);
        assert!(!tx.has_pending_copy(), "the old recording is left alone");
    });
}

#[test]
fn the_saved_devices_stand_until_the_sources_are_listed() {
    let mut s = session();
    s.shot.open = Some(Same::new(frozen()));
    (s.shot.records, s.shot.record) = (true, true);
    s.shot.sources = Sources {
        camera: "USB Camera".into(),
        microphone: "alsa_input.usb".into(),
        ..Default::default()
    };
    let choices = s.shot.sources.microphone_choices();
    assert_eq!(
        Sources::chosen(&choices, "alsa_input.usb").0,
        "alsa_input.usb"
    );
    let mut tool = closed();
    open(&mut tool, s.clone());
    tool.click("show-webcam");
    tool.click("record-microphone");
    let read = tool.read();
    assert!(read.contains("Camera: USB Camera"), "{read}");
    assert!(read.contains("Microphone: alsa_input.usb"), "{read}");

    // Listed, and neither is plugged in.
    s.shot.sources.listed = true;
    tool.runtime.update(move |t, tx| _ = t.set(Arc::new(s), tx));
    tool.settle();
    let read = tool.read();
    assert!(read.contains("Camera: Automatic"), "{read}");
    assert!(read.contains("Microphone: Default Microphone"), "{read}");
}

#[test]
fn the_webcam_bubble_appears_drags_and_disappears() {
    let mut bubble = Surface::new(
        |_, _| webcam_bubble::Bubble::new(),
        webcam_bubble::view,
        (1280.0, 800.0),
        session(),
    );
    assert!(bubble.drawn("webcam-bubble").is_none());
    let next = webcam_bubble::SessionWebcam {
        id: 1,
        device: String::new(),
        area: (0, 0, 1280, 800),
        monitor_name: Some("DP-1".into()),
        monitor_origin: (0, 0),
        monitor_size: (1280, 800),
    };
    bubble.runtime.update(move |b, _| b.set(Some(&next)));
    bubble.settle();
    assert_eq!(
        bubble.drawn("webcam-bubble"),
        Some([1016.0, 536.0, 240.0, 240.0])
    );
    bubble.runtime.update(|b, _| {
        b.drag_step(rune::Phase::Down, (0.0, 0.0));
        b.drag_step(rune::Phase::Move, (-116.0, -36.0));
        b.drag_step(rune::Phase::Up, (-116.0, -36.0));
    });
    bubble.settle();
    assert_eq!(
        bubble.drawn("webcam-bubble"),
        Some([900.0, 500.0, 240.0, 240.0])
    );
    bubble.runtime.update(|b, _| b.set(None));
    bubble.settle();
    assert!(bubble.drawn("webcam-bubble").is_none());
}

#[test]
fn a_tablets_pad_shows_what_its_buttons_do() {
    let layout = tempfile::NamedTempFile::new().unwrap();
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100">
      <rect id="ButtonA" class="A Button" x="10" y="10" width="20" height="10"/>
      <path id="LeaderA" class="A Leader" d="M 32 15 L 40 15"/>
      <rect id="LabelA" class="A Label" x="42" y="12" width="4" height="4"/>
    </svg>"#;
    std::fs::write(layout.path(), svg).unwrap();
    let pads = Pads::new(pad_osd::tests::Kept::default());
    pads.show(
        pad_osd::tests::pad(false, layout.path().to_str().unwrap()),
        false,
    );
    let mut ui = Surface::new(
        |_, cmds| PadUi::new(cmds),
        pad_osd::view,
        (1280.0, 800.0),
        session(),
    );
    let show = |ui: &mut Surface<PadUi>, pads: &Pads<pad_osd::tests::Kept>| {
        let s = Session {
            pad: pads.shown(),
            accent: "#3584e4",
            ..session()
        };
        ui.runtime.update(|p, tx| p.set(Arc::new(s), tx));
        ui.settle();
    };
    show(&mut ui, &pads);
    let read = ui.read();
    for part in ["Intuos Pad", "Press any key to exit", "Undo"] {
        assert!(read.contains(part), "{part} is missing from {read}");
    }
    let asked = |ui: &mut Surface<PadUi>, key: &str| match &ui.click(key)[..] {
        [Cmd::Pad(ask)] => _ = pads.ask(ask.clone()),
        other => panic!("{other:?}"),
    };
    asked(&mut ui, "pad-edit");
    let pressed = true;
    pads.input(3, PadOsdEvent::Button { button: 0, pressed });
    show(&mut ui, &pads);
    ui.click("pad-action");
    let keys = format!("pad-action-{ACTION_KEYBINDING}");
    asked(&mut ui, &keys);
    show(&mut ui, &pads);
    let typed = press_pad(&mut ui, Key::Function(5));
    assert_eq!(typed, [Cmd::Pad(PadAsk::Keys("F5".into()))]);
    let left = press_pad(&mut ui, Key::Escape);
    assert_eq!(left, [Cmd::Pad(PadAsk::Leave)]);
    assert_eq!(ui.click("pad-done"), [Cmd::Pad(PadAsk::Done)]);
    ui.click("pad-others");
    assert_eq!(ui.click("pad-4"), [Cmd::Pad(PadAsk::Other(4))]);
}

fn press_pad(ui: &mut Surface<PadUi>, key: Key) -> Vec<Cmd> {
    let mods = plain();
    ui.runtime.key(KeyEvent { key, mods });
    ui.settle();
    ui.commands()
}
