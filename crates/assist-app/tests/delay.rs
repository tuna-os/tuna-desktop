//! View only cannot be pressed just as the prompt appears: the helper decides
//! when it does. Without `TUNA_REQUIRE_DISPLAY` there is no display to need.

use std::time::{Duration, Instant};

use gtk4::glib;
use gtk4::prelude::*;
use tuna_assist_app::model::{Helper, Screen};
use tuna_assist_app::ui::View;

fn button(view: &View, name: &str) -> gtk4::Button {
    fn find(widget: &gtk4::Widget, name: &str) -> Option<gtk4::Button> {
        if widget.widget_name() == name {
            return widget.clone().downcast().ok();
        }
        let mut child = widget.first_child();
        while let Some(next) = child {
            if let Some(found) = find(&next, name) {
                return Some(found);
            }
            child = next.next_sibling();
        }
        None
    }
    find(view.window.upcast_ref(), name).unwrap_or_else(|| panic!("no {name} button"))
}

fn run_for(time: Duration) {
    let until = Instant::now() + time;
    while Instant::now() < until {
        glib::MainContext::default().iteration(false);
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn view_only_cannot_be_pressed_until_a_second_after_the_prompt_is_drawn() {
    if std::env::var_os("TUNA_REQUIRE_DISPLAY").is_none() {
        return;
    }
    libadwaita::init().expect("a display");
    let (press, _presses) = async_channel::unbounded();
    let view = View::new(press);
    view.show(&Screen::Prompt(Helper::Key("0011".into())));
    let view_only = button(&view, "View only");
    let refuse = button(&view, "Refuse");
    // The second counts from the drawing: not before the window is shown.
    run_for(Duration::from_millis(1500));
    assert!(!view_only.is_sensitive(), "enabled before it was drawn");

    let shown = Instant::now();
    view.window.present();
    while !view_only.is_sensitive() {
        assert!(refuse.is_sensitive());
        let focus = gtk4::prelude::GtkWindowExt::focus(&view.window);
        assert_eq!(focus.as_ref(), Some(refuse.upcast_ref()));
        assert!(shown.elapsed() < Duration::from_secs(10), "never enabled");
        run_for(Duration::from_millis(20));
    }
    assert!(
        shown.elapsed() >= Duration::from_secs(1),
        "enabled too soon"
    );
    assert!(refuse.is_sensitive());
}
