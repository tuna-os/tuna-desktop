//! The helper's control on real widgets (ADR 0030 step 4b-ii): the Request
//! control button, the line, the focus, and what keys do on the picture,
//! Escape above all. Without `TUNA_REQUIRE_DISPLAY` there is no display to
//! need.

use std::fs::File;
use std::io::{ErrorKind, Read};
use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};

use gtk4::glib;
use gtk4::glib::translate::IntoGlib;
use gtk4::prelude::*;
use tuna_assist_app::decoder::Picture;
use tuna_assist_app::input;
use tuna_assist_app::model::{Control, Helper, Press, Screen, CLOSED, CONTROL_ENDED};
use tuna_assist_app::ui::View;

/// X11's hardware keycodes: the evdev code and 8.
const ESCAPE: u32 = 9;
const TAB: u32 = 23;
const ENTER: u32 = 36;
const ENDED: &str = "The other person ended the help session.";

fn widgets(root: &gtk4::Widget) -> Vec<gtk4::Widget> {
    let mut found = vec![root.clone()];
    let mut child = root.first_child();
    while let Some(widget) = child {
        found.extend(widgets(&widget));
        child = widget.next_sibling();
    }
    found
}

fn named<T: IsA<gtk4::Widget>>(view: &View, name: &str) -> Option<T> {
    widgets(view.window.upcast_ref())
        .into_iter()
        .filter(|widget| widget.widget_name() == name)
        .find_map(|widget| widget.downcast().ok())
}

fn button(view: &View, name: &str) -> gtk4::Button {
    named(view, name).unwrap_or_else(|| panic!("no {name} button"))
}

