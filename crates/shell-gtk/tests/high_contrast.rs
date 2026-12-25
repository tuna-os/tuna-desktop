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
use std::io::Write;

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

/// A button of a surface drawn by its CSS classes, around some empty room,
/// in the given states.
fn control(classes: &[&str], states: gtk::StateFlags) -> gtk::Widget {
    let button = gtk::Button::builder()
        .child(&popup(&[], None))
        .focusable(false)
        .css_classes(classes)
        .build();
    button.set_sensitive(!states.contains(gtk::StateFlags::INSENSITIVE));
    button.set_state_flags(states, false);
    button.upcast()
}

/// The size of `widget`'s box, its padding and border included.
fn size(widget: &gtk::Widget) -> (usize, usize) {
    let bounds = widget.compute_bounds(widget).expect("allocated");
    (bounds.width() as usize, bounds.height() as usize)
}

/// A box as a popup draws it, around `child` or some empty room.
fn popup(classes: &[&str], child: Option<&gtk::Widget>) -> gtk::Widget {
    let empty = gtk::Box::new(gtk::Orientation::Vertical, 0);
    empty.set_size_request(64, 64);
    boxed(classes, &[child.unwrap_or(empty.upcast_ref())]).upcast()
}

/// What GTK draws in `widget`, read from the top or the bottom down its
/// middle.
fn middle_column(widget: &gtk::Widget) -> Vec<Rgb> {
    let (width, height) = size(widget);
    let paintable = gtk::WidgetPaintable::new(Some(widget));
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, width as f64, height as f64);
    // A flat button at rest draws nothing at all.
    let Some(node) = snapshot.to_node() else {
        return vec![[0; 3]; height];
    };
    let renderer = widget.native().unwrap().renderer().unwrap();
    let viewport = gtk::graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
    let texture = renderer.render_texture(&node, Some(&viewport));
    let stride = width * 4;
    let mut pixels = vec![0; stride * height];
    // Cairo's ARGB32: blue, green, red, alpha in memory.
    texture.download(&mut pixels, stride);
    (0..height)
        .map(|y| {
            let at = y * stride + width / 2 * 4;
            [pixels[at + 2], pixels[at + 1], pixels[at]]
        })
        .collect()
}

/// What GTK draws below the middle of `widget`: its fill above the bottom
/// edge, and the brightest of the edge's rows (an outline is inside the
/// transparent border some cards have).
fn drawn(widget: &gtk::Widget) -> [Rgb; 2] {
    let column = middle_column(widget);
    let row = |from_bottom: usize| column[column.len() - from_bottom];
    [row(5), (1..5).map(row).max().unwrap()]
}

/// In GitHub Actions, also report a panic as an annotation, which can be
/// read without the job log. A direct write to stdout skips libtest's
/// capture.
fn annotate_panics() {
    if std::env::var_os("GITHUB_ACTIONS").is_none() {
        return;
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let message = info
            .to_string()
            .replace('%', "%25")
            .replace('\r', "%0D")
            .replace('\n', "%0A");
        let _ = writeln!(std::io::stdout(), "\n::error::{message}");
        previous(info);
    }));
}

/// The first rows of `widget`'s top edge.
fn top(widget: &gtk::Widget) -> [Rgb; 5] {
    middle_column(widget)[..5].try_into().unwrap()
}

