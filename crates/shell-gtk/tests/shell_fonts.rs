//! Shell text sizes against GNOME Shell 51 (#1481), on a real display.
//!
//! The binary's `fonts` module cannot be imported from an integration
//! target, so this target includes it by path. For each surface in
//! `fonts::GNOME51` it builds the widget path the shell styles (the
//! production stylesheet, in the user's font as `build()` loads it),
//! lets GTK compute its style, and compares the font GTK lays the text
//! out in with the size St gives the GNOME 51 counterpart: the
//! interface font times GNOME's em, at 96 × text-scaling-factor dpi.
//! It runs for GNOME's default font and for a larger, different font at
//! a 1.25 text scale, so a size that ignores either key fails.
//!
//! Run with a display: `xvfb-run -a env GDK_BACKEND=x11 cargo test -p
//! tuna-shell-gtk --test shell_fonts` (TUNA_REQUIRE_DISPLAY=1 makes a
//! missing display a failure).

#[path = "../src/fonts.rs"]
mod fonts;

use gtk4 as gtk;
use gtk4::prelude::*;

/// Builds one node of a `fonts::Surface` path under `parent`.
fn node(spec: &str, parent: Option<&gtk::Widget>, windows: &mut Vec<gtk::Window>) -> gtk::Widget {
    let (spec, id) = match spec.split_once('#') {
        Some((kind, rest)) => {
            let mut parts = rest.splitn(2, '.');
            let id = parts.next().unwrap_or_default().to_owned();
            let classes = parts.next().map(|c| format!(".{c}")).unwrap_or_default();
            (format!("{kind}{classes}"), Some(id))
        }
        None => (spec.to_owned(), None),
    };
    let mut parts = spec.split('.');
    let kind = parts.next().unwrap_or_default();
    let widget: gtk::Widget = match kind {
        "window" => {
            let window = gtk::Window::new();
            window.set_default_size(800, 600);
            windows.push(window.clone());
            window.upcast()
        }
        "box" => gtk::Box::new(gtk::Orientation::Vertical, 0).upcast(),
        "button" => gtk::Button::with_label("Button").upcast(),
        "label" => gtk::Label::new(Some("Label")).upcast(),
        "entry" => {
            let entry = gtk::Entry::new();
            entry.set_text("text");
            entry.upcast()
        }
        "popover" => gtk::Popover::new().upcast(),
        other => panic!("unknown widget kind {other:?}"),
    };
    for class in parts {
        widget.add_css_class(class);
    }
    if let Some(id) = id {
        widget.set_widget_name(&id);
    }
    if let Some(parent) = parent {
        if let Some(window) = parent.downcast_ref::<gtk::Window>() {
            window.set_child(Some(&widget));
        } else if let Some(popover) = parent.downcast_ref::<gtk::Popover>() {
            popover.set_child(Some(&widget));
        } else if let Some(bx) = parent.downcast_ref::<gtk::Box>() {
            if let Some(popover) = widget.downcast_ref::<gtk::Popover>() {
                popover.set_parent(bx);
            } else {
                bx.append(&widget);
            }
        } else if let Some(button) = parent.downcast_ref::<gtk::Button>() {
            button.set_child(Some(&widget));
        } else {
            panic!("cannot nest under {parent:?}");
        }
    }
    widget
}

fn settle() {
    let context = glib::MainContext::default();
    for _ in 0..20 {
        while context.iteration(false) {}
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// Every surface's size in `font_name` at `scale`, against GNOME 51's.
fn check(provider: &gtk::CssProvider, font_name: &str, scale: f64) -> Vec<String> {
    let settings = gtk::Settings::default().expect("GTK settings");
    settings.set_gtk_xft_dpi(fonts::xft_dpi(scale));
    settings.set_gtk_font_name(Some(font_name));
    provider.load_from_string(&fonts::shell_css(font_name));
    let desc = gtk::pango::FontDescription::from_string(font_name);
    let font_pt = f64::from(desc.size()) / f64::from(gtk::pango::SCALE);
    let family = desc.family().unwrap().to_string();

    let mut windows = Vec::new();
    let mut leaves = Vec::new();
    for surface in fonts::GNOME51 {
        let mut parent: Option<gtk::Widget> = None;
        for spec in surface.path {
            let widget = node(spec, parent.as_ref(), &mut windows);
            parent = Some(widget);
        }
        leaves.push((surface, parent.unwrap()));
    }
    for window in &windows {
        window.present();
    }
    settle();

    let mut failures = Vec::new();
    for (surface, widget) in &leaves {
        let font = widget.pango_context().font_description().expect("font");
        let got = f64::from(font.size()) / f64::from(gtk::pango::SCALE);
        let got_px = if font.is_size_absolute() {
            got
        } else {
            got * 96.0 * scale / 72.0
        };
        let want = surface.size.px(font_pt, scale);
        let got_family = font.family().map(|f| f.to_string()).unwrap_or_default();
        let line = format!(
            "{font_name} @{scale}: {:<32} tuna {got_px:6.2}px {got_family:<14} gnome51 {want:6.2}px ({:?}, {})",
            surface.name, surface.size, surface.gnome
        );
        println!("{line}");
        // Pango keeps sizes in 1/1024 px; GTK rounds the CSS em product.
        if (got_px - want).abs() > 0.5 || !got_family.starts_with(&family) {
            failures.push(line);
        }
    }
    for window in windows {
        window.destroy();
    }
    settle();
    failures
}

#[test]
fn shell_text_follows_gnome51_font_name_and_text_scaling() {
    // Needs a display. Without one it skips, unless the CI step that runs
    // it under Xvfb sets TUNA_REQUIRE_DISPLAY=1, where skipping is a failure.
    if gtk::init().is_err() {
        assert!(
            std::env::var_os("TUNA_REQUIRE_DISPLAY").is_none(),
            "actual GTK display required"
        );
        eprintln!("shell_fonts: no display, skipped (run under xvfb-run with GDK_BACKEND=x11)");
        return;
    }
    let provider = gtk::CssProvider::new();
    gtk::style_context_add_provider_for_display(
        &gtk::gdk::Display::default().expect("display"),
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    let mut failures = check(&provider, fonts::DEFAULT_FONT, 1.0);
    failures.extend(check(&provider, "Cantarell 13", 1.25));
    assert!(
        failures.is_empty(),
        "sizes differ from GNOME Shell 51:\n{}",
        failures.join("\n")
    );
}
