//! GNOME's mobile broadband (the Network panel's WWAN section): the
//! modem devices NetworkManager lists, each enriched with its
//! ModemManager modem (signal quality, operator, SIM lock). The toggle
//! is NetworkManager's `WwanEnabled` master switch; a modem row opens
//! Mobile Network Settings, where the SIM PIN, APN and roaming controls
//! live (GNOME Settings owns those dialogs, as with 802.1X Wi-Fi).
//!
//! Absent daemons hide the tile: no modem device means no WWAN, and a
//! missing ModemManager only blanks the signal and operator lines.

pub const NM: &str = "org.freedesktop.NetworkManager";
pub const NM_PATH: &str = "/org/freedesktop/NetworkManager";
pub const PROPS: &str = "org.freedesktop.DBus.Properties";
pub const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
pub const NM_MODEM: &str = "org.freedesktop.NetworkManager.Device.Modem";
pub const CONNECTION: &str = "org.freedesktop.NetworkManager.Settings.Connection";
/// `NM_DEVICE_TYPE_MODEM`.
pub const NM_DEVICE_MODEM: u32 = 8;
/// `NM_DEVICE_STATE_ACTIVATED`.
pub const ACTIVATED: u32 = 100;

pub const MM: &str = "org.freedesktop.ModemManager1";
pub const MM_MODEM_IFACE: &str = "org.freedesktop.ModemManager1.Modem";
/// 3GPP registration: `OperatorName`/`OperatorCode` live here, not on `Modem`.
pub const MM_MODEM_3GPP_IFACE: &str = "org.freedesktop.ModemManager1.Modem.Modem3gpp";
/// `Device.Udi` values that are ModemManager modem paths start here.
pub const MM_MODEM_PREFIX: &str = "/org/freedesktop/ModemManager1/";

/// ModemManager states (`MMModemState` in `include/ModemManager-enums.h`).
pub const MM_STATE_FAILED: i32 = -1;
pub const MM_STATE_UNKNOWN: i32 = 0;
pub const MM_STATE_INITIALIZING: i32 = 1;
pub const MM_STATE_LOCKED: i32 = 2;
pub const MM_STATE_DISABLED: i32 = 3;
pub const MM_STATE_DISABLING: i32 = 4;
pub const MM_STATE_ENABLING: i32 = 5;
pub const MM_STATE_ENABLED: i32 = 6;
pub const MM_STATE_SEARCHING: i32 = 7;
pub const MM_STATE_REGISTERED: i32 = 8;
pub const MM_STATE_DISCONNECTING: i32 = 9;
pub const MM_STATE_CONNECTING: i32 = 10;
pub const MM_STATE_CONNECTED: i32 = 11;

/// SIM locks that ask for a code (`MMModemLock`).
pub const MM_LOCK_NONE: u32 = 1;
pub const MM_LOCK_SIM_PIN: u32 = 2;
pub const MM_LOCK_SIM_PUK: u32 = 4;

/// One modem: NetworkManager's device row plus its ModemManager modem.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WwanDevice {
    pub path: String,
    pub interface: String,
    /// NetworkManager device state.
    pub state: u32,
    /// ModemManager modem path from `Device.Udi` (`None` when absent).
    pub modem: Option<String>,
    /// Signal percent and whether the reading is recent.
    pub quality: Option<(u32, bool)>,
    /// `Modem3gpp.OperatorName` (empty until the 3GPP read lands).
    pub operator: String,
    pub modem_state: i32,
    /// `MMModemLock` (`UnlockRequired`).
    pub sim_lock: u32,
    /// The active connection's APN, when its settings say so.
    pub apn: Option<String>,
    /// `Device.Modem` identity: `DeviceId` and `OperatorCode` (MCCMNC).
    pub device_id: String,
    pub operator_code: String,
    /// `Device.Modem` capabilities (generic access-technology families).
    pub modem_caps: u32,
    pub current_caps: u32,
    /// `Device.Modem.Apn` fallback, used only when the gsm settings
    /// carry no APN (combined at reload finish to avoid a read race).
    pub nm_apn: Option<String>,
}

impl WwanDevice {
    pub fn connected(&self) -> bool {
        self.state == ACTIVATED
    }

