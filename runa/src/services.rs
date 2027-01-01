//! What the system can do for quick settings: networks, Bluetooth, sound, the
//! backlight and the power mode.
//!
//! Each daemon has a task on the session thread that reads its whole state
//! when it says something changed. What the state means (which networks are
//! listed, what a click does, which icon shows) is the GTK shell's own code.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gio::prelude::*;
use glib::Variant;
use glib::variant::ObjectPath;

use tuna_shell_control::gsettings::settings;

use crate::audio_filter::{self, Filters};
use crate::audio_state::{AudioState, Output, Snapshot};
use crate::commands::settings_panel;
use crate::extras::Extra;
use crate::indicators::{Place, Status};
use crate::keybindings;
use crate::logic::{
    self, AccessPoint, BtDevice, WifiNetwork, WifiSecurity, WiredAction, WiredConnection,
    WiredDevice, WiredRow,
};
use crate::privacy_enforcer::Enforcer;
use crate::session::{Cmd, Level, Quick, QuickMenu, QuickRow};
use crate::shortcuts::Change;
use crate::sound_feedback::{self, Stream};
use crate::words::{fill, ntr, ptr, ptrs, tr, trs, trs_or};
use crate::wwan::{self, WwanDevice};
use crate::{audio_devices, mic_tuning, mobile, speaker_tuning};

// What the shared files look for here.
pub use crate::light::{BrightnessStep, raise_legacy_backlight};

pub const PROPS: &str = "org.freedesktop.DBus.Properties";
const NM: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const NM_DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const NM_WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const NM_AP: &str = "org.freedesktop.NetworkManager.AccessPoint";
const NM_AP_PREFIX: &str = "/org/freedesktop/NetworkManager/AccessPoint/";
const NM_ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const NM_CONNECTION: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const BLUEZ: &str = "org.bluez";
const BT_ADAPTER: &str = "org.bluez.Adapter1";
const BT_DEVICE: &str = "org.bluez.Device1";
/// Name (and interface) and path of power-profiles-daemon, new and old.
const POWER: [(&str, &str); 2] = [
    (
        "org.freedesktop.UPower.PowerProfiles",
        "/org/freedesktop/UPower/PowerProfiles",
    ),
    ("net.hadess.PowerProfiles", "/net/hadess/PowerProfiles"),
];
/// Of the sound settings.
const LOUDER: &str = "allow-volume-above-100-percent";
/// `wpctl`'s and `pw-cli`'s words for the devices in use.
const SINK: &str = "@DEFAULT_AUDIO_SINK@";
const SOURCE: &str = "@DEFAULT_AUDIO_SOURCE@";
/// Signals come in bursts; one read answers all of them.
const SETTLE: Duration = Duration::from_millis(120);
const TIMEOUT_MS: i32 = 2000;
/// How often networks are looked for while the Wi-Fi menu is open, as in GNOME.
const WIFI_SCAN: Duration = Duration::from_secs(15);

