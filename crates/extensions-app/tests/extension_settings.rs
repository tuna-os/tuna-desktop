//! The Extensions window's settings pages (#1573) on real GTK widgets:
//! a row toggled, chosen or spun writes the key the shell watches.
//!
//! The module is included by path (the `tuna-extensions` binary owns
//! it); its own unit tests compile into this target too. The schemas are
//! the repository's own (`share/glib-2.0/schemas`) and Custom Command
//! Menu's, whose manifest and schema in `fixtures` are copies of Ohio's
//! (tuna-os/ohio, `extensions/share/tuna/extensions`), compiled into a temporary directory,
//! over a memory backend. Without a display the widget test skips, unless
//! `TUNA_REQUIRE_DISPLAY` is set, as CI does under xvfb-run.

#[allow(dead_code)]
#[path = "../src/extension_settings.rs"]
mod extension_settings;

use std::path::Path;
use std::rc::Rc;

use extension_settings::{builtin_page, builtin_row, builtins, extension_page, Notify, Store};
use gio::prelude::*;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use tuna_extension::Manifest;

fn repo() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

fn fixtures() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// The repository's schemas, compiled, and a memory-backed store.
fn store() -> (tempfile::TempDir, Store, gio::SettingsBackend) {
    let dir = tempfile::tempdir().unwrap();
    for path in [
        repo().join("share/glib-2.0/schemas/org.tuna.shell.gschema.xml"),
        fixtures().join("org.gnome.shell.extensions.custom-command-list.gschema.xml"),
    ] {
        std::fs::copy(&path, dir.path().join(path.file_name().unwrap())).unwrap();
    }
    let status = std::process::Command::new("glib-compile-schemas")
        .arg(dir.path())
        .status()
        .expect("glib-compile-schemas");
    assert!(status.success());
    let source = gio::SettingsSchemaSource::from_directory(dir.path(), None, false).unwrap();
    let backend = gio::memory_settings_backend_new();
    let store = Store::new(vec![source], Some(backend.clone()));
    (dir, store, backend)
}

fn settle() {
    let context = glib::MainContext::default();
    while context.iteration(false) {}
}

