//! Large Text and always-visible scrollbars in the shell's dialogs and
//! menus (P-A11Y-05, #351), on the widgets the shell itself builds.
//!
//! In the binary, not under `tests/`: the dialogs and menus are private to
//! it. X11 has no layer shell, so the dialogs open as ordinary windows, and
//! the menus are popped up from a button in a window of their own.
//!
//! The gtk-shell job runs both under a private 1920x1080 Xvfb; anywhere
//! else they skip.

use super::*;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tuna_shell_control::{ClipItem, ClipKind};
use tuna_shell_host::notifications::{NotificationCenter, Urgency};

const SCREEN: (i32, i32) = (1920, 1080);

fn admitted(variable: &str) -> bool {
    if std::env::var(variable).as_deref() != Ok("1") {
        eprintln!("skipping: needs {variable}=1");
        return false;
    }
    assert!(std::env::var_os("WAYLAND_DISPLAY").is_none());
    true
}

fn pump(duration: Duration) {
    let end = Instant::now() + duration;
    while Instant::now() < end {
        while glib::MainContext::default().iteration(false) {}
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn set_scale(scale: f64) {
    gtk::Settings::default()
        .expect("GTK settings")
        .set_gtk_xft_dpi(fonts::xft_dpi(scale));
    // Restyled and laid out again; motion is off.
    pump(Duration::from_millis(200));
}

/// The application and the production stylesheet, in the default font.
fn app(id: &str) -> adw::Application {
    adw::init().expect("actual GTK display required");
    let settings = gtk::Settings::default().expect("GTK settings");
    settings.set_gtk_font_name(Some(fonts::DEFAULT_FONT));
    // Nothing here is about motion, and a mid-fade card has no size.
    settings.set_gtk_enable_animations(false);
    motion::set(tuna_shell_control::MotionPolicy::new(
        tuna_shell_control::MotionLevel::Off,
        1.0,
    ));
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&fonts::shell_css(fonts::DEFAULT_FONT));
    gtk::style_context_add_provider_for_display(
        &gtk::gdk::Display::default().expect("display"),
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    let app = adw::Application::builder()
        .application_id(id)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gio::Cancellable::NONE).unwrap();
    app
}

fn descendants(root: &gtk::Widget, out: &mut Vec<gtk::Widget>) {
    out.push(root.clone());
    let mut child = root.first_child();
    while let Some(widget) = child {
        descendants(&widget, out);
        child = widget.next_sibling();
    }
}

fn all<T: IsA<gtk::Widget>>(root: &gtk::Widget) -> Vec<T> {
    let mut widgets = Vec::new();
    descendants(root, &mut widgets);
    widgets
        .into_iter()
        .filter_map(|w| w.downcast::<T>().ok())
        .collect()
}

/// A shell surface on screen: `root` is what is measured, `keep` what has
/// to stay alive for it.
struct Surface {
    name: &'static str,
    root: gtk::Widget,
    keep: Vec<Box<dyn std::any::Any>>,
}

/// Pops `popover` up from a button at the top of a screen-sized window.
fn menu(name: &'static str, popover: &gtk::Popover, keep: Vec<Box<dyn std::any::Any>>) -> Surface {
    // The indicator that already owns the popover, or one as the panel makes.
    let button = popover
        .parent()
        .and_downcast::<gtk::MenuButton>()
        .unwrap_or_else(|| panel_menu_button(&gtk::Label::new(Some(name)), name, popover));
    button.set_visible(true);
    button.set_halign(gtk::Align::Center);
    button.set_valign(gtk::Align::Start);
    let window = gtk::Window::new();
    window.set_default_size(SCREEN.0, SCREEN.1);
    window.set_child(Some(&button));
    window.present();
    pump(Duration::from_millis(200));
    popover.set_autohide(false);
    button.popup();
    pump(Duration::from_millis(400));
    assert!(
        popover.is_mapped(),
        "{name}: the menu did not open (button mapped {}, popover visible {}, parent {:?})",
        button.is_mapped(),
        popover.is_visible(),
        popover.parent()
    );
    let mut keep = keep;
    keep.push(Box::new(window));
    Surface {
        name,
        root: popover.clone().upcast(),
        keep,
    }
}

/// The one mapped window carrying `class`.
fn window(name: &'static str, class: &str, keep: Vec<Box<dyn std::any::Any>>) -> Surface {
    pump(Duration::from_millis(400));
    let root = gtk::Window::list_toplevels()
        .into_iter()
        .find(|w| w.has_css_class(class) && w.is_mapped())
        .unwrap_or_else(|| panic!("{name}: the dialog did not open"));
    Surface { name, root, keep }
}

fn close(surface: Surface) {
    let toplevel = surface
        .root
        .root()
        .and_downcast::<gtk::Window>()
        .expect("a toplevel");
    if let Some(popover) = surface.root.downcast_ref::<gtk::Popover>() {
        popover.popdown();
    }
    toplevel.set_visible(false);
    // A surface may bring others: the switcher's thumbnails, the
    // overview's grid.
    for other in gtk::Window::list_toplevels() {
        other.set_visible(false);
    }
    drop(surface.keep);
    pump(Duration::from_millis(200));
}

fn notifications(app: &adw::Application, count: usize) -> Rc<notify::NotifyUi> {
    let center = Arc::new(Mutex::new(NotificationCenter::new()));
    let ui = notify::NotifyUi::build(app.upcast_ref(), center.clone(), false);
    ui.set_banner_blocked(true);
    for i in 0..count {
        center.lock().unwrap().notify(
            &format!("Text App {i}"),
            &format!("Notification {i}"),
            "A body long enough to wrap onto a second line of the card in the list",
            Vec::new(),
            Urgency::Normal,
            None,
        );
    }
    ui.refresh();
    ui
}

fn date_menu(app: &adw::Application, count: usize) -> Surface {
    let ui = notifications(app, count);
    let apps = live_apps::LiveApps::new();
    let (popover, calendar) = calendar_popover(ui.pane(), &apps);
    menu(
        "date menu",
        &popover,
        vec![Box::new(ui), Box::new(calendar), Box::new(apps)],
    )
}

fn quick_settings(app: &adw::Application) -> Surface {
    let shell = Rc::new(RefCell::new(Shell {
        control: None,
        switch_wait: Rc::default(),
        pills: ws_dots::Indicator::new(gtk::Box::new(gtk::Orientation::Horizontal, 0)),
        pill_state: Vec::new(),
    }));
    let notify = notifications(app, 0);
    let power = power::PowerUi::new(app.upcast_ref(), Rc::new(|| {}));
    let brightness = brightness_service::start(Rc::new(Vec::new), 0.3);
    let extensions = extensions::Host::new(notify.clone());
    let image = gtk::Image::new;
    let gauge_row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let gauge_icon = image();
    gauge_row.append(&gauge_icon);
    let gauge = battery_gauge::Gauge::beside(&gauge_row, &gauge_icon);
    let (popover, power_saver, tour, _) = quick_settings_popover(
        app,
        &shell,
        &notify,
        &power,
        &brightness,
        PanelIcons {
            mic: image(),
            camera: image(),
            network: image(),
            location: image(),
            dnd: image(),
            airplane: image(),
            caffeine: image(),
            strip_position: gtk::MenuButton::new(),
            strip_focus_mode: gtk::MenuButton::new(),
            updates: image(),
            volume: image(),
            power_profile: image(),
            battery: gtk::Box::new(gtk::Orientation::Horizontal, 0),
            battery_icon: image(),
            battery_gauge: gauge,
            battery_percentage: gtk::Label::new(None),
            shutdown: image(),
        },
        &extensions,
    );
    menu(
        "quick settings",
        &popover,
        vec![
            Box::new(shell),
            Box::new(notify),
            Box::new(power),
            Box::new(brightness),
            Box::new(extensions),
            Box::new(power_saver),
            Box::new(tour),
        ],
    )
}

fn clipboard_menu(count: usize) -> Surface {
    let ui = clipboard::Clipboard::new(Rc::new(|_| {}));
    let items: Vec<ClipItem> = (0..count)
        .map(|i| ClipItem {
            id: i as u64 + 1,
            kind: ClipKind::Text,
            preview: format!("Copied line {i}"),
            copied_at: 0,
            thumbnail: None,
        })
        .collect();
    ui.update(items.first().cloned(), items);
    let popover = ui.popover().clone();
    menu("clipboard history", &popover, vec![Box::new(ui)])
}

fn run_command(app: &adw::Application) -> Surface {
    let ui = run_dialog::RunDialog::new(app.upcast_ref(), Rc::new(|| false));
    assert!(ui.open(), "Run a Command was refused");
    window("Run a Command", "tuna-run-dialog", vec![Box::new(ui)])
}

/// Restart's dialog, listing `count` busy applications and other users.
fn end_session(app: &adw::Application, count: usize) -> Surface {
    let ui = power::PowerUi::new(app.upcast_ref(), Rc::new(|| {}));
    ui.open_restart(60);
    ui.list_preview(count);
    window("end-session dialog", "tuna-end-session", vec![Box::new(ui)])
}

fn uninstall(app: &adw::Application) -> Surface {
    app_remove::dialog(
        app.upcast_ref(),
        "Uninstall Text Editor?",
        "You can keep the application's data or delete it with the application.",
        Some(Rc::new(|_| {})),
    );
    window("uninstall dialog", "tuna-app-remove", Vec::new())
}

fn polkit_prompt(app: &adw::Application) -> Surface {
    let ui = polkit::PolkitAgent::new(app.upcast_ref());
    ui.preview(
        "Authentication is required to install, remove or update software packages \
         on this computer, including the ones shared with every other user",
        "Alexandra Featherstonehaugh-Worthington",
        "Sorry, that didn’t work. Please try again.",
    );
    window("polkit dialog", "tuna-polkit", vec![Box::new(ui)])
}

fn keyring_prompt(app: &adw::Application) -> Surface {
    let ui = keyring_dialog::KeyringDialog::new(app.upcast_ref(), Rc::new(|_| {}));
    ui.show(&keyring_prompter::View {
        kind: keyring_prompter::Kind::Password,
        props: keyring_prompter::Props {
            message: "Choose password for new keyring".to_owned(),
            description: "An application wants to create a new keyring called \
                          “Work accounts and certificates”. Choose the password \
                          you want to use for it."
                .to_owned(),
            warning: "Passwords do not match".to_owned(),
            choice_label: "Automatically unlock this keyring whenever I’m logged in".to_owned(),
            cancel_label: "Cancel".to_owned(),
            continue_label: "Continue".to_owned(),
            password_new: true,
            ..Default::default()
        },
    });
    window("keyring prompt", "tuna-keyring-prompt", vec![Box::new(ui)])
}

fn network_prompt(app: &adw::Application) -> Surface {
    let ui = network_agent::NetworkDialog::preview(
        app.upcast_ref(),
        &network_agent::wifi_message("Conference Centre Guest Network 5 GHz"),
        &[tuna_shell_agents::network_agent::ViewField {
            label: "Password".to_owned(),
            password: true,
            editable: true,
            stored: false,
            pin: false,
            validator: None,
        }],
    );
    window("network prompt", "tuna-network-agent", vec![Box::new(ui)])
}

fn mount_password(app: &adw::Application) -> Surface {
    let ui = mount_operation::PasswordDialog::new(
        app.upcast_ref(),
        "Authentication Required\nEnter a passphrase to unlock the volume \
         “Holiday photographs and family videos”",
        gio::AskPasswordFlags::TCRYPT | gio::AskPasswordFlags::SAVING_SUPPORTED,
    );
    ui.open();
    window("mount password", "tuna-mount-operation", vec![Box::new(ui)])
}

/// The busy-volume question, listing `count` applications.
fn mount_processes(app: &adw::Application, count: usize) -> Surface {
    let apps: Vec<tuna_shell_host::apps::AppEntry> = (0..count)
        .map(|i| tuna_shell_host::apps::AppEntry {
            app_id: format!("org.example.App{i}.desktop"),
            name: format!("Photograph Library and Video Editor {i}"),
            generic_name: None,
            keywords: Vec::new(),
            argv: Vec::new(),
            icon: None,
            categories: Vec::new(),
            new_window: Default::default(),
            terminal: false,
            startup_wm_class: None,
        })
        .collect();
    let ui = mount_operation::QuestionDialog::open(
        app.upcast_ref(),
        "Volume is busy\nOne or more applications are keeping the volume busy",
        &apps,
        &["Cancel".to_owned(), "Unmount Anyway".to_owned()],
        Rc::new(|_| {}),
    );
    window(
        "mount processes",
        "tuna-mount-operation",
        vec![Box::new(ui)],
    )
}

fn close_prompt(app: &adw::Application) -> Surface {
    let ui = close_dialog::CloseDialogs::new(app.upcast_ref(), Rc::new(|_, _| {}));
    let request = tuna_shell_host::control::CloseDialogRequest {
        window: 1,
        app_id: None,
        x: 0,
        y: 0,
        width: 1000,
        height: 700,
        connector: None,
    };
    ui.apply(vec![close_dialog::Update::Show(request)], |_| {
        "Photograph Library and Video Editor".to_owned()
    });
    window("close dialog", "tuna-close-dialog", vec![Box::new(ui)])
}

fn audio_devices(app: &adw::Application) -> Surface {
    use audio_selection_service::Device;
    let ui = audio_selection::preview(
        app.upcast_ref(),
        &[Device::Headphones, Device::Headset, Device::Microphone],
    );
    window("audio devices", "tuna-audio-device-selection", vec![ui])
}

/// An application with a long name and no desktop entry.
const LONG_APP: &str = "org.example.PhotographLibraryAndVideoEditor";

fn clipboard_access(app: &adw::Application) -> Surface {
    let ui = clipboard_consent::Consent::new(app.upcast_ref(), None, Rc::new(|_, _| {}));
    ui.sync(Some((1, LONG_APP.to_owned())));
    window("clipboard consent", "tuna-end-session", vec![Box::new(ui)])
}

fn windows_access(app: &adw::Application) -> Surface {
    let ui = windows_consent::Consent::new(app.upcast_ref(), None);
    ui.prompt(LONG_APP);
    window("windows consent", "tuna-end-session", vec![Box::new(ui)])
}

fn location_access(app: &adw::Application) -> Surface {
    let ui = location::LocationPrompt::new(|chosen| {
        consent_window::ConsentWindow::build(
            app.upcast_ref(),
            "Location access",
            "tuna-location-consent",
            chosen,
        )
    });
    ui.show(LONG_APP.to_owned(), 8, Rc::new(|_| {}));
    window("location consent", "tuna-end-session", vec![Box::new(ui)])
}

fn shortcut_access(app: &adw::Application) -> Surface {
    let ui = shortcut_consent::Consent::new(
        |chosen| {
            consent_window::ConsentWindow::build(
                app.upcast_ref(),
                "Allow inhibiting shortcuts",
                tuna_shell_control::SHORTCUT_CONSENT_NAMESPACE,
                chosen,
            )
        },
        Rc::new(|_, _| {}),
    );
    ui.sync(Some((1, LONG_APP.to_owned())));
    window("shortcut consent", "tuna-end-session", vec![Box::new(ui)])
}

fn display_change_prompt(app: &adw::Application) -> Surface {
    let ui = display_change::DisplayChange::new(app.upcast_ref(), Rc::new(|_| {}));
    ui.preview(20);
    window("display change", "tuna-end-session", vec![Box::new(ui)])
}

fn keyboard_aid(app: &adw::Application) -> Surface {
    let ui = kbd_a11y::KbdA11yDialog::new(app.upcast_ref());
    ui.ask(tuna_shell_control::KeyboardAid::StickyKeys, false);
    window(
        "keyboard accessibility",
        "tuna-end-session",
        vec![Box::new(ui)],
    )
}

fn held_files(app: &adw::Application, count: usize) -> Surface {
    let ui = cloud_drives::held_preview(app.upcast_ref(), count);
    window("held files", "tuna-mount-operation", vec![ui])
}

fn remove_folder(app: &adw::Application, count: usize) -> Surface {
    let ui = cloud_drives::removal_preview(app.upcast_ref(), count);
    window("remove folder", "tuna-mount-operation", vec![ui])
}

fn welcome_prompt(app: &adw::Application) -> Surface {
    welcome::preview(
        app.upcast_ref(),
        "Bluefin LTS Developer Experience (Version 10.20261225)",
    );
    window("welcome dialog", "tuna-end-session", Vec::new())
}

/// Large Text is 1.25, where a button's text still fits GNOME's 25px: the
/// welcome's buttons are to grow with it all the same (#3590).
fn welcome_buttons_grow_at_large_text(app: &adw::Application) {
    let heights = |scale| {
        // Set before the dialog is built, as in a session started with it.
        set_scale(scale);
        let surface = welcome_prompt(app);
        let heights: Vec<i32> = all::<gtk::Button>(&surface.root)
            .iter()
            .map(|button| button.height())
            .collect();
        close(surface);
        heights
    };
    let (normal, large) = (heights(1.0), heights(1.25));
    set_scale(1.0);
    assert_eq!(normal, [25, 25], "Take Tour and Skip at GNOME's height");
    assert!(
        normal.iter().zip(&large).all(|(old, new)| new > old),
        "welcome buttons at text 1.0 {normal:?}, at 1.25 {large:?}"
    );
}

fn tour_offer(app: &adw::Application) -> Surface {
    let ui = layout_tour_window::LayoutTourWindow::new(app.upcast_ref());
    ui.preview_offer(layout_mode::Layout::Mosaic);
    window("layout tour offer", "tuna-layout-tour", vec![Box::new(ui)])
}

fn tour_step(app: &adw::Application) -> Surface {
    let ui = layout_tour_window::LayoutTourWindow::new(app.upcast_ref());
    ui.preview_step(
        (1, 3),
        (2, 6),
        "Drag a window to the left or right edge of the screen to fill that half of it",
    );
    window("layout tour step", "tuna-layout-tour", vec![Box::new(ui)])
}

/// A dialog's or tour's card is no larger than the screen.
fn fits(surface: &Surface, failures: &mut Vec<String>) {
    let mut widgets = Vec::new();
    descendants(&surface.root, &mut widgets);
    for card in widgets
        .iter()
        .filter(|w| w.has_css_class("modal-dialog") || w.has_css_class("layout-tour"))
    {
        // With its padding and border, which `width()` leaves out and
        // `measure` counts.
        let width = card
            .compute_bounds(&surface.root)
            .expect("in the surface")
            .width()
            .ceil() as i32;
        let (_, height, _, _) = card.measure(gtk::Orientation::Vertical, width);
        if width == 0 || width > SCREEN.0 || height > SCREEN.1 {
            failures.push(format!(
                "{}: the card is {width}x{height} on a {}x{} screen",
                surface.name, SCREEN.0, SCREEN.1
            ));
        }
    }
}

/// One mapped label: its text's size, and whether it is ellipsized.
#[derive(Clone, Debug, PartialEq)]
struct Text {
    text: String,
    height: i32,
    lines: i32,
    ellipsized: bool,
}

/// Whether the text itself is larger: each line is at least a quarter
/// taller, at a scale of 1.5. A wrapped label's whole height can stay the
/// same, when a wider card gives the larger text fewer lines (#3336). Less
/// than that margin can be rounding: heights are whole pixels and lines
/// need not be, so fewer lines of the same font can round to more each.
fn grew(old: &Text, new: &Text) -> bool {
    // new.height / new.lines >= 1.25 * old.height / old.lines, in integers.
    4 * i64::from(new.height) * i64::from(old.lines)
        >= 5 * i64::from(old.height) * i64::from(new.lines)
}

#[test]
fn text_that_rewraps_into_fewer_lines_has_grown() {
    let text = |height, lines| Text {
        text: "Photograph Library and Video Editor 0".to_owned(),
        height,
        lines,
        ellipsized: false,
    };
    // Three 18px lines, then two 27px ones.
    assert!(grew(&text(54, 3), &text(54, 2)));
    // The same size of text, wrapped anew or not.
    assert!(!grew(&text(54, 3), &text(54, 3)));
    assert!(!grew(&text(54, 3), &text(36, 2)));
    assert!(!grew(&text(36, 2), &text(54, 3)));
    // The same font, whose lines are not whole pixels: measured heights,
    // where fewer lines round to a little more each.
    assert!(!grew(&text(39, 2), &text(20, 1)));
    assert!(!grew(&text(29, 3), &text(20, 2)));
    assert!(!grew(&text(52, 3), &text(35, 2)));
    // The smallest growth measured in the mount dialog, 28px to 41px.
    assert!(grew(&text(28, 1), &text(41, 1)));
}

/// The label of `large` that is `before[index]`. A title and a button can
/// read the same, so it is the same one in order among those that do.
fn same_label<'a>(before: &[Text], index: usize, large: &'a [Text]) -> Option<&'a Text> {
    let text = &before[index].text;
    let earlier = before[..index].iter().filter(|old| old.text == *text);
    large
        .iter()
        .filter(|new| new.text == *text)
        .nth(earlier.count())
}

