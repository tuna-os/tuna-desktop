//! Mobile networks: NetworkManager's modems, with what ModemManager knows of each.

use std::collections::HashMap;

use glib::{Variant, VariantDict};

use crate::services::{Ask, Props, call};
use crate::session::{Cmd, Quick, QuickMenu, QuickRow};
use crate::words::{tr_or, trs_or};
use crate::wwan::{
    self, CONNECTION, MM, MM_MODEM_3GPP_IFACE, MM_MODEM_IFACE, NM, NM_MODEM, WwanDevice,
};

/// One modem. `device` is what NetworkManager says of every kind of device.
pub async fn read(bus: &gio::DBusConnection, path: &str, device: &Props) -> WwanDevice {
    let mut modem = WwanDevice {
        path: path.to_owned(),
        interface: device.get("Interface").unwrap_or_default(),
        state: device.get("State").unwrap_or(0),
        modem: device
            .get::<String>("Udi")
            .and_then(|udi| wwan::modem_path_from_udi(&udi)),
        ..WwanDevice::default()
    };
    if let Some(known) = Props::of(bus, NM, path, NM_MODEM).await {
        let known = wwan::parse_nm_modem(&known.0);
        modem.device_id = known.device_id;
        modem.operator_code = known.operator_code;
        modem.modem_caps = known.modem_caps;
        modem.current_caps = known.current_caps;
        modem.nm_apn = known.apn;
    }
    if let Some(at) = modem.modem.clone() {
        if let Some(base) = Props::of(bus, MM, &at, MM_MODEM_IFACE).await {
            (modem.modem_state, modem.quality, modem.sim_lock) = wwan::parse_mm_modem(&base.0);
        }
        if let Some(registered) = Props::of(bus, MM, &at, MM_MODEM_3GPP_IFACE).await {
            modem.operator = wwan::operator_from_3gpp(&registered.0);
        }
    }
    modem.apn = wwan::combine_apn(apn(bus, device).await, modem.nm_apn.clone());
    modem
}

/// The access point name in the settings of the connection in use.
async fn apn(bus: &gio::DBusConnection, device: &Props) -> Option<String> {
    let active = device.path("ActiveConnection")?;
    let iface = "org.freedesktop.NetworkManager.Connection.Active";
    let saved = Props::of(bus, NM, &active, iface)
        .await?
        .path("Connection")?;
    let settings = call(bus, NM, &saved, CONNECTION, "GetSettings", None).await?;
    let sections: HashMap<String, HashMap<String, Variant>> = settings.try_child_value(0)?.get()?;
    let sections: Vec<(String, VariantDict)> = sections
        .into_iter()
        .map(|(name, values)| {
            let dict = VariantDict::new(None);
            for (key, value) in &values {
                dict.insert_value(key, value);
            }
            (name, dict)
        })
        .collect();
    wwan::gsm_apn(sections.iter().map(|(n, d)| (n.as_str(), d.clone())))
}

/// The toggle, when there is a modem.
pub fn quick(modems: &[WwanDevice], on: bool) -> Option<Quick> {
    let toggle = wwan::wwan_toggle(modems, on);
    let row = |d: &WwanDevice| {
        let name = match (d.operator.is_empty(), d.interface.is_empty()) {
            (false, _) => d.operator.clone(),
            (true, false) => d.interface.clone(),
            (true, true) => "Modem".to_owned(),
        };
        let state = d.subtitle();
        let more = d.apn.iter().cloned();
        let more = Some(state).filter(|s| *s != name).into_iter().chain(more);
        let label: Vec<String> = [name].into_iter().chain(more).collect();
        QuickRow {
            icon: d.icon().into(),
            label: label.join(" — "),
            checked: d.connected(),
            cmd: Some(Cmd::Ask(Ask::Settings("wwan"))),
            ..QuickRow::default()
        }
    };
    toggle.visible.then(|| Quick {
        key: "mobile",
        title: trs_or("Mobile Connections", "Mobile Network"),
        subtitle: toggle.subtitle,
        icon: toggle.icon.into(),
        on: toggle.checked,
        cmd: Cmd::Ask(Ask::Mobile(!toggle.checked)),
        menu: Some(QuickMenu {
            icon: "network-cellular-signal-excellent-symbolic".into(),
            title: tr_or("Mobile Connections", "Mobile Network"),
            rows: modems.iter().map(row).collect(),
            settings: Some((
                trs_or("Mobile Broadband Settings", "Mobile Network Settings"),
                "wwan",
            )),
            ..QuickMenu::default()
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_modem_gets_a_toggle_named_for_its_operator() {
        assert!(quick(&[], true).is_none());
        let modem = WwanDevice {
            state: wwan::ACTIVATED,
            modem: Some("/org/freedesktop/ModemManager1/Modem/0".into()),
            modem_state: wwan::MM_STATE_CONNECTED,
            operator: "Example".into(),
            quality: Some((85, true)),
            apn: Some("internet".into()),
            ..WwanDevice::default()
        };
        let q = quick(&[modem], true).unwrap();
        assert_eq!(q.subtitle.as_deref(), Some("Example"));
        assert_eq!(q.icon, "network-cellular-signal-excellent-symbolic");
        assert_eq!(q.cmd, Cmd::Ask(Ask::Mobile(false)));
        let row = &q.menu.unwrap().rows[0];
        assert_eq!(
            (row.label.as_str(), row.checked),
            ("Example — internet", true)
        );
    }

    #[test]
    fn a_locked_sim_says_so() {
        let modem = WwanDevice {
            interface: "wwan0".into(),
            sim_lock: wwan::MM_LOCK_SIM_PIN,
            ..WwanDevice::default()
        };
        let q = quick(&[modem], false).unwrap();
        assert_eq!(q.subtitle.as_deref(), Some("SIM PIN required"));
        assert_eq!(
            q.menu.unwrap().rows[0].label,
            "wwan0 — SIM PIN required".to_owned()
        );
        assert!(!q.on);
    }
}
