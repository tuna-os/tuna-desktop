use super::*;
use tuna_extension::protocol::MenuItemKind;

fn action(enabled: bool, param: &str, state: Option<glib::Variant>) -> Action {
    Action {
        enabled,
        param: param.into(),
        state,
    }
}

fn phone(name: &str, path: &str, battery: Option<(bool, i32)>) -> Device {
    let mut actions = BTreeMap::new();
    actions.insert("ring".into(), action(true, "", None));
    actions.insert("ping".into(), action(true, "s", None));
    actions.insert("mount".into(), action(false, "", None));
    actions.insert("share".into(), action(true, "", None));
    if let Some((charging, level)) = battery {
        actions.insert(
            "battery".into(),
            action(
                true,
                "",
                Some((charging, "battery-good-symbolic".to_string(), level, 3600).to_variant()),
            ),
        );
    }
    Device {
        path: path.into(),
        name: name.into(),
        connected: true,
        paired: true,
        actions,
    }
}

fn items(r: &Request) -> (bool, String, Vec<MenuItem>) {
    match r {
        Request::SetToggle {
            active,
            subtitle,
            items,
            ..
        } => (*active, subtitle.clone(), items.clone()),
        other => panic!("{other:?}"),
    }
}

#[test]
fn no_devices() {
    let (active, subtitle, items) = items(&toggle(true, &[], ICON));
    assert!(active);
    assert_eq!(subtitle, "");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].id, SETTINGS_ITEM);
}

#[test]
fn one_device_shows_its_name_battery_and_enabled_actions() {
    let devices = [phone("Pixel", "/d/a", Some((false, 80)))];
    let (_, subtitle, items) = items(&toggle(true, &devices, ICON));
    assert_eq!(subtitle, "Pixel");
    assert_eq!(items[0].kind, MenuItemKind::Header);
    assert_eq!(items[0].label, "Pixel · 80%");
    let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
    // Browse Files is disabled on this device.
    assert_eq!(
        ids,
        [
            "",
            "dev0:ring",
            "dev0:ping",
            "dev0:share",
            "",
            SETTINGS_ITEM
        ]
    );
}

#[test]
fn two_devices_count_and_unpaired_ones_hide() {
    let mut stranger = phone("Stranger", "/d/z", None);
    stranger.paired = false;
    let devices = [
        phone("Tablet", "/d/b", Some((true, 40))),
        phone("Pixel", "/d/a", None),
        stranger,
    ];
    let (_, subtitle, items) = items(&toggle(true, &devices, ICON));
    assert_eq!(subtitle, "2 Connected");
    let headers: Vec<&str> = items
        .iter()
        .filter(|i| i.kind == MenuItemKind::Header)
        .map(|i| i.label.as_str())
        .collect();
    assert_eq!(headers, ["Pixel", "Tablet · 40% (charging)"]);
    assert_eq!(parse_item_id("dev1:ring"), Some((1, "ring")));
    assert_eq!(shown(&devices)[1].name, "Tablet");
}

#[test]
fn disabled_service_shows_no_devices() {
    let devices = [phone("Pixel", "/d/a", None)];
    let (active, subtitle, items) = items(&toggle(false, &devices, ICON));
    assert!(!active);
    assert_eq!(subtitle, "");
    assert_eq!(items.len(), 1);
}

#[test]
fn many_devices_stay_within_the_menu_limit() {
    let devices: Vec<Device> = (0..20)
        .map(|i| phone(&format!("P{i:02}"), &format!("/d/{i}"), None))
        .collect();
    let (_, _, items) = items(&toggle(true, &devices, ICON));
    assert!(items.len() <= MAX_MENU_ITEMS);
    assert_eq!(items.last().map(|i| i.id.as_str()), Some(SETTINGS_ITEM));
}

#[test]
fn battery_state_parsing() {
    let ok = (
        true,
        "battery-full-charging-symbolic".to_string(),
        99i32,
        0i32,
    )
        .to_variant();
    assert_eq!(
        Battery::from_state(&ok),
        Some(Battery {
            charging: true,
            level: 99
        })
    );
    assert_eq!(Battery::from_state(&"nope".to_variant()), None);
    let mut d = phone("P", "/d", Some((false, -1)));
    assert_eq!(header(&d), "P", "unknown level hides the percentage");
    d.actions.remove("battery");
    assert_eq!(header(&d), "P");
}

#[test]
fn parses_daemon_replies() {
    let objects = glib::Variant::parse(
        None,
        "({objectpath '/org/gnome/Shell/Extensions/GSConnect/Device/abc': \
          {'org.gnome.Shell.Extensions.GSConnect.Device': \
            {'Name': <'Pixel'>, 'Connected': <true>, 'Paired': <true>, 'Type': <'phone'>}}, \
          objectpath '/org/gnome/Shell/Extensions/GSConnect': \
          {'org.freedesktop.Application': @a{sv} {}}},)",
    )
    .unwrap();
    let devices = parse_devices(&objects);
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].name, "Pixel");
    assert!(devices[0].connected && devices[0].paired);
    let actions = glib::Variant::parse(
        None,
        "({'ring': (true, signature '', @av []), \
           'battery': (true, signature '', [<(false, 'battery-good-symbolic', 55, 0)>])},)",
    )
    .unwrap();
    let actions = parse_actions(&actions);
    assert!(actions["ring"].enabled);
    let d = Device {
        actions,
        ..devices[0].clone()
    };
    assert_eq!(d.battery().map(|b| b.level), Some(55));
    assert_eq!(d.params("ring"), Some(Vec::new()));
    assert_eq!(d.params("share"), None);
}

