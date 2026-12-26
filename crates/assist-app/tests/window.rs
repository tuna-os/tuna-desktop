//! The window's widgets on a real display: what Enter, the focus, Escape and
//! closing do. Without `TUNA_REQUIRE_DISPLAY` there is no display to need.

use std::sync::{mpsc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use gtk4::glib;
use gtk4::prelude::*;
use tuna_assist_app::decoder::Picture;
use tuna_assist_app::model::{Code, Helper, Host, Press, Screen};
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

/// Whether `name`'s label may draw a hyphen that is not in its text.
fn hyphenates(view: &View, name: &str) -> bool {
    let label: gtk4::Label = widgets(view.window.upcast_ref())
        .into_iter()
        .filter(|widget| widget.widget_name() == name)
        .find_map(|widget| widget.downcast().ok())
        .unwrap_or_else(|| panic!("no {name} label"));
    let forbidden = label.attributes().is_some_and(|list| {
        list.attributes().iter().any(|attribute| {
            attribute.attr_class().type_() == gtk4::pango::AttrType::InsertHyphens
                && attribute
                    .downcast_ref::<gtk4::pango::AttrInt>()
                    .is_some_and(|int| int.value() == 0)
        })
    });
    !forbidden
}

/// GTK stays on the thread that first initialised it, and the test harness
/// gives every test its own thread, so all the tests run on one.
fn on_gtk_thread(test: fn()) {
    type Job = (fn(), mpsc::Sender<std::thread::Result<()>>);
    static WORKER: OnceLock<Mutex<mpsc::Sender<Job>>> = OnceLock::new();
    let worker = WORKER.get_or_init(|| {
        let (jobs, queue) = mpsc::channel::<Job>();
        std::thread::spawn(move || {
            for (test, done) in queue {
                let _ = done.send(std::panic::catch_unwind(test));
            }
        });
        Mutex::new(jobs)
    });
    let (done, result) = mpsc::channel();
    worker.lock().unwrap().send((test, done)).unwrap();
    if let Err(panic) = result.recv().unwrap() {
        std::panic::resume_unwind(panic);
    }
}

fn settle() {
    while glib::MainContext::default().iteration(false) {}
}

#[test]
fn only_an_explicit_press_of_view_only_allows() {
    on_gtk_thread(only_an_explicit_press_of_view_only_allows_body);
}

fn only_an_explicit_press_of_view_only_allows_body() {
    if std::env::var_os("TUNA_REQUIRE_DISPLAY").is_none() {
        return;
    }
    libadwaita::init().expect("a display");
    let (press, presses) = async_channel::unbounded();
    let view = View::new(press);
    view.window.present();
    view.show(&Screen::Prompt(Helper::Verified("@sam:example.org".into())));
    settle();

    assert!(!hyphenates(&view, "Helper identity"));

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

    // A window that lost the bus offers nothing to press.
    view.show(&Screen::Closed);
    let buttons = widgets(view.window.upcast_ref());
    assert!(!buttons.iter().any(|w| w.widget_name() == "Invite a helper"));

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
        for name in names {
            if !["View only", "Refuse", "Cancel"].contains(name) {
                assert!(!hyphenates(&view, name), "{name}");
            }
        }
        let marked = found.iter().any(|w| w.widget_name() == "Verified mark");
        assert!(!marked, "an unverified helper has no mark");
    }
}

fn named<T: IsA<gtk4::Widget>>(view: &View, name: &str) -> Vec<T> {
    widgets(view.window.upcast_ref())
        .into_iter()
        .filter(|widget| widget.widget_name() == name)
        .filter_map(|widget| widget.downcast().ok())
        .collect()
}

fn host(id: &str, label: &str, contested: bool) -> Host {
    Host {
        id: id.into(),
        label: label.into(),
        contested,
    }
}

#[test]
fn the_helper_chooses_a_host_and_types_a_code_before_connecting() {
    on_gtk_thread(the_helper_chooses_a_host_and_types_a_code_before_connecting_body);
}