fn run_for(time: Duration) {
    let until = Instant::now() + time;
    while Instant::now() < until {
        glib::MainContext::default().iteration(false);
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn focus(view: &View) -> Option<gtk4::Widget> {
    gtk4::prelude::GtkWindowExt::focus(&view.window)
}

/// What Enter would reach: no default, no focused button, no press.
fn nothing_to_press(view: &View, presses: &async_channel::Receiver<Press>) {
    run_for(Duration::from_millis(50));
    assert_eq!(view.window.default_widget(), None);
    let focused = focus(view);
    assert!(
        !focused.as_ref().is_some_and(|w| w.is::<gtk4::Button>()),
        "a button has the focus: {:?}",
        focused.map(|w| w.widget_name())
    );
    view.window.activate_default();
    if let Some(focused) = focus(view) {
        focused.activate();
    }
    run_for(Duration::from_millis(50));
    assert!(presses.is_empty(), "Enter pressed {:?}", presses.try_recv());
}

/// The picture's controller of type `T`.
fn controller<T: IsA<gtk4::EventController>>(picture: &gtk4::Picture) -> T {
    let controllers = picture.observe_controllers();
    (0..controllers.n_items())
        .filter_map(|i| controllers.item(i))
        .find_map(|c| c.dynamic_cast::<T>().ok())
        .expect("the picture's controller")
}

/// Sends a key to the window's capture-phase controller.
fn key(view: &View, signal: &str, keyval: gtk4::gdk::Key, keycode: u32) {
    let controllers = view.window.observe_controllers();
    let keys = (0..controllers.n_items())
        .filter_map(|i| controllers.item(i))
        .filter_map(|c| c.downcast::<gtk4::EventControllerKey>().ok())
        .find(|c| c.propagation_phase() == gtk4::PropagationPhase::Capture)
        .expect("the window's key controller");
    let keyval = keyval.into_glib();
    let none = gtk4::gdk::ModifierType::empty();
    if signal == "key-pressed" {
        keys.emit_by_name::<bool>(signal, &[&keyval, &keycode, &none]);
    } else {
        keys.emit_by_name::<()>(signal, &[&keyval, &keycode, &none]);
    }
}

fn down(view: &View, keyval: gtk4::gdk::Key, keycode: u32) {
    key(view, "key-pressed", keyval, keycode);
}

fn up(view: &View, keyval: gtk4::gdk::Key, keycode: u32) {
    key(view, "key-released", keyval, keycode);
}

/// Key `code`, down or up, as the pipe carries it.
fn wire(code: u8, pressed: bool) -> [u8; 6] {
    [0, 4, 1, 0, code, u8::from(pressed)]
}

/// The next key message. The X server has a pointer too, which may be over the
/// picture, so motion is passed over. The pipe does not block: a message that
/// was not written fails the test instead of hanging it.
fn read(pipe: &mut File) -> [u8; 6] {
    loop {
        let mut length = [0; 2];
        pipe.read_exact(&mut length).expect("a message");
        let mut body = vec![0; usize::from(u16::from_be_bytes(length))];
        pipe.read_exact(&mut body).expect("a whole message");
        if body[0] != 3 {
            return [&length[..], &body]
                .concat()
                .try_into()
                .expect("a key message");
        }
    }
}

/// Everything the pipe holds now.
fn drain(pipe: &mut File) -> Vec<u8> {
    let mut bytes = Vec::new();
    let end = pipe.read_to_end(&mut bytes).expect_err("an open pipe");
    assert_eq!(end.kind(), ErrorKind::WouldBlock);
    bytes
}

#[test]
fn control_is_asked_for_shown_and_left_with_a_held_escape() {
    if std::env::var_os("TUNA_REQUIRE_DISPLAY").is_none() {
        return;
    }
    libadwaita::init().expect("a display");
    let (press, presses) = async_channel::unbounded();
    let view = View::new(press);
    view.window.present();
    let sam = Helper::Verified("@sam:example.org".into());
    let viewing = |control| Screen::Viewing(sam.clone(), control);

    view.show(&viewing(Control::Unseen));
    assert!(named::<gtk4::Button>(&view, "Request control").is_none());
    view.show(&viewing(Control::Off(None)));
    view.paint(Some(Picture {
        width: 2,
        height: 1,
        stride: 8,
        data: vec![0; 8],
    }));
    button(&view, "Request control").emit_clicked();
    assert_eq!(presses.try_recv(), Ok(Press::RequestControl));
    view.show(&viewing(Control::Requested));
    let waiting = button(&view, "Waiting for the person");
    assert!(!waiting.is_sensitive());
    assert!(named::<gtk4::Label>(&view, "Control status").is_none());
    let picture: gtk4::Picture = named(&view, "Remote screen").expect("the picture");
    assert!(!picture.is_focusable());

    // Control is on: the pipe first, as the client does.
    let (ours, theirs) = std::io::pipe().unwrap();
    let theirs = OwnedFd::from(theirs);
    input::nonblocking(&theirs).unwrap();
    let ours = OwnedFd::from(ours);
    input::nonblocking(&ours).unwrap();
    let mut ours = File::from(ours);
    view.input().open(theirs);
    view.show(&viewing(Control::On));
    assert!(named::<gtk4::Label>(&view, "Control status").is_some());
    assert!(named::<gtk4::Label>(&view, "Escape hint").is_some());
    let stop = button(&view, "Stop control");
    assert_eq!(focus(&view).as_ref(), Some(stop.upcast_ref()));
    assert!(picture.is_focusable(), "not reachable by keyboard");

    // A scroll says where it is, though the pointer has not moved since.
    // The picture is laid out again first. The X server's pointer can be
    // anywhere over the window, so the made-up one is put in the middle of the
    // picture with no turn of the main loop between it and the scroll.
    run_for(Duration::from_millis(100));
    let (width, height) = (f64::from(picture.width()), f64::from(picture.height()));
    controller::<gtk4::EventControllerMotion>(&picture)
        .emit_by_name::<()>("enter", &[&(width / 2.0), &(height / 2.0)]);
    view.input().flush().unwrap();
    drain(&mut ours);
    let scroll = controller::<gtk4::EventControllerScroll>(&picture);
    scroll.emit_by_name::<bool>("scroll", &[&0.0_f64, &1.0_f64]);
    view.input().flush().unwrap();
    // The middle of the picture, and the scroll.
    assert_eq!(drain(&mut ours), [0, 5, 3, 0x80, 0, 0x80, 0, 0, 3, 4, 0, 1]);

    // Without the focus on the picture, keys are the window's.
    down(&view, gtk4::gdk::Key::Escape, ESCAPE);
    up(&view, gtk4::gdk::Key::Escape, ESCAPE);
    assert_eq!(presses.try_recv(), Ok(Press::Refuse));

    assert!(picture.grab_focus());
    run_for(Duration::from_millis(50));
    for (keyval, keycode) in [(gtk4::gdk::Key::Tab, TAB), (gtk4::gdk::Key::Return, ENTER)] {
        down(&view, keyval, keycode);
        down(&view, keyval, keycode);
        up(&view, keyval, keycode);
        assert_eq!(read(&mut ours), wire(keycode as u8 - 8, true));
        assert_eq!(read(&mut ours), wire(keycode as u8 - 8, false));
    }

    // A tap is sent on release.
    down(&view, gtk4::gdk::Key::Escape, ESCAPE);
    run_for(Duration::from_millis(100));
    up(&view, gtk4::gdk::Key::Escape, ESCAPE);
    assert_eq!(read(&mut ours), wire(1, true));
    assert_eq!(read(&mut ours), wire(1, false));
    run_for(Duration::from_millis(1100));
    assert_eq!(focus(&view).as_ref(), Some(picture.upcast_ref()));

    // Held: nothing for Escape, what is held is released, the focus leaves.
    down(&view, gtk4::gdk::Key::Tab, TAB);
    assert_eq!(read(&mut ours), wire(15, true));
    down(&view, gtk4::gdk::Key::Escape, ESCAPE);
    run_for(Duration::from_millis(1200));
    assert_eq!(read(&mut ours), wire(15, false));
    assert_eq!(focus(&view).as_ref(), Some(stop.upcast_ref()));
    up(&view, gtk4::gdk::Key::Escape, ESCAPE);

    // Losing the focus releases what is held.
    assert!(picture.grab_focus());
    down(&view, gtk4::gdk::Key::Return, ENTER);
    assert_eq!(read(&mut ours), wire(28, true));
    stop.grab_focus();
    run_for(Duration::from_millis(50));
    assert_eq!(read(&mut ours), wire(28, false));
    assert!(presses.is_empty(), "a key acted on the window");

    stop.emit_clicked();
    assert_eq!(presses.try_recv(), Ok(Press::StopControl));

    // A pipe nobody reads any more stops control.
    assert!(picture.grab_focus());
    drop(ours);
    down(&view, gtk4::gdk::Key::Tab, TAB);
    assert_eq!(presses.try_recv(), Ok(Press::StopControl));

    // Once control has been on, a redraw the helper did not ask for puts
    // neither the focus nor Enter on a button: the rest of what is typed for
    // the other computer would press it.
    while presses.try_recv().is_ok() {}
    let off = || viewing(Control::Off(Some(CONTROL_ENDED)));
    let leaving = || Screen::Leaving(ENDED);
    for screens in [
        vec![
            off(),
            viewing(Control::Requested),
            viewing(Control::Opening),
        ],
        vec![viewing(Control::Stopping), off()],
        vec![leaving(), Screen::Over(ENDED)],
        vec![Screen::Over(ENDED)],
        vec![Screen::Ending, Screen::Closed],
    ] {
        view.show(&viewing(Control::On));
        assert!(picture.grab_focus());
        for screen in screens {
            view.show(&screen);
            nothing_to_press(&view, &presses);
            if matches!(screen, Screen::Viewing(..)) {
                assert_eq!(focus(&view).as_ref(), Some(picture.upcast_ref()));
            }
        }
    }
    assert!(named::<gtk4::Label>(&view, "Assist status").is_some_and(|l| l.label() == CLOSED));
    // Nor when the focus was on Stop control.
    view.show(&viewing(Control::On));
    button(&view, "Stop control").grab_focus();
    view.show(&off());
    nothing_to_press(&view, &presses);
    // A new search starts over: its safe button has Enter again.
    view.show(&Screen::Searching);
    view.show(&Screen::Over(ENDED));
    let invite = button(&view, "Invite a helper");
    assert_eq!(
        view.window.default_widget().as_ref(),
        Some(invite.upcast_ref())
    );

    view.show(&viewing(Control::Stopping));
    assert!(named::<gtk4::Button>(&view, "Stop control").is_none());
    assert!(named::<gtk4::Label>(&view, "Control status").is_none());
    button(&view, "End").emit_clicked();
    assert_eq!(presses.try_recv(), Ok(Press::End));
}
