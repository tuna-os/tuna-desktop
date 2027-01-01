use serde_json::{json, Value as Json};

use crate::*;

const REGISTRY: &str = r#"<?xml version="1.0"?><!DOCTYPE xkbConfigRegistry SYSTEM "xkb.dtd">
<xkbConfigRegistry version="1.1">
 <layoutList>
  <layout><configItem><name>us</name><description>English (US)</description></configItem>
   <variantList><variant><configItem><name>dvorak</name></configItem></variant></variantList></layout>
  <layout><configItem><name>de</name></configItem></layout>
  <layout><configItem><name>../../evil</name></configItem></layout>
 </layoutList>
 <optionList><group><configItem><name>ctrl</name></configItem>
  <option><configItem><name>ctrl:nocaps</name></configItem></option></group></optionList>
</xkbConfigRegistry>"#;

fn installed() -> Installed {
    let mut xkb = Xkb::default();
    assert!(xkb.add(REGISTRY));
    Installed {
        xkb,
        ibus: ["anthy".to_owned()].into(),
    }
}

fn file(part: &str, items: Json) -> Vec<u8> {
    let mut list = json!({"format": "org.tunaos.TransferList", "version": 1});
    list[part] = items;
    serde_json::to_vec(&list).unwrap()
}

fn read_ok(bytes: &[u8]) -> List {
    read(bytes, &installed()).unwrap_or_else(|why| panic!("{why}"))
}

/// The one item is refused for `why`, and nothing of it is kept.
fn refused(part: &str, item: Json, why: Why) {
    let shown = item.to_string();
    let list = read_ok(&file(part, json!([item])));
    let reasons: Vec<Why> = list.refused.iter().map(|item| item.why).collect();
    assert_eq!(reasons, [why], "{shown}");
    assert!(list.accounts.is_empty() && list.apps.is_empty() && list.settings.is_empty());
}

fn app(id: &str, remote: &str, branch: &str) -> Json {
    json!({"id": id, "remote": remote, "branch": branch})
}

fn setting(schema: &str, key: &str, value: Json) -> Json {
    json!({"schema": schema, "key": key, "value": value})
}

fn sources(value: Json) -> Json {
    setting("org.gnome.desktop.input-sources", "sources", value)
}

fn cloud(server: &str) -> Json {
    json!({"provider": "owncloud", "server": server, "address": "sam"})
}

#[test]
fn what_is_written_is_read_back() {
    let installed = installed();
    let value = |name: &str, value: Json| {
        let key = KEYS.iter().find(|key| key.name == name).unwrap();
        Setting::new(key, &value, &installed).unwrap()
    };
    let settings = [
        value("color-scheme", json!("prefer-dark")),
        value("accent-color", json!("teal")),
        value("text-scaling-factor", json!(1.25)),
        value("clock-format", json!("24h")),
        value("cursor-size", json!(32)),
        value("sources", json!([["xkb", "us+dvorak"], ["ibus", "anthy"]])),
        value("xkb-options", json!(["ctrl:nocaps"])),
        value("natural-scroll", json!(false)),
        value("tap-to-click", json!(true)),
        value("button-layout", json!("appmenu:minimize,maximize,close")),
    ];
    let apps = [
        App::new("org.gnome.Maps", "flathub", "stable").unwrap(),
        App::new("org.example.With-Dash", "my-remote", "24.08").unwrap(),
    ];
    let accounts = [
        Account::new("google", None, "sam@example.org").unwrap(),
        Account::new(
            "owncloud",
            Some("https://cloud.example.org:8443/nc/"),
            "Zoë",
        )
        .unwrap(),
        Account::new("matrix", Some("https://example.org"), "@sam:example.org").unwrap(),
    ];
    let list = read(
        &write(&accounts, &apps, &[], &settings).unwrap(),
        &installed,
    )
    .unwrap();
    assert_eq!(list.refused, []);
    assert_eq!(list.accounts, accounts);
    assert_eq!(list.apps, apps);
    let values = |settings: &[Setting]| -> Vec<(&str, Value)> {
        settings
            .iter()
            .map(|s| (s.key().name, s.value().clone()))
            .collect()
    };
    assert_eq!(values(&list.settings), values(&settings));
}

