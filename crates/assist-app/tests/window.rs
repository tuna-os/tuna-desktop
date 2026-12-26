//! The window's widgets on a real display: what Enter, the focus, Escape and
//! closing do. Without `TUNA_REQUIRE_DISPLAY` there is no display to need.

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

fn button(view: &View, name: &str) -> gtk4::Button {
    widgets(view.window.upcast_ref())
        .into_iter()
        .filter(|widget| widget.widget_name() == name)
        .find_map(|widget| widget.downcast().ok())
        .unwrap_or_else(|| panic!("no {name} button"))
}

fn settle() {
    while glib::MainContext::default().iteration(false) {}
}

#[test]
fn only_an_explicit_press_of_view_only_allows() {
    if std::env::var_os("TUNA_REQUIRE_DISPLAY").is_none() {
        return;
    }
    libadwaita::init().expect("a display");
    let (press, presses) = async_channel::unbounded();
    let view = View::new(press);
    view.window.present();
    view.show(&Screen::Prompt(Helper::Verified("@sam:example.org".into())));
    settle();

    let refuse = button(&view, "Refuse");
    assert_eq!(
        view.window.default_widget().as_ref(),
        Some(refuse.upcast_ref())
    );
    let focus = gtk4::prelude::GtkWindowExt::focus(&view.window);
    assert_eq!(focus.as_ref(), Some(refuse.upcast_ref()));

    // Enter, which activates the default widget.
    view.window.activate_default();
    // GTK clicks an activated button a moment later.
    let until = Instant::now() + Duration::from_secs(5);
    while presses.is_empty() && Instant::now() < until {
        glib::MainContext::default().iteration(false);
    }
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

    view.window.close();
    settle();
    assert!(presses.try_recv().is_err(), "closing pressed something");

    button(&view, "View only").emit_clicked();
    assert_eq!(presses.try_recv(), Ok(Press::ViewOnly));

    // Each screen's status and control keeps its name.
    for (screen, names) in [
        (
            Screen::Prompt(Helper::Key("0011".into())),
            ["Assist status", "Helper identity", "View only", "Refuse"].as_slice(),
        ),
        (
            Screen::Waiting {
                code: String::from("ABCDE-FGHJK").into(),
                label: "amber-otter".into(),
            },
            &["Invitation code", "Invitation label", "Cancel"],
        ),
    ] {
        view.show(&screen);
        let found = widgets(view.window.upcast_ref());
        for name in names {
            assert!(found.iter().any(|w| w.widget_name() == *name), "{name}");
        }
        let marked = found.iter().any(|w| w.widget_name() == "Verified mark");
        assert!(!marked, "an unverified helper has no mark");
    }
}