#[test]
fn labels_that_read_the_same_are_each_compared_with_themselves() {
    let text = |height| Text {
        text: "Restart".to_owned(),
        height,
        lines: 1,
        ellipsized: false,
    };
    // The end-session dialog's title, and a button that stays 20px.
    let (before, large) = ([text(28), text(20)], [text(41), text(20)]);
    assert!(grew(&before[0], same_label(&before, 0, &large).unwrap()));
    assert!(!grew(&before[1], same_label(&before, 1, &large).unwrap()));
    assert_eq!(same_label(&before, 1, &large[..1]), None);
}

/// Whether `widget` lies inside `container`, sideways and (with `both`)
/// downwards too. Both are compared as their ancestors place them, in the
/// surface that draws the widget: a menu's is its popover, not the window
/// under it, which GTK 4.14 gives a widget in a popover no bounds in (#3308).
fn within(widget: &gtk::Widget, container: &gtk::Widget, both: bool) -> bool {
    let top = widget.native().expect("on screen").upcast::<gtk::Widget>();
    let inner = widget.compute_bounds(&top).expect("same surface");
    let outer = container.compute_bounds(&top).expect("same surface");
    let sideways = inner.x() >= outer.x() - 1.0
        && inner.x() + inner.width() <= outer.x() + outer.width() + 1.0;
    let downwards = inner.y() >= outer.y() - 1.0
        && inner.y() + inner.height() <= outer.y() + outer.height() + 1.0;
    sideways && (!both || downwards)
}