fn command_menu_spec() -> tuna_extension::manifest::SettingsSpec {
    let path = fixtures().join("org.tuna.extensions.CommandMenu.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    Manifest::parse(&text, &path, true)
        .unwrap()
        .settings
        .expect("Custom Command Menu declares its settings")
}

#[test]
fn quick_settings_editor_is_disabled_with_an_unmodified_default_layout() {
    let (_dir, store, _backend) = store();
    let settings = store.settings("org.tuna.shell.quick-settings").unwrap();

    assert!(!settings.boolean("editable"));
    assert!(settings.strv("layout").is_empty());
    assert!(settings.strv("hidden").is_empty());
}

#[test]
fn actual_gtk_rows_write_the_keys_the_shell_watches() {
    if adw::init().is_err() {
        assert!(
            std::env::var_os("TUNA_REQUIRE_DISPLAY").is_none(),
            "actual GTK display required"
        );
        eprintln!("extension_settings: no display, skipped (run under xvfb-run)");
        return;
    }
    let (_dir, store, _backend) = store();
    let toasts: Rc<std::cell::RefCell<Vec<adw::Toast>>> = Rc::default();
    let notify: Notify = {
        let toasts = toasts.clone();
        Rc::new(move |t| toasts.borrow_mut().push(t))
    };
    let all = builtins();
    let find = |id: &str| all.iter().find(|b| b.id == id).unwrap();

    // Built-in switches: Dock, Blur, Caffeine and the tray, off by
    // default as GNOME 51 has none of them.
    for (id, schema, key) in [
        ("dock", "org.tuna.shell.dock", "enabled"),
        ("blur", "org.tuna.shell.blur", "enabled"),
        ("caffeine", "org.tuna.shell.caffeine", "show-toggle"),
        ("tray", "org.tuna.shell.tray", "enabled"),
        ("fuzzy-search", "org.tuna.shell.search", "fuzzy-app-search"),
        ("gradia", "org.tuna.shell.screenshot", "gradia-integration"),
    ] {
        let settings = store.settings(schema).unwrap();
        let (_row, switch) = builtin_row(&store, find(id), None).expect(id);
        let switch = switch.expect("has a switch");
        assert!(!switch.is_active(), "{id} is off by default");
        switch.set_active(true);
        assert!(settings.boolean(key), "{id}: switch wrote {key}");
        settings.set_boolean(key, false).unwrap();
        assert!(!switch.is_active(), "{id}: switch follows {key}");
    }
    // Store Pages: switch and store app id entry row.
    let app_menu = store.settings("org.tuna.shell.app-menu").unwrap();
    let (_row, switch) = builtin_row(&store, find("store-pages"), None).expect("store-pages");
    let switch = switch.expect("store-pages has a switch");
    assert!(!switch.is_active(), "store-pages is off by default");
    switch.set_active(true);
    assert!(
        app_menu.boolean("flatpak-store-pages"),
        "store-pages: switch wrote flatpak-store-pages"
    );
    app_menu.set_boolean("flatpak-store-pages", false).unwrap();
    assert!(!switch.is_active(), "store-pages: switch follows its key");
    let page = builtin_page(&store, find("store-pages"), &notify).unwrap();
    let store_id = page
        .row("org.tuna.shell.app-menu", "store-app-id")
        .unwrap()
        .clone()
        .downcast::<adw::EntryRow>()
        .unwrap();
    assert_eq!(store_id.text().as_str(), "");
    store_id.set_text("io.github.kolunmi.Bazaar");
    store_id.emit_by_name::<()>("apply", &[]);
    assert_eq!(
        app_menu.string("store-app-id").as_str(),
        "io.github.kolunmi.Bazaar"
    );
    app_menu.set_string("store-app-id", "").unwrap();
    assert_eq!(store_id.text().as_str(), "");

    // Screen Brightness: floor combo row.
    let brightness = store.settings("org.tuna.shell.brightness").unwrap();
    let page = builtin_page(&store, find("brightness"), &notify).unwrap();
    let floor = page
        .row("org.tuna.shell.brightness", "floor")
        .unwrap()
        .clone()
        .downcast::<adw::ComboRow>()
        .unwrap();
    assert_eq!(floor.selected(), 0, "gnome, the default, comes first");
    floor.set_selected(2);
    assert_eq!(brightness.string("floor"), "off");
    brightness.set_string("floor", "minimum").unwrap();
    assert_eq!(floor.selected(), 1);

    // The Dock page: combo, spin and switch rows.
    let dock = store.settings("org.tuna.shell.dock").unwrap();
    let page = builtin_page(&store, find("dock"), &notify).unwrap();
    let position = page
        .row("org.tuna.shell.dock", "dock-position")
        .unwrap()
        .clone()
        .downcast::<adw::ComboRow>()
        .unwrap();
    assert_eq!(position.selected(), 0, "BOTTOM, the default, comes first");
    position.set_selected(1);
    assert_eq!(dock.string("dock-position"), "LEFT");
    dock.set_string("dock-position", "TOP").unwrap();
    assert_eq!(position.selected(), 3);
    let size = page
        .row("org.tuna.shell.dock", "dash-max-icon-size")
        .unwrap()
        .clone()
        .downcast::<adw::SpinRow>()
        .unwrap();
    assert_eq!(size.value(), 48.0);
    size.set_value(32.0);
    assert_eq!(dock.int("dash-max-icon-size"), 32);
    let fixed = page
        .row("org.tuna.shell.dock", "dock-fixed")
        .unwrap()
        .clone()
        .downcast::<adw::SwitchRow>()
        .unwrap();
    fixed.set_active(true);
    assert!(dock.boolean("dock-fixed"));

    window_layout_page_writes_its_keys(&store, find("window-layout"), &notify);

    // Blur: a double spin row and an editable app list.
    let page = builtin_page(&store, find("blur"), &notify).unwrap();
    let brightness = page
        .row("org.tuna.shell.blur-my-shell", "brightness")
        .unwrap()
        .clone()
        .downcast::<adw::SpinRow>()
        .unwrap();
    brightness.set_value(0.6);
    let look = store.settings("org.tuna.shell.blur-my-shell").unwrap();
    assert!((look.double("brightness") - 0.6).abs() < 1e-9);
    let apps = store
        .settings("org.tuna.shell.blur-my-shell.applications")
        .unwrap();
    let whitelist = page
        .lists()
        .iter()
        .find(|l| l.row.title() == "Blurred Apps")
        .unwrap();
    whitelist.add.set_text("kitty");
    whitelist.add.emit_by_name::<()>("apply", &[]);
    assert_eq!(
        whitelist.values(),
        ["org.tunaos.blueshell", "com.mitchellh.ghostty", "kitty"]
    );
    assert_eq!(apps.strv("whitelist").len(), 3);

    // Caffeine's indicator choice is a string key with <choices>.
    let page = builtin_page(&store, find("caffeine"), &notify).unwrap();
    let indicator = page
        .row("org.tuna.shell.caffeine", "show-indicator")
        .unwrap()
        .clone()
        .downcast::<adw::ComboRow>()
        .unwrap();
    indicator.set_selected(2);
    let caffeine = store.settings("org.tuna.shell.caffeine").unwrap();
    assert_eq!(caffeine.string("show-indicator"), "never");

    // Sound outputs: hide one and rename another.
    let audio = store.settings("org.tuna.shell.audio-devices").unwrap();
    let page = builtin_page(&store, find("audio-devices"), &notify).unwrap();
    let devices = page.audio.clone().unwrap();
    assert!(devices.rows().is_empty());
    audio
        .set_strv(
            "available-output-names",
            ["Speakers – Built-in", "HDMI – GPU"],
        )
        .unwrap();
    let rows = devices.rows();
    assert_eq!(rows.len(), 2);
    rows[1].2.set_active(false);
    assert_eq!(audio.strv("excluded-output-names"), ["HDMI – GPU"][..]);
    rows[0].1.set_text("Desk");
    rows[0].1.emit_by_name::<()>("apply", &[]);
    let map: std::collections::HashMap<String, String> =
        audio.value("output-names-map").get().unwrap();
    assert_eq!(
        map.get("Speakers – Built-in").map(String::as_str),
        Some("Desk")
    );

    // Custom Command Menu: the manifest's rows over the upstream schema.
    let spec = command_menu_spec();
    let menu = store.settings(&spec.schema).unwrap();
    let page = extension_page(&store, &spec, &notify).unwrap();
    let button = page
        .row(&spec.schema, "menuoptions-setting")
        .unwrap()
        .clone()
        .downcast::<adw::ComboRow>()
        .unwrap();
    button.set_selected(2);
    assert_eq!(menu.int("menuoptions-setting"), 2);
    let location = page
        .row(&spec.schema, "menulocation-setting")
        .unwrap()
        .clone()
        .downcast::<adw::ComboRow>()
        .unwrap();
    location.set_selected(2);
    assert_eq!(menu.int("menulocation-setting"), 2);
    let menu_pos = page
        .row(&spec.schema, "menuposition-setting")
        .unwrap()
        .clone()
        .downcast::<adw::SpinRow>()
        .unwrap();
    menu_pos.set_value(4.0);
    assert_eq!(menu.int("menuposition-setting"), 4);
    let editor = page.commands().clone().unwrap();
    assert_eq!(editor.commands().len(), 1, "upstream's Hello world");
    editor.add.emit_clicked();
    let (label, command, icon, visible) = menu
        .value("command2")
        .get::<(String, String, String, bool)>()
        .unwrap();
    assert_eq!(
        (label.as_str(), command.as_str(), icon.as_str(), visible),
        ("New Command", "", "", true)
    );
    // Another writer: the editor follows once the main loop runs.
    menu.set_value("command3", &("Top", "htop", "", true).to_variant())
        .unwrap();
    settle();
    let labels: Vec<String> = editor.commands().into_iter().map(|c| c.label).collect();
    assert_eq!(labels, ["Hello world!", "New Command", "Top"]);
    assert!(toasts.borrow().is_empty());
}

/// The Window Layout page (#2017): every row builds from the shipped
/// schema, writes its key and follows it. Called from the one test that
/// owns GTK, which may only be used from the thread that started it.
fn window_layout_page_writes_its_keys(
    store: &Store,
    builtin: &extension_settings::Builtin,
    notify: &Notify,
) {
    const WM: &str = "org.tuna.shell.wm";
    const STRIP: &str = "org.tuna.shell.strip";
    let wm = store.settings(WM).unwrap();
    let strip = store.settings(STRIP).unwrap();
    let (row, switch) = builtin_row(store, builtin, Some(Rc::new(|| ()))).unwrap();
    assert_eq!(row.title(), "Window Layout");
    assert!(switch.is_none(), "a choice of three, not an on/off feature");

    let page = builtin_page(store, builtin, notify).unwrap();
    assert_eq!(page.rows.len(), builtin.rows.len(), "every row is built");

    // Rounded corners for every app (#3991).
    let round = page
        .row(WM, "round-all-corners")
        .expect("no round-all-corners row")
        .clone()
        .downcast::<adw::SwitchRow>()
        .unwrap();
    assert!(!round.is_active(), "off by default");
    round.set_active(true);
    assert!(wm.boolean("round-all-corners"));
    wm.set_boolean("round-all-corners", false).unwrap();
    assert!(!round.is_active(), "the row follows the key");

    // Each choice: the default comes first, every value can be picked,
    // and an outside write moves the row.
    for (settings, schema, key, values) in [
        (
            &wm,
            WM,
            "layout-mode",
            &["windowed", "mosaic", "scrolling"][..],
        ),
        (
            &strip,
            STRIP,
            "focus-indicator",
            &["paperwm", "ring", "none"],
        ),
        (
            &strip,
            STRIP,
            "center-focused-column",
            &["never", "on-overflow", "always", "edge"],
        ),
        (&strip, STRIP, "touchpad-swipe", &["niri", "gnome"]),
    ] {
        let combo = page
            .row(schema, key)
            .unwrap_or_else(|| panic!("no {key} row"))
            .clone()
            .downcast::<adw::ComboRow>()
            .unwrap();
        assert_eq!(combo.model().unwrap().n_items() as usize, values.len());
        assert_eq!(combo.selected(), 0, "{key}: the default comes first");
        for (i, value) in values.iter().enumerate().rev() {
            combo.set_selected(i as u32);
            assert_eq!(settings.string(key), *value, "{key}");
        }
        settings.set_string(key, values[1]).unwrap();
        assert_eq!(combo.selected(), 1, "{key}: the row follows the key");
    }

    let spin = |key: &str| {
        page.row(STRIP, key)
            .unwrap_or_else(|| panic!("no {key} row"))
            .clone()
            .downcast::<adw::SpinRow>()
            .unwrap()
    };
    for key in [
        "gaps",
        "strut-left",
        "strut-right",
        "strut-top",
        "strut-bottom",
    ] {
        spin(key).set_value(24.0);
        assert_eq!(strip.int(key), 24, "{key}");
    }
    for key in ["default-column-width", "focus-follows-mouse-max-scroll"] {
        spin(key).set_value(0.25);
        assert!((strip.double(key) - 0.25).abs() < 1e-9, "{key}");
    }

    // The width presets, an array of numbers edited as text.
    let widths = || {
        strip
            .value("preset-column-widths")
            .get::<Vec<f64>>()
            .unwrap()
    };
    let presets = page
        .row(STRIP, "preset-column-widths")
        .unwrap()
        .clone()
        .downcast::<adw::EntryRow>()
        .unwrap();
    assert_eq!(presets.text(), "0.3333333333, 0.5, 0.6666666667");
    presets.set_text("0.25, 0.75");
    presets.emit_by_name::<()>("apply", &[]);
    assert_eq!(widths(), [0.25, 0.75]);
    // What the compositor would refuse is marked and not written.
    for bad in ["", "0.5, wide", "0, 0.5", "0.5, 1.5", "NaN"] {
        presets.set_text(bad);
        presets.emit_by_name::<()>("apply", &[]);
        assert_eq!(widths(), [0.25, 0.75], "{bad:?} is not written");
        assert!(presets.has_css_class("error"), "{bad:?} is marked");
    }
    presets.set_text("0.4 1");
    assert!(!presets.has_css_class("error"), "editing clears the mark");
    presets.emit_by_name::<()>("apply", &[]);
    assert_eq!(widths(), [0.4, 1.0]);
    strip
        .set_value("preset-column-widths", &vec![0.5f64].to_variant())
        .unwrap();
    assert_eq!(presets.text(), "0.5");
}

/// Without a display: writing the command list packs it into the first
/// slots and resets the rest to their defaults.
#[test]
fn command_list_round_trips_through_the_upstream_keys() {
    let (_dir, store, _backend) = store();
    let spec = command_menu_spec();
    let menu = store.settings(&spec.schema).unwrap();
    let commands = extension_settings::read_commands(&menu);
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0].label, "Hello world!");
    let new = vec![
        extension_settings::Command {
            label: "Files".into(),
            command: "nautilus".into(),
            icon: "folder-symbolic".into(),
            visible: true,
        },
        commands[0].clone(),
    ];
    extension_settings::write_commands(&menu, &new);
    assert_eq!(extension_settings::read_commands(&menu), new);
    extension_settings::write_commands(&menu, &[]);
    assert!(extension_settings::read_commands(&menu).is_empty());
    // Slot 1's default is upstream's Hello world, so emptying the list
    // writes it blank; every other slot is back at its default.
    assert!(menu.user_value("command1").is_some());
    assert!(menu.user_value("command2").is_none());
    assert!(menu.user_value("command-order").is_none());
}