fn the_helper_chooses_a_host_and_types_a_code_before_connecting_body() {
    if std::env::var_os("TUNA_REQUIRE_DISPLAY").is_none() {
        return;
    }
    libadwaita::init().expect("a display");
    let (press, presses) = async_channel::unbounded();
    let view = View::new(press);
    view.window.present();

    view.show(&Screen::Start);
    settle();
    button(&view, "Help someone").emit_clicked();
    assert_eq!(presses.try_recv(), Ok(Press::Help));

    let hosts = vec![
        host("aa", "amber-otter", false),
        host("bb", "calm-heron", true),
    ];
    view.show(&Screen::Browsing {
        hosts: hosts.clone(),
        note: None,
    });
    settle();
    let choices: Vec<gtk4::CheckButton> = named(&view, "Host");
    assert_eq!(choices.len(), 2);
    assert!(
        choices.iter().all(|choice| !choice.is_active()),
        "a host was chosen"
    );
    let warnings: Vec<gtk4::Label> = named(&view, "Contested warning");
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].label().starts_with("Warning"));
    let connect = button(&view, "Connect");
    assert!(!connect.is_sensitive());

    let entry = named::<gtk4::Entry>(&view, "Code").remove(0);
    entry.set_text("ABCDE-FGHJK");
    assert!(!connect.is_sensitive(), "no host is chosen");
    choices[1].set_active(true);
    assert!(connect.is_sensitive());

    // A host that arrives keeps the choice and the typed code, and the entry
    // is not rebuilt.
    let mut more = hosts.clone();
    more.push(host("cc", "quiet-fox", false));
    view.show(&Screen::Browsing {
        hosts: more,
        note: None,
    });
    settle();
    assert_eq!(named::<gtk4::CheckButton>(&view, "Host").len(), 3);
    assert_eq!(named::<gtk4::Entry>(&view, "Code").remove(0), entry);
    assert_eq!(entry.text(), "ABCDE-FGHJK");
    assert!(button(&view, "Connect").is_sensitive());

    button(&view, "Connect").emit_clicked();
    assert_eq!(
        presses.try_recv(),
        Ok(Press::Connect {
            id: "bb".into(),
            code: Code::new("ABCDE-FGHJK".into())
        })
    );
    assert!(entry.text().is_empty());

    // The chosen host went away: nothing is chosen.
    view.show(&Screen::Browsing {
        hosts: vec![host("aa", "amber-otter", false)],
        note: None,
    });
    settle();
    assert!(!button(&view, "Connect").is_sensitive());
    button(&view, "Cancel").emit_clicked();
    assert_eq!(presses.try_recv(), Ok(Press::Cancel));
}

#[test]
fn the_picture_is_drawn_and_cleared_with_the_screen() {
    on_gtk_thread(the_picture_is_drawn_and_cleared_with_the_screen_body);
}

fn the_picture_is_drawn_and_cleared_with_the_screen_body() {
    if std::env::var_os("TUNA_REQUIRE_DISPLAY").is_none() {
        return;
    }
    libadwaita::init().expect("a display");
    let (press, presses) = async_channel::unbounded();
    let view = View::new(press);
    view.window.present();
    view.show(&Screen::Viewing(Helper::Key("0011".into())));
    settle();
    let picture = named::<gtk4::Picture>(&view, "Remote screen").remove(0);
    assert!(picture.paintable().is_none());

    view.paint(Some(Picture {
        width: 2,
        height: 1,
        stride: 8,
        data: vec![255, 0, 0, 255, 0, 255, 0, 255],
    }));
    let drawn = picture.paintable().expect("a paintable");
    assert_eq!((drawn.intrinsic_width(), drawn.intrinsic_height()), (2, 1));
    assert_eq!(picture.content_fit(), gtk4::ContentFit::Contain);

    button(&view, "End").emit_clicked();
    assert_eq!(presses.try_recv(), Ok(Press::End));

    // Any other screen shows no picture, even if the client did not clear it.
    view.show(&Screen::Over("The other person ended the help session."));
    assert!(picture.paintable().is_none());
}