    /// The row's second line: the operator while the NetworkManager
    /// device is up, its ModemManager modem is present and registered,
    /// else the modem state (a SIM lock wins over both).
    pub fn subtitle(&self) -> String {
        if let Some(lock) = sim_lock_label(self.sim_lock) {
            return lock.to_owned();
        }
        if self.modem.is_some()
            && self.connected()
            && modem_registered(self.modem_state)
            && !self.operator.is_empty()
        {
            return self.operator.clone();
        }
        modem_state_label(self.modem_state).to_owned()
    }

    pub fn icon(&self) -> &'static str {
        match self.quality {
            Some((percent, recent)) => cellular_signal_icon(percent, recent),
            None => cellular_signal_icon(0, false),
        }
    }
}

/// GNOME's modem-state line, from the `MMModemState` docs.
pub fn modem_state_label(state: i32) -> &'static str {
    match state {
        MM_STATE_FAILED => "Modem failed",
        MM_STATE_INITIALIZING => "Initializing",
        MM_STATE_LOCKED => "Locked",
        MM_STATE_DISABLED | MM_STATE_DISABLING => "Disabled",
        MM_STATE_ENABLING => "Enabling",
        MM_STATE_ENABLED => "Enabled",
        MM_STATE_SEARCHING => "Searching",
        MM_STATE_REGISTERED => "Registered",
        MM_STATE_DISCONNECTING => "Disconnecting",
        MM_STATE_CONNECTING => "Connecting",
        MM_STATE_CONNECTED => "Connected",
        _ => "Unknown",
    }
}

/// Whether the modem can carry data (registered or beyond).
pub fn modem_registered(state: i32) -> bool {
    matches!(
        state,
        MM_STATE_REGISTERED | MM_STATE_DISCONNECTING | MM_STATE_CONNECTING | MM_STATE_CONNECTED
    )
}

/// The SIM-lock line, if the modem needs a code. `UnlockRequired` is
/// `MM_MODEM_LOCK_NONE` (1) when unlocked and 0 when unknown.
pub fn sim_lock_label(lock: u32) -> Option<&'static str> {
    match lock {
        MM_LOCK_SIM_PIN => Some("SIM PIN required"),
        MM_LOCK_SIM_PUK => Some("SIM PUK required"),
        0 | MM_LOCK_NONE => None,
        _ => Some("SIM locked"),
    }
}

/// GNOME's cellular signal icon: the wireless thresholds on the
/// modem's percent, blank when the reading is stale.
pub fn cellular_signal_icon(percent: u32, recent: bool) -> &'static str {
    if !recent {
        return "network-cellular-signal-none-symbolic";
    }
    match percent {
        0..=19 => "network-cellular-signal-none-symbolic",
        20..=39 => "network-cellular-signal-weak-symbolic",
        40..=49 => "network-cellular-signal-ok-symbolic",
        50..=79 => "network-cellular-signal-good-symbolic",
        _ => "network-cellular-signal-excellent-symbolic",
    }
}

/// The tile: visible with any modem, checked with `WwanEnabled`, named
/// for the connected modem's operator.
pub struct WwanToggle {
    pub visible: bool,
    pub checked: bool,
    pub subtitle: Option<String>,
    pub icon: &'static str,
}

pub fn wwan_toggle(devices: &[WwanDevice], wwan_enabled: bool) -> WwanToggle {
    let connected = devices.iter().find(|d| d.connected());
    let first = connected.or_else(|| devices.first());
    WwanToggle {
        visible: !devices.is_empty(),
        checked: wwan_enabled,
        subtitle: first.map(|d| d.subtitle()),
        icon: first
            .map(|d| d.icon())
            .unwrap_or("network-cellular-signal-none-symbolic"),
    }
}

/// The "gsm" section's APN in a connection's settings dict.
pub fn gsm_apn<'a>(
    mut sections: impl Iterator<Item = (&'a str, glib::VariantDict)>,
) -> Option<String> {
    let (_, gsm) = sections.find(|(name, _)| *name == "gsm")?;
    gsm.lookup::<String>("apn")
        .ok()
        .flatten()
        .filter(|apn| !apn.is_empty())
}

