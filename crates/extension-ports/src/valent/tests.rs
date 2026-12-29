use super::*;
use tuna_extension::protocol::MenuItemKind;

fn action(enabled: bool) -> Action {
    Action {
        enabled,
        param: String::new(),
        state: None,
    }
}

fn battery(percentage: f64, charging: bool) -> Action {
    let dict = glib::VariantDict::new(None);
    dict.insert("charging", charging);
    dict.insert("percentage", percentage);
    dict.insert("icon-name", "battery-good-symbolic");
    dict.insert("is-present", true);
    Action {
        enabled: true,
        param: String::new(),
        state: Some(dict.end()),
    }
}

/// The owner's proof scenario: a phone connected at 64% and charging,
/// a tablet paired but disconnected.
fn devices() -> Vec<Device> {
    let mut actions = BTreeMap::new();
    actions.insert("battery.state".into(), battery(64.0, true));
    for name in [
        "findmyphone.ring",
        "share.uris",
        "clipboard.push",
        "sms.sync",
        "sftp.browse",
        "ping.ping",
    ] {
        actions.insert(name.into(), action(true));
    }
    vec![
        Device {
            path: "/ca/andyholmes/Valent/Device/tablet".into(),
            id: "tablet".into(),
            name: "Galaxy Tab".into(),
            icon_name: "tablet-symbolic".into(),
            state: STATE_PAIRED,
            actions: BTreeMap::new(),
        },
        Device {
            path: "/ca/andyholmes/Valent/Device/phone".into(),
            id: "phone".into(),
            name: "Pixel 8".into(),
            icon_name: "phone-symbolic".into(),
            state: STATE_PAIRED | STATE_CONNECTED,
            actions,
        },
        Device {
            path: "/ca/andyholmes/Valent/Device/stranger".into(),
            id: "stranger".into(),
            name: "Unpaired".into(),
            icon_name: "phone-symbolic".into(),
            state: STATE_CONNECTED,
            actions: BTreeMap::new(),
        },
    ]
}

fn items(request: &Request) -> &[MenuItem] {
    match request {
        Request::SetToggle { items, .. } => items,
        _ => panic!("not a toggle"),
    }
}

#[test]
fn subtitles_follow_the_service_and_connections() {
    let list = devices();
    assert_eq!(subtitle(false, &list), "Off");
    assert_eq!(subtitle(true, &list), "Pixel 8");
    assert_eq!(subtitle(true, &list[..1]), "Disconnected");
    let mut two = list.clone();
    two[0].state |= STATE_CONNECTED;
    assert_eq!(subtitle(true, &two), "2 Connected");
}

#[test]
fn battery_rows_show_level_icon_and_charging() {
    let b = Battery::from_state(&battery(64.0, true).state.unwrap()).unwrap();
    assert_eq!(b.label(), "64% (charging)");
    assert_eq!(b.icon_name(), "battery-level-60-charging-symbolic");
    let full = Battery {
        charging: true,
        percentage: 100.0,
        present: true,
    };
    assert_eq!(full.icon_name(), "battery-level-100-charged-symbolic");
    let low = Battery {
        charging: false,
        percentage: 7.0,
        present: true,
    };
    assert_eq!(
        (low.label(), low.icon_name()),
        ("7%".into(), "battery-level-0-symbolic".into())
    );
}

#[test]
fn the_menu_lists_paired_devices_actions_and_footer() {
    let request = toggle(true, &devices(), TUNA.icon);
    let rows = items(&request);
    let labels: Vec<(&str, &str, &str)> = rows
        .iter()
        .map(|i| (i.label.as_str(), i.detail.as_str(), i.icon.as_str()))
        .collect();
    assert_eq!(
        labels,
        vec![
            ("Pixel 8", "64% (charging)", "phone-symbolic"),
            ("Ring", "", "audio-volume-high-symbolic"),
            ("Send Files…", "", "document-send-symbolic"),
            ("Share Clipboard", "", "edit-paste-symbolic"),
            ("Messages", "", "mail-unread-symbolic"),
            ("Browse Files", "", "folder-remote-symbolic"),
            ("Ping", "", "dialog-information-symbolic"),
            ("Galaxy Tab", "Disconnected", "tablet-symbolic"),
            ("", "", ""),
            ("Pair New Device…", "", "list-add-symbolic"),
            ("Valent Settings", "", "emblem-system-symbolic"),
        ]
    );
    assert_eq!(rows[0].detail_icon, "battery-level-60-charging-symbolic");
    assert_eq!(rows[8].kind, MenuItemKind::Separator);
    match &request {
        Request::SetToggle {
            title,
            subtitle,
            active,
            ..
        } => {
            assert_eq!(
                (title.as_str(), subtitle.as_str(), *active),
                ("Valent", "Pixel 8", true)
            );
        }
        _ => unreachable!(),
    }
}

#[test]
fn disabled_actions_are_not_offered() {
    let mut list = devices();
    list[1].actions.insert("sftp.browse".into(), action(false));
    list[1].actions.remove("sms.sync");
    let request = toggle(true, &list, TUNA.icon);
    let labels: Vec<&str> = items(&request).iter().map(|i| i.label.as_str()).collect();
    assert!(!labels.contains(&"Browse Files"));
    assert!(!labels.contains(&"Messages"));
    assert!(labels.contains(&"Ring"));
}