/// What a surface asks of a service.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    Wifi(bool),
    /// The Wi-Fi menu opened or closed. Networks are looked for while it is open.
    WifiMenu(bool),
    WifiJoin(WifiNetwork),
    /// A click on the wired toggle.
    Wired,
    WiredDo(String, WiredAction),
    Bluetooth(bool),
    /// A device's object path, and whether to connect it.
    BluetoothDevice(String, bool),
    Mobile(bool),
    /// A click on the power mode toggle.
    PowerMode,
    PowerProfile(&'static str),
    Volume(f64),
    Mute(bool),
    Microphone(f64),
    MuteMicrophone(bool),
    AudioOutput(Output),
    AudioInput(Output),
    Brightness(f64),
    /// Something `extras.rs` does.
    Extra(Extra),
    /// A panel of Settings.
    Settings(&'static str),
}

#[derive(Default, PartialEq)]
struct Network {
    wifi: Option<Wifi>,
    wired: Vec<WiredDevice>,
    mobile: Vec<WwanDevice>,
    mobile_on: bool,
    connectivity: u32,
    /// NetworkManager is there and has no primary connection.
    offline: bool,
}

#[derive(PartialEq)]
struct Wifi {
    device: String,
    enabled: bool,
    networks: Vec<WifiNetwork>,
    /// Whether `networks` holds every access point, or just the active one.
    listed: bool,
}

#[derive(PartialEq)]
struct Bluetooth {
    adapter: String,
    powered: bool,
    devices: Vec<BtDevice>,
}

struct Power {
    name: &'static str,
    path: &'static str,
    profile: String,
}

pub struct Backlight {
    pub name: String,
    max: u32,
    pub floor: u32,
    pub now: u32,
}

#[derive(Default)]
struct State {
    network: Network,
    bluetooth: Option<Bluetooth>,
    power: Option<Power>,
    backlight: Option<Backlight>,
    audio: AudioState,
    sound: Snapshot,
}

pub struct Services {
    bus: RefCell<Option<gio::DBusConnection>>,
    state: RefCell<State>,
    changed: Box<dyn Fn()>,
    sound: Option<gio::Settings>,
    shell: Option<gio::Settings>,
    /// The names of sound outputs, and which are hidden.
    devices: Option<gio::Settings>,
    /// The newest value for each slider while an older one is being set.
    volume: Slide,
    microphone: Slide,
    brightness: Slide,
    /// The microphone, camera and sound switches of Settings. Set once this exists.
    privacy: OnceCell<Rc<Enforcer>>,
    /// What sound goes through on its way to a device.
    filters: Filters,
    /// The compressor's plugin, when it is installed.
    speaker_library: OnceCell<Option<PathBuf>>,
    microphone_library: OnceCell<Option<PathBuf>>,
    /// The filters of microphones, by name.
    microphone_filters: RefCell<Vec<String>>,
    /// Looks for networks again. There while the Wi-Fi menu is open, which needs every access point.
    wifi_scan: RefCell<Option<glib::SourceId>>,
}

#[derive(Default)]
struct Slide {
    next: Cell<Option<f64>>,
    busy: Cell<bool>,
    /// The pointer or key that moved it is done.
    let_go: Cell<bool>,
}

impl Services {
    /// Starts watching. `changed` runs whenever [`Self::quick`] may differ.
    pub fn start(
        sound: Option<gio::Settings>,
        shell: Option<gio::Settings>,
        changed: impl Fn() + 'static,
    ) -> Rc<Self> {
        let devices = settings(audio_devices::SCHEMA);
        devices.iter().for_each(audio_devices::migrate);
        let services = Rc::new(Self {
            bus: RefCell::default(),
            state: RefCell::default(),
            changed: Box::new(changed),
            sound,
            shell,
            devices,
            volume: Slide::default(),
            microphone: Slide::default(),
            brightness: Slide::default(),
            privacy: OnceCell::new(),
            filters: Filters::default(),
            speaker_library: OnceCell::new(),
            microphone_library: OnceCell::new(),
            microphone_filters: RefCell::default(),
            wifi_scan: RefCell::default(),
        });
        services.privacy.get_or_init(|| {
            let s = Rc::downgrade(&services);
            // One session's: PipeWire goes with it.
            let memory = glib::user_runtime_dir().join("runa-tuna-muted");
            Enforcer::start(Some(memory), move |policy| match s.upgrade() {
                Some(s) => s.state.borrow().audio.privacy_scan(policy),
                None => Default::default(),
            })
        });
        let s = services.clone();
        s.read_backlight();
        glib::spawn_future_local(async move {
            let bus = match gio::bus_get_future(gio::BusType::System).await {
                Ok(bus) => bus,
                Err(e) => return eprintln!("runa-tuna: no system bus: {e}"),
            };
            *s.bus.borrow_mut() = Some(bus.clone());
            let quiet = s.clone();
            watch_matching(
                &bus,
                &[NM, wwan::MM],
                move |path, member| quiet.network_signal_matters(path, member),
                {
                    let s = s.clone();
                    move |bus| read_network(s.clone(), bus)
                },
            );
            watch(&bus, &[BLUEZ], {
                let s = s.clone();
                move |bus| read_bluetooth(s.clone(), bus)
            });
            watch(&bus, &POWER.map(|(name, _)| name), move |bus| {
                read_power(s.clone(), bus)
            });
        });
        glib::spawn_future_local(listen_to_audio(services.clone()));
        if let Some(sound) = &services.sound {
            let s = Rc::downgrade(&services);
            sound.connect_changed(Some(LOUDER), move |_, _| {
                if let Some(s) = s.upgrade() {
                    s.keep_limit();
                    (s.changed)();
                }
            });
        }
        if let Some(devices) = &services.devices {
            let s = Rc::downgrade(&services);
            devices.connect_changed(Some(speaker_tuning::KEY), move |_, _| {
                s.upgrade().iter().for_each(|s| s.tune_speakers());
            });
            let s = Rc::downgrade(&services);
            devices.connect_changed(Some(mic_tuning::KEY), move |_, _| {
                s.upgrade().iter().for_each(|s| s.tune_microphones());
            });
        }
        services
    }

    /// Has small built-in speakers play through the compressor, and nothing else.
    fn tune_speakers(&self) {
        let key = speaker_tuning::KEY;
        let on = self.devices.as_ref().is_some_and(|s| {
            s.settings_schema()
                .is_some_and(|schema| schema.has_key(key))
                && s.boolean(key)
        });
        let state = self.state.borrow();
        let speakers = on.then(|| speaker_tuning::speakers(&state.audio)).flatten();
        let library = || audio_filter::library(speaker_tuning::LIBRARY);
        let config = speakers.as_ref().and_then(|s| {
            let library = self.speaker_library.get_or_init(library).as_ref()?;
            Some(speaker_tuning::config(library, &s.name))
        });
        let name = speaker_tuning::NODE;
        self.filters.keep(name, config);
        let (Some(speakers), Some(node)) = (speakers, state.audio.node_named(name)) else {
            return;
        };
        let param = speaker_tuning::ceiling_param;
        let first = param(speaker_tuning::first_ceiling());
        let new = param(speakers.ceiling);
        if let Some(new) = self.filters.change(name, node, new, &first) {
            glib::spawn_future_local(async move {
                finish(&["pw-cli", "set-param", &node.to_string(), "Props", &new]).await
            });
        }
    }

    /// Has each chosen microphone that is connected heard through its own noise filter.
    fn tune_microphones(&self) {
        let key = mic_tuning::KEY;
        let chosen = self.devices.as_ref().filter(|s| {
            s.settings_schema()
                .is_some_and(|schema| schema.has_key(key))
        });
        let chosen: Vec<String> = chosen.map_or_else(Vec::new, |s| {
            s.strv(key).iter().map(ToString::to_string).collect()
        });
        let state = self.state.borrow();
        let microphones = if chosen.is_empty() {
            Vec::new()
        } else {
            mic_tuning::connected(&state.audio)
        };
        let library = || audio_filter::library(mic_tuning::LIBRARY);
        let mut names = Vec::new();
        for mic in mic_tuning::wanted(&microphones, &chosen) {
            let Some(library) = self.microphone_library.get_or_init(library) else {
                break;
            };
            let name = mic_tuning::filter_name(mic);
            self.filters
                .keep(&name, Some(mic_tuning::config(library, mic)));
            names.push(name);
        }
        for old in self.microphone_filters.replace(names.clone()) {
            if !names.contains(&old) {
                self.filters.keep(&old, None);
            }
        }
    }

    fn wifi_menu_open(&self) -> bool {
        self.wifi_scan.borrow().is_some()
    }

    fn wifi_menu(self: &Rc<Self>, open: bool) {
        if let Some(scan) = self.wifi_scan.take() {
            scan.remove();
        }
        if !open {
            return;
        }
        let s = Rc::downgrade(self);
        let again = glib::timeout_add_local(WIFI_SCAN, move || match s.upgrade() {
            Some(s) => {
                s.scan_wifi();
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
        self.wifi_scan.replace(Some(again));
        self.scan_wifi();
        if let Some(bus) = self.bus.borrow().clone() {
            glib::spawn_future_local(read_network(self.clone(), bus));
        }
    }

    /// What it finds arrives as signals.
    fn scan_wifi(&self) {
        let state = self.state.borrow();
        if let Some(bus) = &*self.bus.borrow()
            && let Some(w) = state.network.wifi.as_ref().filter(|w| w.enabled)
        {
            let none: HashMap<String, Variant> = HashMap::new();
            send(bus, NM, &w.device, NM_WIRELESS, "RequestScan", (none,));
        }
    }

    fn network_signal_matters(&self, path: &str, member: &str) -> bool {
        let state = self.state.borrow();
        let active = state
            .network
            .wifi
            .iter()
            .flat_map(|w| &w.networks)
            .find(|n| n.active)
            .map(|n| n.ap.as_str());
        signal_matters(path, member, self.wifi_menu_open(), active)
    }

    /// The backlight has no signal: it is read when quick settings open.
    pub fn read_backlight(&self) {
        self.state.borrow_mut().backlight = backlight();
    }

    pub fn volume(&self) -> Option<Level> {
        let state = self.state.borrow();
        let (percent, muted) = state.sound.sink?;
        let loud = state.audio.unbalanced_level(true).unwrap_or(percent);
        Some(Level {
            icon: logic::volume_icon(loud, muted).into(),
            percent: if muted { 0.0 } else { loud },
            limit: self.limit(),
            muted,
        })
    }

    /// What a volume key changes, and the level to show for it.
    pub fn volume_key(self: &Rc<Self>, change: Option<Change>, quiet: bool) -> Option<Level> {
        let level = self.volume()?;
        let (percent, muted) = self.state.borrow().sound.sink?;
        let (percent, muted) = stepped(percent, muted, level.limit, volume_step(), change);
        let before = self.state.borrow().sound.sink;
        self.ask(Ask::Mute(muted));
        if change.is_some() {
            self.ask(Ask::Volume(percent));
        }
        let changed = before != Some((percent, muted));
        sound_feedback::volume(Stream::Sink { muted }, quiet, changed);
        Some(Level {
            icon: logic::volume_icon(percent, muted).into(),
            percent: if muted { 0.0 } else { percent },
            muted,
            ..level
        })
    }

    /// The same for a brightness key.
    pub fn brightness_key(self: &Rc<Self>, step: BrightnessStep) -> Option<Level> {
        let level = self.brightness()?;
        let percent = match step {
            BrightnessStep::Up => level.percent + 5.0,
            BrightnessStep::Down => level.percent - 5.0,
            BrightnessStep::Cycle if level.percent > 99.9 => 0.0,
            BrightnessStep::Cycle => level.percent + 5.0,
        };
        let percent = percent.clamp(0.0, 100.0);
        self.ask(Ask::Brightness(percent));
        Some(Level { percent, ..level })
    }

    pub fn toggle_microphone(self: &Rc<Self>) {
        let source = self.state.borrow().sound.source;
        if let Some((_, muted)) = source {
            self.ask(Ask::MuteMicrophone(!muted));
        }
    }

    /// Only while something records, as in GNOME.
    pub fn microphone(&self) -> Option<Level> {
        let sound = &self.state.borrow().sound;
        let (percent, muted) = sound.source.filter(|_| sound.recording)?;
        Some(Level {
            icon: logic::mic_icon(percent, muted).into(),
            percent: if muted { 0.0 } else { percent },
            limit: 100.0,
            muted,
        })
    }

    pub fn brightness(&self) -> Option<Level> {
        let state = self.state.borrow();
        let b = state.backlight.as_ref()?;
        Some(brightness_level(logic::brightness_percent(b.now, b.max)))
    }

    /// The menu beside the volume: only when there is a choice. Outputs have the names the user
    /// gave them, without those they hid.
    pub fn outputs(&self) -> Option<QuickMenu> {
        let outputs = &self.state.borrow().sound.outputs;
        let prefs = self.devices.as_ref().map(audio_devices::Prefs::read);
        let shown = audio_devices::present(outputs, &prefs.unwrap_or_default());
        let rows = shown.into_iter().map(|row| QuickRow {
            icon: logic::sink_icon(&row.output.name).into(),
            label: row.label,
            checked: row.output.selected,
            cmd: Some(Cmd::Ask(Ask::AudioOutput(row.output))),
            ..QuickRow::default()
        });
        sound_menu(
            "audio-headphones-symbolic",
            &tr("Sound Output"),
            rows.collect(),
        )
    }

    /// The same beside the microphone's slider.
    pub fn inputs(&self) -> Option<QuickMenu> {
        let icon = "audio-input-microphone-symbolic";
        let inputs = &self.state.borrow().sound.inputs;
        let rows = inputs.iter().map(|input| QuickRow {
            icon: icon.into(),
            label: input.name.clone(),
            checked: input.selected,
            cmd: Some(Cmd::Ask(Ask::AudioInput(input.clone()))),
            ..QuickRow::default()
        });
        sound_menu(icon, &tr("Sound Input"), rows.collect())
    }

    fn limit(&self) -> f64 {
        logic::volume_limit(self.sound.as_ref().is_some_and(|s| s.boolean(LOUDER)))
    }

    /// Turns down what is louder than the user allows (any more), muted or not.
    fn keep_limit(self: &Rc<Self>) {
        let limit = self.limit();
        let loud = {
            let state = self.state.borrow();
            let level = state.sound.sink.map(|(percent, _)| percent);
            level.map(|percent| state.audio.unbalanced_level(true).unwrap_or(percent))
        };
        if loud.is_some_and(|loud| too_loud(loud, limit)) {
            let s = self.clone();
            glib::spawn_future_local(async move { write_level(&s, true, limit, limit).await });
        }
    }

    /// Whether the power profile is the one that saves power.
    pub fn power_saver(&self) -> bool {
        let state = self.state.borrow();
        state
            .power
            .as_ref()
            .is_some_and(|p| p.profile == "power-saver")
    }

    /// The toggles for what this computer has, in GNOME's order.
    pub fn quick(&self, printers: Option<Quick>) -> Vec<Quick> {
        let state = &*self.state.borrow();
        [
            state.network.wifi.as_ref().map(wifi),
            wired(&state.network),
            state.bluetooth.as_ref().map(bluetooth),
            printers,
            mobile::quick(&state.network.mobile, state.network.mobile_on),
            state.power.as_ref().map(|p| power_mode(&p.profile)),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// The icons of the top bar's system button that are about services.
    pub fn status(&self) -> Vec<Status> {
        let state = &*self.state.borrow();
        let sound = &state.sound;
        let mut icons = Vec::new();
        if sound.recording
            && let Some((percent, muted)) = sound.source
        {
            let mut status = Status::private(
                Place::Microphone,
                logic::mic_icon(percent, muted),
                "Microphone in use",
            );
            status.alert = !muted;
            icons.push(status);
        }
        if sound.camera_in_use {
            let icon = "camera-web-symbolic";
            icons.push(Status::private(Place::Camera, icon, "Camera in use"));
        }
        icons.extend(network_status(&state.network));
        if let Some((percent, muted)) = sound.sink {
            let icon = logic::volume_icon(percent, muted);
            icons.push(Status::new(Place::Volume, icon, tr("Volume")));
        }
        if let Some(p) = &state.power
            && logic::power_mode_checked(&p.profile)
        {
            let icon = logic::power_mode_icon(&p.profile);
            icons.push(Status::new(
                Place::PowerMode,
                icon,
                ptr(POWER_TITLE, "Power Mode"),
            ));
        }
        icons
    }

    pub fn ask(self: &Rc<Self>, ask: Ask) {
        match ask {
            Ask::Volume(percent) => {
                let s = self.clone();
                self.slide(
                    |s| &s.volume,
                    percent,
                    move |p| set_level(s.clone(), true, p),
                );
            }
            Ask::Microphone(percent) => {
                let s = self.clone();
                self.slide(
                    |s| &s.microphone,
                    percent,
                    move |p| set_level(s.clone(), false, p),
                );
            }
            Ask::Brightness(percent) => {
                let s = self.clone();
                self.slide(
                    |s| &s.brightness,
                    percent,
                    move |p| set_brightness(s.clone(), p),
                );
            }
            Ask::Mute(on) => run(["wpctl", "set-mute", SINK, flag(on)]),
            Ask::MuteMicrophone(on) => run(["wpctl", "set-mute", SOURCE, flag(on)]),
            Ask::AudioOutput(output) => drop(glib::spawn_future_local(use_output(output))),
            // One that went away since the menu was drawn is no choice any more.
            Ask::AudioInput(input) => {
                let there =
                    crate::audio_state::still_listed(&self.state.borrow().sound.inputs, &input);
                if there {
                    glib::spawn_future_local(use_output(input));
                }
            }
            Ask::Settings(panel) => settings_panel(panel),
            Ask::WifiMenu(open) => self.wifi_menu(open),
            ask => {
                let Some(bus) = self.bus.borrow().clone() else {
                    return;
                };
                self.ask_daemon(&bus, ask);
            }
        }
    }

    fn ask_daemon(&self, bus: &gio::DBusConnection, ask: Ask) {
        let state = &*self.state.borrow();
        match ask {
            Ask::Wifi(on) => set(bus, NM, NM_PATH, NM, "WirelessEnabled", on),
            Ask::WifiJoin(net) => {
                if let Some(w) = &state.network.wifi {
                    join(bus, &w.device, &net);
                }
            }
            Ask::Wired => {
                for (device, action) in logic::wired_click(&state.network.wired) {
                    wired_do(bus, &device, &action);
                }
            }
            Ask::WiredDo(device, action) => wired_do(bus, &device, &action),
            Ask::Mobile(on) => set(bus, NM, NM_PATH, NM, "WwanEnabled", on),
            Ask::Bluetooth(on) => {
                if let Some(b) = &state.bluetooth {
                    set(bus, BLUEZ, &b.adapter, BT_ADAPTER, "Powered", on);
                }
            }
            Ask::BluetoothDevice(path, on) => {
                let method = if on { "Connect" } else { "Disconnect" };
                send(bus, BLUEZ, &path, BT_DEVICE, method, ());
            }
            Ask::PowerMode => {
                if let Some(p) = &state.power {
                    let last = self.shell.as_ref().map(|s| s.string(LAST_POWER));
                    let last = last.as_deref().unwrap_or(logic::LAST_SELECTED_DEFAULT);
                    self.set_power(bus, p, &logic::power_mode_after_click(&p.profile, last));
                }
            }
            Ask::PowerProfile(profile) => {
                if let Some(p) = &state.power {
                    self.set_power(bus, p, profile);
                }
            }
            _ => {}
        }
    }

    fn set_power(&self, bus: &gio::DBusConnection, p: &Power, profile: &str) {
        if let (Some(s), Some(keep)) = (&self.shell, logic::power_mode_remembered(profile)) {
            let _ = s.set_string(LAST_POWER, keep);
        }
        set(bus, p.name, p.path, p.name, "ActiveProfile", profile);
    }

    /// Sets a slider's newest value, one at a time: dragging makes more of
    /// them than a program can be started for.
    fn slide<F: Future<Output = ()>>(
        self: &Rc<Self>,
        which: fn(&Self) -> &Slide,
        percent: f64,
        set: impl Fn(f64) -> F + 'static,
    ) {
        which(self).next.set(Some(percent));
        if which(self).busy.replace(true) {
            return;
        }
        let s = self.clone();
        glib::spawn_future_local(async move {
            while let Some(percent) = which(&s).next.take() {
                set(percent).await;
            }
            which(&s).busy.set(false);
            s.sound_of(which(&s));
        });
    }
}

impl Services {
    /// A slider was let go: the sound of its new level comes once that is set.
    pub fn slid(&self, output: bool) {
        let slide = match output {
            true => &self.volume,
            false => &self.microphone,
        };
        slide.let_go.set(true);
        self.sound_of(slide);
    }

    fn sound_of(&self, slide: &Slide) {
        if slide.busy.get() || !slide.let_go.take() {
            return;
        }
        let stream = match std::ptr::eq(slide, &self.volume) {
            true => {
                let muted = self.state.borrow().sound.sink.is_some_and(|(_, m)| m);
                Stream::Sink { muted }
            }
            false => Stream::Source,
        };
        sound_feedback::volume(stream, false, true);
    }
}

const LAST_POWER: &str = "last-selected-power-profile";

pub fn brightness_level(percent: f64) -> Level {
    Level {
        icon: "display-brightness-symbolic".into(),
        percent,
        limit: 100.0,
        muted: false,
    }
}

fn flag(on: bool) -> &'static str {
    if on { "1" } else { "0" }
}

// What the menus show.

fn sound_menu(icon: &str, title: &str, rows: Vec<QuickRow>) -> Option<QuickMenu> {
    (rows.len() > 1).then(|| QuickMenu {
        icon: icon.into(),
        title: title.into(),
        rows,
        settings: Some((trs("Sound Settings"), "sound")),
        ..QuickMenu::default()
    })
}

/// GNOME's words for them, or in English the GTK shell's.
pub fn wifi_name() -> &'static str {
    trs_or("Wi–Fi", "Wi-Fi")
}

pub fn power_mode_name() -> &'static str {
    ptrs(POWER_TITLE, "Power Mode")
}

pub fn mobile_name() -> &'static str {
    trs_or("Mobile Connections", "Mobile Network")
}

pub fn wired_name() -> &'static str {
    trs_or("Wired Connections", "Wired")
}

const POWER_TITLE: &str = "Quick settings button title";

/// What pressing the row of a device does.
fn connects(connected: bool) -> &'static str {
    match connected {
        true => trs("Disconnect"),
        false => trs("Connect"),
    }
}

