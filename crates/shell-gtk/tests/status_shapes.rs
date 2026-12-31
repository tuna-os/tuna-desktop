//! Status shapes on the shell's menu switches (P-A11Y-05, #351), on a real
//! display.
//!
//! The binary's modules cannot be imported from an integration target, so
//! this one includes them by path. It builds the extension menu's
//! production switch row and a switch set up as Auto Brightness's, reads
//! the pixels GTK draws for them with the key off, on and off again, and
//! requires the on and off states to show different shapes, the key off
//! again to restore every pixel and the size to stay.
//!
//! Run with a display: `xvfb-run -a env GDK_BACKEND=x11 cargo test -p
//! tuna-shell-gtk --test status_shapes` (TUNA_REQUIRE_DISPLAY=1 makes a
//! missing display a failure).

#[path = "../src/fonts.rs"]
#[allow(dead_code)]
mod fonts;
#[path = "../src/high_contrast.rs"]
mod high_contrast;
#[path = "../src/extensions/menu_rows.rs"]
#[allow(dead_code)]
mod menu_rows;
#[path = "../src/status_shapes.rs"]
mod status_shapes;
#[path = "../../shell-common/src/test_settings.rs"]
mod test_settings;

use gtk4 as gtk;
use gtk4::prelude::*;
use libadwaita as adw;
use tuna_extension::protocol::MenuItem;

