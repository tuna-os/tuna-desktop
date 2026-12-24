//! High Contrast on the session shell's widgets (P-A11Y-05, #351), on a
//! real display.
//!
//! The binary's modules cannot be imported from an integration target, so
//! this one includes them by path. It loads the production stylesheet and
//! `high_contrast`'s provider, reads the pixels GTK draws for the styled
//! surfaces with the key off, on and off again, and requires the overrides
//! to parse, to change what is drawn, to leave every widget's size alone
//! and to go away with the key.
//!
//! Run with a display: `xvfb-run -a env GDK_BACKEND=x11 cargo test -p
//! tuna-shell-gtk --test high_contrast` (TUNA_REQUIRE_DISPLAY=1 makes a
//! missing display a failure).

#[path = "../src/fonts.rs"]
#[allow(dead_code)]
mod fonts;
#[path = "../src/high_contrast.rs"]
mod high_contrast;
#[path = "../src/test_settings.rs"]
mod test_settings;

use gtk4 as gtk;
use gtk4::prelude::*;
use libadwaita as adw;

type Rgb = [u8; 3];

fn settle() {
    let context = glib::MainContext::default();
    for _ in 0..30 {
        while context.iteration(false) {}
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn boxed(classes: &[&str], children: &[&gtk::Widget]) -> gtk::Box {
    let bx = gtk::Box::new(gtk::Orientation::Vertical, 12);
    bx.set_css_classes(classes);
    for child in children {
        bx.append(*child);
    }
    bx
}

fn button(classes: &[&str], checked: bool) -> gtk::Widget {
    let button = gtk::ToggleButton::with_label("Button");
    for class in classes {
        button.add_css_class(class);
    }
    button.set_active(checked);
    // Unfocused: the focus has a ring of its own.
    button.set_focusable(false);
    button.upcast()
}

/// The size of `widget`'s box, its padding and border included.
fn size(widget: &gtk::Widget) -> (usize, usize) {
    let bounds = widget.compute_bounds(widget).expect("allocated");
    (bounds.width() as usize, bounds.height() as usize)
}

/// What GTK draws below the middle of `widget`: its fill above the bottom
/// edge, and the brightest of the edge's rows (an outline is inside the
/// transparent border some cards have).
fn drawn(widget: &gtk::Widget) -> [Rgb; 2] {
    let (width, height) = size(widget);
    let paintable = gtk::WidgetPaintable::new(Some(widget));
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, width as f64, height as f64);
    let node = snapshot.to_node().expect("the widget draws something");
    let renderer = widget.native().unwrap().renderer().unwrap();
    let viewport = gtk::graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
    let texture = renderer.render_texture(&node, Some(&viewport));
    let stride = width * 4;
    let mut pixels = vec![0; stride * height];
    // Cairo's ARGB32: blue, green, red, alpha in memory.
    texture.download(&mut pixels, stride);
    let row = |from_bottom: usize| -> Rgb {
        let at = (height - from_bottom) * stride + width / 2 * 4;
        [pixels[at + 2], pixels[at + 1], pixels[at]]
    };
    [row(5), (1..5).map(row).max().unwrap()]
}

#[test]
fn high_contrast_restyles_shell_surfaces_and_back() {
    // Needs a display. Without one it skips, unless the CI step that runs
    // it under Xvfb sets TUNA_REQUIRE_DISPLAY=1, where skipping is a failure.
    if adw::init().is_err() {
        assert!(
            std::env::var_os("TUNA_REQUIRE_DISPLAY").is_none(),
            "actual GTK display required"
        );
        eprintln!("high_contrast: no display, skipped (run under xvfb-run with GDK_BACKEND=x11)");
        return;
    }
    gtk::Settings::default()
        .unwrap()
        .set_gtk_enable_animations(false);
    let display = gtk::gdk::Display::default().expect("display");

    // GTK skips what it cannot parse, so nothing else would notice.
    let parsed = gtk::CssProvider::new();
    parsed.connect_parsing_error(|_, section, error| {
        panic!("high-contrast.css {}: {error}", section.to_str());
    });
    parsed.load_from_string(include_str!("../src/high-contrast.css"));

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

    let open = button(&["panel-button"], true);
    let toggle = button(&["qs-toggle"], false);
    let accent = button(&["qs-toggle"], true);
    let card = button(&["events-button"], false);
    let dialog_button = button(&["modal-dialog-button"], false);
    let banner: gtk::Widget = boxed(&["message", "banner"], &[]).upcast();
    let dialog: gtk::Widget = boxed(&["modal-dialog"], &[&dialog_button]).upcast();
    let panel = boxed(&["tuna-panel"], &[&open]);
    let popover = gtk::Popover::new();
    popover.set_css_classes(&["tuna-shell-popover", "tuna-qs", "tuna-cal"]);
    popover.set_autohide(false);
    popover.set_has_arrow(false);
    popover.set_child(Some(&boxed(&[], &[&toggle, &accent, &card])));
    popover.set_parent(&panel);
    let menu = popover.first_child().expect("the popover's contents");

    let mut windows = Vec::new();
    for (class, child) in [
        ("tuna-panel-window", panel.upcast_ref::<gtk::Widget>()),
        ("tuna-banners", &banner),
        ("tuna-end-session", &dialog),
    ] {
        let window = gtk::Window::new();
        window.add_css_class(class);
        window.set_child(Some(child));
        window.present();
        windows.push(window);
    }
    popover.popup();
    settle();

    let named = [
        ("open panel button", &open),
        ("menu", &menu),
        ("quick toggle", &toggle),
        ("checked quick toggle", &accent),
        ("events card", &card),
        ("banner", &banner),
        ("dialog", &dialog),
        ("dialog button", &dialog_button),
    ];
    let look = || {
        settle();
        named.map(|(name, widget)| (name, size(widget), drawn(widget)))
    };
    let off = look();
    a11y.set_boolean("high-contrast", true).unwrap();
    let on = look();
    a11y.set_boolean("high-contrast", false).unwrap();
    let restored = look();
    println!("off {off:?}\non  {on:?}");

    assert_eq!(off, restored, "the key off again leaves nothing behind");
    for ((name, size, [fill, edge]), (_, size_on, [fill_on, edge_on])) in off.iter().zip(&on) {
        assert_eq!(size, size_on, "{name}: nothing moves");
        // Away from its fill, as an outline must be to be seen.
        let outline = |fill: &Rgb, edge: &Rgb| i32::from(edge[0]) - i32::from(fill[0]);
        match *name {
            "menu" => assert_eq!((*fill, *fill_on), ([0x36, 0x36, 0x3a], [0x1a; 3])),
            "dialog" => assert_eq!((*fill, *fill_on), ([0x36, 0x36, 0x3a], [0x1a; 3])),
            // GNOME's %default_button has no outline.
            "checked quick toggle" => assert_eq!((fill, edge), (fill_on, edge_on)),
            _ => {
                assert!(outline(fill, edge).abs() <= 2, "{name}: outlined when off");
                assert!(outline(fill_on, edge_on) >= 40, "{name}: no outline");
            }
        }
    }
    for window in windows {
        window.destroy();
    }
}
