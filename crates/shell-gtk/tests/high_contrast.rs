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
#[path = "../../shell-common/src/test_settings.rs"]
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

    // The lock screen, as `lock.rs` and `lock_notifications.rs` class it.
    let label = |class: &str| {
        let label = gtk::Label::new(Some("12:00"));
        label.add_css_class(class);
        label.upcast::<gtk::Widget>()
    };
    let clock = label("unlock-dialog-clock-time");
    let date = label("unlock-dialog-clock-date");
    let hint = label("unlock-dialog-clock-hint");
    let message = label("login-dialog-message");
    let avatar = popup(&["user-icon"], None);
    let lock_entry = |states| {
        let entry = gtk::Entry::new();
        entry.add_css_class("login-dialog-prompt-entry");
        entry.set_focusable(false);
        entry.set_state_flags(states, false);
        entry.upcast::<gtk::Widget>()
    };
    let (entry_rest, entry_focused) = (lock_entry(rest), lock_entry(gtk::StateFlags::FOCUS_WITHIN));
    let lock_button = |class: &str, states| control(&[class], states);
    let cancel = lock_button("cancel-button", rest);
    let next = lock_button("next-button", rest);
    let next_off = lock_button("next-button", disabled);
    let switch_user = lock_button("switch-user-button", rest);
    let options = lock_button("login-dialog-auth-menu-button", checked);
    let login = lock_button("login-button", rest);
    let login_focused = lock_button("login-button", focus);
    let media = lock_button("message-media-control", rest);
    let source = popup(&["unlock-dialog-notification-source"], None);
    let critical = popup(&["unlock-dialog-notification-source", "critical"], None);
    let media_card = popup(&["message", "media-message"], None);
    let notifications: gtk::Widget = boxed(
        &["unlock-dialog-notifications-container"],
        &[&source, &critical, &media_card],
    )
    .upcast();
    let power_card = popup(&["unlock-power-card"], None);
    // The card's buttons: Cancel, and Confirm, which is destructive.
    let card_button = |classes: &[&str], states| control(classes, states);
    let card_cancel = card_button(&[], rest);
    let card_confirm = card_button(&["destructive-action"], rest);
    let card_confirm_hovered = card_button(&["destructive-action"], hover);
    let card_confirm_focused = card_button(&["destructive-action"], focus);
    let row_of = |children: &[&gtk::Widget]| {
        let bx = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        for child in children {
            bx.append(*child);
        }
        bx.upcast::<gtk::Widget>()
    };
    let lock_labels = row_of(&[&clock, &date, &hint, &message]);
    let lock_controls = row_of(&[
        &entry_rest,
        &entry_focused,
        &cancel,
        &next,
        &next_off,
        &switch_user,
        &options,
        &login,
        &login_focused,
        &media,
    ]);
    let card_buttons = popup(
        &["unlock-power-card"],
        Some(&row_of(&[
            &card_cancel,
            &card_confirm,
            &card_confirm_hovered,
            &card_confirm_focused,
        ])),
    );
    let lock_cards = row_of(&[&avatar, &notifications, &power_card, &card_buttons]);
    let lock = boxed(&[], &[&lock_labels, &lock_controls, &lock_cards]);

    // The overview's search, dash, app grid and folder, as `overview.rs`
    // and `folder_dialog.rs` class them.
    let search_entry = |classes: &[&str]| {
        let entry = gtk::Entry::new();
        for class in classes {
            entry.add_css_class(class);
        }
        entry.set_focusable(false);
        entry.upcast::<gtk::Widget>()
    };
    let idle = search_entry(&["search", "idle"]);
    let typing = search_entry(&["search"]);
    let app = |states| control(&["overview-app"], states);
    let (result, result_hovered) = (app(rest), app(hover));
    let result_focused = app(focus);
    let result_selected = control(&["overview-app", "selected"], rest);
    let results = boxed(
        &["overview-results"],
        &[&row_of(&[
            &result,
            &result_hovered,
            &result_selected,
            &result_focused,
        ])],
    );
    let found = |states| control(&["provider-result"], states);
    let (found_rest, found_hovered) = (found(rest), found(hover));
    let found_focused = found(focus);
    let found_selected = control(&["provider-result", "selected"], rest);
    let providers: gtk::Widget = boxed(
        &["overview-providers"],
        &[&row_of(&[
            &found_rest,
            &found_hovered,
            &found_selected,
            &found_focused,
        ])],
    )
    .upcast();
    let search = boxed(
        &[],
        &[
            &idle,
            &typing,
            results.upcast_ref::<gtk::Widget>(),
            &providers,
        ],
    );
    let dash_tile = |states| {
        let icon = popup(&["overview-icon"], None);
        let button = gtk::Button::builder()
            .child(&icon)
            .focusable(false)
            .css_classes(["dash-tile"])
            .build();
        button.set_state_flags(states, false);
        (button.upcast::<gtk::Widget>(), icon)
    };
    let (tile_rest_button, dash_rest) = dash_tile(rest);
    let (tile_hover_button, dash_hovered) = dash_tile(hover);
    let (tile_checked_button, dash_checked) = dash_tile(checked);
    let (tile_focus_button, dash_focused) = dash_tile(focus);
    let dash_line = boxed(&["dash-separator"], &[]);
    let dash: gtk::Widget = boxed(
        &["overview-dash"],
        &[&row_of(&[
            &tile_rest_button,
            &tile_hover_button,
            &tile_checked_button,
            &tile_focus_button,
            dash_line.upcast_ref(),
        ])],
    )
    .upcast();
    let dash_label = popup(&["dash-label"], None);
    let dash_window = boxed(&[], &[&dash, &dash_label]);
    let grid_tile = |classes: &[&str], states| control(classes, states);
    let item = grid_tile(&["grid-tile"], rest);
    let item_hovered = grid_tile(&["grid-tile"], hover);
    let item_focused = grid_tile(&["grid-tile"], focus);
    let folder = grid_tile(&["grid-tile", "app-folder"], rest);
    let folder_hovered = grid_tile(&["grid-tile", "app-folder"], hover);
    let folder_focused = grid_tile(&["grid-tile", "app-folder"], focus);
    let grid = row_of(&[
        &item,
        &item_hovered,
        &item_focused,
        &folder,
        &folder_hovered,
        &folder_focused,
    ]);
    let member = |states| control(&["folder-tile"], states);
    let (member_hovered, member_focused) = (member(hover), member(focus));
    let rename = control(&["icon-button"], rest);
    let folder_dialog: gtk::Widget = boxed(
        &["app-folder-dialog"],
        // Room below the items: the dialog has no padding there, and
        // what is read is the dialog's own.
        &[
            &row_of(&[&rename, &member_hovered, &member_focused]),
            &popup(&[], None),
        ],
    )
    .upcast();

    // The on-screen keyboard, as `tuna_osk::view` names and classes it.
    let key = |classes: &[&str], states| {
        let mut all = vec!["keyboard-key"];
        all.extend_from_slice(classes);
        control(&all, states)
    };
    let (key_rest, key_hovered) = (key(&[], rest), key(&[], hover));
    let key_pressed = key(&[], gtk::StateFlags::ACTIVE);
    let default_key = key(&["default-key"], rest);
    let default_hovered = key(&["default-key"], hover);
    let latched_key = key(&["default-key", "latched"], rest);
    let section_key = key(&["latched"], rest);
    let emoji_key = key(&[], rest);
    let emoji_page = boxed(&["emoji-page"], &[&emoji_key]);
    let emoji_dot = boxed(&["page-indicator-icon"], &[]);
    emoji_dot.set_size_request(8, 8);
    let emoji_dot: gtk::Widget = emoji_dot.upcast();
    let emoji_panel = boxed(
        &["emoji-panel"],
        &[
            emoji_page.upcast_ref(),
            boxed(&["page-indicator"], &[&emoji_dot]).upcast_ref(),
            &section_key,
        ],
    );
    let keys = row_of(&[
        &key_rest,
        &key_hovered,
        &key_pressed,
        &default_key,
        &default_hovered,
        &latched_key,
        emoji_panel.upcast_ref(),
    ]);
    // Room below the keys: what is read there is the keyboard's own.
    let keyboard = boxed(&["osk-keyboard"], &[&keys, &popup(&[], None)]);
    keyboard.set_widget_name("keyboard");
    let keyboard: gtk::Widget = keyboard.upcast();
    let osk_popup = |class: &str, anchor: &gtk::Widget, child: &gtk::Widget| {
        let popover = gtk::Popover::new();
        popover.add_css_class(class);
        popover.set_autohide(false);
        popover.set_has_arrow(false);
        popover.set_child(Some(child));
        popover.set_parent(anchor);
        popover
    };
    let subkey = key(&[], rest);
    let subkeys = osk_popup("keyboard-subkeys", &key_rest, &subkey);
    let language = osk_popup("osk-language-popup", &default_key, &popup(&[], None));
    let subkeys_menu = subkeys.first_child().expect("the popover's contents");
    let language_menu = language.first_child().expect("the popover's contents");

    // The layout tour's card, as `layout_tour_window.rs` classes it.
    let tour_note = label("layout-tour-note");
    let tour_button = control(&[], rest);
    let tour_focused = control(&[], focus);
    let tour_card: gtk::Widget = boxed(
        &["layout-tour"],
        &[&tour_note, &row_of(&[&tour_button, &tour_focused])],
    )
    .upcast();

    // The window previews' chrome, as `preview_chrome.rs` classes it.
    let window_icon = popup(&["window-icon"], None);
    let caption = popup(&["window-caption"], None);
    let window_close = control(&["window-close"], rest);
    let close_hovered = control(&["window-close"], hover);
    let preview_focus = control(&["window-preview-focus"], focus);
    let chrome = row_of(&[
        &window_icon,
        &caption,
        &window_close,
        &close_hovered,
        &preview_focus,
    ]);

    // The app grid's pages, as `overview.rs` classes them.
    let arrow = |states| control(&["page-navigation-arrow"], states);
    let (arrow_rest, arrow_hovered) = (arrow(rest), arrow(hover));
    let arrow_focused = arrow(focus);
    let page_dot = boxed(&["page-indicator-icon"], &[]);
    page_dot.set_halign(gtk::Align::Center);
    let page_dot: gtk::Widget = page_dot.upcast();
    let indicator = gtk::Button::builder()
        .child(&page_dot)
        .focusable(false)
        .css_classes(["page-indicator"])
        .build();
    let indicator_focused = control(&["page-indicator"], focus);
    let page_hint = popup(&["page-navigation-hint", "next"], None);
    let drop_hint = popup(&["page-navigation-hint", "previous", "dnd"], None);
    let pages = row_of(&[
        &arrow_rest,
        &arrow_hovered,
        &arrow_focused,
        indicator.upcast_ref(),
        &indicator_focused,
        &page_hint,
        &drop_hint,
    ]);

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
        ("tuna-lock", lock.upcast_ref()),
        ("tuna-overview-search", search.upcast_ref()),
        ("tuna-overview-dash", dash_window.upcast_ref()),
        ("tuna-overview-grid", &grid),
        ("tuna-folder-dialog", &folder_dialog),
        ("tuna-osk", &keyboard),
        ("tuna-layout-tour", &tour_card),
        ("tuna-overview-chrome", &chrome),
        ("tuna-overview-grid", &pages),
    ] {
        let window = gtk::Window::new();
        window.add_css_class(class);
        window.set_child(Some(child));
        window.present();
        windows.push(window);
    }
    popover.popup();
    pad_popover.popup();
    subkeys.popup();
    language.popup();
    settle();
    assert!(subkeys.is_mapped(), "the extended-key popup is closed");
    assert!(language.is_mapped(), "the language menu is closed");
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
        ("lock avatar", &avatar),
        ("lock entry", &entry_rest),
        ("focused lock entry", &entry_focused),
        ("lock cancel button", &cancel),
        ("lock next button", &next),
        ("disabled lock next button", &next_off),
        ("switch user button", &switch_user),
        ("checked login options button", &options),
        ("login button", &login),
        ("focused login button", &login_focused),
        ("lock media control", &media),
        ("lock notification", &source),
        ("critical lock notification", &critical),
        ("lock media card", &media_card),
        ("lock power card", &power_card),
        ("power card cancel button", &card_cancel),
        ("destructive confirm button", &card_confirm),
        ("hovered destructive confirm button", &card_confirm_hovered),
        ("focused destructive confirm button", &card_confirm_focused),
        ("idle search entry", &idle),
        ("typing search entry", &typing),
        ("search result", &result),
        ("hovered search result", &result_hovered),
        ("selected search result", &result_selected),
        ("focused search result", &result_focused),
        ("search providers", &providers),
        ("provider result", &found_rest),
        ("hovered provider result", &found_hovered),
        ("selected provider result", &found_selected),
        ("focused provider result", &found_focused),
        ("dash", &dash),
        ("dash icon", dash_rest.upcast_ref()),
        ("hovered dash icon", dash_hovered.upcast_ref()),
        ("checked dash icon", dash_checked.upcast_ref()),
        ("focused dash icon", dash_focused.upcast_ref()),
        ("dash label", &dash_label),
        ("app grid item", &item),
        ("hovered app grid item", &item_hovered),
        ("focused app grid item", &item_focused),
        ("app folder", &folder),
        ("hovered app folder", &folder_hovered),
        ("focused app folder", &folder_focused),
        ("folder dialog", &folder_dialog),
        ("folder rename button", &rename),
        ("hovered folder item", &member_hovered),
        ("focused folder item", &member_focused),
        ("keyboard", &keyboard),
        ("key", &key_rest),
        ("hovered key", &key_hovered),
        ("pressed key", &key_pressed),
        ("default key", &default_key),
        ("hovered default key", &default_hovered),
        ("latched key", &latched_key),
        ("latched emoji section key", &section_key),
        ("emoji key", &emoji_key),
        ("emoji page dot", &emoji_dot),
        ("extended-key popup", &subkeys_menu),
        ("extended key", &subkey),
        ("language menu", &language_menu),
        ("tour card", &tour_card),
        ("tour button", &tour_button),
        ("focused tour button", &tour_focused),
        ("window icon", &window_icon),
        ("window caption", &caption),
        ("window close button", &window_close),
        ("hovered window close button", &close_hovered),
        ("focused window preview", &preview_focus),
        ("page arrow", &arrow_rest),
        ("hovered page arrow", &arrow_hovered),
        ("focused page arrow", &arrow_focused),
        ("page dot", &page_dot),
        ("focused page indicator", &indicator_focused),
        ("page hint", &page_hint),
        ("lit page hint", &drop_hint),
    ];
    // Text alone: its colour and size.
    let texts = [&clock, &date, &hint, &message, &tour_note];
    let text_look = || texts.map(|text| (size(text), text.color().to_string()));
    let dash_separator = || middle_column(dash_line.upcast_ref())[0];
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
    let place = |contents: &gtk::Widget, popover: &gtk::Popover| {
        settle();
        let place = contents.compute_bounds(popover).expect("allocated");
        [place.x(), place.y(), place.width(), place.height()]
    };
    let menu_places = || {
        [
            place(&menu, &popover),
            place(&pad_menu, &pad_popover),
            place(&subkeys_menu, &subkeys),
            place(&language_menu, &language),
        ]
    };
    let places_off = menu_places();
    let line_off = separator();
    let (text_off, dash_line_off) = (text_look(), dash_separator());
    let (off, icons_off) = (look(), icons_look());
    a11y.set_boolean("high-contrast", true).unwrap();
    let (on, icons_on) = (look(), icons_look());
    let line_on = separator();
    assert_eq!(places_off, menu_places(), "the menus stay where they were");
    let (text_on, dash_line_on) = (text_look(), dash_separator());
    let pad_text_on = pad_text();
    a11y.set_boolean("high-contrast", false).unwrap();
    let restored = look();
    println!("off {off:?}\non  {on:?}");

    for (before, after) in off.iter().zip(&restored) {
        assert_eq!(before, after, "the key off again leaves nothing behind");
    }
    assert_eq!(
        text_off,
        text_look(),
        "the lock screen and tour text returns"
    );
    for ((size, off), (size_on, on)) in text_off.iter().zip(&text_on) {
        assert_eq!(size, size_on, "lock screen and tour text: nothing moves");
        assert_ne!(off, on, "lock screen and tour text keeps its colour");
        assert_eq!(on, "rgb(255,255,255)", "lock screen and tour text");
    }
    assert_eq!(
        dash_line_off,
        dash_separator(),
        "the dash's separator returns"
    );
    // White at 10%, then at 40%.
    assert!(
        dash_line_off[0] <= 30 && dash_line_on[0] >= 90,
        "dash separator: off {dash_line_off:?}, on {dash_line_on:?}"
    );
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
            // Outlined or ringed already with the key off: brighter.
            "focused lock entry" | "focused login button" => {
                assert!(
                    i32::from(edge_on[0]) - i32::from(edge[0]) >= 40,
                    "{seen}: no brighter ring"
                );
            }
            "lock power card" => assert_eq!(*fill_on, [0x1a; 3], "{seen}"),
            // The red fill is what marks it: kept, inside an outline. The
            // outline is read in green, which the red has little of.
            "destructive confirm button"
            | "hovered destructive confirm button"
            | "focused destructive confirm button" => {
                assert!(fill[0] >= fill[1].saturating_add(20), "{seen}: not red");
                assert_eq!(fill, fill_on, "{seen}: the destructive fill is lost");
                assert!(
                    i32::from(edge_on[1]) - i32::from(fill_on[1]) >= 40,
                    "{seen}: no outline"
                );
            }
            "folder dialog" => {
                assert_eq!(*fill_on, [0x25; 3], "{seen}");
                assert!(outline(fill_on, edge_on) >= 40, "{seen}: no outline");
            }
            "dash label" => {
                assert_eq!(*fill_on, [0; 3], "{seen}");
                assert!(edge_on[0] > edge[0], "{seen}: no brighter edge");
            }
            "disabled lock next button"
            | "search result"
            | "provider result"
            | "dash icon"
            | "app grid item"
            // White already: the keyboard behind it turns black.
            | "emoji page dot" => assert_eq!((fill, edge), (fill_on, edge_on), "{seen}"),
            "keyboard" => assert_eq!((*fill, *fill_on), ([0x2e, 0x2e, 0x33], [0; 3]), "{seen}"),
            "extended-key popup" => {
                assert_eq!((*fill, *fill_on), ([0x2e, 0x2e, 0x33], [0; 3]), "{seen}");
                assert_ne!(edge, edge_on, "{seen}: the same edge");
            }
            "language menu" => {
                assert_eq!((*fill, *fill_on), ([0x2e, 0x2e, 0x33], [0x1a; 3]), "{seen}");
                assert!(edge_on[0] >= 120, "{seen}: no edge");
            }
            "tour card" => {
                assert_eq!((*fill, *fill_on), ([0x2e, 0x2e, 0x33], [0; 3]), "{seen}");
                assert!(outline(fill_on, edge_on) >= 90, "{seen}: no outline");
            }
            "window caption" => {
                assert_eq!(*fill_on, [0; 3], "{seen}");
                assert!(edge_on[0] > edge[0], "{seen}: no brighter edge");
            }
            "page arrow" => assert_eq!((*fill, *fill_on), ([0x22, 0x22, 0x26], [0; 3]), "{seen}"),
            "page dot" => assert_eq!((*fill, *fill_on), ([0xfa, 0xfa, 0xfb], [0xff; 3]), "{seen}"),
            "focused window preview" => {
                assert_ne!(edge, edge_on, "{seen}: the same ring");
                assert!(edge_on[2] >= edge_on[0].saturating_add(40), "{seen}: no accent ring");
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
            | "focused window tile"
            | "typing search entry"
            | "focused search result"
            | "focused provider result"
            | "focused dash icon"
            | "focused app grid item"
            | "focused app folder"
            | "focused folder item"
            | "focused tour button"
            | "focused page arrow"
            | "focused page indicator" => {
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
    // Their anchors would otherwise be finalised with them still attached.
    subkeys.unparent();
    language.unparent();
    for window in windows {
        window.destroy();
    }
}