/// All that screen readers say of a network.
fn described(n: &WifiNetwork) -> String {
    let secure = match n.security.secure() {
        true => tr("Secure"),
        false => tr("Not secure"),
    };
    let strength = tr("Signal strength %s%%");
    let strength = strength.replacen("%s", &n.strength.to_string(), 1);
    fill(
        "%s, %s, %s",
        &[&n.name, &secure, &strength.replace("%%", "%")],
    )
}

fn wifi(w: &Wifi) -> Quick {
    let active = w.networks.iter().find(|n| n.active);
    let row = |n: &WifiNetwork| QuickRow {
        icon: logic::signal_icon(n.strength).into(),
        locked: n.security.secure(),
        label: n.name.clone(),
        described: Some(described(n)),
        checked: n.active,
        cmd: Some(Cmd::Ask(Ask::WifiJoin(n.clone()))),
        ..QuickRow::default()
    };
    Quick {
        key: "wifi",
        title: wifi_name(),
        subtitle: active.filter(|_| w.enabled).map(|n| n.name.clone()),
        icon: match active {
            _ if !w.enabled => "network-wireless-disabled-symbolic",
            Some(n) => logic::signal_icon(n.strength),
            None => "network-wireless-signal-none-symbolic",
        }
        .into(),
        on: w.enabled,
        cmd: Cmd::Ask(Ask::Wifi(!w.enabled)),
        menu: Some(QuickMenu {
            icon: "network-wireless-signal-excellent-symbolic".into(),
            title: tr("Wi–Fi"),
            // Never a list from before the menu opened.
            rows: w.networks.iter().filter(|_| w.listed).map(row).collect(),
            settings: Some((trs("All Networks"), "wifi")),
            opening: Some(Cmd::Ask(Ask::WifiMenu(true))),
            closing: Some(Cmd::Ask(Ask::WifiMenu(false))),
            ..QuickMenu::default()
        }),
    }
}