/// The ModemManager modem behind a NetworkManager modem device: its
/// base `Device.Udi` string, which NetworkManager sets to the modem's
/// D-Bus path (`nm_modem_get_path`). Anything else (a sysfs path, an
/// empty string) means no modem.
pub fn modem_path_from_udi(udi: &str) -> Option<String> {
    if udi.starts_with(MM_MODEM_PREFIX) && udi.len() > MM_MODEM_PREFIX.len() {
        Some(udi.to_owned())
    } else {
        None
    }
}

/// `Device.Modem`'s real properties (`ModemCapabilities`,
/// `CurrentCapabilities`, `DeviceId`, `OperatorCode`, `Apn`); there is
/// no `Modem` object path on this interface.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct NmModemProps {
    pub modem_caps: u32,
    pub current_caps: u32,
    pub device_id: String,
    pub operator_code: String,
    pub apn: Option<String>,
}

pub fn parse_nm_modem(props: &glib::VariantDict) -> NmModemProps {
    let u = |k: &str| {
        props
            .lookup_value(k, None)
            .and_then(|v| v.get::<u32>())
            .unwrap_or(0)
    };
    let s = |k: &str| {
        props
            .lookup_value(k, None)
            .and_then(|v| v.get::<String>())
            .unwrap_or_default()
    };
    NmModemProps {
        modem_caps: u("ModemCapabilities"),
        current_caps: u("CurrentCapabilities"),
        device_id: s("DeviceId"),
        operator_code: s("OperatorCode"),
        apn: props
            .lookup_value("Apn", None)
            .and_then(|v| v.get::<String>())
            .filter(|a| !a.is_empty()),
    }
}

/// `Modem3gpp.OperatorName` (the registered operator's name); empty
/// while unregistered. Deliberately separate from the base `Modem`
/// read, where no such property exists.
pub fn operator_from_3gpp(props: &glib::VariantDict) -> String {
    props
        .lookup_value("OperatorName", None)
        .and_then(|v| v.get::<String>())
        .unwrap_or_default()
}

/// The base `Modem` read: state, signal quality and SIM lock. An
/// `OperatorName` on this interface would be an invented shape and is
/// ignored here (it is read from `Modem3gpp` instead).
pub fn parse_mm_modem(props: &glib::VariantDict) -> (i32, Option<(u32, bool)>, u32) {
    let state = props
        .lookup_value("State", None)
        .and_then(|v| v.get::<i32>())
        .unwrap_or(MM_STATE_UNKNOWN);
    let quality = props
        .lookup_value("SignalQuality", None)
        .and_then(|v| v.get::<(u32, bool)>());
    let lock = props
        .lookup_value("UnlockRequired", None)
        .and_then(|v| v.get::<u32>())
        .unwrap_or(0);
    (state, quality, lock)
}

