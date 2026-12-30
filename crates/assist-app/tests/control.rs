//! The control prompt and the line on real widgets (ADR 0030 step 4a): what
//! Enter, the focus, Escape and closing do, and when Allow control can be
//! pressed. Without `TUNA_REQUIRE_DISPLAY` there is no display to need.

use std::time::{Duration, Instant};

use gtk4::glib;
use gtk4::prelude::*;
use tuna_assist_app::model::{Helper, Press, Screen};
use tuna_assist_app::ui::View;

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

fn line(view: &View) -> Option<String> {
    named::<gtk4::Label>(view, "Control status").map(|label| label.label().to_string())
}

/// `button` is the default and has the focus.
fn is_safe(view: &View, button: &gtk4::Button) {
    assert_eq!(
        view.window.default_widget().as_ref(),
        Some(button.upcast_ref())
    );
    let focus = gtk4::prelude::GtkWindowExt::focus(&view.window);
    assert_eq!(focus.as_ref(), Some(button.upcast_ref()));
}

#[test]
fn the_control_prompt_is_click_protected_and_the_line_shows_while_control_is_on() {
    if std::env::var_os("TUNA_REQUIRE_DISPLAY").is_none() {
        return;
    }
    libadwaita::init().expect("a display");
    let (press, presses) = async_channel::unbounded();
    let view = View::new(press);
    let sam = Helper::Verified("@sam:example.org".into());
    view.show(&Screen::ControlPrompt(sam.clone()));
    let allow = button(&view, "Allow control");
    let refuse = button(&view, "Refuse");
    // The second counts from the drawing: not before the window is shown.
    run_for(Duration::from_millis(1500));
    assert!(!allow.is_sensitive(), "enabled before it was drawn");

    let shown = Instant::now();
    view.window.present();
    while !allow.is_sensitive() {
        assert!(refuse.is_sensitive());
        is_safe(&view, &refuse);
        assert!(shown.elapsed() < Duration::from_secs(10), "never enabled");
        run_for(Duration::from_millis(20));
    }
    assert!(
        shown.elapsed() >= Duration::from_secs(1),
        "enabled too soon"
    );
    is_safe(&view, &refuse);
    assert_eq!(
        named::<gtk4::Label>(&view, "Helper identity")
            .expect("the helper's name")
            .label(),
        "@sam:example.org"
    );
    assert!(named::<gtk4::Label>(&view, "Verified mark").is_some());
    assert_eq!(line(&view), None);

    // Enter, which activates the default widget.
    view.window.activate_default();
    run_for(Duration::from_millis(500));
    assert_eq!(presses.try_recv(), Ok(Press::Refuse));

    let controllers = view.window.observe_controllers();
    let keys = (0..controllers.n_items())
        .filter_map(|i| controllers.item(i))
        .filter_map(|c| c.downcast::<gtk4::EventControllerKey>().ok())
        .find(|c| c.propagation_phase() == gtk4::PropagationPhase::Capture)
        .expect("the window's key controller");
    let escape = gtk4::glib::translate::IntoGlib::into_glib(gtk4::gdk::Key::Escape);
    let none = gtk4::gdk::ModifierType::empty();
    keys.emit_by_name::<bool>("key-pressed", &[&escape, &0u32, &none]);
    assert_eq!(presses.try_recv(), Ok(Press::Refuse));
    assert!(presses.is_empty());

    allow.emit_clicked();
    assert_eq!(presses.try_recv(), Ok(Press::AllowControl));

    // Not on yet: the system still asks.
    view.show(&Screen::AllowingControl(sam.clone()));
    assert_eq!(line(&view), None);
    is_safe(&view, &button(&view, "End"));

    view.show(&Screen::Controlled(sam.clone()));
    assert_eq!(
        line(&view).as_deref(),
        Some("The helper can control this computer")
    );
    let stop = button(&view, "Stop control");
    is_safe(&view, &stop);
    stop.emit_clicked();
    assert_eq!(presses.try_recv(), Ok(Press::StopControl));
    button(&view, "End").emit_clicked();
    assert_eq!(presses.try_recv(), Ok(Press::End));

    // Still on until the service says it has stopped.
    view.show(&Screen::StoppingControl(sam.clone()));
    assert!(line(&view).is_some());
    assert!(named::<gtk4::Button>(&view, "Stop control").is_none());
    is_safe(&view, &button(&view, "End"));

    view.show(&Screen::Session(sam.clone()));
    assert_eq!(line(&view), None);
    assert!(named::<gtk4::Button>(&view, "Allow control").is_none());

    // Closing the window presses nothing.
    view.show(&Screen::ControlPrompt(sam));
    view.window.close();
    run_for(Duration::from_millis(100));
    assert!(presses.try_recv().is_err(), "closing pressed something");
}