fn wired(net: &Network) -> Option<Quick> {
    let toggle = logic::wired_toggle(&net.wired, net.connectivity);
    if !toggle.visible {
        return None;
    }
    let shown: Vec<_> = net.wired.iter().filter(|d| d.shown()).collect();
    let active = shown.iter().filter(|d| d.is_active()).count();
    let mut rows = Vec::new();
    for d in &shown {
        let name = match shown.len() {
            1 => wired_name().to_owned(),
            _ => format!("{} ({})", wired_name(), d.interface),
        };
        let ask = |a: WiredAction| Some(Cmd::Ask(Ask::WiredDo(d.path.clone(), a)));
        rows.extend(d.menu(&name).into_iter().map(|row| match row {
            WiredRow::AutoConnect { label } => QuickRow {
                label,
                hint: Some(trs("Connect")),
                cmd: ask(WiredAction::AutoConnect),
                ..QuickRow::default()
            },
            WiredRow::Single {
                label,
                active,
                action,
            } => QuickRow {
                label,
                hint: Some(connects(active)),
                cmd: ask(action),
                ..QuickRow::default()
            },
            WiredRow::Radio {
                label,
                active,
                action,
            } => QuickRow {
                label,
                checked: active,
                cmd: action.and_then(ask),
                ..QuickRow::default()
            },
            WiredRow::TurnOff => QuickRow {
                label: tr("Turn Off"),
                cmd: ask(WiredAction::Disconnect),
                ..QuickRow::default()
            },
        }));
    }
    Some(Quick {
        key: "wired",
        title: wired_name(),
        subtitle: (active > 1).then(|| ntr("%d connected", "%d connected", active as u64)),
        icon: toggle.icon.into(),
        on: toggle.checked,
        cmd: Cmd::Ask(Ask::Wired),
        menu: Some(QuickMenu {
            icon: "network-wired-symbolic".into(),
            title: tr("Wired Connections"),
            rows,
            settings: Some((trs("Wired Settings"), "network")),
            ..QuickMenu::default()
        }),
    })
}

fn bluetooth(b: &Bluetooth) -> Quick {
    let shown = logic::bt_devices(&b.devices, b.powered);
    let connected = shown.iter().filter(|d| d.connected).count();
    let row = |d: &BtDevice| QuickRow {
        icon: logic::bt_icon(d.icon.as_deref()),
        label: d.alias.clone(),
        hint: Some(connects(d.connected)),
        cmd: Some(Cmd::Ask(Ask::BluetoothDevice(d.path.clone(), !d.connected))),
        ..QuickRow::default()
    };
    Quick {
        key: "bluetooth",
        title: trs("Bluetooth"),
        subtitle: match connected {
            0 | 1 => logic::bt_subtitle(&shown),
            n => Some(ntr("%d Connected", "%d Connected", n as u64)),
        },
        icon: match b.powered {
            true => "bluetooth-active-symbolic",
            false => "bluetooth-disabled-symbolic",
        }
        .into(),
        on: b.powered,
        cmd: Cmd::Ask(Ask::Bluetooth(!b.powered)),
        menu: Some(QuickMenu {
            icon: "bluetooth-active-symbolic".into(),
            title: tr("Bluetooth"),
            empty: match b.powered {
                true => trs("No available or connected devices"),
                false => trs("Turn on Bluetooth to connect to devices"),
            },
            rows: shown.iter().map(row).collect(),
            settings: Some((trs("Bluetooth Settings"), "bluetooth")),
            ..QuickMenu::default()
        }),
    }
}