/// [`within`] answers both ways for a label in a menu.
fn within_in_a_menu() {
    let inside = gtk::Label::new(Some("inside"));
    let beside = gtk::Label::new(Some("beside"));
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    row.append(&inside);
    row.append(&beside);
    let popover = gtk::Popover::new();
    popover.set_child(Some(&row));
    let surface = menu("control menu", &popover, Vec::new());
    assert!(within(inside.upcast_ref(), row.upcast_ref(), true));
    assert!(!within(inside.upcast_ref(), beside.upcast_ref(), false));
    close(surface);
}

/// The surface's labels, and what is cut off.
fn measure(surface: &Surface, scale: f64, failures: &mut Vec<String>) -> Vec<Text> {
    let context = format!("{} at text {scale}", surface.name);
    let root = &surface.root;
    let mut texts = Vec::new();
    for label in all::<gtk::Label>(root) {
        if !label.is_mapped() || label.text().is_empty() || label.width() == 0 {
            continue;
        }
        let layout = label.layout();
        let (width, height) = layout.pixel_size();
        let text = label.text().to_string();
        if height > label.height() + 1 || (!layout.is_ellipsized() && width > label.width() + 1) {
            failures.push(format!(
                "{context}: {text:?} needs {width}x{height} and has {}x{}",
                label.width(),
                label.height()
            ));
        }
        // Inside the surface and inside its button. What a scrolled window
        // holds may run past it downwards, never sideways.
        match label
            .ancestor(gtk::ScrolledWindow::static_type())
            .filter(|scroller| scroller.is_ancestor(root) || scroller == root)
        {
            Some(scroller) => {
                if !within(label.upcast_ref(), &scroller, false) {
                    failures.push(format!("{context}: {text:?} is cut off at the side"));
                }
            }
            None => {
                if !within(label.upcast_ref(), root, true) {
                    failures.push(format!("{context}: {text:?} leaves the surface"));
                }
            }
        }
        if let Some(button) = label.ancestor(gtk::Button::static_type()) {
            if !within(label.upcast_ref(), &button, true) {
                failures.push(format!("{context}: {text:?} leaves its button"));
            }
        }
        texts.push(Text {
            text,
            height,
            lines: layout.line_count(),
            ellipsized: layout.is_ellipsized(),
        });
    }
    texts
}