#[test]
fn manifest_parses() {
    let path = std::path::Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../share/tuna/extensions/org.tuna.extensions.GSConnect.toml"
    ));
    let text = std::fs::read_to_string(path).unwrap();
    let m = tuna_extension::Manifest::parse(&text, path, true).unwrap();
    assert_eq!(m.id, "org.tuna.extensions.GSConnect");
    assert_eq!(m.gnome_uuids, ["gsconnect@andyholmes.github.io"]);
    assert!(m.exec.ends_with("tuna-ext-gsconnect"));
}

#[test]
fn icon_falls_back_when_not_installed() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(pick_icon(&[dir.path()]), FALLBACK_ICON);
    let apps = dir.path().join("icons/hicolor/scalable/apps");
    std::fs::create_dir_all(&apps).unwrap();
    std::fs::write(apps.join(format!("{ICON}.svg")), "<svg/>").unwrap();
    assert_eq!(pick_icon(&[dir.path()]), ICON);
}

/// A fake daemon on a private bus: devices come from its object
/// manager, and a menu row reaches its `org.gtk.Actions.Activate`.
mod live_bus {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    const XML: &str = r#"<node>
      <interface name="org.freedesktop.DBus.ObjectManager">
        <method name="GetManagedObjects"><arg type="a{oa{sa{sv}}}" direction="out"/></method>
      </interface>
      <interface name="org.gtk.Actions">
        <method name="DescribeAll"><arg type="a{s(bgav)}" direction="out"/></method>
        <method name="Activate">
          <arg type="s" direction="in"/><arg type="av" direction="in"/><arg type="a{sv}" direction="in"/>
        </method>
      </interface>
    </node>"#;

    fn private_bus() -> Option<(String, std::process::Child)> {
        let mut child = std::process::Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok()?;
        let stdout = child.stdout.take()?;
        let mut line = String::new();
        use std::io::BufRead;
        std::io::BufReader::new(stdout).read_line(&mut line).ok()?;
        if line.trim().is_empty() {
            let _ = child.kill();
            return None;
        }
        Some((line.trim().to_owned(), child))
    }

    fn connect(address: &str) -> gio::DBusConnection {
        gio::DBusConnection::for_address_sync(
            address,
            gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
            None,
            gio::Cancellable::NONE,
        )
        .unwrap()
    }

    #[test]
    fn devices_and_actions_over_a_private_bus() {
        let Some((address, mut daemon)) = private_bus() else {
            eprintln!("SKIP gsconnect live bus test: no usable dbus-daemon on PATH");
            return;
        };
        let activated: Arc<Mutex<Vec<String>>> = Arc::default();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let server_address = address.clone();
        let seen = activated.clone();
        std::thread::spawn(move || {
            let context = glib::MainContext::new();
            let _guard = context.acquire().unwrap();
            context
                .with_thread_default(|| {
                    let conn = connect(&server_address);
                    let node = gio::DBusNodeInfo::for_xml(XML).unwrap();
                    for (path, iface) in [
                        (OBJECT_PATH, "org.freedesktop.DBus.ObjectManager"),
                        ("/org/gnome/Shell/Extensions/GSConnect/Device/abc", "org.gtk.Actions"),
                    ] {
                        let seen = seen.clone();
                        let info = node.lookup_interface(iface).unwrap();
                        let _ = conn
                            .register_object(path, &info)
                            .method_call(move |_, _, _, _, method, params, invocation| {
                                match method {
                                    "GetManagedObjects" => invocation.return_value(Some(
                                        &glib::Variant::parse(
                                            None,
                                            "({objectpath '/org/gnome/Shell/Extensions/GSConnect/Device/abc': \
                                              {'org.gnome.Shell.Extensions.GSConnect.Device': \
                                              {'Name': <'Pixel'>, 'Connected': <true>, 'Paired': <true>}}},)",
                                        )
                                        .unwrap(),
                                    )),
                                    "DescribeAll" => invocation.return_value(Some(
                                        &glib::Variant::parse(
                                            None,
                                            "({'ring': (true, signature '', @av []), \
                                               'ping': (true, signature 's', @av [])},)",
                                        )
                                        .unwrap(),
                                    )),
                                    _ => {
                                        let name = params.child_value(0).str().unwrap_or("").to_owned();
                                        let args = params.child_value(1).n_children();
                                        seen.lock().unwrap().push(format!("{name}/{args}"));
                                        invocation.return_value(None);
                                    }
                                }
                            })
                            .build()
                            .unwrap();
                    }
                    conn.call_sync(
                        Some("org.freedesktop.DBus"),
                        "/org/freedesktop/DBus",
                        "org.freedesktop.DBus",
                        "RequestName",
                        Some(&(BUS_NAME, 0u32).to_variant()),
                        None,
                        gio::DBusCallFlags::NONE,
                        3000,
                        gio::Cancellable::NONE,
                    )
                    .unwrap();
                    ready_tx.send(()).unwrap();
                    let main_loop = glib::MainLoop::new(Some(&context), false);
                    main_loop.run();
                })
                .unwrap();
        });
        ready_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let client = connect(&address);
        assert!(daemon_available(&client));
        let devices = fetch_devices(&client);
        assert_eq!(devices.len(), 1);
        let (_, subtitle, items) = items(&toggle(true, &devices, ICON));
        assert_eq!(subtitle, "Pixel");
        assert!(items.iter().any(|i| i.id == "dev0:ring"));
        let device = shown(&devices)[0];
        activate_action(
            &client,
            &device.path,
            "ring",
            device.params("ring").unwrap(),
        )
        .unwrap();
        activate_action(
            &client,
            &device.path,
            "ping",
            device.params("ping").unwrap(),
        )
        .unwrap();
        assert_eq!(*activated.lock().unwrap(), ["ring/0", "ping/1"]);
        let _ = daemon.kill();
        let _ = daemon.wait();
    }
}