fn power_mode(profile: &str) -> Quick {
    let row = |name: &'static str| QuickRow {
        icon: logic::power_mode_icon(name).into(),
        label: ptr("Power profile", logic::power_mode_label(name)),
        checked: name == profile,
        cmd: Some(Cmd::Ask(Ask::PowerProfile(name))),
        ..QuickRow::default()
    };
    let icon = logic::power_mode_icon(profile);
    Quick {
        key: "power-mode",
        title: power_mode_name(),
        subtitle: Some(ptr("Power profile", logic::power_mode_label(profile))),
        icon: icon.into(),
        on: logic::power_mode_checked(profile),
        cmd: Cmd::Ask(Ask::PowerMode),
        menu: Some(QuickMenu {
            icon: icon.into(),
            title: ptr("Quick settings menu header", "Power Mode"),
            rows: ["performance", "balanced", "power-saver"].map(row).into(),
            settings: Some((trs("Power Settings"), "power")),
            ..QuickMenu::default()
        }),
    }
}

// The buses.

/// Runs `read` now, and again after any signal of these services and when they come or go.
pub fn watch<F: Future<Output = ()> + 'static>(
    bus: &gio::DBusConnection,
    names: &[&str],
    read: impl Fn(gio::DBusConnection) -> F + 'static,
) {
    watch_matching(bus, names, |_, _| true, read);
}

/// Like [`watch`], but only for the signals that `matters` (given its
/// object path and member), and when they come or go.
pub fn watch_matching<F: Future<Output = ()> + 'static>(
    bus: &gio::DBusConnection,
    names: &[&str],
    matters: impl Fn(&str, &str) -> bool + 'static,
    read: impl Fn(gio::DBusConnection) -> F + 'static,
) {
    let matters = Rc::new(matters);
    let (send, signals) = async_channel::bounded::<()>(1);
    for name in names {
        let (any, owner) = (send.clone(), send.clone());
        let matters = matters.clone();
        let none = gio::DBusSignalFlags::NONE;
        // Watched for as long as the shell runs.
        std::mem::forget(bus.subscribe_to_signal(
            Some(name),
            None,
            None,
            None,
            None,
            none,
            move |signal| {
                if matters(signal.object_path, signal.signal_name) {
                    let _ = any.try_send(());
                }
            },
        ));
        std::mem::forget(bus.subscribe_to_signal(
            Some("org.freedesktop.DBus"),
            Some("org.freedesktop.DBus"),
            Some("NameOwnerChanged"),
            None,
            Some(name),
            none,
            move |_| {
                let _ = owner.try_send(());
            },
        ));
    }
    let bus = bus.clone();
    glib::spawn_future_local(async move {
        loop {
            read(bus.clone()).await;
            if signals.recv().await.is_err() {
                return;
            }
            glib::timeout_future(SETTLE).await;
            let _ = signals.try_recv();
        }
    });
}

/// Scans of access points are noise unless the menu lists them. The active one sets the icon.
fn signal_matters(path: &str, member: &str, menu_open: bool, active_ap: Option<&str>) -> bool {
    if menu_open {
        return true;
    }
    if matches!(member, "AccessPointAdded" | "AccessPointRemoved") {
        return false;
    }
    !path.starts_with(NM_AP_PREFIX) || active_ap == Some(path)
}

/// Calls a service that is running; `None` when it isn't, or refuses.
pub async fn call(
    bus: &gio::DBusConnection,
    name: &str,
    path: &str,
    iface: &str,
    method: &str,
    args: Option<Variant>,
) -> Option<Variant> {
    let flags = gio::DBusCallFlags::NO_AUTO_START;
    bus.call_future(
        Some(name),
        path,
        iface,
        method,
        args.as_ref(),
        None,
        flags,
        TIMEOUT_MS,
    )
    .await
    .ok()
}

/// Calls without waiting. What it did arrives as a signal; a refusal is logged.
pub fn send(
    bus: &gio::DBusConnection,
    name: &'static str,
    path: &str,
    iface: &str,
    method: &'static str,
    args: impl ToVariant,
) {
    let flags = gio::DBusCallFlags::NO_AUTO_START;
    let args = Some(args.to_variant()).filter(|a| a.type_().is_tuple());
    // Joining a network or a device can take long.
    bus.call(
        Some(name),
        path,
        iface,
        method,
        args.as_ref(),
        None,
        flags,
        60_000,
        gio::Cancellable::NONE,
        move |reply| {
            if let Err(e) = reply {
                eprintln!("runa-tuna: {name} {method}: {e}");
            }
        },
    );
}

pub fn set(
    bus: &gio::DBusConnection,
    name: &'static str,
    path: &str,
    iface: &str,
    key: &str,
    value: impl ToVariant,
) {
    let args = (iface, key, value.to_variant());
    send(bus, name, path, PROPS, "Set", args);
}

/// The properties of an object. Absent and mistyped ones read as nothing.
pub struct Props(pub glib::VariantDict);

impl Props {
    pub async fn of(
        bus: &gio::DBusConnection,
        name: &str,
        path: &str,
        iface: &str,
    ) -> Option<Self> {
        let args = Some((iface,).to_variant());
        let all = call(bus, name, path, PROPS, "GetAll", args).await?;
        Self::dict(&all.try_child_value(0)?)
    }

    fn dict(v: &Variant) -> Option<Self> {
        (v.type_().as_str() == "a{sv}").then(|| Self(glib::VariantDict::new(Some(v))))
    }

    pub fn get<T: glib::variant::FromVariant>(&self, key: &str) -> Option<T> {
        self.0.lookup_value(key, None)?.get()
    }

    /// An object path, unless it is "/", which stands for none.
    pub fn path(&self, key: &str) -> Option<String> {
        let path: ObjectPath = self.get(key)?;
        Some(path.as_str().to_owned()).filter(|p| p != "/")
    }

    fn paths(&self, key: &str) -> Vec<String> {
        let paths: Vec<ObjectPath> = self.get(key).unwrap_or_default();
        paths.iter().map(|p| p.as_str().to_owned()).collect()
    }
}

fn path(p: &str) -> ObjectPath {
    // Every path here came from the bus.
    ObjectPath::try_from(p.to_owned()).expect("an object path")
}

// NetworkManager.

/// The top bar's network icon.
fn network_status(net: &Network) -> Option<Status> {
    let wire = logic::wired_toggle(&net.wired, net.connectivity);
    let wifi = net.wifi.as_ref().filter(|w| w.enabled);
    if wire.checked {
        Some(Status::new(Place::Network, wire.icon, wired_name()))
    } else {
        wifi.and_then(|w| w.networks.iter().find(|n| n.active))
            .map(|n| {
                let icon = logic::signal_icon(n.strength);
                Status::new(Place::Network, icon, wifi_name())
            })
            .or_else(|| {
                let icon = "network-offline-symbolic";
                net.offline
                    .then(|| Status::new(Place::Network, icon, "Offline"))
            })
    }
}

async fn read_network(s: Rc<Services>, bus: gio::DBusConnection) {
    let every_access_point = s.wifi_menu_open();
    let network = network(&bus, every_access_point).await.unwrap_or_default();
    // The menu opened meanwhile, which began a newer read that has its networks.
    if s.wifi_menu_open() && !every_access_point {
        return;
    }
    if replace_if_different(&mut s.state.borrow_mut().network, network) {
        (s.changed)();
    }
}

fn replace_if_different<T: PartialEq>(old: &mut T, new: T) -> bool {
    let different = *old != new;
    if different {
        *old = new;
    }
    different
}