/// [`grew`] says no on real widgets whose text ignores the scale: a label
/// with a size in pixels, however it wraps.
fn fixed_size_text_does_not_grow() {
    let label = gtk::Label::new(Some("Photograph Library and Video Editor 0"));
    label.set_wrap(true);
    label.set_max_width_chars(12);
    let size = gtk::pango::AttrSize::new_size_absolute(14 * gtk::pango::SCALE);
    let attributes = gtk::pango::AttrList::new();
    attributes.insert(size);
    label.set_attributes(Some(&attributes));
    let popover = gtk::Popover::new();
    popover.set_child(Some(&label));
    set_scale(1.0);
    let surface = menu("fixed-size text", &popover, Vec::new());
    let mut failures = Vec::new();
    let before = measure(&surface, 1.0, &mut failures);
    set_scale(1.5);
    let large = measure(&surface, 1.5, &mut failures);
    set_scale(1.0);
    close(surface);
    assert!(!grew(&before[0], &large[0]), "{before:?} then {large:?}");
}

#[test]
fn actual_gtk_dialog_and_menu_text_follows_the_text_scale() {
    if !admitted("TUNA_REQUIRE_TEXT_SCALE") {
        return;
    }
    let app = app("org.tuna.TextScaleProof");
    within_in_a_menu();
    fixed_size_text_does_not_grow();
    welcome_buttons_grow_at_large_text(&app);
    let builders: [&dyn Fn() -> Surface; 25] = [
        &|| run_command(&app),
        &|| end_session(&app, 2),
        &|| uninstall(&app),
        &|| quick_settings(&app),
        &|| date_menu(&app, 2),
        &|| clipboard_menu(3),
        &|| shortcuts(&app, SCREEN),
        &|| polkit_prompt(&app),
        &|| keyring_prompt(&app),
        &|| network_prompt(&app),
        &|| mount_password(&app),
        &|| mount_processes(&app, 3),
        &|| close_prompt(&app),
        &|| audio_devices(&app),
        &|| clipboard_access(&app),
        &|| windows_access(&app),
        &|| location_access(&app),
        &|| shortcut_access(&app),
        &|| display_change_prompt(&app),
        &|| keyboard_aid(&app),
        &|| held_files(&app, 3),
        &|| remove_folder(&app, 3),
        &|| welcome_prompt(&app),
        &|| tour_offer(&app),
        &|| tour_step(&app),
    ];
    let mut failures = Vec::new();
    for build in builders {
        set_scale(1.0);
        // Open before the key changes: the shell follows it live.
        let surface = build();
        let before = measure(&surface, 1.0, &mut failures);
        assert!(!before.is_empty(), "{}: no text", surface.name);
        set_scale(1.5);
        let large = measure(&surface, 1.5, &mut failures);
        fits(&surface, &mut failures);
        set_scale(1.0);
        let after = measure(&surface, 1.0, &mut failures);
        eprintln!("text scale {}: {before:?} then {large:?}", surface.name);
        for (index, old) in before.iter().enumerate() {
            match same_label(&before, index, &large) {
                Some(new) if !grew(old, new) => failures.push(format!(
                    "{}: {:?} stays {}px in {} lines at text 1.5, from {}px in {}",
                    surface.name, old.text, new.height, new.lines, old.height, old.lines
                )),
                Some(new) if new.ellipsized && !old.ellipsized => failures.push(format!(
                    "{}: {:?} is cut to an ellipsis at text 1.5",
                    surface.name, old.text
                )),
                Some(_) => {}
                None => failures.push(format!(
                    "{}: {:?} is gone at text 1.5",
                    surface.name, old.text
                )),
            }
        }
        if before != after {
            failures.push(format!(
                "{}: the reset did not restore the text: {before:?} then {after:?}",
                surface.name
            ));
        }
        close(surface);
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    println!("TEXT-SCALE pass Run a Command, end-session, uninstall, polkit, keyring, network, mount password and processes, close, audio device, clipboard, windows, location and shortcut consent, display change, keyboard accessibility, held files, remove folder and welcome dialogs, the layout tour offer and step cards, quick settings, date menu, clipboard history and shortcuts overlay: text grows at 1.5 unclipped, dialog and tour cards fit 1920x1080, and the text returns on reset");
}

/// The overlay's card in a window of `size`, standing in for its layer.
fn shortcuts(app: &adw::Application, size: (i32, i32)) -> Surface {
    let ui = shortcuts_window::ShortcutsOverlay::new(app.upcast_ref());
    ui.reload();
    let content = ui.take_content();
    let window = gtk::Window::new();
    window.set_decorated(false);
    window.set_default_size(size.0, size.1);
    window.set_child(Some(&content));
    window.present();
    pump(Duration::from_millis(400));
    Surface {
        name: "shortcuts overlay",
        root: window.upcast(),
        keep: vec![Box::new(ui)],
    }
}

/// Every overflowing, bar-showing scroller's vertical bar, against what the
/// `overlay` setting asks of it. Returns how many were checked.
fn scrollbars(surface: &Surface, overlay: bool, failures: &mut Vec<String>) -> usize {
    let mut checked = 0;
    for scroller in all::<gtk::ScrolledWindow>(&surface.root) {
        let adjustment = scroller.vadjustment();
        let policy = scroller.vscrollbar_policy();
        if !scroller.is_mapped()
            || matches!(policy, gtk::PolicyType::External | gtk::PolicyType::Never)
            || adjustment.upper() <= adjustment.page_size() + 1.0
        {
            continue;
        }
        checked += 1;
        let context = format!("{} with overlay scrolling {overlay}", surface.name);
        let bar = scroller.vscrollbar();
        let content = scroller.child().expect("content");
        // A bar of its own takes width from the content; an overlay one
        // is drawn over it.
        let beside = content.width() < scroller.width();
        if bar.has_css_class("overlay-indicator") != overlay {
            failures.push(format!("{context}: the bar's kind did not follow"));
        }
        if !overlay && (!bar.is_mapped() || bar.width() == 0 || bar.opacity() == 0.0 || !beside) {
            failures.push(format!(
                "{context}: no visible bar beside the content (mapped {}, {}px wide, content {} of {}px)",
                bar.is_mapped(),
                bar.width(),
                content.width(),
                scroller.width()
            ));
        }
    }
    checked
}

/// Where `widget` is in `top` as GTK 4.22 tells assistive technology: its
/// place in each parent, summed, which leaves out every parent's padding
/// and border (#3312). Older GTK adds them in, so `bounds()` would not show
/// it there.
fn reported(widget: &gtk::Widget, top: &gtk::Widget) -> (i32, i32) {
    let mut at = widget.clone();
    let (mut x, mut y) = (0, 0);
    while at != *top {
        let parent = at.parent().expect("inside the menu");
        let place = at.compute_bounds(&parent).expect("allocated");
        x += place.x().floor() as i32;
        y += place.y().floor() as i32;
        at = parent;
    }
    (x, y)
}

/// `widget`'s drawn and reported places in `top`, when they differ.
fn off_by(name: &str, widget: &gtk::Widget, top: &gtk::Widget) -> Option<String> {
    // The drawn box starts at the border, which `compute_bounds` gives.
    let drawn = widget.compute_bounds(top).expect("allocated");
    let drawn = (drawn.x().floor() as i32, drawn.y().floor() as i32);
    let told = reported(widget, top);
    (told != drawn).then(|| {
        format!(
            "{name}: {} {:?}: reported {told:?}, drawn {drawn:?}, under {:?}",
            widget.type_(),
            widget.css_classes(),
            insets(widget, top)
        )
    })
}

/// A control, or what else assistive technology is pointed at here.
fn is_control(widget: &gtk::Widget) -> bool {
    widget.is::<gtk::Button>()
        || widget.is::<gtk::Entry>()
        || widget.is::<gtk::PasswordEntry>()
        || widget.is::<gtk::SearchEntry>()
        || widget.is::<gtk::ListBoxRow>()
        || widget.has_css_class("message")
        // A switcher's item and an input method's candidate: boxes that
        // are clicked or that screen readers follow.
        || widget.has_css_class("item-box")
        || widget.has_css_class("candidate-box")
}

#[test]
fn actual_gtk_quick_settings_buttons_are_reported_where_they_are_drawn() {
    if !admitted("TUNA_REQUIRE_QS_BOUNDS") {
        return;
    }
    let app = app("org.tuna.QsBoundsProof");
    let surface = quick_settings(&app);
    let buttons: Vec<gtk::Button> = all::<gtk::Button>(&surface.root)
        .into_iter()
        .filter(|b| b.is_mapped())
        .collect();
    assert!(buttons.len() >= 4, "{} buttons", buttons.len());
    let off: Vec<String> = buttons
        .iter()
        .filter_map(|button| {
            let drawn = button.compute_bounds(&surface.root).expect("allocated");
            let drawn = (drawn.x().floor() as i32, drawn.y().floor() as i32);
            let told = reported(button.upcast_ref(), &surface.root);
            (told != drawn).then(|| {
                format!(
                    "{:?}: reported {told:?}, drawn {drawn:?}",
                    button.css_classes()
                )
            })
        })
        .collect();
    let mut off = off;
    let menus: Vec<gtk::Box> = all::<gtk::Box>(&surface.root)
        .into_iter()
        .filter(|w| w.has_css_class("qs-menu"))
        .collect();
    let mut items = 0;
    for body in &menus {
        // body, its motion bin, then the revealer.
        let revealer = body.parent().and_then(|bin| bin.parent()).expect("a menu");
        revealer.set_visible(true);
        pump(Duration::from_millis(200));
        for button in all::<gtk::Button>(body.upcast_ref()) {
            if button.is_mapped() {
                items += 1;
                off.extend(off_by("toggle menu", button.upcast_ref(), &surface.root));
            }
        }
        revealer.set_visible(false);
        pump(Duration::from_millis(100));
    }
    assert!(
        !menus.is_empty() && items > 0,
        "{} menus, {items} items",
        menus.len()
    );
    close(surface);
    assert!(off.is_empty(), "{}", off.join("\n"));
    println!("QS-BOUNDS pass every button of the quick-settings popover and its toggle menus is reported, as GTK 4.22 sums accessible bounds, where it is drawn");
}

/// Every top-row control (battery, screenshot, settings, lock, power)
/// lies within the toggle grid's width, as GNOME 51's `SystemItem` row
/// does, at text scale 1 and 1.5 and with a long battery title.
#[test]
fn actual_gtk_quick_settings_top_row_fits_the_panel() {
    if !admitted("TUNA_REQUIRE_QS_BOUNDS") {
        return;
    }
    let app = app("org.tuna.QsTopRowProof");
    let surface = quick_settings(&app);
    let battery = all::<gtk::Button>(&surface.root)
        .into_iter()
        .find(|b| b.has_css_class("qs-power-item"))
        .expect("the battery pill");
    let row = battery.parent().expect("the top row");
    let grid = all::<gtk::Grid>(&surface.root)
        .into_iter()
        .find(|g| g.has_css_class("qs-grid"))
        .expect("the toggle grid");
    let title = all::<gtk::Label>(battery.upcast_ref())
        .into_iter()
        .find(|l| l.has_css_class("qs-title"))
        .expect("the battery title");
    let mut off = Vec::new();
    for (scale, text) in [
        (1.0, "92 %"),
        (1.5, "92 %"),
        (1.0, "100 % (2:45 Until Full)"),
        (1.5, "100 % (2:45 Until Full)"),
    ] {
        for with_battery in [true, false] {
            battery.set_visible(with_battery);
            title.set_label(text);
            set_scale(scale);
            let panel = grid
                .compute_bounds(&surface.root)
                .expect("the grid is laid out");
            let (left, right) = (panel.x(), panel.x() + panel.width());
            let mut child = row.first_child();
            while let Some(widget) = child {
                child = widget.next_sibling();
                if !widget.is_mapped() || widget.width() == 0 {
                    continue;
                }
                let drawn = widget.compute_bounds(&surface.root).expect("allocated");
                if drawn.x() < left - 0.5 || drawn.x() + drawn.width() > right + 0.5 {
                    off.push(format!(
                        "text {scale}, battery {with_battery} {text:?}: {:?} spans {}..{} outside the panel's {left}..{right}",
                        widget.css_classes(),
                        drawn.x(),
                        drawn.x() + drawn.width()
                    ));
                }
            }
        }
    }
    set_scale(1.0);
    close(surface);
    assert!(off.is_empty(), "{}", off.join("\n"));
    println!("QS-TOP-ROW pass the quick-settings top row (battery, screenshot, settings, lock, power) stays within the panel at text scale 1 and 1.5 and with a long battery title");
}

#[test]
fn actual_gtk_dialog_controls_are_reported_where_they_are_drawn() {
    if !admitted("TUNA_REQUIRE_DIALOG_BOUNDS") {
        return;
    }
    let app = app("org.tuna.DialogBoundsProof");
    let builders: [&dyn Fn() -> Surface; 18] = [
        &|| run_command(&app),
        &|| end_session(&app, 2),
        &|| uninstall(&app),
        &|| polkit_prompt(&app),
        &|| keyring_prompt(&app),
        &|| network_prompt(&app),
        &|| mount_password(&app),
        &|| mount_processes(&app, 3),
        &|| close_prompt(&app),
        &|| audio_devices(&app),
        &|| clipboard_access(&app),
        &|| windows_access(&app),
        &|| location_access(&app),
        &|| shortcut_access(&app),
        &|| display_change_prompt(&app),
        &|| keyboard_aid(&app),
        &|| remove_folder(&app, 3),
        &|| welcome_prompt(&app),
    ];
    let mut off = Vec::new();
    let (mut buttons, mut entries, mut checks) = (0, 0, 0);
    for build in builders {
        let surface = build();
        let mut controls = 0;
        for widget in all::<gtk::Widget>(&surface.root) {
            if widget.is::<gtk::Button>() {
                buttons += usize::from(widget.is_mapped());
            } else if widget.is::<gtk::Entry>() || widget.is::<gtk::PasswordEntry>() {
                entries += usize::from(widget.is_mapped());
            } else if widget.is::<gtk::CheckButton>() {
                checks += usize::from(widget.is_mapped());
            } else {
                continue;
            }
            if !widget.is_mapped() {
                continue;
            }
            controls += 1;
            let drawn = widget.compute_bounds(&surface.root).expect("allocated");
            let drawn = (drawn.x().floor() as i32, drawn.y().floor() as i32);
            let told = reported(&widget, &surface.root);
            if told != drawn {
                off.push(format!(
                    "{}: {} {:?}: reported {told:?}, drawn {drawn:?}",
                    surface.name,
                    widget.type_(),
                    widget.css_classes()
                ));
            }
        }
        assert!(controls > 0, "{}: no controls", surface.name);
        close(surface);
    }
    assert!(
        buttons > 0 && entries > 0 && checks > 0,
        "{buttons} buttons, {entries} entries, {checks} check buttons"
    );
    assert!(off.is_empty(), "{}", off.join("\n"));
    println!("DIALOG-BOUNDS pass every button, entry and check button of the Run a Command, end-session, uninstall, polkit, keyring, network, mount, close, audio device, consent, display change, keyboard accessibility, remove folder and welcome dialogs is reported, as GTK 4.22 sums accessible bounds, where it is drawn");
}

/// Each ancestor of `widget` up to `top` that has padding or a border, with
/// the space it takes at its left and top: what [`reported`] leaves out.
fn insets(widget: &gtk::Widget, top: &gtk::Widget) -> Vec<String> {
    let mut at = widget.clone();
    let mut found = Vec::new();
    while at != *top {
        at = at.parent().expect("inside the surface");
        let own = at.compute_bounds(&at).expect("allocated");
        if own.x() != 0.0 || own.y() != 0.0 {
            found.push(format!(
                "{}{:?} ({}, {})",
                at.css_name(),
                at.css_classes(),
                -own.x(),
                -own.y()
            ));
        }
    }
    found
}

/// The date menu with what only some notifications and players bring: an
/// app's expanded group, a card's actions and the media controls.
fn busy_date_menu(app: &adw::Application) -> Surface {
    let center = Arc::new(Mutex::new(NotificationCenter::new()));
    let ui = notify::NotifyUi::build(app.upcast_ref(), center.clone(), false);
    ui.set_banner_blocked(true);
    center.lock().unwrap().notify(
        "Lone App",
        "Lone",
        "A body",
        Vec::new(),
        Urgency::Normal,
        None,
    );
    for (title, actions) in [("Older", Vec::new()), ("Newer", vec![("open", "Open")])] {
        let actions = actions
            .into_iter()
            .map(
                |(id, label)| tuna_shell_host::notifications::NotificationAction {
                    id: id.to_owned(),
                    label: label.to_owned(),
                },
            )
            .collect();
        center
            .lock()
            .unwrap()
            .notify("Group App", title, "A body", actions, Urgency::Normal, None);
    }
    ui.refresh();
    let player = lock_notifications::MediaEntry {
        bus_name: "org.mpris.MediaPlayer2.bounds".to_owned(),
        source: "Player".to_owned(),
        source_icon: None,
        title: "Track".to_owned(),
        body: "Artist".to_owned(),
        cover_url: None,
        playing: true,
        can_go_previous: true,
        can_go_next: true,
    };
    ui.set_media(
        Rc::new(move || vec![(player.clone(), true)]),
        Rc::new(|_, _| {}),
        Rc::new(|_| {}),
    );
    let apps = live_apps::LiveApps::new();
    let (popover, calendar) = calendar_popover(ui.pane(), &apps);
    let surface = menu(
        "date menu",
        &popover,
        vec![Box::new(ui), Box::new(calendar), Box::new(apps)],
    );
    for class in ["message-group", "message-expand-button"] {
        let buttons: Vec<gtk::Button> = all::<gtk::Button>(&surface.root)
            .into_iter()
            .filter(|b| b.has_css_class(class) && b.is_mapped())
            .collect();
        assert!(!buttons.is_empty(), "no {class}");
        for button in buttons {
            button.emit_clicked();
        }
        pump(Duration::from_millis(400));
    }
    surface
}

use crate::lock::auth_transport_ui_tests::Preview;

fn lock(name: &'static str, part: Preview) -> Surface {
    let (ui, window) = crate::lock::auth_transport_ui_tests::bounds_preview(part);
    pump(Duration::from_millis(800));
    Surface {
        name,
        root: window.upcast(),
        keep: vec![Box::new(ui)],
    }
}

/// A banner with an action, expanded so the action shows.
fn banner(app: &adw::Application) -> Surface {
    let center = Arc::new(Mutex::new(NotificationCenter::new()));
    let ui = notify::NotifyUi::build(app.upcast_ref(), center.clone(), false);
    center.lock().unwrap().notify(
        "Banner App",
        "Banner",
        "A body",
        vec![tuna_shell_host::notifications::NotificationAction {
            id: "open".to_owned(),
            label: "Open".to_owned(),
        }],
        Urgency::Normal,
        None,
    );
    ui.refresh();
    let surface = window("notification banner", "tuna-banners", vec![Box::new(ui)]);
    for button in all::<gtk::Button>(&surface.root) {
        if button.has_css_class("message-expand-button") && button.is_mapped() {
            button.emit_clicked();
        }
    }
    pump(Duration::from_millis(400));
    assert!(
        all::<gtk::Button>(&surface.root)
            .iter()
            .any(|b| b.is_mapped() && b.label().as_deref() == Some("Open")),
        "the banner shows no action"
    );
    surface
}

fn tray_menu() -> Surface {
    let (button, keep) = tray::bounds_preview();
    let popover = button.popover().expect("a tray menu");
    let surface = menu("tray menu", &popover, vec![keep]);
    // The submenu too.
    for header in all::<gtk::Button>(&surface.root) {
        if header.has_css_class("popup-submenu-menu-item") {
            header.emit_clicked();
        }
    }
    pump(Duration::from_millis(600));
    surface
}

fn dwell_menu() -> Surface {
    let chooser = pointer_a11y::DwellChooser::new(Rc::new(|_| {}));
    let popover = chooser.button.popover().expect("a chooser menu");
    menu("dwell menu", &popover, vec![Box::new(chooser)])
}

fn app_menu() -> Surface {
    menu("app menu", &app_menu::bounds_preview(), Vec::new())
}

fn window_menu_surface(app: &adw::Application) -> Surface {
    let ui = window_menu::WindowMenu::new(app.upcast_ref(), Rc::new(|_, _| {}));
    ui.open(&tuna_shell_host::control::WindowMenuRequest {
        window: 7,
        x: 500,
        y: 280,
        maximized: false,
        above: false,
        sticky: false,
        workspace_left: true,
        workspace_right: true,
        mosaic_floated: None,
        mosaic_can_toggle: false,
        capture_excluded: None,
        strip_floated: None,
    });
    pump(Duration::from_millis(400));
    let root = ui.window().clone().upcast();
    Surface {
        name: "window menu",
        root,
        keep: vec![Box::new(ui)],
    }
}

fn screenshot(app: &adw::Application) -> Surface {
    let (window, ui) = screenshot_ui::bounds_preview(app.upcast_ref());
    pump(Duration::from_millis(600));
    Surface {
        name: "screenshot UI",
        root: window.upcast(),
        keep: vec![Box::new(ui)],
    }
}

fn previews(app: &adw::Application) -> Surface {
    let window = gtk::ApplicationWindow::new(app);
    window.set_default_size(1280, 800);
    let (popover, previews, dock) = dock_previews::bounds_preview(&window);
    pump(Duration::from_millis(600));
    Surface {
        name: "dock previews",
        root: popover.upcast(),
        keep: vec![Box::new(previews), Box::new(dock), Box::new(window)],
    }
}

/// The app switcher over two apps, one with two windows, long enough for
/// its thumbnails to pop up. `all_windows` is the window switcher.
fn switcher_ui(
    app: &adw::Application,
    all_windows: bool,
) -> (Rc<switcher::SwitcherUi>, tuna_shell_host::model::ShellModel) {
    use tuna_shell_host::model::{ShellModel, WindowEntry};
    let mut model = ShellModel::new();
    let windows = [(1, "bounds.one"), (2, "bounds.one"), (3, "bounds.two")]
        .map(|(id, app_id)| {
            WindowEntry::new(id, format!("Window {id}"), id == 1)
                .with_app_id(Some(app_id.to_owned()))
        })
        .to_vec();
    model.apply_window_list(windows, vec![1]);
    model.apply_switcher_state(true, Some(1), all_windows);
    let ui = switcher::SwitcherUi::new(app.upcast_ref(), live_apps::LiveApps::new());
    ui.sync(&model);
    pump(Duration::from_millis(700));
    ui.sync(&model);
    pump(Duration::from_millis(400));
    (ui, model)
}

/// The switcher's window holding a list with `class`.
fn switcher_list(name: &'static str, class: &str, keep: Vec<Box<dyn std::any::Any>>) -> Surface {
    let root = gtk::Window::list_toplevels()
        .into_iter()
        .filter(|w| w.is_mapped())
        .filter_map(|w| w.downcast::<gtk::Window>().ok())
        .find(|w| {
            w.child().is_some_and(|c| {
                c.has_css_class(class)
                    && !c.has_css_class("switcher-icons")
                    && (class == "thumbnail-switcher" || !c.has_css_class("thumbnail-switcher"))
            })
        })
        .unwrap_or_else(|| panic!("{name}: the popup did not open"));
    Surface {
        name,
        root: root.upcast(),
        keep,
    }
}

fn app_switcher(app: &adw::Application) -> Surface {
    let (ui, _) = switcher_ui(app, false);
    switcher_list("app switcher", "switcher-list", vec![Box::new(ui)])
}

fn thumbnail_switcher(app: &adw::Application) -> Surface {
    let (ui, _) = switcher_ui(app, false);
    switcher_list(
        "thumbnail switcher",
        "thumbnail-switcher",
        vec![Box::new(ui)],
    )
}

fn window_switcher(app: &adw::Application) -> Surface {
    let (ui, _) = switcher_ui(app, true);
    switcher_list("window switcher", "window-switcher", vec![Box::new(ui)])
}

fn ctrl_alt_tab_popup(app: &adw::Application) -> Surface {
    use ctrl_alt_tab::Group;
    let ui = ctrl_alt_tab::CtrlAltTab::new(app.upcast_ref());
    // No modifier to wait for the release of.
    ui.popup(vec![Group::TopBar, Group::Dash], false, "Tab");
    pump(Duration::from_millis(400));
    switcher_list(
        "ctrl-alt-tab switcher",
        "ctrl-alt-tab-switcher",
        vec![Box::new(ui)],
    )
}

fn monitor_switcher(app: &adw::Application) -> Surface {
    let ui = monitor_switch::MonitorSwitchPopup::new(app.upcast_ref(), Rc::new(|_| {}));
    ui.set_monitors(true, true, None);
    ui.binding("XF86Display");
    pump(Duration::from_millis(400));
    switcher_list("monitor switcher", "switcher-list", vec![Box::new(ui)])
}

fn input_source_switcher(app: &adw::Application) -> Surface {
    let ui = input_sources::bounds_preview(app.upcast_ref());
    pump(Duration::from_millis(400));
    switcher_list(
        "input source switcher",
        "input-source-switcher",
        vec![Box::new(ui)],
    )
}

/// The overview with its dash and, `apps` given, the app grid.
fn overview_ui(app: &adw::Application, apps: bool) -> Rc<RefCell<overview::OverviewUi>> {
    struct Actions;
    impl overview::OverviewActions for Actions {
        fn close_overview(&self) {}
        fn activate_window(&self, _: u64) {}
        fn running(&self) -> Vec<(u64, Option<String>)> {
            vec![(1, Some("bounds.One".to_owned()))]
        }
        fn set_search(&self, _: bool) {}
        fn set_app_grid(&self, _: bool) {}
        fn open_overview(&self) {}
        fn window_title(&self, _: u64) -> String {
            String::new()
        }
        fn close_window(&self, _: u64) {}
    }
    // Apps of the test's own, so that there are tiles whatever is
    // installed. This test runs alone in its process.
    let data = tempfile::tempdir().expect("a data directory");
    let applications = data.path().join("applications");
    std::fs::create_dir(&applications).expect("applications");
    for name in ["One", "Two"] {
        std::fs::write(
            applications.join(format!("bounds.{name}.desktop")),
            format!("[Desktop Entry]\nType=Application\nName={name}\nExec=true\n"),
        )
        .expect("a desktop entry");
    }
    let before = std::env::var_os("XDG_DATA_HOME");
    std::env::set_var("XDG_DATA_HOME", data.path());
    let live = live_apps::LiveApps::new();
    match before {
        Some(before) => std::env::set_var("XDG_DATA_HOME", before),
        None => std::env::remove_var("XDG_DATA_HOME"),
    }
    let favorites = app_favorites::AppFavorites::new(live.clone());
    let ui = overview::OverviewUi::new(
        app.upcast_ref(),
        live,
        favorites,
        switcheroo::Switcheroo::new(),
        Rc::new(Actions),
    );
    overview::OverviewUi::set_open(&ui, true);
    pump(Duration::from_millis(400));
    if apps {
        overview::OverviewUi::show_apps(&ui);
        pump(Duration::from_millis(800));
    }
    ui
}

fn dash(app: &adw::Application) -> Surface {
    let ui = overview_ui(app, false);
    window("dash", "tuna-overview-dash", vec![Box::new(ui)])
}

/// The dash as a dock on the left edge, classed and turned as
/// `dock.rs` and `OverviewUi` do it: its own padding rule.
fn side_dock(app: &adw::Application) -> Surface {
    let mut surface = dash(app);
    surface.name = "side dock";
    surface.root.add_css_class("tuna-dock");
    surface.root.add_css_class("dock-left");
    for part in all::<gtk::Box>(&surface.root) {
        if part.has_css_class("overview-dash") || part.has_css_class("dash-content") {
            part.set_orientation(gtk::Orientation::Vertical);
        }
    }
    pump(Duration::from_millis(400));
    surface
}

fn app_grid(app: &adw::Application) -> Surface {
    let ui = overview_ui(app, true);
    let surface = window("app grid", "tuna-overview-grid", vec![Box::new(ui)]);
    assert!(
        all::<gtk::Button>(&surface.root)
            .iter()
            .any(|b| b.has_css_class("grid-tile") && b.is_mapped()),
        "the grid shows no app"
    );
    surface
}

fn folder(app: &adw::Application) -> Surface {
    let ui = folder_dialog::FolderDialog::new(app.upcast_ref(), Rc::new(|_, _| {}));
    let source = gtk::Button::new();
    let tiles = (0..4)
        .map(|i| {
            let tile = gtk::Button::with_label(&format!("App {i}"));
            tile.add_css_class("folder-tile");
            tile.upcast()
        })
        .collect();
    ui.open("bounds", "Utilities", tiles, source.upcast_ref());
    // The rename entry too.
    let surface = window("folder dialog", "tuna-folder-dialog", vec![Box::new(ui)]);
    for edit in all::<gtk::ToggleButton>(&surface.root) {
        edit.set_active(true);
    }
    pump(Duration::from_millis(300));
    surface
}

fn candidates(app: &adw::Application, vertical: bool) -> Surface {
    let (root, keep) = ibus_panel::bounds_preview(app.upcast_ref(), vertical);
    pump(Duration::from_millis(400));
    Surface {
        name: if vertical {
            "vertical candidates"
        } else {
            "horizontal candidates"
        },
        root: root.upcast(),
        keep: vec![keep],
    }
}

/// The keyboard as the lock screen embeds it.
fn keyboard(name: &'static str) -> (Surface, Rc<tuna_osk::prompt::PromptKeyboard>, gtk::Window) {
    struct Sources;
    impl tuna_osk::view::Languages for Sources {
        fn menu(&self) -> (Vec<String>, Option<usize>) {
            (vec!["English".to_owned(), "German".to_owned()], Some(0))
        }
        fn choose(&self, _: usize) {}
        fn settings(&self) -> Option<Rc<dyn Fn()>> {
            Some(Rc::new(|| {}))
        }
    }
    tuna_osk::register_layouts();
    tuna_osk::view::set_popover_factory(transient::MenuPopover::new_popover);
    let provider = gtk::CssProvider::new();
    provider.load_from_string(tuna_osk::STYLE);
    gtk::style_context_add_provider_for_display(
        &gtk::gdk::Display::default().expect("display"),
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    let entry = gtk::Entry::new();
    let prompt = entry.clone().upcast::<gtk::Editable>();
    let osk = tuna_osk::prompt::PromptKeyboard::new(
        "us",
        Some(Rc::new(Sources)),
        Rc::new(move || Some(prompt.clone())),
        true,
    );
    let window = gtk::Window::new();
    window.add_css_class("tuna-lock");
    window.set_default_size(1280, 800);
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.append(&entry);
    let widget = osk.widget();
    widget.set_vexpand(true);
    widget.set_valign(gtk::Align::End);
    column.append(widget);
    window.set_child(Some(&column));
    window.present();
    osk.prompt_focus(true);
    pump(Duration::from_millis(1000));
    (
        Surface {
            name,
            root: osk.keys().clone().upcast(),
            keep: Vec::new(),
        },
        osk,
        window,
    )
}

/// The keyboard's keys, or one of its popups: the extended keys a long
/// press brings, and the language menu.
fn keyboard_keys(popup: Option<&str>) -> Surface {
    let name = "keyboard";
    let (mut surface, osk, window) = keyboard(name);
    let buttons = all::<gtk::Button>(&surface.root);
    if let Some(class) = popup {
        let key = |label: &str| {
            buttons
                .iter()
                .find(|b| b.is_mapped() && b.label().as_deref() == Some(label))
                .unwrap_or_else(|| panic!("no {label} key"))
                .clone()
        };
        if class == "emoji-panel" {
            buttons
                .iter()
                .find(|b| {
                    b.is_mapped()
                        && b.first_child()
                            .and_downcast::<gtk::Image>()
                            .is_some_and(|i| {
                                i.icon_name().as_deref() == Some("osk-emoji-picker-symbolic")
                            })
                })
                .expect("an emoji key")
                .emit_clicked();
        } else if class == "keyboard-subkeys" {
            let e = key("e");
            let controllers = e.observe_controllers();
            let long_press = (0..controllers.n_items())
                .filter_map(|i| controllers.item(i).and_downcast::<gtk::GestureLongPress>())
                .next()
                .expect("a long press");
            long_press.emit_by_name::<()>("pressed", &[&1.0f64, &1.0f64]);
        } else {
            buttons
                .iter()
                .find(|b| {
                    b.is_mapped()
                        && b.first_child()
                            .and_downcast::<gtk::Image>()
                            .is_some_and(|i| {
                                i.icon_name().as_deref() == Some("osk-layout-symbolic")
                            })
                })
                .expect("a language key")
                .emit_clicked();
        }
        pump(Duration::from_millis(600));
        if class == "emoji-panel" {
            surface.name = "emoji panel";
            surface.keep = vec![Box::new(osk), Box::new(window)];
            return surface;
        }
        surface.root = all::<gtk::Popover>(&surface.root)
            .into_iter()
            .find(|p| p.has_css_class(class) && p.is_mapped())
            .unwrap_or_else(|| panic!("no {class} popup"))
            .upcast();
        surface.name = if class == "keyboard-subkeys" {
            "keyboard subkeys popup"
        } else {
            "keyboard language popup"
        };
    }
    surface.keep = vec![Box::new(osk), Box::new(window)];
    surface
}

/// The photo and video switch keeps 3px around and between its two buttons:
/// in a right-to-left locale the first child is the one on the right.
fn shot_cast_switch_is_inset(app: &adw::Application, direction: gtk::TextDirection) {
    let before = gtk::Widget::default_direction();
    gtk::Widget::set_default_direction(direction);
    let surface = screenshot(app);
    let container = all::<gtk::Box>(&surface.root)
        .into_iter()
        .find(|b| b.has_css_class("screenshot-ui-shot-cast-container"))
        .expect("the photo and video switch");
    let mut spans: Vec<(f32, f32)> = all::<gtk::ToggleButton>(container.upcast_ref())
        .iter()
        .map(|button| {
            let bounds = button.compute_bounds(&container).expect("allocated");
            (bounds.x(), bounds.x() + bounds.width())
        })
        .collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert_eq!(spans.len(), 2, "{direction:?}");
    let insets = (
        spans[0].0,
        spans[1].0 - spans[0].1,
        container.width() as f32 - spans[1].1,
    );
    close(surface);
    gtk::Widget::set_default_direction(before);
    assert_eq!(insets, (3.0, 3.0, 3.0), "{direction:?}: left, gap, right");
}

#[test]
fn actual_gtk_menu_controls_are_reported_where_they_are_drawn() {
    if !admitted("TUNA_REQUIRE_MENU_BOUNDS") {
        return;
    }
    let app = app("org.tuna.MenuBoundsProof");
    let builders: [&dyn Fn() -> Surface; 34] = [
        &|| busy_date_menu(&app),
        &|| banner(&app),
        &tray_menu,
        &dwell_menu,
        &app_menu,
        &|| window_menu_surface(&app),
        &|| lock("lock power rows", Preview::Power),
        &|| lock("lock Login Options", Preview::LoginOptions),
        &|| lock("lock choice list", Preview::Choices),
        &|| lock("lock web login", Preview::WebLogin),
        &|| clipboard_menu(3),
        &|| tour_offer(&app),
        &|| tour_step(&app),
        &|| shortcuts(&app, SCREEN),
        &|| lock("lock media", Preview::Media),
        &|| lock("lock parental shield", Preview::Shield),
        &|| screenshot(&app),
        &|| previews(&app),
        &|| app_switcher(&app),
        &|| thumbnail_switcher(&app),
        &|| window_switcher(&app),
        &|| ctrl_alt_tab_popup(&app),
        &|| monitor_switcher(&app),
        &|| input_source_switcher(&app),
        &|| dash(&app),
        &|| side_dock(&app),
        &|| app_grid(&app),
        &|| folder(&app),
        &|| candidates(&app, true),
        &|| candidates(&app, false),
        &|| keyboard_keys(None),
        &|| keyboard_keys(Some("keyboard-subkeys")),
        &|| keyboard_keys(Some("osk-language-popup")),
        &|| keyboard_keys(Some("emoji-panel")),
    ];
    let mut off = Vec::new();
    for build in builders {
        let surface = build();
        let mut controls = 0;
        for widget in all::<gtk::Widget>(&surface.root) {
            if !widget.is_mapped() || !is_control(&widget) {
                continue;
            }
            controls += 1;
            off.extend(off_by(surface.name, &widget, &surface.root));
        }
        assert!(controls > 0, "{}: no controls", surface.name);
        close(surface);
    }
    assert!(off.is_empty(), "{}", off.join("\n"));
    for direction in [gtk::TextDirection::Ltr, gtk::TextDirection::Rtl] {
        shot_cast_switch_is_inset(&app, direction);
    }
    println!("MENU-BOUNDS pass every button, entry, search entry, list row and message card of the date menu, clipboard history, layout tour cards, shortcuts overlay, notification banner, tray, dwell, app and window menus, lock screen and parental shield, screenshot UI and dock previews, and every item of the app, window, thumbnail, Ctrl+Alt+Tab, monitor and input source switchers, control of the dash, app grid and folder dialog, input method candidate and page button, and on-screen keyboard key and popup button, is reported, as GTK 4.22 sums accessible bounds, where it is drawn");
}

#[test]
fn actual_gtk_scrollbars_follow_overlay_scrolling() {
    if !admitted("TUNA_REQUIRE_SCROLLBARS") {
        return;
    }
    let app = app("org.tuna.ScrollbarProof");
    let settings = gtk::Settings::default().expect("GTK settings");
    let builders: [&dyn Fn() -> Surface; 8] = [
        &|| date_menu(&app, 24),
        &|| clipboard_menu(40),
        &|| shortcuts(&app, (1024, 500)),
        &|| mount_processes(&app, 24),
        &|| end_session(&app, 8),
        &|| held_files(&app, 40),
        &|| remove_folder(&app, 40),
        &|| {
            let surface = quick_settings(&app);
            // A short monitor, as the menu's own show handler caps it.
            for scroller in all::<gtk::ScrolledWindow>(&surface.root) {
                if scroller.max_content_height() > 0 {
                    scroller.set_max_content_height(120);
                }
            }
            surface
        },
    ];
    let mut failures = Vec::new();
    for build in builders {
        settings.set_gtk_overlay_scrolling(true);
        let surface = build();
        pump(Duration::from_millis(300));
        // The control: GTK's default draws overlay bars.
        let overlaid = scrollbars(&surface, true, &mut failures);
        settings.set_gtk_overlay_scrolling(false);
        pump(Duration::from_millis(300));
        let shown = scrollbars(&surface, false, &mut failures);
        eprintln!("scrollbars {}: {shown} overflowing", surface.name);
        if shown == 0 || shown != overlaid {
            failures.push(format!(
                "{}: {overlaid} then {shown} overflowing scrollers",
                surface.name
            ));
        }
        close(surface);
    }
    settings.set_gtk_overlay_scrolling(true);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    println!("SCROLLBARS pass date menu notifications, clipboard history, shortcuts overlay and quick settings, and the mount processes, end-session applications and users held files and remove folder lists, show a bar beside overflowing content with overlay scrolling off");
}