#[test]
fn a_file_that_is_no_list_of_this_version_gives_nothing() {
    let read = |bytes: &[u8]| read(bytes, &installed()).err();
    let not_a_list = Some(Unreadable::NotAList);
    assert_eq!(read(b""), not_a_list);
    assert_eq!(read(b"[]"), not_a_list);
    assert_eq!(read(b"\xff\xfe"), not_a_list);
    assert_eq!(read(br#"{"format":"other","version":1}"#), not_a_list);
    assert_eq!(read(&file("commands", json!(["sh"]))), not_a_list);
    assert_eq!(read(&file("apps", json!({}))), not_a_list);
    for version in ["0", "2", "18446744073709551615"] {
        let text = format!(r#"{{"format":"org.tunaos.TransferList","version":{version},"new":1}}"#);
        assert_eq!(
            read(text.as_bytes()),
            Some(Unreadable::Version),
            "{version}"
        );
    }
    assert_eq!(
        read(br#"{"format":"org.tunaos.TransferList","version":1,"version":1}"#),
        not_a_list
    );
    // Nested far deeper than any list.
    let deep = format!(
        r#"{{"format":"org.tunaos.TransferList","version":1,"apps":{}"#,
        "[".repeat(100_000)
    );
    assert_eq!(read(deep.as_bytes()), not_a_list);
}

#[test]
fn oversized_input_is_refused() {
    let list = |part: &str, item: Json, count: usize| {
        read(&file(part, Json::from(vec![item; count])), &installed()).err()
    };
    let many = Some(Unreadable::TooManyItems);
    assert_eq!(list("apps", json!(0), 1001), many);
    assert_eq!(list("accounts", json!(0), 65), many);
    assert_eq!(list("settings", json!(0), KEYS.len() + 1), many);
    assert_eq!(list("apps", json!(0), 1000), None);

    let mut large = file("apps", json!([]));
    large.resize(MAX_BYTES, b' ');
    assert!(read(&large, &installed()).is_ok());
    large.push(b' ');
    assert_eq!(read(&large, &installed()).err(), Some(Unreadable::TooLarge));

    let long = "a".repeat(256);
    refused(
        "apps",
        app(&format!("org.example.{long}"), "flathub", "stable"),
        Why::TooLong,
    );
    refused(
        "apps",
        app("org.example.App", &long, "stable"),
        Why::TooLong,
    );
    refused(
        "apps",
        app("org.example.App", "flathub", &long),
        Why::TooLong,
    );
    refused(
        "accounts",
        cloud(&format!("https://{long}.example")),
        Why::TooLong,
    );
    refused(
        "settings",
        sources(json!(vec![["xkb", "us"]; 33])),
        Why::TooLong,
    );
}

#[test]
fn an_app_id_that_flatpak_would_not_take_as_an_app_is_refused() {
    for id in [
        "",
        "-y",
        "--from=https://evil.example/a.flatpakref",
        "-org.example.App",
        "org.-example.App",
        "org.example",
        "org..App",
        "org.example.App/x86_64/stable",
        "runtime/org.example.Platform",
        "org.example.App;id",
        "org.example.App\n",
        "org.example.Äpp",
        "org.example.1App",
        "../../org.example.App",
    ] {
        refused("apps", app(id, "flathub", "stable"), Why::AppId);
    }
}

#[test]
fn a_remote_that_is_not_a_plain_name_is_refused() {
    for remote in [
        "",
        "https://evil.example/repo",
        "https://evil.example/app.flatpakref",
        "/home/sam/app.flatpakref",
        "app.flatpakref",
        "app.FlatpakRef",
        "bundle.flatpak",
        "evil.flatpakrepo",
        "./flathub",
        ".flathub",
        "--system",
        "flathub beta",
        "file:flathub",
        "flat\u{202e}hub",
    ] {
        refused(
            "apps",
            app("org.example.App", remote, "stable"),
            Why::Remote,
        );
    }
    for branch in ["", "-y", "a/b", "stable x", "app.flatpakref"] {
        refused(
            "apps",
            app("org.example.App", "flathub", branch),
            Why::Branch,
        );
    }
}

#[test]
fn a_key_outside_the_allow_list_is_refused() {
    for (schema, key) in [
        ("org.gnome.desktop.interface", "gtk-theme"),
        ("org.gnome.desktop.background", "picture-uri"),
        ("org.gnome.desktop.wm.preferences", "color-scheme"),
        ("org.gnome.desktop.interface ", "color-scheme"),
        (
            "org.gnome.settings-daemon.plugins.media-keys.custom-keybinding:/a/",
            "command",
        ),
    ] {
        refused("settings", setting(schema, key, json!("x")), Why::Key);
    }
}

#[test]
fn a_keyboard_layout_must_be_in_the_registry() {
    for name in [
        "../../../home/sam/evil",
        "../../evil",
        "/home/sam/evil",
        "us(dvorak)",
        "us+",
        "us+de",
        "us,de",
        "us+dvorak+de",
        "zz",
        "",
    ] {
        refused(
            "settings",
            sources(json!([["xkb", name]])),
            Why::KeyboardLayout,
        );
        // One bad source among good ones refuses the setting.
        refused(
            "settings",
            sources(json!([["xkb", "us"], ["xkb", name]])),
            Why::KeyboardLayout,
        );
    }
    refused(
        "settings",
        sources(json!([["ibus", "mozc"]])),
        Why::InputMethod,
    );
    refused("settings", sources(json!([["fcitx", "us"]])), Why::Value);
    for value in [
        json!("us"),
        json!(["us"]),
        json!([["xkb"]]),
        json!([["xkb", "us", "x"]]),
        json!([["xkb", 1]]),
    ] {
        refused("settings", sources(value), Why::Malformed);
    }
    for option in ["ctrl:other", "../../evil", "ctrl:nocaps,ctrl:nocaps", ""] {
        refused(
            "settings",
            setting(
                "org.gnome.desktop.input-sources",
                "xkb-options",
                json!([option]),
            ),
            Why::KeyboardOption,
        );
    }
}

#[test]
fn other_settings_take_only_their_type_and_range() {
    let interface = "org.gnome.desktop.interface";
    let wm = "org.gnome.desktop.wm.preferences";
    for (schema, key, value, why) in [
        (interface, "color-scheme", json!("dark"), Why::Value),
        (interface, "color-scheme", json!(1), Why::Malformed),
        (interface, "accent-color", json!("#ff0000"), Why::Value),
        (interface, "clock-format", json!("%s"), Why::Value),
        (interface, "text-scaling-factor", json!(0.49), Why::Value),
        (interface, "text-scaling-factor", json!(1e300), Why::Value),
        (
            interface,
            "text-scaling-factor",
            json!("1.0"),
            Why::Malformed,
        ),
        (interface, "cursor-size", json!(100_000), Why::Value),
        (interface, "cursor-size", json!(-1), Why::Value),
        (
            interface,
            "cursor-size",
            json!(4_294_967_320_i64),
            Why::Value,
        ),
        (interface, "cursor-size", json!(24.5), Why::Malformed),
        (
            "org.gnome.desktop.peripherals.touchpad",
            "tap-to-click",
            json!("true"),
            Why::Malformed,
        ),
        (wm, "button-layout", json!("close:sh"), Why::Value),
        (wm, "button-layout", json!("close:close:close"), Why::Value),
        (wm, "button-layout", json!("close,,menu"), Why::Value),
        (
            wm,
            "button-layout",
            json!("close,".repeat(100)),
            Why::TooLong,
        ),
    ] {
        refused("settings", setting(schema, key, value), why);
    }
    for value in [
        "",
        ":",
        "close:",
        ":minimize,maximize,close",
        "appmenu:close",
    ] {
        let list = read_ok(&file(
            "settings",
            json!([setting(wm, "button-layout", json!(value))]),
        ));
        assert_eq!(list.settings.len(), 1, "{value}");
    }
}

#[test]
fn a_server_is_https_and_only_a_host() {
    for (server, why) in [
        (
            "https://cloud.example.com@evil.example",
            Why::ServerCredentials,
        ),
        (
            "https://sam:secret@cloud.example.com",
            Why::ServerCredentials,
        ),
        ("https://cloud.example.com/@evil", Why::ServerCredentials),
        ("http://cloud.example.com", Why::NotHttps),
        ("HTTP://cloud.example.com", Why::NotHttps),
        ("cloud.example.com", Why::NotHttps),
        ("file:///etc/passwd", Why::NotHttps),
        ("javascript:alert(1)", Why::NotHttps),
        (" https://cloud.example.com", Why::NotHttps),
        ("https://cloud.example.com?token=1", Why::ServerQuery),
        ("https://cloud.example.com/#token", Why::ServerQuery),
        ("https://", Why::Server),
        ("https:///cloud.example.com", Why::Server),
        ("https://cloud.example.com\\.evil.example", Why::Server),
        ("https://cloud.example.com%2eevil.example", Why::Server),
        ("https://cloud.exa\tmple.com", Why::Server),
        ("https://cloud.example.com\u{202e}", Why::Server),
        ("https://cloud.example.com.", Why::Server),
        ("https://cloud.example.com:0", Why::Server),
        ("https://cloud.example.com:99999", Why::Server),
        ("https://0x7f.1", Why::Server),
        ("https://2130706433", Why::Server),
        ("https://cloud.example.com/a/../b", Why::ServerPath),
        ("https://cloud.example.com/a%2Fb", Why::ServerPath),
        ("https://cloud.example.com//evil.example", Why::ServerPath),
    ] {
        refused("accounts", cloud(server), why);
    }
    // Only Nextcloud may have a path, and Google has no server at all.
    refused(
        "accounts",
        json!({"provider": "matrix", "server": "https://example.org/x", "address": "@sam:example.org"}),
        Why::ServerPath,
    );
    refused(
        "accounts",
        json!({"provider": "google", "server": "https://evil.example", "address": "sam@example.org"}),
        Why::ServerNotUsed,
    );
}

#[test]
fn an_international_host_is_given_in_ascii_too() {
    // The first letter is Cyrillic.
    for text in [
        "https://\u{430}pple.example",
        "https://xn--pple-43d.example",
    ] {
        let server = Server::new(text, false).unwrap();
        assert_eq!(server.host(), "xn--pple-43d.example");
        assert_eq!(
            server.unicode_host().as_deref(),
            Some("\u{430}pple.example")
        );
        assert_eq!(server.address(), "https://xn--pple-43d.example");
    }
    let plain = Server::new("https://Cloud.Example.org:443/", false).unwrap();
    assert_eq!(plain.address(), "https://cloud.example.org");
    assert_eq!(plain.unicode_host(), None);
    for ip in ["https://192.0.2.1:8443", "https://[2001:db8::1]"] {
        assert_eq!(Server::new(ip, false).unwrap().address(), ip);
    }
}

#[test]
fn an_address_is_one_address_of_its_provider() {
    for (provider, address) in [
        ("google", "sam"),
        ("google", "sam@example.org,eve@example.org"),
        ("google", "sam@example.org\nbcc:eve"),
        ("google", "Sam <sam@example.org>"),
        ("google", "sam@evil@example.org"),
        ("google", "-sam@example.org"),
        ("google", "s\u{e4}m@example.org"),
        ("ms_graph", "sam@localhost"),
        ("owncloud", ""),
        ("owncloud", "sam\u{202e}evil"),
        ("owncloud", "sam\u{200b}"),
        ("owncloud", "sam\u{0}"),
        ("owncloud", "\u{3164}"),
        ("owncloud", "sam\u{3164}"),
        ("owncloud", "sam\u{115f}"),
        ("owncloud", "sam\u{1160}"),
        ("owncloud", "sam\u{ffa0}"),
        ("owncloud", "sam\u{fe0f}"),
        ("owncloud", "<b>sam</b>"),
        ("matrix", "sam:example.org"),
        ("matrix", "@sam"),
        ("matrix", "@Sam:example.org"),
        ("matrix", "@sam:example.org:0"),
        ("matrix", "@sam:example.org:+1"),
        ("matrix", "@sam:example.org/evil"),
    ] {
        refused(
            "accounts",
            json!({"provider": provider, "address": address}),
            Why::Address,
        );
    }
    refused(
        "accounts",
        json!({"provider": "kerberos", "address": "sam@EXAMPLE.ORG"}),
        Why::Provider,
    );
}

#[test]
fn an_unknown_field_or_a_repeated_item_is_refused() {
    let mut extra = app("org.example.App", "flathub", "stable");
    extra["url"] = json!("https://evil.example");
    refused("apps", extra, Why::Malformed);
    refused("apps", json!("org.example.App"), Why::Malformed);
    refused("apps", json!({"id": "org.example.App"}), Why::Malformed);

    let list = read_ok(&file(
        "apps",
        json!([
            app("org.example.App", "flathub", "stable"),
            app("org.example.App", "other", "beta")
        ]),
    ));
    assert_eq!(list.apps.len(), 1);
    assert_eq!(list.apps[0].remote(), "flathub");
    assert_eq!(
        list.refused,
        [RefusedItem {
            what: Refused::App(2),
            why: Why::Repeated
        }]
    );

    let list = read_ok(&file(
        "settings",
        json!([
            sources(json!([["xkb", "us"]])),
            sources(json!([["xkb", "de"]]))
        ]),
    ));
    assert_eq!(list.settings.len(), 1);
    assert_eq!(list.refused[0].why, Why::Repeated);
}

#[test]
fn one_refused_item_keeps_the_rest_and_is_named_without_its_text() {
    let list = read_ok(&file(
        "apps",
        json!([
            app("--evil", "flathub", "stable"),
            app("org.example.App", "flathub", "stable")
        ]),
    ));
    assert_eq!(list.apps.len(), 1);
    let shown = format!("{}: {}", list.refused[0].what, list.refused[0].why);
    assert_eq!(shown, "App 1: the app ID is not valid");

    let list = read_ok(&file(
        "settings",
        json!([sources(json!([["xkb", "../evil"]]))]),
    ));
    assert_eq!(
        list.refused[0].what.to_string(),
        "Keyboard layouts and input methods"
    );
}

#[test]
fn a_damaged_list_never_gives_an_unchecked_value() {
    let good = file(
        "apps",
        json!([
            app("org.example.App", "flathub", "stable"),
            app("org.example.Two", "flathub", "stable")
        ]),
    );
    for index in 0..good.len() {
        for byte in [b'-', b'/', b'"', b'.', 0, 0xff] {
            let mut bad = good.clone();
            bad[index] = byte;
            let Ok(list) = read(&bad, &installed()) else {
                continue;
            };
            for app in &list.apps {
                assert!(App::new(app.id(), app.remote(), app.branch()).is_ok());
            }
        }
        // Cut short, it is no list.
        assert!(read(&good[..index], &installed()).is_err());
    }
}

/// The registry this computer has, where it has one.
#[test]
fn the_installed_registry_is_read() {
    let Ok(xml) = std::fs::read_to_string("/usr/share/X11/xkb/rules/evdev.xml") else {
        return;
    };
    let mut xkb = Xkb::default();
    assert!(xkb.add(&xml));
    for layout in ["us", "us+dvorak", "de+nodeadkeys", "gb"] {
        assert!(xkb.has_layout(layout), "{layout}");
    }
    for option in ["ctrl:nocaps", "compose:ralt", "grp:win_space_toggle"] {
        assert!(xkb.has_option(option), "{option}");
    }
    assert!(!xkb.has_layout("../us"));
    assert_eq!(xkb.layout_title("ara"), Some("Arabic"));
    assert_eq!(xkb.layout_title("us+dvorak"), Some("English (Dvorak)"));
    assert!(!xkb.add("not xml"));
}

#[test]
fn an_extension_name_is_only_a_name() {
    for bad in [
        "",
        "caffeine",
        "@patapon.info",
        "caffeine@",
        "../../evil@x",
        "a@b/c",
        "a@b@c",
        "a b@c",
        "<b>@c",
        "a\u{202e}@c",
    ] {
        refused("extensions", json!(bad), Why::Extension);
    }
    refused("extensions", json!(7), Why::Malformed);
    refused(
        "extensions",
        json!(format!("{}@x", "a".repeat(200))),
        Why::TooLong,
    );
}

#[test]
fn extensions_are_read_back_and_matched_from_our_own_table() {
    let names = [
        "gsconnect@andyholmes.github.io",
        "ding@rastersoft.com",
        "dash-to-dock@micxgx.gmail.com",
    ];
    let extensions: Vec<Extension> = names.iter().map(|n| Extension::new(n).unwrap()).collect();
    let list = read_ok(&write(&[], &[], &extensions, &[]).unwrap());
    assert_eq!(list.extensions, extensions);
    assert_eq!(
        list.extensions[0].equivalent().unwrap().on,
        On::Port("org.tuna.extensions.Valent")
    );
    assert!(list.extensions[1].equivalent().is_none());
    let list = read_ok(&file("extensions", json!([names[0], names[0]])));
    assert_eq!(list.extensions.len(), 1);
    assert_eq!(list.refused[0].why, Why::Repeated);
}

/// The table and the manifests of Tuna's ports name the same GNOME extensions.
#[test]
fn every_port_is_in_the_table() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../share/tuna/extensions");
    let mut ports = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "toml") {
            continue;
        }
        let manifest = std::fs::read_to_string(&path).unwrap();
        let Some(line) = manifest.lines().find(|l| l.starts_with("gnome-uuid")) else {
            continue;
        };
        let id = path.file_stem().unwrap().to_str().unwrap();
        for uuid in line.split('"').skip(1).step_by(2) {
            let found = Extension::new(uuid).unwrap().equivalent();
            assert_eq!(
                found.map(|f| f.on),
                Some(On::Port(match id {
                    "org.tuna.extensions.Valent" => "org.tuna.extensions.Valent",
                    "org.tuna.extensions.BudsLink" => "org.tuna.extensions.BudsLink",
                    "org.tuna.extensions.CommandMenu" => "org.tuna.extensions.CommandMenu",
                    "org.tuna.extensions.Syncthing" => "org.tuna.extensions.Syncthing",
                    "org.tuna.extensions.Tailscale" => "org.tuna.extensions.Tailscale",
                    "org.tuna.extensions.PowerStatus" => "org.tuna.extensions.PowerStatus",
                    other => panic!("{other} is not in the table"),
                })),
                "{uuid}"
            );
        }
        // What the Extensions window asks about is asked about here too.
        let sensitive = manifest.contains("add-search-provider");
        for uuid in line.split('"').skip(1).step_by(2) {
            let found = Extension::new(uuid).unwrap().equivalent().unwrap();
            assert_eq!(!found.consent.is_empty(), sensitive, "{uuid}");
        }
        ports += 1;
    }
    assert!(ports > 0);
}

#[test]
fn a_pinned_app_is_a_launcher_name_and_never_a_path() {
    let key = |value| setting("org.gnome.shell", "favorite-apps", value);
    let list = read_ok(&file(
        "settings",
        json!([key(json!(["org.gnome.Nautilus.desktop"]))]),
    ));
    assert_eq!(list.settings.len(), 1);
    for bad in [
        "/tmp/x.desktop",
        "../x.desktop",
        "x",
        "-x.desktop",
        "<b>.desktop",
    ] {
        refused("settings", key(json!([bad])), Why::Value);
    }
}

#[test]
fn no_setting_carries_a_command() {
    assert!(KEYS.iter().all(|k| !k.schema.contains("custom-command")
        && !k.schema.contains("keybindings")
        && !k.name.starts_with("command")));
}