async fn network(bus: &gio::DBusConnection, every_access_point: bool) -> Option<Network> {
    let nm = Props::of(bus, NM, NM_PATH, NM).await?;
    let primary = nm.path("PrimaryConnection");
    let devices = call(bus, NM, NM_PATH, NM, "GetDevices", None).await?;
    let devices: Vec<ObjectPath> = devices.try_child_value(0)?.get()?;
    let mut network = Network {
        connectivity: nm.get("Connectivity").unwrap_or(0),
        mobile_on: nm.get("WwanEnabled").unwrap_or(false),
        offline: primary.is_none(),
        ..Network::default()
    };
    for path in devices.iter().map(|d| d.as_str()) {
        let Some(device) = Props::of(bus, NM, path, NM_DEVICE).await else {
            continue;
        };
        const ETHERNET: u32 = 1;
        const WIFI: u32 = 2;
        match device.get("DeviceType") {
            Some(ETHERNET) => {
                let d = wired_device(bus, path, &device, primary.as_deref()).await;
                network.wired.push(d);
            }
            Some(WIFI) if network.wifi.is_none() => {
                network.wifi = Some(Wifi {
                    device: path.to_owned(),
                    enabled: nm.get("WirelessEnabled").unwrap_or(false),
                    networks: wifi_networks(bus, path, &device, every_access_point).await,
                    listed: every_access_point,
                });
            }
            Some(wwan::NM_DEVICE_MODEM) => {
                network.mobile.push(mobile::read(bus, path, &device).await);
            }
            _ => {}
        }
    }
    Some(network)
}

async fn wired_device(
    bus: &gio::DBusConnection,
    path: &str,
    device: &Props,
    primary: Option<&str>,
) -> WiredDevice {
    let mut wired = WiredDevice {
        path: path.to_owned(),
        interface: device.get("Interface").unwrap_or_default(),
        state: device.get("State").unwrap_or(0),
        ..WiredDevice::default()
    };
    for saved in device.paths("AvailableConnections") {
        if let Some(c) = settings_section(bus, &saved, "connection").await
            && let Some(name) = c.get("id")
        {
            wired.connections.push(WiredConnection {
                path: saved,
                name,
                timestamp: c.get("timestamp").unwrap_or(0),
            });
        }
    }
    if let Some(active) = device.path("ActiveConnection") {
        wired.primary = primary == Some(active.as_str());
        if let Some(a) = Props::of(bus, NM, &active, NM_ACTIVE).await
            && let Some(connection) = a.path("Connection")
        {
            wired.active = Some((connection, a.get("State").unwrap_or(0)));
        }
    }
    wired
}

/// One section of a saved connection.
async fn settings_section(bus: &gio::DBusConnection, path: &str, name: &str) -> Option<Props> {
    let all = call(bus, NM, path, NM_CONNECTION, "GetSettings", None).await?;
    let all = all.try_child_value(0)?;
    if all.type_().as_str() != "a{sa{sv}}" {
        return None;
    }
    let section = all
        .iter()
        .find(|entry| entry.child_value(0).str() == Some(name))?;
    Props::dict(&section.child_value(1))
}

async fn wifi_networks(
    bus: &gio::DBusConnection,
    path: &str,
    device: &Props,
    every_access_point: bool,
) -> Vec<WifiNetwork> {
    let Some(wireless) = Props::of(bus, NM, path, NM_WIRELESS).await else {
        return Vec::new();
    };
    let active = wireless.path("ActiveAccessPoint");
    let listed = if every_access_point {
        wireless.paths("AccessPoints")
    } else {
        active.iter().cloned().collect()
    };
    let mut points = Vec::new();
    for path in listed {
        if let Some(ap) = Props::of(bus, NM, &path, NM_AP).await {
            points.push(AccessPoint {
                path,
                ssid: ap.get("Ssid").unwrap_or_default(),
                strength: ap.get("Strength").unwrap_or(0),
                flags: ap.get("Flags").unwrap_or(0),
                wpa_flags: ap.get("WpaFlags").unwrap_or(0),
                rsn_flags: ap.get("RsnFlags").unwrap_or(0),
                mode: ap.get("Mode").unwrap_or(0),
            });
        }
    }
    let mut known = Vec::new();
    let saved = if every_access_point {
        device.paths("AvailableConnections")
    } else {
        Vec::new()
    };
    for path in saved {
        if let Some(wifi) = settings_section(bus, &path, "802-11-wireless").await
            && let Some(ssid) = wifi.get("ssid")
        {
            known.push((ssid, path));
        }
    }
    logic::wifi_networks(&points, active.as_deref(), &known)
}

/// An empty connection: NetworkManager fills it in for the device.
fn automatic() -> HashMap<String, HashMap<String, Variant>> {
    HashMap::new()
}

fn join(bus: &gio::DBusConnection, device: &str, net: &WifiNetwork) {
    match (&net.connection, net.security) {
        (Some(saved), _) => {
            let args = (path(saved), path(device), path("/"));
            send(bus, NM, NM_PATH, NM, "ActivateConnection", args);
        }
        // NetworkManager would need more than a password.
        (None, WifiSecurity::Enterprise) => settings_panel("wifi"),
        // The secret agent asks for the password (`prompts.rs`).
        (None, _) => {
            let args = (automatic(), path(device), path(&net.ap));
            send(bus, NM, NM_PATH, NM, "AddAndActivateConnection", args);
        }
    }
}

fn wired_do(bus: &gio::DBusConnection, device: &str, action: &WiredAction) {
    match action {
        WiredAction::Disconnect => send(bus, NM, device, NM_DEVICE, "Disconnect", ()),
        WiredAction::Activate(saved) => {
            let args = (path(saved), path(device), path("/"));
            send(bus, NM, NM_PATH, NM, "ActivateConnection", args);
        }
        WiredAction::AutoConnect => {
            let args = (automatic(), path(device), path("/"));
            send(bus, NM, NM_PATH, NM, "AddAndActivateConnection", args);
        }
    }
}

// Bluetooth and the power mode.

async fn read_bluetooth(s: Rc<Services>, bus: gio::DBusConnection) {
    let (iface, method) = ("org.freedesktop.DBus.ObjectManager", "GetManagedObjects");
    let objects = call(&bus, BLUEZ, "/", iface, method, None).await;
    let bluetooth = objects.as_ref().and_then(bluetooth_state);
    if replace_if_different(&mut s.state.borrow_mut().bluetooth, bluetooth) {
        (s.changed)();
    }
}

fn bluetooth_state(reply: &Variant) -> Option<Bluetooth> {
    let objects = reply
        .try_child_value(0)
        .filter(|v| v.type_().as_str() == "a{oa{sa{sv}}}")?;
    let mut adapter = None;
    let mut devices = Vec::new();
    for object in objects.iter() {
        let path = object.child_value(0).str()?.to_owned();
        for iface in object.child_value(1).iter() {
            let Some(p) = Props::dict(&iface.child_value(1)) else {
                continue;
            };
            let flag = |key| p.get(key).unwrap_or(false);
            match iface.child_value(0).str() {
                Some(BT_ADAPTER) if adapter.is_none() => {
                    adapter = Some((path.clone(), flag("Powered")));
                }
                Some(BT_DEVICE) => devices.push(BtDevice {
                    alias: p
                        .get("Alias")
                        .or_else(|| p.get("Name"))
                        .unwrap_or_else(|| path.clone()),
                    icon: p.get("Icon"),
                    paired: flag("Paired"),
                    trusted: flag("Trusted"),
                    connected: flag("Connected"),
                    path: path.clone(),
                }),
                _ => {}
            }
        }
    }
    let (adapter, powered) = adapter?;
    Some(Bluetooth {
        adapter,
        powered,
        devices,
    })
}