#[test]
fn off_and_empty_states_say_so() {
    let off = toggle(false, &devices(), TUNA.icon);
    assert_eq!(items(&off)[0].label, "Turn on to connect to devices");
    let empty = toggle(true, &[], TUNA.icon);
    assert_eq!(items(&empty)[0].label, "No available or connected devices");
    assert!(matches!(off, Request::SetToggle { active: false, .. }));
}

#[test]
fn commands_reach_the_right_device_and_app_actions() {
    let list = devices();
    // Listed order: Pixel 8 (connected) is 0, Galaxy Tab is 1.
    assert_eq!(
        command(&list, "dev0:ring"),
        Some(Command::Device {
            path: "/ca/andyholmes/Valent/Device/phone".into(),
            action: "findmyphone.ring"
        })
    );
    assert_eq!(
        command(&list, "dev0:share"),
        Some(Command::App {
            action: "share-dialog",
            param: None
        })
    );
    assert_eq!(
        command(&list, "dev0:messages"),
        Some(Command::App {
            action: "messages-window",
            param: None
        })
    );
    assert_eq!(
        command(&list, "dev1:open"),
        Some(Command::App {
            action: "window",
            param: Some("tablet".into())
        })
    );
    assert_eq!(
        command(&list, PAIR_ITEM),
        Some(Command::App {
            action: "window",
            param: Some("main".into())
        })
    );
    assert_eq!(
        command(&list, "dev1:ring"),
        None,
        "a disconnected device offers nothing"
    );
    assert_eq!(command(&list, "dev9:ring"), None);
    assert_eq!(command(&list, "bogus"), None);
}

#[test]
fn many_devices_stay_within_the_menu_limit() {
    let base = devices();
    let many: Vec<Device> = (0..10)
        .map(|i| Device {
            path: format!("{}{i}", base[1].path),
            id: format!("p{i}"),
            ..base[1].clone()
        })
        .collect();
    let request = toggle(true, &many, TUNA.icon);
    assert!(items(&request).len() <= MAX_MENU_ITEMS);
    assert_eq!(items(&request).last().unwrap().label, "Valent Settings");
}

#[test]
fn parses_valents_object_manager_and_actions() {
    let props = glib::VariantDict::new(None);
    props.insert("Id", "phone");
    props.insert("Name", "Pixel 8");
    props.insert("IconName", "phone-symbolic");
    props.insert("State", 3u32);
    let mut ifaces = BTreeMap::new();
    ifaces.insert(DEVICE_IFACE.to_string(), props);
    let mut objects = BTreeMap::new();
    objects.insert(
        glib::variant::ObjectPath::try_from("/ca/andyholmes/Valent/Device/phone".to_string())
            .unwrap(),
        ifaces,
    );
    let reply = (objects,).to_variant();
    let parsed = parse_devices(&reply);
    assert_eq!(parsed.len(), 1);
    assert_eq!(
        (
            parsed[0].id.as_str(),
            parsed[0].connected(),
            parsed[0].paired()
        ),
        ("phone", true, true)
    );

    let described = glib::Variant::parse(
        None,
        "({'battery.state': (true, signature '', [<{'charging': <true>, 'percentage': <64.0>, \
         'icon-name': <'battery-good-symbolic'>, 'is-present': <true>}>]), \
         'ping.ping': (false, signature '', @av [])},)",
    )
    .unwrap();
    let actions = parse_actions(&described);
    assert!(actions["battery.state"].enabled);
    assert!(!actions["ping.ping"].enabled);
    let device = Device {
        actions,
        ..parsed[0].clone()
    };
    assert_eq!(device.battery().unwrap().label(), "64% (charging)");
}

#[test]
fn manifest_parses() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../share/tuna/extensions/org.tuna.extensions.Valent.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    let m = tuna_extension::Manifest::parse(&text, &path, true).unwrap();
    assert_eq!(m.id, "org.tuna.extensions.Valent");
    assert!(m.gnome_uuids.contains(&"valent@andyholmes.ca".to_string()));
    assert!(m
        .gnome_uuids
        .contains(&"gsconnect@andyholmes.github.io".to_string()));
}

#[test]
fn tunas_build_is_driven_before_upstreams() {
    let all = |_: &App| true;
    let none = |_: &App| false;
    assert_eq!(choose(all, all), Some(TUNA));
    // Only upstream's runs: drive it, even with Tuna's installed.
    assert_eq!(choose(|a: &App| *a == UPSTREAM, all), Some(UPSTREAM));
    // Neither runs: the tile starts the first installed one.
    assert_eq!(choose(none, |a: &App| *a == UPSTREAM), Some(UPSTREAM));
    assert_eq!(choose(none, all), Some(TUNA));
    assert_eq!(choose(none, none), None);
}

#[test]
fn both_builds_share_the_api_but_not_the_name() {
    assert_ne!(TUNA.bus_name, UPSTREAM.bus_name);
    for app in APPS {
        // The object path is the bus name as GApplication derives it.
        assert_eq!(
            app.object_path,
            format!("/{}", app.bus_name.replace('.', "/"))
        );
        assert_eq!(app.desktop_file, format!("{}.desktop", app.bus_name));
        assert_eq!(app.icon, format!("{}-symbolic", app.bus_name));
        assert!(valid_icon_name(app.icon));
    }
}

#[test]
fn start_passes_the_platform_data_unboxed() {
    assert_eq!(start_args().type_().as_str(), "(a{sv})");
}
