//! The D-Bus side of [`crate::audio_selection`]'s dialog. No GTK in here.

use std::rc::Rc;

use gio::prelude::*;

pub const NAME: &str = "org.gnome.Shell.AudioDeviceSelection";
pub const PATH: &str = "/org/gnome/Shell/AudioDeviceSelection";
const XML: &str = r#"<node>
  <interface name="org.gnome.Shell.AudioDeviceSelection">
    <method name="Open">
      <arg name="devices" direction="in" type="as"/>
    </method>
    <method name="Close">
    </method>
    <signal name="DeviceSelected">
      <arg name="device" type="s"/>
    </signal>
  </interface>
</node>"#;

/// One selectable device, in GNOME's order (`AudioDevice`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Device {
    Headphones,
    Headset,
    Microphone,
}

impl Device {
    const ALL: [Device; 3] = [Device::Headphones, Device::Headset, Device::Microphone];

    /// The name gsd sends and receives back.
    pub fn name(self) -> &'static str {
        match self {
            Device::Headphones => "headphones",
            Device::Headset => "headset",
            Device::Microphone => "microphone",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Device::Headphones => "Headphones",
            Device::Headset => "Headset",
            Device::Microphone => "Microphone",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Device::Headphones => "audio-headphones-symbolic",
            Device::Headset => "audio-headset-symbolic",
            Device::Microphone => "audio-input-microphone-symbolic",
        }
    }
}

/// The devices a request offers, deduplicated in GNOME's order; `None`
/// when fewer than two are known ("Too few devices for a selection").
/// Names match case-insensitively, as `AudioDevice[n.toUpperCase()]`.
pub fn choices(names: &[String]) -> Option<Vec<Device>> {
    let chosen: Vec<Device> = Device::ALL
        .into_iter()
        .filter(|device| names.iter().any(|n| n.eq_ignore_ascii_case(device.name())))
        .collect();
    (chosen.len() >= 2).then_some(chosen)
}

/// The dialog, whoever draws it.
pub trait Selection {
    /// The service is on this connection, which `DeviceSelected` goes over.
    fn connected(&self, conn: &gio::DBusConnection);
    fn is_open(&self) -> bool;
    /// `caller` alone receives `DeviceSelected`.
    fn open(&self, devices: &[Device], caller: String);
    fn close(&self);
}

/// Tell the caller of `Open` what was chosen.
pub fn selected(conn: &gio::DBusConnection, caller: &str, device: Device) {
    let _ = conn.emit_signal(
        Some(caller),
        PATH,
        NAME,
        "DeviceSelected",
        Some(&(device.name(),).to_variant()),
    );
}

/// Own `org.gnome.Shell.AudioDeviceSelection` for `dialog` (GNOME replaces an
/// earlier owner).
pub fn serve(dialog: Rc<dyn Selection>) {
    let Some(info) = gio::DBusNodeInfo::for_xml(XML)
        .ok()
        .and_then(|node| node.lookup_interface(NAME))
    else {
        eprintln!("tuna-shell-gtk: audio device selection interface did not parse");
        return;
    };
    // Held for the session: an OwnerId releases nothing when it drops.
    let _ = gio::bus_own_name(
        gio::BusType::Session,
        NAME,
        gio::BusNameOwnerFlags::REPLACE,
        move |conn, _| {
            dialog.connected(&conn);
            let me = dialog.clone();
            let registered = conn
                .register_object(PATH, &info)
                .method_call(
                    move |_, sender, _, _, method, params, invocation| match method {
                        "Open" => {
                            let names = params.get::<(Vec<String>,)>().map(|(n,)| n);
                            if let (false, Some(devices)) =
                                (me.is_open(), names.as_deref().and_then(choices))
                            {
                                me.open(&devices, sender.unwrap_or_default().to_owned());
                            }
                            invocation.return_value(None);
                        }
                        "Close" => {
                            me.close();
                            invocation.return_value(None);
                        }
                        _ => invocation
                            .return_dbus_error("org.freedesktop.DBus.Error.UnknownMethod", method),
                    },
                )
                .build();
            if let Err(e) = registered {
                eprintln!("tuna-shell-gtk: audio device selection object: {e}");
            }
        },
        |_, _| {},
        |_, _| eprintln!("tuna-shell-gtk: {NAME} is owned elsewhere"),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|n| (*n).to_owned()).collect()
    }

    #[test]
    fn choices_follow_gnome_order_and_need_two_devices() {
        assert_eq!(
            choices(&names(&["microphone", "headphones", "headset"])),
            Some(vec![
                Device::Headphones,
                Device::Headset,
                Device::Microphone
            ])
        );
        assert_eq!(
            choices(&names(&["headset", "MICROPHONE"])),
            Some(vec![Device::Headset, Device::Microphone])
        );
        // "Too few devices for a selection": nothing opens.
        assert_eq!(choices(&names(&["headphones"])), None);
        assert_eq!(choices(&names(&["headphones", "headphones"])), None);
        assert_eq!(choices(&names(&["headphones", "speaker"])), None);
        assert_eq!(choices(&[]), None);
    }

    #[test]
    fn devices_round_trip_gsd_names_labels_and_icons() {
        // gsd-media-keys-manager.c audio_selection_choices and
        // audioDeviceSelection.js labels and icons.
        assert_eq!(Device::Headphones.name(), "headphones");
        assert_eq!(Device::Headset.name(), "headset");
        assert_eq!(Device::Microphone.name(), "microphone");
        assert_eq!(Device::Headset.label(), "Headset");
        assert_eq!(Device::Microphone.icon(), "audio-input-microphone-symbolic");
        let node = gio::DBusNodeInfo::for_xml(XML).unwrap();
        let iface = node.lookup_interface(NAME).unwrap();
        assert!(iface.lookup_method("Open").is_some());
        assert!(iface.lookup_method("Close").is_some());
        assert!(iface.lookup_signal("DeviceSelected").is_some());
    }
}