async fn read_power(s: Rc<Services>, bus: gio::DBusConnection) {
    let mut power = None;
    for (name, path) in POWER {
        if let Some(p) = Props::of(&bus, name, path, name).await
            && let Some(profile) = p.get("ActiveProfile")
        {
            power = Some(Power {
                name,
                path,
                profile,
            });
            break;
        }
    }
    s.state.borrow_mut().power = power;
    (s.changed)();
}

// The backlight.

/// The first there is (`TUNA_BACKLIGHT_ROOT` is for tests).
fn backlight() -> Option<Backlight> {
    let root = std::env::var_os("TUNA_BACKLIGHT_ROOT")
        .map_or_else(|| PathBuf::from("/sys/class/backlight"), PathBuf::from);
    backlight_in(&root, tuna_backlight::Floor::Gnome)
}

pub fn backlight_in(root: &Path, floor: tuna_backlight::Floor) -> Option<Backlight> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root)
        .ok()?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .collect();
    dirs.sort();
    dirs.into_iter().find_map(|dir| {
        let read = |file| tuna_backlight::scalar(&dir.join(file)).ok();
        let kind = tuna_backlight::BacklightKind::read(&dir.join("type")).ok()?;
        let max = read("max_brightness").filter(|max| *max > 0)?;
        Some(Backlight {
            name: dir.file_name()?.to_str()?.to_owned(),
            max,
            floor: tuna_backlight::floor_value(kind, max, floor),
            now: read("brightness")?,
        })
    })
}

async fn set_brightness(s: Rc<Services>, percent: f64) {
    let bus = s.bus.borrow().clone();
    let target = {
        let state = &mut *s.state.borrow_mut();
        state.backlight.as_mut().map(|b| {
            b.now = logic::brightness_value(percent, b.max, b.floor);
            (b.name.clone(), b.now)
        })
    };
    let (Some(bus), Some((name, value))) = (bus, target) else {
        return;
    };
    (s.changed)();
    let args = ("backlight", name, value).to_variant();
    if !set_backlight(&bus, args).await {
        s.read_backlight();
        (s.changed)();
    }
}

/// Asks logind, which may write where the shell may not.
pub async fn set_backlight(bus: &gio::DBusConnection, args: Variant) -> bool {
    let done = call(
        bus,
        "org.freedesktop.login1",
        "/org/freedesktop/login1/session/auto",
        "org.freedesktop.login1.Session",
        "SetBrightness",
        Some(args),
    )
    .await;
    if done.is_none() {
        eprintln!("runa-tuna: logind did not set the brightness");
    }
    done.is_some()
}

// Sound.

fn program(args: &[&str]) -> Option<gio::Subprocess> {
    let argv: Vec<&std::ffi::OsStr> = args.iter().map(std::ffi::OsStr::new).collect();
    let quiet = gio::SubprocessFlags::STDOUT_SILENCE | gio::SubprocessFlags::STDERR_SILENCE;
    gio::Subprocess::newv(&argv, quiet)
        .inspect_err(|e| eprintln!("runa-tuna: {}: {e}", args[0]))
        .ok()
}

/// Runs a program to its end; whether it succeeded.
async fn finish(args: &[&str]) -> bool {
    let Some(program) = program(args) else {
        return false;
    };
    let done = program.wait_check_future().await;
    if let Err(e) = &done {
        eprintln!("runa-tuna: {}: {e}", args.join(" "));
    }
    done.is_ok()
}