#[test]
fn high_contrast_restyles_shell_surfaces_and_back() {
    annotate_panics();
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
    // The accent is the host's setting (Ubuntu's is orange), and the focus
    // rings and fills are checked by colour: pin it.
    let pinned = gtk::CssProvider::new();
    pinned.load_from_string("@define-color accent_bg_color #3584e4;");
    gtk::style_context_add_provider_for_display(
        &display,
        &pinned,
        gtk::STYLE_PROVIDER_PRIORITY_USER,
    );

    let open = button(&["panel-button"], true);
    let toggle = button(&["qs-toggle"], false);
    let accent = button(&["qs-toggle"], true);
    let card = button(&["events-button"], false);
    let dialog_button = button(&["modal-dialog-button"], false);
    let banner: gtk::Widget = boxed(&["message", "banner"], &[]).upcast();
    let dialog: gtk::Widget = boxed(&["modal-dialog"], &[&dialog_button]).upcast();
    // The switchers' lists, one per switcher, the OSD and the two popups
    // drawn like it.
    let selected = popup(&["item-box", "selected"], None);
    let apps = popup(&["switcher-list"], None);
    let windows_list = popup(&["switcher-list", "window-switcher"], None);
    let sources = popup(&["switcher-list", "input-source-switcher"], None);
    let groups = popup(&["switcher-list", "ctrl-alt-tab-switcher"], None);
    let thumbnails = popup(&["switcher-list", "thumbnail-switcher"], None);
    // The icons drawn over the window previews: only the selected tile
    // is painted.
    let icon = popup(&["item-box", "selected"], None);
    let icons = popup(&["switcher-list", "switcher-icons"], Some(&icon));
    let osd = popup(&["osd-window"], None);
    let resize = popup(&["resize-popup"], None);
    let workspaces = popup(&["workspace-switcher"], None);
    let column = popup(&["workspace-switcher", "vertical"], None);
    let panel = boxed(&["tuna-panel"], &[&open]);
    let popover = gtk::Popover::new();
    popover.set_css_classes(&["tuna-shell-popover", "tuna-qs", "tuna-cal"]);
    popover.set_autohide(false);
    popover.set_has_arrow(false);
    popover.set_child(Some(&boxed(&[], &[&toggle, &accent, &card])));
    popover.set_parent(&panel);
    let menu = popover.first_child().expect("the popover's contents");

    // The window menu, the other OSD-style surfaces and the screenshot UI.
    let rest = gtk::StateFlags::NORMAL;
    let hover = gtk::StateFlags::PRELIGHT;
    let checked = gtk::StateFlags::CHECKED;
    let disabled = gtk::StateFlags::INSENSITIVE;
    let focus = gtk::StateFlags::FOCUSED | gtk::StateFlags::FOCUS_VISIBLE;
    let row = |states| control(&["popup-menu-item"], states);
    let (plain_row, hovered_row) = (row(rest), row(hover));
    let (focused_row, disabled_row) = (row(focus), row(disabled | hover));
    let line = boxed(&["popup-separator-menu-item-separator"], &[]);
    line.set_size_request(64, -1);
    let window_menu: gtk::Widget = boxed(
        &["popup-menu-content"],
        &[
            &plain_row,
            &hovered_row,
            &focused_row,
            &disabled_row,
            line.upcast_ref(),
        ],
    )
    .upcast();
    let monitor_label = popup(&["osd-monitor-label"], None);
    let pad_button = control(&[], rest);
    let pad_focused = control(&[], focus);
    let pad = boxed(&["pad-osd-window"], &[&pad_button, &pad_focused]);
    // Its entry, and a menu as `ActionEditor` and `pad_chooser` build
    // theirs: `flat` buttons in a popover under the window.
    let pad_entry = gtk::Entry::new();
    pad_entry.set_focusable(false);
    pad.append(&pad_entry);
    let item = |states| control(&["flat"], states);
    let (pad_item, pad_item_hovered) = (item(rest), item(hover));
    let pad_item_focused = item(gtk::StateFlags::FOCUSED);
    let pad_item_ringed = item(focus);
    let pad_popover = gtk::Popover::new();
    pad_popover.set_autohide(false);
    pad_popover.set_has_arrow(false);
    // In a row: GTK closes a popover that does not fit the screen, and
    // xvfb-run's is 640x480.
    let items = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    for item in [
        &pad_item,
        &pad_item_hovered,
        &pad_item_focused,
        &pad_item_ringed,
    ] {
        items.append(item);
    }
    pad_popover.set_child(Some(&items));
    pad_popover.set_parent(&pad);
    let pad_menu = pad_popover.first_child().expect("the popover's contents");
    let pad_entry: gtk::Widget = pad_entry.upcast();
    let backdrop = popup(&["pad-osd-window"], None);
    let selected_column = popup(&["strip-minimap-column", "selected"], None);
    let other_column = popup(&["strip-minimap-column"], None);
    let view_frame = popup(&["strip-minimap-view"], None);
    let minimap: gtk::Widget = boxed(
        &["strip-minimap"],
        &[&selected_column, &other_column, &view_frame],
    )
    .upcast();
    let kind = |states| control(&["screenshot-ui-type-button"], states);
    let (type_off, type_on) = (kind(rest), kind(checked));
    let (type_hovered, type_focused) = (kind(hover), kind(focus));
    let shot = |states| control(&["screenshot-ui-shot-cast-button"], states);
    let (shot_off, shot_on) = (shot(rest), shot(checked));
    let shot_disabled = shot(disabled);
    let shot_cast: gtk::Widget = boxed(
        &["screenshot-ui-shot-cast-container"],
        &[&shot_off, &shot_on, &shot_disabled],
    )
    .upcast();
    let capture = |states| control(&["screenshot-ui-capture-button"], states);
    let (capture_rest, capture_focused) = (capture(rest), capture(focus));
    let pointer = |states| control(&["screenshot-ui-show-pointer-button"], states);
    let (pointer_off, pointer_on) = (pointer(rest), pointer(checked));
    let close = control(&["screenshot-ui-close-button"], rest);
    let tile = |states| control(&["screenshot-ui-window-selector-window"], states);
    let (tile_off, tile_on) = (tile(rest), tile(checked));
    let (tile_hovered, tile_focused) = (tile(hover), tile(checked | focus));
    let screenshot_panel = popup(&["screenshot-ui-panel"], None);
    let screenshot = boxed(
        &[],
        &[
            &screenshot_panel,
            &type_off,
            &type_on,
            &type_hovered,
            &type_focused,
            &shot_cast,
            &capture_rest,
            &capture_focused,
            &pointer_off,
            &pointer_on,
            &close,
        ],
    );
    let tiles = boxed(&[], &[&tile_off, &tile_on, &tile_hovered, &tile_focused]);

    let mut windows = Vec::new();
    for (class, child) in [
        ("tuna-panel-window", panel.upcast_ref::<gtk::Widget>()),
        ("tuna-banners", &banner),
        ("tuna-end-session", &dialog),
        ("tuna-switcher", &selected),
        ("tuna-switcher", &apps),
        ("tuna-switcher", &windows_list),
        ("tuna-switcher", &sources),
        ("tuna-switcher", &groups),
        ("tuna-switcher", &thumbnails),
        ("tuna-switcher", &icons),
        ("tuna-osd", &osd),
        ("tuna-resize-popup", &resize),
        ("tuna-workspace-popup", &workspaces),
        ("tuna-workspace-popup", &column),
        ("tuna-window-menu", &window_menu),
        ("tuna-monitor-label", &monitor_label),
        ("tuna-pad-osd", pad.upcast_ref()),
        ("tuna-pad-osd", &backdrop),
        ("tuna-strip-minimap", &minimap),
        ("tuna-screenshot-ui", screenshot.upcast_ref()),
        ("tuna-screenshot-ui", tiles.upcast_ref()),
    ] {
        let window = gtk::Window::new();
        window.add_css_class(class);
        window.set_child(Some(child));
        window.present();
        windows.push(window);
    }
    popover.popup();
    pad_popover.popup();
    settle();
    assert!(popover.is_mapped(), "the panel menu is closed");
    assert!(pad_popover.is_mapped(), "the pad OSD menu is closed");

    let named = [
        ("open panel button", &open),
        ("menu", &menu),
        ("quick toggle", &toggle),
        ("checked quick toggle", &accent),
        ("events card", &card),
        ("banner", &banner),
        ("dialog", &dialog),
        ("dialog button", &dialog_button),
        ("selected switcher tile", &selected),
        ("selected tile over previews", &icon),
        ("app switcher", &apps),
        ("window switcher", &windows_list),
        ("input source switcher", &sources),
        ("Ctrl-Alt-Tab switcher", &groups),
        ("thumbnail switcher", &thumbnails),
        ("OSD", &osd),
        ("resize popup", &resize),
        ("workspace popup", &workspaces),
        ("vertical workspace popup", &column),
        ("window menu", &window_menu),
        ("window menu row", &plain_row),
        ("hovered window menu row", &hovered_row),
        ("focused window menu row", &focused_row),
        ("disabled window menu row", &disabled_row),
        ("monitor label", &monitor_label),
        ("pad OSD button", &pad_button),
        ("focused pad OSD button", &pad_focused),
        ("pad OSD entry", &pad_entry),
        ("pad OSD menu", &pad_menu),
        ("pad OSD menu item", &pad_item),
        ("hovered pad OSD menu item", &pad_item_hovered),
        ("focused pad OSD menu item", &pad_item_focused),
        ("keyboard-focused pad OSD menu item", &pad_item_ringed),
        ("pad OSD backdrop", &backdrop),
        ("strip minimap", &minimap),
        ("selected minimap column", &selected_column),
        ("minimap column", &other_column),
        ("minimap view frame", &view_frame),
        ("screenshot panel", &screenshot_panel),
        ("type button", &type_off),
        ("checked type button", &type_on),
        ("hovered type button", &type_hovered),
        ("focused type button", &type_focused),
        ("shot/cast toggle", &shot_cast),
        ("shot button", &shot_off),
        ("checked shot button", &shot_on),
        ("disabled cast button", &shot_disabled),
        ("capture button", &capture_rest),
        ("focused capture button", &capture_focused),
        ("show-pointer button", &pointer_off),
        ("checked show-pointer button", &pointer_on),
        ("close button", &close),
        ("window tile", &tile_off),
        ("checked window tile", &tile_on),
        ("hovered window tile", &tile_hovered),
        ("focused window tile", &tile_focused),
    ];
    let look = || {
        settle();
        named.map(|(name, widget)| (name, size(widget), drawn(widget)))
    };
    // The list above the previews, at its top padding: the size of what it
    // holds, and whether anything of its own is painted there.
    let icons_look = || (size(&icons), top(&icons));
    let separator = || middle_column(line.upcast_ref())[0];
    let pad_text = || pad_menu.color().to_string();
    // The contents' place in the popover's surface. The popover keeps the
    // surface it mapped with, so a shadow that goes takes its room with it
    // and every control in the menu moves (G-A11Y-HIGH-CONTRAST).
    let menu_place = || {
        settle();
        let place = menu.compute_bounds(&popover).expect("allocated");
        [place.x(), place.y(), place.width(), place.height()]
    };
    let place_off = menu_place();
    let line_off = separator();
    let (off, icons_off) = (look(), icons_look());
    a11y.set_boolean("high-contrast", true).unwrap();
    let (on, icons_on) = (look(), icons_look());
    let line_on = separator();
    assert_eq!(place_off, menu_place(), "the menu stays where it was");
    let pad_text_on = pad_text();
    a11y.set_boolean("high-contrast", false).unwrap();
    let restored = look();
    println!("off {off:?}\non  {on:?}");

    for (before, after) in off.iter().zip(&restored) {
        assert_eq!(before, after, "the key off again leaves nothing behind");
    }
    let line_restored = separator();
    assert_eq!(line_off, line_restored, "the separator returns");
    // White at 10%, then at 50%.
    assert!(
        line_off[0] <= 30 && line_on[0] >= 120,
        "separator: off {line_off:?}, on {line_on:?}"
    );
    assert_eq!(pad_text_on, "rgb(255,255,255)", "pad OSD menu's text");
    assert_eq!(icons_off.1, [[0; 3]; 5], "the icons' list is unpainted");
    assert_eq!(icons_off, icons_on, "the icons' list stays unpainted");
    for ((name, size, [fill, edge]), (_, size_on, [fill_on, edge_on])) in off.iter().zip(&on) {
        // Every failure shows what was measured: CI may run another GTK.
        let seen = format!("{name}: off {fill:?}/{edge:?}, on {fill_on:?}/{edge_on:?}");
        assert_eq!(size, size_on, "{seen}: nothing moves");
        // Away from its fill, as an outline must be to be seen.
        let outline = |fill: &Rgb, edge: &Rgb| i32::from(edge[0]) - i32::from(fill[0]);
        match *name {
            "menu" | "dialog" => {
                assert_eq!((*fill, *fill_on), ([0x36, 0x36, 0x3a], [0x1a; 3]), "{seen}")
            }
            "window menu" => {
                assert_eq!((*fill, *fill_on), ([0x36, 0x36, 0x3a], [0x1a; 3]), "{seen}");
                // White at 50%: GTK 4.14 draws 128 here, later GTK more.
                assert!(edge_on[0] >= 120, "{seen}: no edge");
            }
            // With the key off it has the theme's colours.
            "pad OSD menu" => {
                assert_eq!(*fill_on, [0x1a; 3], "{seen}");
                assert!(edge_on[0] >= 120, "{seen}: no edge");
            }
            // GNOME's %osd_panel: black inside a white outline.
            "app switcher"
            | "window switcher"
            | "input source switcher"
            | "Ctrl-Alt-Tab switcher"
            | "thumbnail switcher"
            | "OSD"
            | "resize popup"
            | "workspace popup"
            | "vertical workspace popup"
            | "screenshot panel"
            | "strip minimap" => {
                assert_eq!((*fill, *fill_on), ([0x2e, 0x2e, 0x33], [0; 3]), "{seen}");
                assert!(outline(fill, edge) <= 5, "{seen}: outlined when off");
                assert!(outline(fill_on, edge_on) >= 90, "{seen}: no outline");
            }
            "monitor label" => {
                assert_eq!(*fill_on, [0; 3], "{seen}");
                assert!(outline(fill_on, edge_on) >= 90, "{seen}: no outline");
            }
            // GNOME's %default_button has no outline, and neither do flat
            // buttons at rest or disabled ones; the pad OSD's backdrop is
            // over the whole monitor.
            "checked quick toggle"
            | "window menu row"
            | "disabled window menu row"
            | "pad OSD menu item"
            | "pad OSD backdrop"
            | "type button"
            | "checked shot button"
            | "disabled cast button"
            | "capture button"
            | "show-pointer button"
            | "checked window tile"
            | "hovered window tile" => {
                assert_eq!((fill, edge), (fill_on, edge_on), "{seen}")
            }
            // The accent ring, inside the capture button's white one.
            "focused window menu row"
            | "focused pad OSD button"
            | "keyboard-focused pad OSD menu item"
            | "focused type button"
            | "focused capture button"
            | "focused window tile" => {
                let ring = if *name == "focused capture button" {
                    fill_on
                } else {
                    edge_on
                };
                assert!(
                    ring[0] >= 100 && ring[2] >= ring[0].saturating_add(40),
                    "{seen}: no accent ring"
                );
            }
            // The frame's own 2px border, from 80% white to white.
            "minimap view frame" => assert_eq!((edge[0], edge_on[0]), (204, 255), "{seen}"),
            "window tile" => assert!(edge[0] == 0 && edge_on[0] >= 90, "{seen}"),
            _ => {
                assert!(outline(fill, edge).abs() <= 2, "{seen}: outlined when off");
                assert!(outline(fill_on, edge_on) >= 40, "{seen}: no outline");
            }
        }
    }
    for window in windows {
        window.destroy();
    }
}