/// The row's APN: the gsm settings win, `Device.Modem.Apn` fills in.
pub fn combine_apn(gsm: Option<String>, nm: Option<String>) -> Option<String> {
    gsm.or(nm)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gio::prelude::*;

    #[test]
    fn modem_states_label_like_mm_docs() {
        assert_eq!(modem_state_label(MM_STATE_FAILED), "Modem failed");
        assert_eq!(modem_state_label(MM_STATE_LOCKED), "Locked");
        assert_eq!(modem_state_label(MM_STATE_DISABLED), "Disabled");
        assert_eq!(modem_state_label(MM_STATE_SEARCHING), "Searching");
        assert_eq!(modem_state_label(MM_STATE_REGISTERED), "Registered");
        assert_eq!(modem_state_label(MM_STATE_CONNECTED), "Connected");
        assert_eq!(modem_state_label(99), "Unknown");
        assert!(modem_registered(MM_STATE_CONNECTED));
        assert!(modem_registered(MM_STATE_REGISTERED));
        assert!(!modem_registered(MM_STATE_SEARCHING));
        assert!(!modem_registered(MM_STATE_LOCKED));
    }

    #[test]
    fn sim_locks_ask_for_pin_or_puk() {
        assert_eq!(sim_lock_label(MM_LOCK_SIM_PIN), Some("SIM PIN required"));
        assert_eq!(sim_lock_label(MM_LOCK_SIM_PUK), Some("SIM PUK required"));
        assert_eq!(sim_lock_label(MM_LOCK_NONE), None);
        assert_eq!(sim_lock_label(0), None);
        assert_eq!(sim_lock_label(6), Some("SIM locked"));
    }

    #[test]
    fn cellular_icons_follow_wireless_thresholds() {
        assert_eq!(
            cellular_signal_icon(80, true),
            "network-cellular-signal-excellent-symbolic"
        );
        assert_eq!(
            cellular_signal_icon(60, true),
            "network-cellular-signal-good-symbolic"
        );
        assert_eq!(
            cellular_signal_icon(45, true),
            "network-cellular-signal-ok-symbolic"
        );
        assert_eq!(
            cellular_signal_icon(20, true),
            "network-cellular-signal-weak-symbolic"
        );
        assert_eq!(
            cellular_signal_icon(10, true),
            "network-cellular-signal-none-symbolic"
        );
        // A stale reading shows no bars, however high it was.
        assert_eq!(
            cellular_signal_icon(100, false),
            "network-cellular-signal-none-symbolic"
        );
    }

    #[test]
    fn toggle_hides_without_modems_and_names_the_operator() {
        let hidden = wwan_toggle(&[], true);
        assert!(!hidden.visible);
        let on = wwan_toggle(
            &[WwanDevice {
                state: ACTIVATED,
                modem: Some("/org/freedesktop/ModemManager1/Modem/0".into()),
                operator: "ExampleTel".into(),
                quality: Some((80, true)),
                modem_state: MM_STATE_CONNECTED,
                sim_lock: MM_LOCK_NONE,
                ..WwanDevice::default()
            }],
            true,
        );
        assert!(on.visible && on.checked);
        assert_eq!(on.subtitle.as_deref(), Some("ExampleTel"));
        assert_eq!(on.icon, "network-cellular-signal-excellent-symbolic");
        // A SIM lock wins over the operator line.
        let locked = wwan_toggle(
            &[WwanDevice {
                modem_state: MM_STATE_LOCKED,
                sim_lock: MM_LOCK_SIM_PIN,
                operator: "ExampleTel".into(),
                ..WwanDevice::default()
            }],
            true,
        );
        assert_eq!(locked.subtitle.as_deref(), Some("SIM PIN required"));
        // The master switch reads back off.
        let off = wwan_toggle(
            &[WwanDevice {
                modem_state: MM_STATE_DISABLED,
                sim_lock: MM_LOCK_NONE,
                ..WwanDevice::default()
            }],
            false,
        );
        assert!(off.visible && !off.checked);
        assert_eq!(off.subtitle.as_deref(), Some("Disabled"));
    }

    #[test]
    fn gsm_apn_comes_from_the_gsm_section() {
        let gsm = glib::VariantDict::new(None);
        gsm.insert_value("apn", &"internet.example".to_variant());
        let conn = glib::VariantDict::new(None);
        conn.insert_value("id", &"ExampleTel".to_variant());
        let apn = gsm_apn([("connection", conn), ("gsm", gsm)].into_iter());
        assert_eq!(apn.as_deref(), Some("internet.example"));
        let empty = glib::VariantDict::new(None);
        assert_eq!(gsm_apn([("ipv4", empty)].into_iter()), None);
    }

    #[test]
    fn modem_path_comes_from_device_udi() {
        // The exact official linkage: base Device.Udi is the MM path.
        assert_eq!(
            modem_path_from_udi("/org/freedesktop/ModemManager1/Modem/0").as_deref(),
            Some("/org/freedesktop/ModemManager1/Modem/0")
        );
        // Anything else means no modem behind this device.
        assert_eq!(modem_path_from_udi("/sys/devices/pci0000:00/wwan0"), None);
        assert_eq!(modem_path_from_udi(""), None);
        assert_eq!(modem_path_from_udi("/"), None);
        assert_eq!(modem_path_from_udi("/org/freedesktop/ModemManager1/"), None);
        // Interfaces queried are the official ones.
        assert_eq!(DEVICE, "org.freedesktop.NetworkManager.Device");
        assert_eq!(NM_MODEM, "org.freedesktop.NetworkManager.Device.Modem");
        assert_eq!(MM_MODEM_IFACE, "org.freedesktop.ModemManager1.Modem");
        assert_eq!(
            MM_MODEM_3GPP_IFACE,
            "org.freedesktop.ModemManager1.Modem.Modem3gpp"
        );
    }

    #[test]
    fn nm_modem_reads_real_properties_not_an_invented_path() {
        let props = glib::VariantDict::new(None);
        props.insert_value("ModemCapabilities", &4u32.to_variant());
        props.insert_value("CurrentCapabilities", &12u32.to_variant());
        props.insert_value("DeviceId", &"359762080000001".to_variant());
        props.insert_value("OperatorCode", &"310260".to_variant());
        props.insert_value("Apn", &"internet.example".to_variant());
        let parsed = parse_nm_modem(&props);
        assert_eq!(
            parsed,
            NmModemProps {
                modem_caps: 4,
                current_caps: 12,
                device_id: "359762080000001".into(),
                operator_code: "310260".into(),
                apn: Some("internet.example".into()),
            }
        );
        // An invented `Modem` on this interface is ignored: the
        // parser reads only the documented properties.
        let invented = glib::VariantDict::new(None);
        invented.insert_value(
            "Modem",
            &"/org/freedesktop/ModemManager1/Modem/0".to_variant(),
        );
        assert_eq!(parse_nm_modem(&invented), NmModemProps::default());
        // Empty APN reads as absent.
        let empty_apn = glib::VariantDict::new(None);
        empty_apn.insert_value("Apn", &"".to_variant());
        assert_eq!(parse_nm_modem(&empty_apn).apn, None);
    }

    #[test]
    fn operator_name_comes_from_modem3gpp_only() {
        let gpp = glib::VariantDict::new(None);
        gpp.insert_value("OperatorName", &"ExampleTel".to_variant());
        assert_eq!(operator_from_3gpp(&gpp), "ExampleTel");
        let missing = glib::VariantDict::new(None);
        assert_eq!(operator_from_3gpp(&missing), "");
        // The base Modem read ignores an OperatorName even if a stub
        // invents one there: state, quality and lock only.
        let modem = glib::VariantDict::new(None);
        modem.insert_value("State", &11i32.to_variant());
        modem.insert_value("SignalQuality", &(82u32, true).to_variant());
        modem.insert_value("UnlockRequired", &1u32.to_variant());
        modem.insert_value("OperatorName", &"InventedTel".to_variant());
        let (state, quality, lock) = parse_mm_modem(&modem);
        assert_eq!(state, MM_STATE_CONNECTED);
        assert_eq!(quality, Some((82, true)));
        assert_eq!(lock, MM_LOCK_NONE);
    }

    #[test]
    fn apn_prefers_gsm_settings_over_nm_modem() {
        assert_eq!(
            combine_apn(Some("gsm.example".into()), Some("nm.example".into())).as_deref(),
            Some("gsm.example")
        );
        assert_eq!(
            combine_apn(None, Some("nm.example".into())).as_deref(),
            Some("nm.example")
        );
        assert_eq!(
            combine_apn(Some("gsm.example".into()), None).as_deref(),
            Some("gsm.example")
        );
        assert_eq!(combine_apn(None, None), None);
    }

    #[test]
    fn operator_shows_only_while_registered() {
        let searching = WwanDevice {
            state: ACTIVATED,
            modem: Some("/org/freedesktop/ModemManager1/Modem/0".into()),
            operator: "ExampleTel".into(),
            modem_state: MM_STATE_SEARCHING,
            sim_lock: MM_LOCK_NONE,
            ..WwanDevice::default()
        };
        assert_eq!(searching.subtitle(), "Searching");
        let registered = WwanDevice {
            modem_state: MM_STATE_REGISTERED,
            ..searching.clone()
        };
        assert_eq!(registered.subtitle(), "ExampleTel");
        // Without the ModemManager modem the state shows even with a
        // cached operator name (ModemManager gone blanks the row).
        let gone = WwanDevice {
            modem: None,
            ..registered.clone()
        };
        assert_eq!(gone.subtitle(), "Registered");
    }
}