fn run(args: [&'static str; 4]) {
    glib::spawn_future_local(async move { finish(&args).await });
}

async fn set_level(s: Rc<Services>, output: bool, percent: f64) {
    let (node, limit) = match output {
        true => (SINK, s.limit()),
        false => (SOURCE, 100.0),
    };
    let percent = percent.clamp(0.0, limit);
    let muted = {
        let state = s.state.borrow();
        let level = if output {
            state.sound.sink
        } else {
            state.sound.source
        };
        level.is_some_and(|(_, muted)| muted)
    };
    write_level(&s, output, percent, limit).await;
    // Zero is mute, and moving the slider ends it, as in GNOME.
    if muted != (percent <= 0.0) {
        finish(&["wpctl", "set-mute", node, flag(percent <= 0.0)]).await;
    }
}

/// Sets how loud it is and nothing else.
async fn write_level(s: &Services, output: bool, percent: f64, limit: f64) {
    let node = if output { SINK } else { SOURCE };
    let balanced = {
        let state = s.state.borrow();
        state.audio.balanced_volume_write(output, percent)
    };
    match balanced {
        Some([command, target, param, value]) => {
            finish(&["pw-cli", &command, &target, &param, &value]).await;
        }
        None => {
            let level = logic::wpctl_volume_arg_with_limit(percent, limit);
            finish(&["wpctl", "set-volume", node, &level]).await;
        }
    }
}

/// More than the limit, by more than reading it back can differ.
fn too_loud(percent: f64, limit: f64) -> bool {
    percent > limit + 0.1
}

async fn use_output(output: Output) {
    if let (Some(device), Some((index, port))) = (output.device, output.route) {
        let route = format!("{{ index: {index}, device: {port}, save: true }}");
        let device = device.to_string();
        if !finish(&["pw-cli", "set-param", &device, "Route", &route]).await {
            return;
        }
    }
    finish(&["wpctl", "set-default", &output.sink.to_string()]).await;
}

/// Follows PipeWire for as long as the shell runs, through restarts of it.
async fn listen_to_audio(s: Rc<Services>) {
    let mut heard = false;
    let mut delay = PIPEWIRE_RESTART_FIRST / 2;
    loop {
        let started = Instant::now();
        follow_pipewire(&s, &mut heard).await;
        // They lost PipeWire too.
        s.filters.clear();
        delay = next_pipewire_restart(delay, started.elapsed());
        let had = {
            let state = &mut *s.state.borrow_mut();
            state.audio = AudioState::default();
            std::mem::take(&mut state.sound) != Snapshot::default()
        };
        if had {
            (s.changed)();
        }
        glib::timeout_future(delay).await;
    }
}

const PIPEWIRE_RESTART_FIRST: Duration = Duration::from_secs(2);
const PIPEWIRE_RESTART_LAST: Duration = Duration::from_secs(60);

/// A monitor that ran for a while was working: start over. One that fails at once backs off.
fn next_pipewire_restart(delay: Duration, ran_for: Duration) -> Duration {
    if ran_for >= PIPEWIRE_RESTART_LAST {
        return PIPEWIRE_RESTART_FIRST;
    }
    (delay * 2).min(PIPEWIRE_RESTART_LAST)
}

async fn follow_pipewire(s: &Rc<Services>, heard: &mut bool) -> Option<()> {
    let argv = ["pw-dump", "--monitor", "--no-colors"].map(std::ffi::OsStr::new);
    let quiet = gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE;
    let dump = gio::Subprocess::newv(&argv, quiet).ok()?;
    let out = dump.stdout_pipe()?;
    loop {
        let bytes = out
            .read_bytes_future(65536, glib::Priority::DEFAULT)
            .await
            .ok()
            .filter(|b| !b.is_empty())?;
        let new = {
            let state = &mut *s.state.borrow_mut();
            match state.audio.feed(&bytes) {
                Ok(false) => continue,
                Ok(true) => {
                    let sound = state.audio.snapshot();
                    sound_feedback::set_sink_running(sound.sink_running);
                    sound_feedback::set_source_running(sound.source_running);
                    sound_feedback::set_own_playing(
                        sound_feedback::feedback_process_id()
                            .is_some_and(|p| state.audio.default_sink_has_running_process(p)),
                    );
                    std::mem::replace(&mut state.sound, sound) != state.sound
                }
                Err(e) => {
                    eprintln!("runa-tuna: sound: {e}");
                    dump.force_exit();
                    return None;
                }
            }
        };
        s.privacy.get().into_iter().for_each(|p| p.enforce());
        s.tune_speakers();
        s.tune_microphones();
        if new {
            // Only once: other programs may be louder, as in GNOME.
            if !*heard && s.state.borrow().sound.sink.is_some() {
                *heard = true;
                s.keep_limit();
            }
            (s.changed)();
        }
    }
}

/// How much a press of a volume key changes, in percent.
fn volume_step() -> f64 {
    keybindings::volume_step(keybindings::media_settings().as_ref())
}

/// The volume and whether it is muted after a key, which mutes when it changes nothing else.
/// Turning it up unmutes, and all the way down mutes.
fn stepped(
    percent: f64,
    muted: bool,
    limit: f64,
    step: f64,
    change: Option<Change>,
) -> (f64, bool) {
    let Some(Change { up, precise }) = change else {
        return (percent, !muted);
    };
    let step = if precise { 2.0 } else { step };
    if up {
        return ((percent + step).min(limit.max(percent)), false);
    }
    let next = (percent - step).max(0.0);
    (next, muted || next == 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_lists_nothing_until_every_access_point_is_read() {
        let mut w = Wifi {
            device: "/dev".into(),
            enabled: true,
            networks: vec![WifiNetwork {
                name: "Home".into(),
                ssid: "Home".into(),
                ap: "/ap".into(),
                strength: 90,
                security: WifiSecurity::Open,
                active: true,
                connection: None,
            }],
            listed: false,
        };
        assert!(wifi(&w).menu.unwrap().rows.is_empty());
        assert_eq!(wifi(&w).subtitle.as_deref(), Some("Home"));
        w.listed = true;
        assert_eq!(wifi(&w).menu.unwrap().rows.len(), 1);
    }

    #[test]
    fn only_the_active_access_point_matters_while_the_menu_is_closed() {
        let ap = |n| format!("{NM_AP_PREFIX}{n}");
        let (active, other) = (ap(1), ap(2));
        let matters = |path: &str, member, menu| signal_matters(path, member, menu, Some(&active));
        assert!(matters(&active, "PropertiesChanged", false));
        assert!(!matters(&other, "PropertiesChanged", false));
        assert!(!matters(
            "/org/freedesktop/NetworkManager/Devices/1",
            "AccessPointAdded",
            false
        ));
        assert!(matters(
            "/org/freedesktop/NetworkManager/Devices/1",
            "PropertiesChanged",
            false
        ));
        assert!(matters(&other, "PropertiesChanged", true));
        assert!(matters(
            "/org/freedesktop/NetworkManager/Devices/1",
            "AccessPointAdded",
            true
        ));
    }

    #[test]
    fn the_top_bar_shows_offline_without_a_primary_connection() {
        let mut net = Network::default();
        assert!(network_status(&net).is_none(), "no NetworkManager");
        net.offline = true;
        let status = network_status(&net).expect("an indicator");
        assert_eq!(status.icon, "network-offline-symbolic");
    }

    #[test]
    fn an_equal_reading_replaces_nothing() {
        let mut state = vec![1, 2];
        assert!(!replace_if_different(&mut state, vec![1, 2]));
        assert!(replace_if_different(&mut state, vec![1, 3]));
        assert_eq!(state, [1, 3]);
    }

    #[test]
    fn a_failing_pipewire_monitor_backs_off_to_a_minute() {
        let mut delay = PIPEWIRE_RESTART_FIRST / 2;
        let mut seen = Vec::new();
        for _ in 0..7 {
            delay = next_pipewire_restart(delay, Duration::ZERO);
            seen.push(delay.as_secs());
        }
        assert_eq!(seen, [2, 4, 8, 16, 32, 60, 60]);
        assert_eq!(
            next_pipewire_restart(delay, Duration::from_secs(300)),
            PIPEWIRE_RESTART_FIRST
        );
    }

    #[test]
    fn volume_keys_step_and_mute() {
        let after = |percent, muted, up| {
            let change = Change { up, precise: false };
            stepped(percent, muted, 100.0, 6.0, Some(change))
        };
        assert_eq!(after(40.0, false, true), (46.0, false));
        assert_eq!(after(98.0, true, true), (100.0, false));
        // Louder than the slider allows, by another program.
        assert_eq!(after(120.0, false, true), (120.0, false));
        assert_eq!(after(4.0, false, false), (0.0, true));
        assert_eq!(stepped(40.0, false, 100.0, 6.0, None), (40.0, true));
        let little = Change {
            up: true,
            precise: true,
        };
        assert_eq!(stepped(40.0, false, 100.0, 6.0, Some(little)).0, 42.0);
    }

    #[test]
    fn only_what_is_over_the_limit_is_too_loud() {
        assert!(too_loud(130.0, 100.0));
        assert!(!too_loud(100.0, 100.0));
        // As PipeWire rounds it.
        assert!(!too_loud(100.000_01, 100.0));
        assert!(!too_loud(130.0, logic::volume_limit(true)));
    }

    #[test]
    fn mistyped_properties_read_as_nothing() {
        let all: HashMap<String, Variant> = [
            ("Name", "x".to_variant()),
            ("None", path("/").to_variant()),
            ("Path", path("/a/b").to_variant()),
        ]
        .map(|(k, v)| (k.to_owned(), v))
        .into();
        let p = Props::dict(&all.to_variant()).unwrap();
        assert_eq!(p.get::<String>("Name").as_deref(), Some("x"));
        assert_eq!(p.get::<u32>("Name"), None);
        assert_eq!(p.path("None"), None);
        assert_eq!(p.path("Path").as_deref(), Some("/a/b"));
        assert!(p.paths("Path").is_empty());
        assert!(Props::dict(&"no".to_variant()).is_none());
    }

    #[test]
    fn bluetooth_needs_an_adapter() {
        type Ifaces = HashMap<String, HashMap<String, Variant>>;
        let props = |all: &[(&str, Variant)]| -> HashMap<String, Variant> {
            all.iter().map(|(k, v)| ((*k).into(), v.clone())).collect()
        };
        let device: Ifaces = [(
            BT_DEVICE.to_owned(),
            props(&[
                ("Alias", "Mouse".to_variant()),
                ("Paired", true.to_variant()),
            ]),
        )]
        .into();
        let mut all = HashMap::from([(path("/dev"), device)]);
        assert!(bluetooth_state(&(all.clone(),).to_variant()).is_none());
        let on = props(&[("Powered", true.to_variant())]);
        all.insert(path("/hci0"), [(BT_ADAPTER.to_owned(), on)].into());
        let state = bluetooth_state(&(all,).to_variant()).unwrap();
        let quick = bluetooth(&state);
        assert!(quick.on);
        let menu = quick.menu.unwrap();
        assert_eq!(menu.rows[0].label, "Mouse");
        assert_eq!(menu.rows[0].hint, Some("Connect"));
        assert!(bluetooth_state(&("junk",).to_variant()).is_none());
    }

    #[test]
    fn a_network_that_needs_a_password_is_marked() {
        let network = |name: &str, security| WifiNetwork {
            name: name.into(),
            ssid: name.into(),
            ap: "/ap".into(),
            strength: 90,
            security,
            active: name == "Home",
            connection: None,
        };
        let mut w = Wifi {
            device: "/dev".into(),
            enabled: true,
            networks: vec![
                network("Home", WifiSecurity::Personal),
                network("Cafe", WifiSecurity::Open),
            ],
            listed: true,
        };
        let quick = wifi(&w);
        assert_eq!(quick.subtitle.as_deref(), Some("Home"));
        let rows = quick.menu.unwrap().rows;
        assert_eq!([rows[0].locked, rows[1].locked], [true, false]);
        assert_eq!([rows[0].checked, rows[1].checked], [true, false]);
        w.enabled = false;
        let quick = wifi(&w);
        assert_eq!((quick.on, quick.subtitle), (false, None));
    }
}