fn settle() {
    let context = glib::MainContext::default();
    for _ in 0..30 {
        while context.iteration(false) {}
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn find_switch(widget: &gtk::Widget) -> Option<gtk::Switch> {
    if let Some(switch) = widget.downcast_ref::<gtk::Switch>() {
        return Some(switch.clone());
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(switch) = find_switch(&widget) {
            return Some(switch);
        }
        child = widget.next_sibling();
    }
    None
}

#[derive(PartialEq)]
struct Drawn {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}

fn drawn(widget: &gtk::Switch) -> Drawn {
    let bounds = widget.compute_bounds(widget).expect("allocated");
    let (width, height) = (bounds.width() as usize, bounds.height() as usize);
    let paintable = gtk::WidgetPaintable::new(Some(widget));
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, width as f64, height as f64);
    let node = snapshot.to_node().expect("the switch draws something");
    let renderer = widget.native().unwrap().renderer().unwrap();
    let viewport = gtk::graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
    let texture = renderer.render_texture(&node, Some(&viewport));
    let mut pixels = vec![0; width * 4 * height];
    texture.download(&mut pixels, width * 4);
    Drawn {
        width,
        height,
        pixels,
    }
}

/// The pixels that differ, as (x, y).
fn changed(a: &Drawn, b: &Drawn) -> Vec<(usize, usize)> {
    assert_eq!((a.width, a.height), (b.width, b.height), "nothing resizes");
    (0..a.width * a.height)
        .filter(|at| {
            let pixel = at * 4..at * 4 + 4;
            a.pixels[pixel.clone()]
                .iter()
                .zip(&b.pixels[pixel])
                .any(|(a, b)| a.abs_diff(*b) > 8)
        })
        .map(|at| (at % a.width, at / a.width))
        .collect()
}

/// A shape, moved to the origin.
fn shape(pixels: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let left = pixels.iter().map(|p| p.0).min().unwrap();
    let top = pixels.iter().map(|p| p.1).min().unwrap();
    pixels.iter().map(|(x, y)| (x - left, y - top)).collect()
}

#[test]
fn status_shapes_appear_on_shell_menu_switches_and_go() {
    // Needs a display. Without one it skips, unless the CI step that runs
    // it under Xvfb sets TUNA_REQUIRE_DISPLAY=1, where skipping is a failure.
    if adw::init().is_err() {
        assert!(
            std::env::var_os("TUNA_REQUIRE_DISPLAY").is_none(),
            "actual GTK display required"
        );
        eprintln!("status_shapes: no display, skipped (run under xvfb-run with GDK_BACKEND=x11)");
        return;
    }
    let gtk_settings = gtk::Settings::default().unwrap();
    gtk_settings.set_gtk_enable_animations(false);
    gtk_settings.set_gtk_show_status_shapes(false);
    let display = gtk::gdk::Display::default().expect("display");
    let base = gtk::CssProvider::new();
    base.load_from_string(&fonts::shell_css(fonts::DEFAULT_FONT));
    gtk::style_context_add_provider_for_display(
        &display,
        &base,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    let fixture = test_settings::SettingsFixture::new(include_str!(
        "../../../tests/settings/gnome51-a11y-interface.gschema.xml"
    ));
    let a11y = fixture.settings("org.gnome.desktop.a11y.interface");
    high_contrast::install(&display, Some(a11y.clone()));

    let menu = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let mut switches = Vec::new();
    // Built before the shell starts to follow the key, and after.
    let row = |checked: bool| {
        let item = MenuItem::switch("s", "Switch", checked);
        let (button, _) = menu_rows::switch(&item, "qs-menu-item");
        button.set_focusable(false);
        menu.append(&button);
        find_switch(button.upcast_ref()).expect("the row's switch")
    };
    switches.push(("extension row, on", true, row(true)));
    status_shapes::install(Some(a11y.clone()));
    switches.push(("extension row, off", false, row(false)));
    for (name, checked) in [("menu switch, on", true), ("menu switch, off", false)] {
        // As auto_brightness.rs sets its switch up.
        let switch = gtk::Switch::new();
        switch.set_valign(gtk::Align::Center);
        switch.set_focusable(false);
        switch.set_active(checked);
        status_shapes::mark(&switch);
        menu.append(&switch);
        switches.push((name, checked, switch));
    }
    // One of the Extensions window's, say: left to GTK.
    let unmarked = gtk::Switch::new();
    unmarked.set_focusable(false);
    menu.append(&unmarked);

    let window = gtk::Window::new();
    window.add_css_class("tuna-panel-window");
    let panel = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    window.set_child(Some(&panel));
    let popover = gtk::Popover::new();
    popover.set_css_classes(&["tuna-shell-popover", "tuna-qs"]);
    popover.set_autohide(false);
    popover.set_child(Some(&menu));
    popover.set_parent(&panel);
    window.present();
    popover.popup();
    settle();

    let look = || {
        settle();
        switches
            .iter()
            .map(|(_, _, s)| drawn(s))
            .collect::<Vec<_>>()
    };
    for high_contrast in [false, true] {
        a11y.set_boolean("high-contrast", high_contrast).unwrap();
        let off = look();
        let unmarked_off = drawn(&unmarked);
        a11y.set_boolean("show-status-shapes", true).unwrap();
        let on = look();
        assert!(
            unmarked_off == drawn(&unmarked),
            "an unmarked switch is left alone"
        );
        a11y.set_boolean("show-status-shapes", false).unwrap();
        let restored = look();

        let mut shapes = Vec::new();
        for (i, (name, checked, _)) in switches.iter().enumerate() {
            let name = format!("{name}, high contrast {high_contrast}");
            assert!(off[i] == restored[i], "{name}: the key off again restores");
            let pixels = changed(&off[i], &on[i]);
            assert!(pixels.len() >= 8, "{name}: no shape, {pixels:?}");
            // The shape is in the half the handle does not cover.
            let middle = off[i].width / 2;
            assert!(
                pixels.iter().all(|(x, _)| (*x < middle) == *checked),
                "{name}: the wrong half, {pixels:?}"
            );
            shapes.push(shape(&pixels));
        }
        assert_eq!(shapes[0], shapes[2], "one on shape");
        assert_eq!(shapes[1], shapes[3], "one off shape");
        assert_ne!(shapes[0], shapes[1], "on and off differ in shape");

        // GTK's own setting does not override the key on a marked switch.
        gtk_settings.set_gtk_show_status_shapes(true);
        assert!(off == look(), "the key is off, so no shapes");
        gtk_settings.set_gtk_show_status_shapes(false);
    }

    // A rebuilt menu drops its switches; the key then changes without them.
    popover.unparent();
    switches.clear();
    a11y.set_boolean("show-status-shapes", true).unwrap();
    gtk_settings.set_gtk_show_status_shapes(true);
    settle();
    window.destroy();
}
